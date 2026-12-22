use std::collections::HashSet;

use crate::error::RapError;
use crate::reader::Reader;

/// Deepest nesting of classes, or of arrays, the parser accepts. Game
/// configs nest a few levels; the limit keeps malformed input from building
/// trees too deep to drop or print.
const MAX_DEPTH: usize = 512;

/// Offset of the root class body, after the magic and the three header words.
const ROOT_BODY: usize = 16;

/// The words after the `\0raP` magic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RapHeader {
    /// `0` in Elite, Arma and DayZ files.
    pub reserved: u32,
    /// `8` in Elite, Arma and DayZ files.
    pub eight: u32,
    /// Absolute offset of the enum table.
    pub enum_offset: u32,
}

/// Parsed representation of a rapified config file.
#[derive(Debug, Clone)]
pub struct RapFile {
    pub root: RapClass,
}

/// A rapified config with its header and enum table.
#[derive(Debug, Clone)]
pub struct RapBinary {
    pub header: RapHeader,
    pub file: RapFile,
    pub enums: Vec<RapEnum>,
}

/// One name and value of the enum table (`enum { name = value };` in text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RapEnum {
    pub name: String,
    pub value: i32,
}

#[derive(Debug, Clone)]
pub struct RapClass {
    pub parent: String,
    pub entries: Vec<RapEntry>,
}

#[derive(Debug, Clone)]
pub enum RapEntry {
    /// `class Name : Parent { ... }` — entry type 0.
    Class { name: String, body: RapClass },
    /// `name = value;` — entry type 1.
    Property { name: String, value: RapValue },
    /// `name[] = {...}` (entry type 2) or `name[] += {...}` when `append` is set
    /// (entry type 5 with flags 1).
    Array { name: String, elements: Vec<RapValue>, append: bool },
    /// `class Name;` — entry type 3. A forward declaration of a class defined
    /// elsewhere, used so subclasses can inherit from it. This is not a deletion.
    ExternClass(String),
    /// `delete Name;` — entry type 4.
    Delete(String),
}

#[derive(Debug, Clone)]
pub enum RapValue {
    /// Subtype 0, a string, or subtype 4, an expression kept as its text.
    String(String),
    /// Subtype 1.
    Float(f32),
    /// Subtype 2.
    Int(i32),
    /// Subtype 6.
    Int64(i64),
    /// Subtype 3, inside arrays and as a property value.
    Array(Vec<RapValue>),
}

/// A class body whose entries are still being read.
struct BodyFrame {
    parent: String,
    entries: Vec<RapEntry>,
    remaining: u32,
    /// Offset of the next entry.
    position: usize,
}

/// An array whose elements are still being read.
struct ArrayLevel {
    elements: Vec<RapValue>,
    remaining: u32,
}

impl RapHeader {
    /// The magic and the three header words.
    pub fn parse(data: &[u8]) -> Result<Self, RapError> {
        if !crate::is_rapified(data) {
            return Err(RapError::InvalidMagic);
        }

        let mut reader = Reader::new(data, 4);

        Ok(Self {
            reserved: reader.u32("header")?,
            eight: reader.u32("header")?,
            enum_offset: reader.u32("header")?,
        })
    }
}

impl RapFile {
    /// Parse the class tree of a rapified config.bin. The enum table is not
    /// read; [`RapBinary::parse`] reads it too.
    pub fn parse(data: &[u8]) -> Result<Self, RapError> {
        RapHeader::parse(data)?;

        Ok(Self { root: read_class_tree(data)? })
    }
}

impl RapBinary {
    /// Parse the header, the class tree and the enum table.
    pub fn parse(data: &[u8]) -> Result<Self, RapError> {
        let header = RapHeader::parse(data)?;
        let root = read_class_tree(data)?;
        let enums = read_enums(data, header.enum_offset as usize)?;

        Ok(Self { header, file: RapFile { root }, enums })
    }
}

impl BodyFrame {
    fn open(data: &[u8], offset: usize) -> Result<Self, RapError> {
        let mut reader = Reader::new(data, offset);
        let parent = reader.asciiz("class parent")?;
        let remaining = reader.compressed_int("class entry count")?;

        Ok(Self {
            parent,
            entries: Vec::with_capacity(capacity(remaining, &reader)),
            remaining,
            position: reader.position(),
        })
    }
}

impl ArrayLevel {
    fn open(reader: &mut Reader) -> Result<Self, RapError> {
        let remaining = reader.compressed_int("array length")?;

        Ok(Self { elements: Vec::with_capacity(capacity(remaining, reader)), remaining })
    }
}

/// Room for `count` items, each at least a byte, but never more than the
/// bytes left: a corrupt count must not reserve gigabytes.
fn capacity(count: u32, reader: &Reader) -> usize {
    (count as usize).min(reader.remaining())
}

/// The root class body and every class body it reaches.
fn read_class_tree(data: &[u8]) -> Result<RapClass, RapError> {
    let mut visited = HashSet::from([ROOT_BODY]);
    let mut current = BodyFrame::open(data, ROOT_BODY)?;
    // Enclosing bodies, each with the name of the class `current` belongs to.
    let mut outer: Vec<(BodyFrame, String)> = Vec::new();

    loop {
        if current.remaining == 0 {
            let body = RapClass { parent: current.parent, entries: current.entries };
            let Some((mut enclosing, name)) = outer.pop() else {
                return Ok(body);
            };
            enclosing.entries.push(RapEntry::Class { name, body });
            current = enclosing;
            continue;
        }
        current.remaining -= 1;

        let mut reader = Reader::new(data, current.position);
        let entry_offset = reader.position();
        let entry_type = reader.u8("entry type")?;
        let entry = match entry_type {
            0 => {
                let name = reader.asciiz("class name")?;
                let body_offset = reader.u32("class body offset")? as usize;
                current.position = reader.position();
                if !visited.insert(body_offset) {
                    return Err(RapError::ClassBodyReused { offset: body_offset });
                }
                if outer.len() + 1 >= MAX_DEPTH {
                    return Err(RapError::TooDeep { max: MAX_DEPTH, offset: body_offset });
                }

                let child = BodyFrame::open(data, body_offset)?;
                outer.push((current, name));
                current = child;
                continue;
            }
            1 => {
                let subtype_offset = reader.position();
                let subtype = reader.u8("value subtype")?;
                let name = reader.asciiz("property name")?;
                let value = match subtype {
                    3 => RapValue::Array(read_array(&mut reader)?),
                    _ => read_scalar(&mut reader, subtype, subtype_offset)?,
                };
                RapEntry::Property { name, value }
            }
            2 => {
                let name = reader.asciiz("array name")?;
                let elements = read_array(&mut reader)?;
                RapEntry::Array { name, elements, append: false }
            }
            3 => RapEntry::ExternClass(reader.asciiz("class name")?),
            4 => RapEntry::Delete(reader.asciiz("class name")?),
            5 => {
                // `name[] += {...}`: flags, then the same name and array as type 2.
                let flags_offset = reader.position();
                let flags = reader.u32("array flags")?;
                if flags != 1 {
                    return Err(RapError::UnknownArrayFlags { flags, offset: flags_offset });
                }
                let name = reader.asciiz("array name")?;
                let elements = read_array(&mut reader)?;
                RapEntry::Array { name, elements, append: true }
            }
            _ => return Err(RapError::UnknownEntryType { entry_type, offset: entry_offset }),
        };
        current.position = reader.position();
        current.entries.push(entry);
    }
}

/// A compressed element count followed by typed elements; nested arrays
/// (subtype 3) carry their own count.
fn read_array(reader: &mut Reader) -> Result<Vec<RapValue>, RapError> {
    let mut current = ArrayLevel::open(reader)?;
    let mut outer: Vec<ArrayLevel> = Vec::new();

    loop {
        if current.remaining == 0 {
            let Some(mut enclosing) = outer.pop() else {
                return Ok(current.elements);
            };
            enclosing.elements.push(RapValue::Array(current.elements));
            current = enclosing;
            continue;
        }
        current.remaining -= 1;

        let offset = reader.position();
        let subtype = reader.u8("array element subtype")?;
        if subtype == 3 {
            if outer.len() + 1 >= MAX_DEPTH {
                return Err(RapError::TooDeep { max: MAX_DEPTH, offset });
            }
            let nested = ArrayLevel::open(reader)?;
            outer.push(current);
            current = nested;
            continue;
        }

        current.elements.push(read_scalar(reader, subtype, offset)?);
    }
}

/// A value of any subtype but an array; `offset` is where the subtype byte is.
fn read_scalar(reader: &mut Reader, subtype: u8, offset: usize) -> Result<RapValue, RapError> {
    let value = match subtype {
        0 | 4 => RapValue::String(reader.asciiz("string value")?),
        1 => RapValue::Float(reader.f32("float value")?),
        2 => RapValue::Int(reader.i32("int value")?),
        6 => RapValue::Int64(reader.i64("int64 value")?),
        _ => return Err(RapError::UnknownValueSubtype { subtype, offset }),
    };

    Ok(value)
}

/// The enum table: a u32 count, then a name and an i32 value per entry.
fn read_enums(data: &[u8], offset: usize) -> Result<Vec<RapEnum>, RapError> {
    let mut reader = Reader::new(data, offset);
    let count = reader.u32("enum count")?;
    let mut enums = Vec::with_capacity(capacity(count, &reader));
    for _ in 0..count {
        let name = reader.asciiz("enum name")?;
        let value = reader.i32("enum value")?;
        enums.push(RapEnum { name, value });
    }

    Ok(enums)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decompile;

    /// Build a minimal rapified blob whose root class body contains `entries`.
    fn rap_blob(entries: &[&[u8]]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"\x00raP");
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes()); // enum offset, patched below
        v.push(0); // root parent: ""
        v.push(entries.len() as u8); // compressed entry count
        for e in entries {
            v.extend_from_slice(e);
        }
        let enum_offset = v.len() as u32;
        v[12..16].copy_from_slice(&enum_offset.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v
    }

    fn asciiz(s: &str) -> Vec<u8> {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        v
    }

    fn decompile_bytes(data: &[u8]) -> String {
        decompile(&RapFile::parse(data).expect("parse should succeed"))
    }

    /// A file using every entry type and value subtype, with a nested class,
    /// a nested array, and a two-entry enum table.
    fn full_blob() -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(b"\x00raP");
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&8u32.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes()); // enum offset, patched below

        // Root body: two entries, the class `CfgThing` and an extern class.
        v.push(0);
        v.push(2);
        v.push(0);
        v.extend_from_slice(&asciiz("CfgThing"));
        let body_offset_at = v.len();
        v.extend_from_slice(&0u32.to_le_bytes()); // patched below
        v.push(3);
        v.extend_from_slice(&asciiz("Base"));

        let body_offset = v.len() as u32;
        v[body_offset_at..body_offset_at + 4].copy_from_slice(&body_offset.to_le_bytes());
        v.extend_from_slice(&asciiz("Base"));
        v.push(8);

        // name = "text"; scale = 1.5; scope = 2; id = 2^40; expr = "a + b";
        v.extend_from_slice(&[1, 0]);
        v.extend_from_slice(&asciiz("name"));
        v.extend_from_slice(&asciiz("text"));
        v.extend_from_slice(&[1, 1]);
        v.extend_from_slice(&asciiz("scale"));
        v.extend_from_slice(&1.5f32.to_le_bytes());
        v.extend_from_slice(&[1, 2]);
        v.extend_from_slice(&asciiz("scope"));
        v.extend_from_slice(&2i32.to_le_bytes());
        v.extend_from_slice(&[1, 6]);
        v.extend_from_slice(&asciiz("id"));
        v.extend_from_slice(&(1i64 << 40).to_le_bytes());
        v.extend_from_slice(&[1, 4]);
        v.extend_from_slice(&asciiz("expr"));
        v.extend_from_slice(&asciiz("a + b"));

        // points[] = {{1, 2}, "x"};
        v.push(2);
        v.extend_from_slice(&asciiz("points"));
        v.push(2);
        v.push(3);
        v.push(2);
        v.push(2);
        v.extend_from_slice(&1i32.to_le_bytes());
        v.push(6);
        v.extend_from_slice(&2i64.to_le_bytes());
        v.push(0);
        v.extend_from_slice(&asciiz("x"));

        // slots[] += {"Back"};
        v.push(5);
        v.extend_from_slice(&1u32.to_le_bytes());
        v.extend_from_slice(&asciiz("slots"));
        v.push(1);
        v.push(0);
        v.extend_from_slice(&asciiz("Back"));

        // delete Old;
        v.push(4);
        v.extend_from_slice(&asciiz("Old"));

        // The engine writes the enum offset again after the last body.
        let enum_offset = (v.len() + 4) as u32;
        v.extend_from_slice(&enum_offset.to_le_bytes());
        v[12..16].copy_from_slice(&enum_offset.to_le_bytes());
        v.extend_from_slice(&2u32.to_le_bytes());
        v.extend_from_slice(&asciiz("destructengine"));
        v.extend_from_slice(&2i32.to_le_bytes());
        v.extend_from_slice(&asciiz("destructtree"));
        v.extend_from_slice(&3i32.to_le_bytes());
        v
    }

    #[test]
    fn parses_header_tree_and_enums() {
        let data = full_blob();
        let binary = RapBinary::parse(&data).unwrap();

        insta::assert_debug_snapshot!("full_blob_header", binary.header);
        insta::assert_debug_snapshot!("full_blob_enums", binary.enums);
        insta::assert_snapshot!("full_blob_decompiled", decompile(&binary.file));
    }

    #[test]
    fn every_truncation_is_a_typed_error() {
        let data = full_blob();
        let mut report = String::new();
        for len in 0..=data.len() {
            let line = match RapBinary::parse(&data[..len]) {
                Ok(binary) => format!("ok, {} enums", binary.enums.len()),
                Err(error) => error.to_string(),
            };
            report.push_str(&format!("{len:3}: {line}\n"));
        }

        insta::assert_snapshot!(report);
    }

    #[test]
    fn long_compressed_counts() {
        // 200 extern classes need a two-byte count; 0x80 0x80 0x01 is 16384.
        let names: Vec<Vec<u8>> = (0..200)
            .map(|index| {
                let mut entry = vec![3u8];
                entry.extend_from_slice(&asciiz(&format!("C{index}")));
                entry
            })
            .collect();
        let mut data = rap_blob(&[]);
        data.truncate(17);
        data.extend_from_slice(&[0xc8, 0x01]);
        for name in &names {
            data.extend_from_slice(name);
        }
        let file = RapFile::parse(&data).unwrap();
        assert_eq!(file.root.entries.len(), 200);

        let mut data = rap_blob(&[]);
        data.truncate(17);
        data.extend_from_slice(&[0x80, 0x80, 0x01]);
        assert_eq!(
            RapFile::parse(&data).unwrap_err(),
            RapError::Truncated { what: "entry type", offset: 20, len: 20 }
        );
    }

    #[test]
    fn unknown_tags_name_value_and_offset() {
        let unknown_entry = rap_blob(&[&[7u8]]);
        let unknown_subtype = rap_blob(&[&[1u8, 9, b'x', 0]]);
        let mut minus = vec![5u8];
        minus.extend_from_slice(&2u32.to_le_bytes());
        minus.extend_from_slice(&asciiz("slots"));
        minus.push(0);
        let unknown_flags = rap_blob(&[&minus]);

        insta::assert_snapshot!(RapFile::parse(&unknown_entry).unwrap_err(), @"unknown entry type 7 at offset 0x12");
        insta::assert_snapshot!(RapFile::parse(&unknown_subtype).unwrap_err(), @"unknown value subtype 9 at offset 0x13");
        insta::assert_snapshot!(RapFile::parse(&unknown_flags).unwrap_err(), @"unknown array flags 0x2 at offset 0x13");
    }

    #[test]
    fn class_body_cycles_are_rejected() {
        let mut entry = vec![0u8];
        entry.extend_from_slice(&asciiz("Loop"));
        entry.extend_from_slice(&16u32.to_le_bytes());

        assert_eq!(
            RapFile::parse(&rap_blob(&[&entry])).unwrap_err(),
            RapError::ClassBodyReused { offset: 16 }
        );
    }

    #[test]
    fn deep_array_nesting_is_rejected() {
        let mut entry = vec![2u8];
        entry.extend_from_slice(&asciiz("deep"));
        entry.push(1);
        for _ in 0..MAX_DEPTH {
            entry.extend_from_slice(&[3, 1]);
        }

        assert!(matches!(
            RapFile::parse(&rap_blob(&[&entry])).unwrap_err(),
            RapError::TooDeep { max: MAX_DEPTH, .. }
        ));
    }

    /// Entry type 5 is an array-append (`name[] += {...}`).
    ///
    /// Layout: tag(5) | u32 flag | asciiz name | compressed count | typed elements.
    /// Observed in JMC_EG/Data/config.bin @0x5b0b and
    /// Survivalists_Weapons_JMC/attachments/lights/config.bin @0xfc.
    #[test]
    fn parses_array_append_entry() {
        let mut entry = vec![5u8];
        entry.extend_from_slice(&1u32.to_le_bytes());
        entry.extend_from_slice(&asciiz("inventorySlot"));
        entry.push(3); // element count
        for s in ["RISLeft", "RISRight", "RISBottom"] {
            entry.push(0); // element subtype: string
            entry.extend_from_slice(&asciiz(s));
        }

        let out = decompile_bytes(&rap_blob(&[&entry]));
        assert_eq!(out, "inventorySlot[] += {\"RISLeft\", \"RISRight\", \"RISBottom\"};\n");
    }

    /// A plain array (type 2) must still render with `=`, not `+=`.
    #[test]
    fn plain_array_does_not_append() {
        let mut entry = vec![2u8];
        entry.extend_from_slice(&asciiz("magazines"));
        entry.push(1);
        entry.push(0);
        entry.extend_from_slice(&asciiz("Mag_STANAG_30Rnd"));

        let out = decompile_bytes(&rap_blob(&[&entry]));
        assert_eq!(out, "magazines[] = {\"Mag_STANAG_30Rnd\"};\n");
    }

    /// Entry type 3 is a forward declaration of an external class (`class X;`),
    /// NOT a deletion. DayZ configs open with blocks of these so subclasses can
    /// inherit from vanilla base classes.
    #[test]
    fn parses_extern_class_declaration() {
        let mut entry = vec![3u8];
        entry.extend_from_slice(&asciiz("HouseNoDestruct"));

        let out = decompile_bytes(&rap_blob(&[&entry]));
        assert_eq!(out, "class HouseNoDestruct;\n");
    }

    /// Entry type 4 is the actual delete marker (`delete X;`).
    #[test]
    fn parses_delete_entry() {
        let mut entry = vec![4u8];
        entry.extend_from_slice(&asciiz("Mode_Safe"));

        let out = decompile_bytes(&rap_blob(&[&entry]));
        assert_eq!(out, "delete Mode_Safe;\n");
    }

    /// Entry types 3, 4 and 5 must coexist with classes and properties in one body.
    #[test]
    fn parses_mixed_entry_types() {
        let mut extern_entry = vec![3u8];
        extern_entry.extend_from_slice(&asciiz("Base"));

        let mut prop = vec![1u8, 2u8]; // property, subtype int
        prop.extend_from_slice(&asciiz("scope"));
        prop.extend_from_slice(&2i32.to_le_bytes());

        let mut append = vec![5u8];
        append.extend_from_slice(&1u32.to_le_bytes());
        append.extend_from_slice(&asciiz("attachments"));
        append.push(1);
        append.push(0);
        append.extend_from_slice(&asciiz("Slot"));

        let out = decompile_bytes(&rap_blob(&[&extern_entry, &prop, &append]));
        assert_eq!(out, "class Base;\nscope = 2;\nattachments[] += {\"Slot\"};\n");
    }
}
