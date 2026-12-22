/// The two header words after the `\0raP` magic. Elite, Arma and DayZ files
/// carry `0` and `8`; the parser assumes that layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatVersion {
    pub reserved: u32,
    pub eight: u32,
}

impl FormatVersion {
    /// `0` then `8`, the layout [`crate::RapFile::parse`] reads.
    pub fn is_elite(self) -> bool {
        self.reserved == 0 && self.eight == 8
    }
}

/// Returns `true` if the given data starts with the rapified config magic bytes.
pub fn is_rapified(data: &[u8]) -> bool {
    data.starts_with(b"\x00raP")
}

/// The header words of a rapified config from its first 12 bytes; `None`
/// without the magic or when the words are cut off.
pub fn probe(data: &[u8]) -> Option<FormatVersion> {
    if !is_rapified(data) {
        return None;
    }
    let word = |offset: usize| {
        let bytes = data.get(offset..offset + 4)?;

        Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };

    Some(FormatVersion { reserved: word(4)?, eight: word(8)? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_magic() {
        assert!(is_rapified(b"\x00raP\x00\x00\x00\x00"));
        assert!(!is_rapified(b"not a config"));
        assert!(!is_rapified(b"\x00ra"));
    }

    #[test]
    fn probes_header_words() {
        assert_eq!(
            probe(b"\x00raP\x00\x00\x00\x00\x08\x00\x00\x00"),
            Some(FormatVersion { reserved: 0, eight: 8 })
        );
        assert!(probe(b"\x00raP\x00\x00\x00\x00\x08\x00\x00\x00").unwrap().is_elite());
        assert!(!probe(b"\x00raP\x04\x00\x00\x00\x00\x00\x00\x00").unwrap().is_elite());
        assert_eq!(probe(b"\x00raP\x00\x00\x00\x00\x08"), None);
        assert_eq!(probe(b"ODOL\x38\x00\x00\x00\x00\x00\x00\x00"), None);
    }
}
