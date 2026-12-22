use std::path::Path;

use crate::PackingMethod;
use crate::Stream;
use crate::parser::parse_header_entry;

/// Header layout of a PBO, read from its first header entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatVersion {
    /// Opens with a `Vers` entry and its key/value extensions (product,
    /// prefix, version), as Arma and DayZ write.
    Vers,
    /// Opens with a file entry, or with the terminator of an empty archive;
    /// there are no extensions (Operation Flashpoint layout).
    Plain,
}

/// Archive container. An `.ebo` starts like a `.pbo`, `Vers` extensions in
/// the clear, but the header entries and data after them are encrypted, so
/// the two are told apart by file extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Pbo,
    Ebo,
}

impl ArchiveKind {
    /// The kind for a `.pbo` or `.ebo` path (any letter case), `None` for
    /// other files.
    pub fn from_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?;
        if extension.eq_ignore_ascii_case("pbo") {
            return Some(Self::Pbo);
        }
        if extension.eq_ignore_ascii_case("ebo") {
            return Some(Self::Ebo);
        }

        None
    }

    pub fn is_encrypted(self) -> bool {
        matches!(self, Self::Ebo)
    }
}

/// The header layout of `data`, from its first header entry alone. `None`
/// when the first entry is cut off or is not a valid PBO entry.
pub fn probe(data: &[u8]) -> Option<FormatVersion> {
    let mut input = Stream::new(data);
    let raw = parse_header_entry(&mut input).ok()?;
    let method = PackingMethod::from_u32(raw.packing_method)?;
    let rest_zero =
        raw.original_size == 0 && raw.reserved == 0 && raw.timestamp == 0 && raw.data_size == 0;

    match (raw.filename.is_empty(), method) {
        (true, PackingMethod::Vers) if raw.timestamp == 0 && raw.data_size == 0 => {
            Some(FormatVersion::Vers)
        }
        (true, PackingMethod::Uncompressed) if rest_zero => Some(FormatVersion::Plain),
        (false, PackingMethod::Uncompressed | PackingMethod::Compressed) => {
            Some(FormatVersion::Plain)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &[u8], method: u32, size: u32) -> Vec<u8> {
        let mut buf = name.to_vec();
        buf.push(0);
        buf.extend_from_slice(&method.to_le_bytes());
        buf.extend_from_slice(&[0; 12]);
        buf.extend_from_slice(&size.to_le_bytes());
        buf
    }

    #[test]
    fn probes_header_layouts() {
        let vers = entry(b"", 0x5665_7273, 0);
        let plain = entry(b"config.bin", 0, 12);
        let empty = entry(b"", 0, 0);
        let cut = &vers[..vers.len() - 1];
        let unknown = entry(b"a.bin", 0x1234, 1);

        assert_eq!(probe(&vers), Some(FormatVersion::Vers));
        assert_eq!(probe(&plain), Some(FormatVersion::Plain));
        assert_eq!(probe(&empty), Some(FormatVersion::Plain));
        assert_eq!(probe(cut), None);
        assert_eq!(probe(&unknown), None);
        assert_eq!(probe(b"\0raP\0\0\0\0\x08\0\0\0"), None);
    }

    #[test]
    fn archive_kind_from_extension() {
        assert_eq!(ArchiveKind::from_path(Path::new("Addons/ai.pbo")), Some(ArchiveKind::Pbo));
        assert_eq!(
            ArchiveKind::from_path(Path::new("sakhal/Addons/worlds_sakhal.EBO")),
            Some(ArchiveKind::Ebo)
        );
        assert_eq!(ArchiveKind::from_path(Path::new("DayZ_x64.exe")), None);
        assert!(ArchiveKind::Ebo.is_encrypted());
    }
}
