use std::fmt;

use thiserror::Error;
use winnow::error::ContextError;
use winnow::error::StrContext;

/// Part of a PBO archive, named in errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// A file entry (or the `Vers` and terminator entries) in the header.
    HeaderEntry,
    /// A key/value pair after the `Vers` entry.
    Extension,
    /// The stored bytes of every file, after the header.
    Data,
    /// The NUL byte and SHA-1 hash after the data.
    Checksum,
}

impl fmt::Display for Section {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::HeaderEntry => "header entry",
            Self::Extension => "header extension",
            Self::Data => "data section",
            Self::Checksum => "checksum",
        };

        f.write_str(name)
    }
}

#[derive(Debug, Error)]
pub enum PboError {
    #[error("I/O error occurred")]
    IoError(#[from] std::io::Error),

    #[error("{section} at offset {offset:#X} is malformed: {error}")]
    ParserError { section: Section, offset: usize, error: ContextError<StrContext> },

    #[error(
        "unknown packing method {method:#010X} for {filename:?} in the header entry at offset {offset:#X}"
    )]
    UnknownPackingMethod { method: u32, filename: String, offset: usize },

    #[error("{section} at offset {offset:#X} is cut off by the end of the archive at {len:#X}")]
    Truncated { section: Section, offset: usize, len: usize },

    #[error("data section {start:#X}..{end:#X} runs past the end of the archive at {len:#X}")]
    DataPastEnd { start: usize, end: usize, len: usize },

    #[error("data section starting at {start:#X} is larger than this platform can address")]
    DataTooLarge { start: usize },
}
