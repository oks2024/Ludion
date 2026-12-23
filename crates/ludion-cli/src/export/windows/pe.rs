//! The DLL names a Windows executable imports, read from its PE headers.

const TRUNCATED: &str = "the file ends before a structure it names";

/// Whether `name` is a DLL of the Visual C++ runtime, which Windows does not include, and which the
/// static runtime replaces.
pub(super) fn is_vc_runtime(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["VCRUNTIME", "MSVCP", "CONCRT140"]
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Whether `name` is the OpenMP DLL of the Visual C++ runtime, which has no static library.
pub(super) fn is_openmp(name: &str) -> bool {
    name.to_ascii_uppercase().starts_with("VCOMP140")
}

/// The DLLs `image` imports, delay-loaded ones included.
pub(super) fn imported_dlls(image: &[u8]) -> Result<Vec<String>, &'static str> {
    let pe = Pe::read(image)?;
    let mut names = Vec::new();
    // `IMAGE_IMPORT_DESCRIPTOR`s, then delay-load descriptors: their directory index, size and the
    // offset of the DLL name's address. A zero name ends each table.
    for (directory, size, name_at) in [(1, 20, 12), (13, 32, 4)] {
        let Some(table) = pe.directory(directory)? else {
            continue;
        };
        let mut ended = false;
        for descriptor in table.chunks_exact(size) {
            let name = u32_at(descriptor, name_at)?;
            if name == 0 {
                ended = true;
                break;
            }
            // Only the first delay-load layout, long gone, holds addresses instead of offsets.
            if directory == 13 && u32_at(descriptor, 0)? & 1 == 0 {
                return Err("its delay-load table uses a layout this reader does not know");
            }
            let text = pe.at_rva(name)?;
            let end = text
                .iter()
                .position(|&byte| byte == 0)
                .ok_or("a DLL name has no end")?;
            names.push(String::from_utf8_lossy(&text[..end]).into_owned());
        }
        if !ended {
            return Err("an import table has no end");
        }
    }
    Ok(names)
}

fn bytes(image: &[u8], at: usize, len: usize) -> Result<&[u8], &'static str> {
    at.checked_add(len)
        .and_then(|end| image.get(at..end))
        .ok_or(TRUNCATED)
}

fn u16_at(image: &[u8], at: usize) -> Result<u16, &'static str> {
    let bytes = bytes(image, at, 2)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn u32_at(image: &[u8], at: usize) -> Result<u32, &'static str> {
    let bytes = bytes(image, at, 4)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// A section's place in memory and its bytes in the file.
struct Section<'a> {
    rva: u32,
    data: &'a [u8],
}

struct Pe<'a> {
    /// The optional header's data directories.
    directories: &'a [u8],
    sections: Vec<Section<'a>>,
}

impl<'a> Pe<'a> {
    fn read(image: &'a [u8]) -> Result<Self, &'static str> {
        if bytes(image, 0, 2)? != b"MZ" {
            return Err("it is not a Windows executable");
        }
        let pe = u32_at(image, 0x3c)? as usize;
        if bytes(image, pe, 4)? != b"PE\0\0" {
            return Err("it has no PE header");
        }
        let count = u16_at(image, pe + 6)?;
        let optional = bytes(image, pe + 24, usize::from(u16_at(image, pe + 20)?))?;
        let start = match u16_at(optional, 0)? {
            0x10b => 96,
            0x20b => 112,
            _ => return Err("it is neither PE32 nor PE32+"),
        };
        let length = (u32_at(optional, start - 4)? as usize).saturating_mul(8);
        let directories = bytes(optional, start, length)?;

        let table = pe + 24 + optional.len();
        let sections = (0..usize::from(count))
            .map(|index| {
                let header = bytes(image, table + 40 * index, 40)?;
                let size = u32_at(header, 16)? as usize;
                let data = if size == 0 {
                    &[]
                } else {
                    bytes(image, u32_at(header, 20)? as usize, size)?
                };
                Ok(Section {
                    rva: u32_at(header, 12)?,
                    data,
                })
            })
            .collect::<Result<_, &'static str>>()?;
        Ok(Self {
            directories,
            sections,
        })
    }

    /// The file's bytes from `rva` to the end of its section.
    fn at_rva(&self, rva: u32) -> Result<&'a [u8], &'static str> {
        self.sections
            .iter()
            .find_map(|section| {
                let offset = rva.checked_sub(section.rva)? as usize;
                section.data.get(offset..).filter(|rest| !rest.is_empty())
            })
            .ok_or("an address points outside every section")
    }

    fn directory(&self, index: usize) -> Result<Option<&'a [u8]>, &'static str> {
        match self.directories.get(8 * index..8 * index + 4) {
            Some(entry) if entry != [0; 4] => self.at_rva(u32_at(entry, 0)?).map(Some),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    const RAW: usize = 0x200;
    const RVA: u32 = 0x1000;

    fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
        image[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// A one-section executable importing `imports` at load and `delayed` on first call.
    pub(crate) fn image(plus: bool, imports: &[&str], delayed: &[&str]) -> Vec<u8> {
        let import_bytes = 20 * (imports.len() + 1);
        let delay_bytes = 32 * (delayed.len() + 1);
        let mut section = vec![0; import_bytes + delay_bytes];
        for (i, name) in imports.iter().enumerate() {
            let rva = RVA + section.len() as u32;
            section.extend_from_slice(name.as_bytes());
            section.push(0);
            put(&mut section, 20 * i + 12, &rva.to_le_bytes());
            put(&mut section, 20 * i + 16, &1u32.to_le_bytes());
        }
        for (i, name) in delayed.iter().enumerate() {
            let rva = RVA + section.len() as u32;
            section.extend_from_slice(name.as_bytes());
            section.push(0);
            let at = import_bytes + 32 * i;
            put(&mut section, at, &1u32.to_le_bytes());
            put(&mut section, at + 4, &rva.to_le_bytes());
        }

        let (magic, dirs): (u16, usize) = if plus { (0x20b, 112) } else { (0x10b, 96) };
        let optional = dirs + 16 * 8;
        let mut out = vec![0; RAW];
        put(&mut out, 0, b"MZ");
        put(&mut out, 0x3c, &0x40u32.to_le_bytes());
        put(&mut out, 0x40, b"PE\0\0");
        put(&mut out, 0x46, &1u16.to_le_bytes());
        put(&mut out, 0x54, &(optional as u16).to_le_bytes());
        let opt = 0x58;
        put(&mut out, opt, &magic.to_le_bytes());
        put(&mut out, opt + dirs - 4, &16u32.to_le_bytes());
        if !imports.is_empty() {
            put(&mut out, opt + dirs + 8, &RVA.to_le_bytes());
            put(
                &mut out,
                opt + dirs + 12,
                &(import_bytes as u32).to_le_bytes(),
            );
        }
        if !delayed.is_empty() {
            let rva = RVA + import_bytes as u32;
            put(&mut out, opt + dirs + 13 * 8, &rva.to_le_bytes());
            put(
                &mut out,
                opt + dirs + 13 * 8 + 4,
                &(delay_bytes as u32).to_le_bytes(),
            );
        }
        let header = opt + optional;
        let size = section.len() as u32;
        put(&mut out, header + 8, &size.to_le_bytes());
        put(&mut out, header + 12, &RVA.to_le_bytes());
        put(&mut out, header + 16, &size.to_le_bytes());
        put(&mut out, header + 20, &(RAW as u32).to_le_bytes());
        out.extend(section);
        out
    }

    #[test]
    fn load_and_delay_imports_are_named_in_both_header_sizes() {
        for plus in [true, false] {
            let exe = image(
                plus,
                &["KERNEL32.dll", "VCRUNTIME140.dll"],
                &["MSVCP140.dll"],
            );
            assert_eq!(
                imported_dlls(&exe).unwrap(),
                ["KERNEL32.dll", "VCRUNTIME140.dll", "MSVCP140.dll"]
            );
            assert_eq!(imported_dlls(&image(plus, &[], &[])).unwrap(), [""; 0]);
        }
    }

    #[test]
    fn a_runtime_name_outside_the_import_tables_is_not_an_import() {
        let mut exe = image(true, &["KERNEL32.dll"], &[]);
        exe.extend_from_slice(b"VCRUNTIME140.dll\0");
        assert_eq!(imported_dlls(&exe).unwrap(), ["KERNEL32.dll"]);
    }

    #[test]
    fn a_truncated_executable_is_refused_at_every_length() {
        for plus in [true, false] {
            let exe = image(plus, &["KERNEL32.dll"], &["vcruntime140_1.dll"]);
            for len in 0..exe.len() {
                assert!(imported_dlls(&exe[..len]).is_err(), "length {len}");
            }
        }
    }

    #[test]
    fn garbage_is_refused_or_read_but_never_panics() {
        assert!(imported_dlls(b"not an executable").is_err());
        let exe = image(true, &["KERNEL32.dll"], &["MSVCP140.dll"]);
        // Every field in turn at its largest value, then a xorshift stream.
        for at in 0..exe.len() - 4 {
            let mut bad = exe.clone();
            put(&mut bad, at, &u32::MAX.to_le_bytes());
            let _ = imported_dlls(&bad);
        }
        let mut state = 0x9e37_79b9_u32;
        for len in 0..2048 {
            let mut bytes: Vec<u8> = (0..len)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state as u8
                })
                .collect();
            assert!(imported_dlls(&bytes).is_err());
            if len >= 2 {
                put(&mut bytes, 0, b"MZ");
                let _ = imported_dlls(&bytes);
            }
        }
    }
}
