use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RapError {
    #[error("invalid magic: expected \\0raP header")]
    InvalidMagic,
    #[error("{what} at offset {offset:#x} is cut off by the end of the data at {len:#x}")]
    Truncated { what: &'static str, offset: usize, len: usize },
    #[error("compressed integer at offset {offset:#x} is longer than 4 bytes")]
    CompressedIntTooLong { offset: usize },
    #[error("unknown entry type {entry_type} at offset {offset:#x}")]
    UnknownEntryType { entry_type: u8, offset: usize },
    #[error("unknown value subtype {subtype} at offset {offset:#x}")]
    UnknownValueSubtype { subtype: u8, offset: usize },
    #[error("unknown array flags {flags:#x} at offset {offset:#x}")]
    UnknownArrayFlags { flags: u32, offset: usize },
    #[error("invalid UTF-8 string at offset {offset:#x}")]
    InvalidString { offset: usize },
    #[error("class body at offset {offset:#x} belongs to more than one class")]
    ClassBodyReused { offset: usize },
    #[error("classes or arrays nest deeper than {max} levels at offset {offset:#x}")]
    TooDeep { max: usize, offset: usize },
}
