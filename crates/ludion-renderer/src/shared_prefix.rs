//! A list whose leading items may live in a shared `Arc<[T]>`, followed by an owned `Vec<T>`.

use std::borrow::Cow;
use std::ops::{Index, IndexMut, Range, RangeBounds};
use std::sync::Arc;

/// A list whose leading items may live in a shared [`Arc`] slice, followed by an owned [`Vec`].
///
/// Reads see one list wherever the split falls; the owner decides where it falls (for
/// `RenderScene::meshes`, inside the static prefix). Appending and [`tail_mut`](Self::tail_mut) never touch
/// the shared part; any other mutation of it copies the shared items into the owned `Vec` first, so
/// the shared slice itself is never written.
///
/// ```
/// use std::sync::Arc;
/// use ludion_renderer::SharedPrefix;
///
/// let shared: Arc<[u32]> = Arc::from(vec![1, 2, 3]);
/// let mut list = SharedPrefix::with_shared(shared.clone(), vec![4]);
/// list.push(5);
/// assert_eq!(list[3], 4);
/// assert_eq!(list.len(), 5);
/// assert!(list.shares(&shared));
/// // A range inside one part borrows; `to_vec` is the deliberate whole-list copy.
/// assert_eq!(&*list.slice(3..), &[4, 5]);
/// assert_eq!(&*list.slice(..3), &[1, 2, 3]);
/// assert_eq!(list.to_vec(), [1, 2, 3, 4, 5]);
///
/// // Writing a shared index copies the prefix; the original `Arc` is untouched.
/// list[0] = 9;
/// assert!(!list.shares(&shared));
/// assert_eq!(&*shared, &[1, 2, 3]);
/// assert_eq!(list.iter().copied().collect::<Vec<_>>(), [9, 2, 3, 4, 5]);
/// ```
#[derive(Clone, Debug)]
pub struct SharedPrefix<T> {
    /// `None` is an empty shared part, which allocates nothing.
    shared: Option<Arc<[T]>>,
    owned: Vec<T>,
}

impl<T> Default for SharedPrefix<T> {
    fn default() -> Self {
        Self {
            shared: None,
            owned: Vec::new(),
        }
    }
}

impl<T> From<Vec<T>> for SharedPrefix<T> {
    fn from(owned: Vec<T>) -> Self {
        Self {
            shared: None,
            owned,
        }
    }
}

impl<T> FromIterator<T> for SharedPrefix<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<Vec<_>>())
    }
}

impl<T> SharedPrefix<T> {
    /// A list of `shared` followed by `owned`.
    pub fn with_shared(shared: Arc<[T]>, owned: Vec<T>) -> Self {
        Self {
            shared: Some(shared),
            owned,
        }
    }

    fn shared(&self) -> &[T] {
        self.shared.as_deref().unwrap_or_default()
    }

    /// The number of items, shared and owned.
    pub fn len(&self) -> usize {
        self.shared().len() + self.owned.len()
    }

    /// Whether the list holds no item.
    pub fn is_empty(&self) -> bool {
        self.shared().is_empty() && self.owned.is_empty()
    }

    /// The item at `index`, if any.
    pub fn get(&self, index: usize) -> Option<&T> {
        match index.checked_sub(self.shared().len()) {
            None => self.shared().get(index),
            Some(i) => self.owned.get(i),
        }
    }

    /// The first item.
    pub fn first(&self) -> Option<&T> {
        self.get(0)
    }

    /// The last item.
    pub fn last(&self) -> Option<&T> {
        self.owned.last().or_else(|| self.shared().last())
    }

    /// The shared part, then the owned part.
    pub fn as_slices(&self) -> (&[T], &[T]) {
        (self.shared(), &self.owned)
    }

    /// Whether the shared part is `other` itself (pointer equality), so no copy has been made.
    pub fn shares(&self, other: &Arc<[T]>) -> bool {
        self.shared.as_ref().is_some_and(|s| Arc::ptr_eq(s, other))
    }

    /// Every item in order.
    pub fn iter(&self) -> Iter<'_, T> {
        Iter {
            shared: self.shared().iter(),
            owned: self.owned.iter(),
        }
    }

    /// Appends an item. The shared part is untouched.
    pub fn push(&mut self, item: T) {
        self.owned.push(item);
    }

    /// Appends items. The shared part is untouched.
    pub fn extend(&mut self, items: impl IntoIterator<Item = T>) {
        self.owned.extend(items);
    }

    /// The owned items and the index of the first one. The shared part is untouched.
    pub fn tail_mut(&mut self) -> (usize, &mut [T]) {
        (self.shared().len(), &mut self.owned)
    }
}

impl<T: Clone> SharedPrefix<T> {
    /// The items in `range`: borrowed when the range lies inside one part. A range that straddles
    /// the split copies in release and trips a debug assertion, so a per-frame range never copies
    /// by accident; [`to_vec`](Self::to_vec) is the deliberate whole-list copy.
    pub fn slice(&self, range: impl RangeBounds<usize>) -> Cow<'_, [T]> {
        let Range { start, end } = self.resolve(range);
        let shared = self.shared();
        let split = shared.len();
        debug_assert!(
            end <= split || start >= split,
            "slice {start}..{end} straddles the split at {split} and would copy the shared prefix; \n             use to_vec() for a deliberate copy"
        );
        if end <= split {
            Cow::Borrowed(&shared[start..end])
        } else if start >= split {
            Cow::Borrowed(&self.owned[start - split..end - split])
        } else {
            let mut items = Vec::with_capacity(end - start);
            items.extend_from_slice(&shared[start..]);
            items.extend_from_slice(&self.owned[..end - split]);
            Cow::Owned(items)
        }
    }

    /// Every item copied into a new `Vec`.
    pub fn to_vec(&self) -> Vec<T> {
        let mut items = Vec::with_capacity(self.len());
        items.extend_from_slice(self.shared());
        items.extend_from_slice(&self.owned);
        items
    }

    /// The owned `Vec`, after moving the shared items into it (a copy when any are shared).
    pub fn make_owned(&mut self) -> &mut Vec<T> {
        if let Some(shared) = self.shared.take() {
            let mut all = shared.to_vec();
            all.append(&mut self.owned);
            self.owned = all;
        }
        &mut self.owned
    }

    /// Every item, mutably. Copies the shared part.
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.make_owned().iter_mut()
    }

    /// Shortens the list to `len` items. Copies the shared part only if `len` cuts into it.
    pub fn truncate(&mut self, len: usize) {
        if len < self.shared().len() {
            self.make_owned();
        }
        self.owned.truncate(len - self.shared().len());
    }

    /// Removes and returns the last item. Copies the shared part only when it holds the last item.
    pub fn pop(&mut self) -> Option<T> {
        if self.owned.is_empty() {
            self.make_owned();
        }
        self.owned.pop()
    }

    /// Empties the list, dropping this list's hold on the shared part without copying it.
    pub fn clear(&mut self) {
        self.shared = None;
        self.owned.clear();
    }

    /// Reverses the order of the items. Copies the shared part.
    pub fn reverse(&mut self) {
        self.make_owned().reverse();
    }

    /// Keeps the items `keep` accepts, calling it once per item in order. The shared part is copied
    /// only if `keep` drops one of its items.
    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) {
        let Some(first_drop) = self.shared().iter().position(|item| !keep(item)) else {
            self.owned.retain(keep);
            return;
        };
        let shared = self.shared.take().unwrap_or_default();
        let mut kept = shared[..first_drop].to_vec();
        kept.extend(shared[first_drop + 1..].iter().filter(|i| keep(i)).cloned());
        kept.extend(self.owned.drain(..).filter(|i| keep(i)));
        self.owned = kept;
    }

    /// Keeps the items whose `mask` entry is `true`; `mask` has one entry per item.
    pub fn retain_mask(&mut self, mask: &[bool]) {
        debug_assert_eq!(mask.len(), self.len());
        let mut at = 0;
        self.retain(|_| {
            at += 1;
            mask[at - 1]
        });
    }

    fn resolve(&self, range: impl RangeBounds<usize>) -> Range<usize> {
        use std::ops::Bound::*;
        let start = match range.start_bound() {
            Included(&s) => s,
            Excluded(&s) => s + 1,
            Unbounded => 0,
        };
        let end = match range.end_bound() {
            Included(&e) => e + 1,
            Excluded(&e) => e,
            Unbounded => self.len(),
        };
        assert!(
            start <= end && end <= self.len(),
            "range {start}..{end} out of bounds for a list of {}",
            self.len()
        );
        start..end
    }
}

impl<T> Index<usize> for SharedPrefix<T> {
    type Output = T;
    fn index(&self, index: usize) -> &T {
        match index.checked_sub(self.shared().len()) {
            None => &self.shared()[index],
            Some(i) => &self.owned[i],
        }
    }
}

/// Writing a shared index copies the shared part first.
impl<T: Clone> IndexMut<usize> for SharedPrefix<T> {
    fn index_mut(&mut self, index: usize) -> &mut T {
        if index < self.shared().len() {
            self.make_owned();
        }
        let split = self.shared().len();
        &mut self.owned[index - split]
    }
}

impl<T: PartialEq> PartialEq for SharedPrefix<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<T: PartialEq> PartialEq<Vec<T>> for SharedPrefix<T> {
    fn eq(&self, other: &Vec<T>) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<'a, T> IntoIterator for &'a SharedPrefix<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;
    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

/// The iterator of [`SharedPrefix::iter`].
#[derive(Clone, Debug)]
pub struct Iter<'a, T> {
    shared: std::slice::Iter<'a, T>,
    owned: std::slice::Iter<'a, T>,
}

impl<'a, T> Iterator for Iter<'a, T> {
    type Item = &'a T;
    fn next(&mut self) -> Option<&'a T> {
        self.shared.next().or_else(|| self.owned.next())
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.shared.len() + self.owned.len();
        (n, Some(n))
    }
}

impl<T> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.owned.next_back().or_else(|| self.shared.next_back())
    }
}

impl<T> ExactSizeIterator for Iter<'_, T> {}

impl<T> std::iter::FusedIterator for Iter<'_, T> {}

#[cfg(test)]
mod tests {
    use super::*;

    fn split() -> (Arc<[u32]>, SharedPrefix<u32>) {
        let shared: Arc<[u32]> = Arc::from(vec![0, 1, 2]);
        let list = SharedPrefix::with_shared(shared.clone(), vec![3, 4]);
        (shared, list)
    }

    #[test]
    fn slice_borrows_inside_a_part_and_copies_across_the_split() {
        let (_, list) = split();
        assert!(matches!(list.slice(..3), Cow::Borrowed(_)));
        assert!(matches!(list.slice(3..), Cow::Borrowed(_)));
        assert!(matches!(list.slice(1..3), Cow::Borrowed(_)));
        assert_eq!(list.to_vec(), [0, 1, 2, 3, 4]);
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "straddles the split")]
    fn slice_across_the_split_trips_the_debug_assert() {
        let (_, list) = split();
        let _ = list.slice(2..4);
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn slice_across_the_split_copies_in_release() {
        let (_, list) = split();
        assert!(matches!(list.slice(2..4), Cow::Owned(_)));
        assert_eq!(&*list.slice(1..=3), &[1, 2, 3]);
    }

    #[test]
    fn equality_ignores_where_the_split_falls() {
        let (_, a) = split();
        let b: SharedPrefix<u32> = (0..5).collect();
        let c = SharedPrefix::with_shared(Arc::from(vec![0, 1]), vec![2, 3, 4]);
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert_eq!(a, vec![0, 1, 2, 3, 4]);
        assert_ne!(a, SharedPrefix::from(vec![0, 1, 2, 3]));
    }

    #[test]
    fn retain_copies_only_when_a_shared_item_is_dropped() {
        let (shared, mut list) = split();
        list.retain(|&x| x != 4);
        assert!(list.shares(&shared));
        assert_eq!(list.as_slices().0.len(), 3);
        assert_eq!(list, vec![0, 1, 2, 3]);
        list.retain_mask(&[true, true, true, false]);
        assert!(list.shares(&shared));

        list.retain_mask(&[true, false, true]);
        assert!(!list.shares(&shared));
        assert_eq!(list, vec![0, 2]);
        assert_eq!(Arc::strong_count(&shared), 1);
    }

    #[test]
    fn retain_calls_the_predicate_once_per_item_in_order() {
        let (_, mut list) = split();
        let mut seen = Vec::new();
        list.retain(|&x| {
            seen.push(x);
            x != 1
        });
        assert_eq!(seen, [0, 1, 2, 3, 4]);
        assert_eq!(list, vec![0, 2, 3, 4]);
    }

    #[test]
    fn writing_a_shared_index_copies_and_leaves_the_arc_intact() {
        let (shared, mut list) = split();
        list[4] = 40;
        assert!(list.shares(&shared));
        list[1] = 10;
        assert!(!list.shares(&shared));
        assert_eq!(&*shared, &[0, 1, 2]);
        assert_eq!(list, vec![0, 10, 2, 3, 40]);
    }

    #[test]
    fn tail_mut_and_push_never_copy() {
        let (shared, mut list) = split();
        list.push(5);
        let (start, tail) = list.tail_mut();
        assert_eq!(start, 3);
        tail[0] = 30;
        assert!(list.shares(&shared));
        assert_eq!(list, vec![0, 1, 2, 30, 4, 5]);
    }

    #[test]
    fn iter_is_exact_size_and_double_ended() {
        let (_, list) = split();
        assert_eq!(list.iter().len(), 5);
        assert_eq!(
            list.iter().rev().copied().collect::<Vec<_>>(),
            [4, 3, 2, 1, 0]
        );
        let mut it = list.iter();
        assert_eq!((it.next(), it.next_back()), (Some(&0), Some(&4)));
        assert_eq!(it.len(), 3);
        assert_eq!((list.first(), list.last()), (Some(&0), Some(&4)));
        assert_eq!(list.get(5), None);
    }

    #[test]
    fn iter_mut_copies_the_shared_part() {
        let (shared, mut list) = split();
        for x in list.iter_mut() {
            *x += 1;
        }
        assert!(!list.shares(&shared));
        assert_eq!(list, vec![1, 2, 3, 4, 5]);
        assert_eq!(&*shared, &[0, 1, 2]);
    }
}
