//! Infinite floats and NaNs in a profile. JSON has neither, and `serde_json` writes `null` for
//! them as it does for a `None`, so a save holds one only where the type reads that `null` back
//! as the same value.

use std::fmt::Display;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde::ser::{self, Serializer};
use serde_json::{Error, Value};

/// The non-finite floats of `value` that its type does not read back from its own save, each as
/// its JSON Pointer and value.
pub(crate) fn unfit<T: Serialize + DeserializeOwned>(value: &T) -> Vec<(String, f64)> {
    let mut found = non_finite(value);
    if found.is_empty() {
        return found;
    }
    let Ok(mut fields) = serde_json::to_value(value) else {
        return found;
    };
    if let Ok(back) = T::deserialize(&fields) {
        let back = non_finite(&back);
        found.retain(|sought| !holds(&back, sought));
        return found;
    }
    // One lost float fails the whole parse: each is judged alone, the others made finite.
    for (at, _) in &found {
        set(&mut fields, at, Some(Value::from(0.0)));
    }
    found.retain(|sought| {
        set(&mut fields, &sought.0, Some(Value::Null));
        let lost = T::deserialize(&fields).map_or(true, |back| !holds(&non_finite(&back), sought));
        set(&mut fields, &sought.0, Some(Value::from(0.0)));
        lost
    });
    found
}

/// Whether `found` has the same kind of float at the same place.
fn holds(found: &[(String, f64)], (at, number): &(String, f64)) -> bool {
    found
        .iter()
        .any(|(other, back)| other == at && (back == number || back.is_nan() && number.is_nan()))
}

/// The fields of `value` that hold an infinite float or a NaN, each as its JSON Pointer and value.
/// What `value` does not serialize is not looked at.
pub(crate) fn non_finite<T: Serialize + ?Sized>(value: &T) -> Vec<(String, f64)> {
    let mut walk = Walk::default();
    // A value that does not serialize is written nowhere.
    let _ = value.serialize(&mut walk);
    walk.found
}

/// `found` as a reader names it: `/best` = inf, `/splits/0` = NaN.
pub(crate) fn listed(found: &[(String, f64)]) -> String {
    let named: Vec<String> = found
        .iter()
        .map(|(pointer, value)| format!("`{pointer}` = {value}"))
        .collect();
    named.join(", ")
}

/// A `T` from a profile's `fields`, where a number its field cannot hold, or a `null` where the
/// field is a plain float, takes the value of `T::default()` and costs no other field. Also the
/// names of the fields that did. Every other mismatch is the error.
pub(crate) fn read<T>(fields: &Value) -> Result<(T, Vec<String>), String>
where
    T: Serialize + DeserializeOwned + Default,
{
    let parse = |fields: &Value| serde_json::from_value::<T>(fields.clone());
    let mut fields = fields.clone();
    let mut filled = Vec::new();
    let mut value = match parse(&fields) {
        Ok(value) => value,
        Err(error) => {
            let failed = || error.to_string();
            let default = serde_json::to_value(T::default()).map_err(|_| failed())?;
            let mut nulls = Vec::new();
            null_pointers(&fields, &mut String::new(), &mut nulls);
            nulls.retain(|at| default.pointer(at).is_some_and(Value::is_f64));
            for at in &nulls {
                set(&mut fields, at, default.pointer(at).cloned());
            }
            parse(&fields).map_err(|_| failed())?;
            // An `Option` can default to a number too, and its `null` is `None`: only a `null`
            // that does not deserialize is filled.
            for at in nulls {
                set(&mut fields, &at, Some(Value::Null));
                if parse(&fields).is_err() {
                    set(&mut fields, &at, default.pointer(&at).cloned());
                    filled.push(at);
                }
            }
            parse(&fields).map_err(|_| failed())?
        }
    };
    let lost = unfit(&value);
    if !lost.is_empty() {
        let default = serde_json::to_value(T::default()).map_err(|error| error.to_string())?;
        for (at, number) in lost {
            let refused = || format!("`{at}` is {number}, a number its field cannot hold");
            let fallback = default.pointer(&at).cloned().ok_or_else(refused)?;
            if !set(&mut fields, &at, Some(fallback)) {
                return Err(refused());
            }
            filled.push(at);
        }
        value = parse(&fields).map_err(|error| error.to_string())?;
        if let Some((at, number)) = unfit(&value).first() {
            return Err(format!("`{at}` is {number}, which no save can hold"));
        }
    }
    let names = filled.iter().map(|at| at[1..].replace('/', ".")).collect();
    Ok((value, names))
}

fn null_pointers(value: &Value, at: &mut String, found: &mut Vec<String>) {
    let mut child = |key: &str, value: &Value, found: &mut Vec<String>| {
        let length = at.len();
        push(at, key);
        null_pointers(value, at, found);
        at.truncate(length);
    };
    match value {
        Value::Null => found.push(at.clone()),
        Value::Object(map) => map.iter().for_each(|(key, value)| child(key, value, found)),
        Value::Array(list) => list
            .iter()
            .enumerate()
            .for_each(|(index, value)| child(&index.to_string(), value, found)),
        _ => {}
    }
}

/// Writes `value` at the pointer `at`, adding the last key if its object lacks it. Whether it did.
fn set(fields: &mut Value, at: &str, value: Option<Value>) -> bool {
    let Some(value) = value else { return false };
    if let Some(slot) = fields.pointer_mut(at) {
        *slot = value;
        return true;
    }
    let Some((parent, key)) = at.rsplit_once('/') else {
        return false;
    };
    let Some(Value::Object(map)) = fields.pointer_mut(parent) else {
        return false;
    };
    map.insert(key.replace("~1", "/").replace("~0", "~"), value);
    true
}

/// Appends one segment to a JSON Pointer.
fn push(pointer: &mut String, key: &str) {
    pointer.push('/');
    pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
}

/// A serializer that keeps only where the non-finite floats are, in the shape `serde_json` gives the
/// same value.
#[derive(Default)]
struct Walk {
    at: String,
    found: Vec<(String, f64)>,
}

impl Walk {
    fn child<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) -> Result<(), Error> {
        let length = self.at.len();
        push(&mut self.at, key);
        let walked = value.serialize(&mut *self);
        self.at.truncate(length);
        walked
    }

    /// The items of a sequence, a map or a struct, under the segment `variant` if it is one.
    fn items(&mut self, variant: Option<&str>) -> Items<'_> {
        let length = self.at.len();
        if let Some(variant) = variant {
            push(&mut self.at, variant);
        }
        Items {
            walk: self,
            length,
            index: 0,
            key: String::new(),
        }
    }
}

struct Items<'a> {
    walk: &'a mut Walk,
    /// The pointer's length outside these items.
    length: usize,
    index: usize,
    /// The map key the next value goes under.
    key: String,
}

impl Items<'_> {
    fn element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        let index = self.index;
        self.index += 1;
        self.walk.child(&index.to_string(), value)
    }

    fn close(self) -> Result<(), Error> {
        self.walk.at.truncate(self.length);
        Ok(())
    }
}

macro_rules! nothing {
    ($($name:ident: $type:ty),*) => {
        $(fn $name(self, _: $type) -> Result<(), Error> {
            Ok(())
        })*
    };
}

impl<'a> Serializer for &'a mut Walk {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Items<'a>;
    type SerializeTuple = Items<'a>;
    type SerializeTupleStruct = Items<'a>;
    type SerializeTupleVariant = Items<'a>;
    type SerializeMap = Items<'a>;
    type SerializeStruct = Items<'a>;
    type SerializeStructVariant = Items<'a>;

    nothing!(
        serialize_bool: bool,
        serialize_i8: i8,
        serialize_i16: i16,
        serialize_i32: i32,
        serialize_i64: i64,
        serialize_i128: i128,
        serialize_u8: u8,
        serialize_u16: u16,
        serialize_u32: u32,
        serialize_u64: u64,
        serialize_u128: u128,
        serialize_char: char,
        serialize_str: &str,
        serialize_bytes: &[u8]
    );

    fn serialize_f32(self, value: f32) -> Result<(), Error> {
        self.serialize_f64(f64::from(value))
    }

    fn serialize_f64(self, value: f64) -> Result<(), Error> {
        if !value.is_finite() {
            self.found.push((self.at.clone(), value));
        }
        Ok(())
    }

    fn collect_str<T: Display + ?Sized>(self, _: &T) -> Result<(), Error> {
        Ok(())
    }

    fn serialize_none(self) -> Result<(), Error> {
        Ok(())
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<(), Error> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<(), Error> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<(), Error> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), Error> {
        Ok(())
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.child(variant, value)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Items<'a>, Error> {
        Ok(self.items(None))
    }

    fn serialize_tuple(self, _: usize) -> Result<Items<'a>, Error> {
        Ok(self.items(None))
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Items<'a>, Error> {
        Ok(self.items(None))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Items<'a>, Error> {
        Ok(self.items(Some(variant)))
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Items<'a>, Error> {
        Ok(self.items(None))
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Items<'a>, Error> {
        Ok(self.items(None))
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Items<'a>, Error> {
        Ok(self.items(Some(variant)))
    }
}

macro_rules! elements {
    ($($trait:ident::$method:ident),*) => {
        $(impl ser::$trait for Items<'_> {
            type Ok = ();
            type Error = Error;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
                self.element(value)
            }

            fn end(self) -> Result<(), Error> {
                self.close()
            }
        })*
    };
}

elements!(
    SerializeSeq::serialize_element,
    SerializeTuple::serialize_element,
    SerializeTupleStruct::serialize_field,
    SerializeTupleVariant::serialize_field
);

macro_rules! fields {
    ($($trait:ident),*) => {
        $(impl ser::$trait for Items<'_> {
            type Ok = ();
            type Error = Error;

            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<(), Error> {
                self.walk.child(key, value)
            }

            fn end(self) -> Result<(), Error> {
                self.close()
            }
        })*
    };
}

fields!(SerializeStruct, SerializeStructVariant);

impl ser::SerializeMap for Items<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Error> {
        self.key = match serde_json::to_value(key)? {
            Value::String(key) => key,
            key => key.to_string(),
        };
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.walk.child(&self.key, value)
    }

    fn end(self) -> Result<(), Error> {
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde::Deserialize;

    use super::*;

    #[derive(Serialize)]
    struct Newtype(f32);

    #[derive(Serialize)]
    enum Kind {
        One(f32),
        Two(u8, f64),
        Named { at: f32 },
    }

    #[derive(Serialize)]
    struct Shapes {
        newtype: Newtype,
        kinds: Vec<Kind>,
        map: BTreeMap<String, f32>,
        numbered: BTreeMap<u8, f32>,
        tuple: (f32, f32),
        some: Option<f32>,
        none: Option<f32>,
        whole: f32,
    }

    #[test]
    fn a_non_finite_float_is_found_in_every_shape() {
        let shapes = Shapes {
            newtype: Newtype(f32::INFINITY),
            kinds: vec![
                Kind::One(f32::NAN),
                Kind::Two(1, f64::NEG_INFINITY),
                Kind::Named { at: f32::INFINITY },
            ],
            map: BTreeMap::from([("a/b".to_string(), f32::NAN)]),
            numbered: BTreeMap::from([(3, f32::NAN)]),
            tuple: (1.0, f32::INFINITY),
            some: Some(f32::INFINITY),
            none: None,
            whole: 1.0,
        };
        let pointers: Vec<String> = non_finite(&shapes).into_iter().map(|(at, _)| at).collect();
        assert_eq!(
            pointers,
            [
                "/newtype",
                "/kinds/0/One",
                "/kinds/1/Two/1",
                "/kinds/2/Named/at",
                "/map/a~1b",
                "/numbered/3",
                "/tuple/1",
                "/some",
            ]
        );
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq, Default)]
    #[serde(default)]
    struct Nested {
        inner: Inner,
        runs: u32,
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq, Default)]
    struct Inner {
        best: f32,
        a_b: f64,
    }

    #[test]
    fn a_non_finite_profile_field_takes_its_default_where_it_is_nested() {
        let fields = serde_json::json!({"inner": {"best": 1.0e39, "a_b": null}, "runs": 4});
        let (value, filled) = read::<Nested>(&fields).unwrap();
        assert_eq!(value.runs, 4);
        assert_eq!(value.inner, Inner::default());
        assert_eq!(filled, ["inner.a_b", "inner.best"]);
    }
}
