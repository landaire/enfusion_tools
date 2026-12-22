use std::collections::BTreeMap;
use std::ops::Range;

use log::debug;
use winnow::ModalResult as WResult;
use winnow::Parser;
use winnow::binary::le_u32;
use winnow::error::ErrMode;
use winnow::error::StrContext;
use winnow::stream::Offset;
use winnow::stream::Stream as _;
use winnow::token::take;
use winnow::token::take_while;

use crate::error::PboError;
use crate::error::Section;

/// Packing method for a header entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackingMethod {
    /// Uncompressed file data.
    Uncompressed,
    /// LZH-compressed file data (packing method "Cprs" / 0x43707273).
    Compressed,
    /// Version/product header extension entry (packing method "Vers" / 0x56657273).
    /// The entry itself carries no file data; it is followed by key-value
    /// extension pairs terminated by an empty string.
    Vers,
}

impl PackingMethod {
    pub fn from_u32(value: u32) -> Option<Self> {
        match value {
            0x0000_0000 => Some(Self::Uncompressed),
            0x4370_7273 => Some(Self::Compressed),
            0x5665_7273 => Some(Self::Vers),
            _ => None,
        }
    }
}

/// How a name stored in the header was turned into a `String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameEncoding {
    /// The stored bytes were valid UTF-8.
    Utf8,
    /// The stored bytes were not valid UTF-8; each invalid sequence became U+FFFD.
    Lossy,
}

/// A single header entry describing one file inside the PBO archive.
#[derive(Debug, Clone)]
pub struct HeaderEntry {
    /// File path relative to the PBO prefix (backslash-separated).
    pub filename: String,
    pub filename_encoding: NameEncoding,
    /// How the file data is stored.
    pub packing_method: PackingMethod,
    /// Original (decompressed) size. Non-zero only when `packing_method` is
    /// [`PackingMethod::Compressed`].
    pub original_size: u32,
    /// Reserved field – always 0 in every PBO observed so far.
    pub reserved: u32,
    /// Unix timestamp of the file (seconds since epoch).
    pub timestamp: u32,
    /// Size of the file's data blob inside the data section.
    pub data_size: u32,
}

/// Parsed representation of a PBO archive.
#[derive(Debug, Clone)]
pub struct PboFile {
    /// Header extension key-value pairs (e.g. "product", "prefix", "version").
    /// Populated from the Vers header entry. Empty if no Vers entry was present.
    pub extensions: BTreeMap<String, String>,
    /// `Lossy` when any extension key or value was not valid UTF-8.
    pub extensions_encoding: NameEncoding,
    /// All file entries from the header (excludes the Vers and terminator entries).
    pub entries: Vec<HeaderEntry>,
    /// Byte range of the data section within the original input buffer.
    pub data_range: Range<usize>,
    /// The 20-byte SHA-1 checksum stored at the end of the file, if present.
    pub checksum: Option<[u8; 20]>,
}

impl PboFile {
    /// Parse a complete PBO archive from a byte slice.
    pub fn parse(data: &[u8]) -> Result<PboFile, PboError> {
        let mut parser = PboParser::new();
        let mut rest = data;

        loop {
            let mut input = Stream::new(rest);
            let start = input.checkpoint();

            match parser.parse(&mut input)? {
                ParserStateMachine::Done(pbo) => return Ok(pbo),
                ParserStateMachine::Skip { count, parser: next_parser } => {
                    let parsed = input.checkpoint().offset_from(&start);
                    let data_start = data.len() - rest.len() + parsed;
                    let Some(after) = rest.get(parsed + count..) else {
                        return Err(PboError::DataPastEnd {
                            start: data_start,
                            end: data_start + count,
                            len: data.len(),
                        });
                    };

                    debug!("Skipping {count:#X} bytes of data at {data_start:#X}");
                    rest = after;
                    parser = next_parser;
                }
                ParserStateMachine::Continue(stalled) => {
                    return Err(PboError::Truncated {
                        section: stalled.section(),
                        offset: stalled.bytes_parsed(),
                        len: data.len(),
                    });
                }
            }
        }
    }

    /// The byte range within the original input of `entry`, which must be
    /// one of [`PboFile::entries`]; `None` for an entry of another archive.
    pub fn entry_data_range(&self, entry: &HeaderEntry) -> Option<Range<usize>> {
        let index = self.entries.iter().position(|e| std::ptr::eq(e, entry))?;

        self.entry_data_range_by_index(index)
    }

    /// The byte range within the original input of the entry at `index`.
    pub fn entry_data_range_by_index(&self, index: usize) -> Option<Range<usize>> {
        let entry = self.entries.get(index)?;
        let offset = self.data_range.start
            + self.entries[..index].iter().map(|e| e.data_size as usize).sum::<usize>();

        Some(offset..offset + entry.data_size as usize)
    }

    /// The stored bytes of the entry at `index` in `data`, the buffer this
    /// archive was parsed from.
    pub fn entry_data<'a>(&self, data: &'a [u8], index: usize) -> Option<&'a [u8]> {
        data.get(self.entry_data_range_by_index(index)?)
    }
}

pub type Stream<'i> = winnow::Partial<&'i [u8]>;

/// Incremental header parser. Feed it the archive from the start; it asks
/// for more input with [`ParserStateMachine::Continue`] and for the data
/// section to be skipped with [`ParserStateMachine::Skip`].
pub struct PboParser {
    state: PboParserState,
    extensions: BTreeMap<String, String>,
    extensions_encoding: NameEncoding,
    entries: Vec<HeaderEntry>,
    bytes_parsed: usize,
}

#[derive(Debug, Clone, Copy)]
enum PboParserState {
    /// Parsing header entries one by one.
    ParsingHeaders,
    /// Expecting header extension key-value pairs after a Vers entry.
    ParsingExtensions,
    /// All headers parsed; we know how large the data section is and need to
    /// skip over it.
    SkippingData { data_start: usize, data_len: usize },
    /// Expecting the trailing checksum.
    ParsingChecksum { data_start: usize, data_len: usize },
}

pub enum ParserStateMachine {
    /// The input ended inside a header item. Call again with the same bytes
    /// from [`PboParser::bytes_parsed`] onward and more after them.
    Continue(PboParser),
    /// Skip `count` bytes of file data after what this call consumed.
    Skip {
        count: usize,
        parser: PboParser,
    },
    Done(PboFile),
}

/// Result of one parser step.
enum Step {
    Again(PboParser),
    Yield(ParserStateMachine),
}

/// A header entry as stored, before its name and packing method are decoded.
pub(crate) struct RawHeaderEntry<'i> {
    pub(crate) filename: &'i [u8],
    pub(crate) packing_method: u32,
    pub(crate) original_size: u32,
    pub(crate) reserved: u32,
    pub(crate) timestamp: u32,
    pub(crate) data_size: u32,
}

impl PboParser {
    pub fn new() -> Self {
        Self {
            state: PboParserState::ParsingHeaders,
            extensions: BTreeMap::new(),
            extensions_encoding: NameEncoding::Utf8,
            entries: Vec::new(),
            bytes_parsed: 0,
        }
    }

    /// Offset in the archive of the next byte the parser reads. After a
    /// [`ParserStateMachine::Skip`] this is past the skipped data.
    pub fn bytes_parsed(&self) -> usize {
        self.bytes_parsed
    }

    /// The part of the archive the parser reads next.
    pub fn section(&self) -> Section {
        match self.state {
            PboParserState::ParsingHeaders => Section::HeaderEntry,
            PboParserState::ParsingExtensions => Section::Extension,
            PboParserState::SkippingData { .. } => Section::Data,
            PboParserState::ParsingChecksum { .. } => Section::Checksum,
        }
    }

    pub fn parse(mut self, input: &mut Stream) -> Result<ParserStateMachine, PboError> {
        loop {
            match self.parse_step(input)? {
                Step::Again(parser) => self = parser,
                Step::Yield(state) => return Ok(state),
            }
        }
    }

    fn parse_step(mut self, input: &mut Stream) -> Result<Step, PboError> {
        let start = input.checkpoint();
        let offset = self.bytes_parsed;
        let section = self.section();

        match self.state {
            PboParserState::ParsingHeaders => {
                let Some(raw) = item(parse_header_entry(input), section, offset)? else {
                    input.reset(&start);
                    return Ok(Step::Yield(ParserStateMachine::Continue(self)));
                };
                self.bytes_parsed += input.checkpoint().offset_from(&start);

                let (filename, filename_encoding) = decode_name(raw.filename);
                let Some(packing_method) = PackingMethod::from_u32(raw.packing_method) else {
                    return Err(PboError::UnknownPackingMethod {
                        method: raw.packing_method,
                        filename,
                        offset,
                    });
                };

                if filename.is_empty()
                    && packing_method == PackingMethod::Vers
                    && raw.data_size == 0
                    && raw.timestamp == 0
                {
                    debug!("Found Vers header entry, switching to extension parsing");
                    self.state = PboParserState::ParsingExtensions;
                } else if filename.is_empty() {
                    debug!("Found terminator entry at offset {offset:#X}");
                    let data_start = self.bytes_parsed;
                    let data_len = self
                        .entries
                        .iter()
                        .try_fold(0usize, |sum, e| sum.checked_add(e.data_size as usize))
                        .filter(|len| data_start.checked_add(*len).is_some())
                        .ok_or(PboError::DataTooLarge { start: data_start })?;
                    self.state = PboParserState::SkippingData { data_start, data_len };
                } else {
                    debug!(
                        "Header entry: {filename:?} (size={}, ts={:#X})",
                        raw.data_size, raw.timestamp
                    );
                    self.entries.push(HeaderEntry {
                        filename,
                        filename_encoding,
                        packing_method,
                        original_size: raw.original_size,
                        reserved: raw.reserved,
                        timestamp: raw.timestamp,
                        data_size: raw.data_size,
                    });
                }
            }

            PboParserState::ParsingExtensions => {
                let Some(pair) = item(parse_extension_pair(input), section, offset)? else {
                    input.reset(&start);
                    return Ok(Step::Yield(ParserStateMachine::Continue(self)));
                };
                self.bytes_parsed += input.checkpoint().offset_from(&start);

                let Some((key, value)) = pair else {
                    debug!("End of header extensions");
                    self.state = PboParserState::ParsingHeaders;
                    return Ok(Step::Again(self));
                };
                let (key, key_encoding) = decode_name(key);
                let (value, value_encoding) = decode_name(value);
                if key_encoding == NameEncoding::Lossy || value_encoding == NameEncoding::Lossy {
                    self.extensions_encoding = NameEncoding::Lossy;
                }

                debug!("Extension: {key}={value}");
                self.extensions.insert(key, value);
            }

            PboParserState::SkippingData { data_start, data_len } => {
                self.state = PboParserState::ParsingChecksum { data_start, data_len };
                self.bytes_parsed = data_start + data_len;
                return Ok(Step::Yield(ParserStateMachine::Skip { count: data_len, parser: self }));
            }

            PboParserState::ParsingChecksum { data_start, data_len } => {
                let Some(checksum) = item(parse_checksum(input), section, offset)? else {
                    input.reset(&start);
                    return Ok(Step::Yield(ParserStateMachine::Continue(self)));
                };
                self.bytes_parsed += input.checkpoint().offset_from(&start);

                return Ok(Step::Yield(ParserStateMachine::Done(PboFile {
                    extensions: self.extensions,
                    extensions_encoding: self.extensions_encoding,
                    entries: self.entries,
                    data_range: data_start..(data_start + data_len),
                    checksum,
                })));
            }
        }

        Ok(Step::Again(self))
    }
}

impl Default for PboParser {
    fn default() -> Self {
        Self::new()
    }
}

/// `Some` for a complete item, `None` when the input ended inside it.
fn item<T>(result: WResult<T>, section: Section, offset: usize) -> Result<Option<T>, PboError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(ErrMode::Incomplete(_)) => Ok(None),
        Err(ErrMode::Backtrack(error) | ErrMode::Cut(error)) => {
            Err(PboError::ParserError { section, offset, error })
        }
    }
}

fn decode_name(bytes: &[u8]) -> (String, NameEncoding) {
    match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_owned(), NameEncoding::Utf8),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), NameEncoding::Lossy),
    }
}

/// Read a NUL-terminated string's bytes, consuming the NUL.
fn parse_nul_string<'i>(input: &mut Stream<'i>) -> WResult<&'i [u8]> {
    let bytes = take_while(0.., |b| b != 0u8).parse_next(input)?;
    winnow::binary::u8(input)?;

    Ok(bytes)
}

pub(crate) fn parse_header_entry<'i>(input: &mut Stream<'i>) -> WResult<RawHeaderEntry<'i>> {
    let filename = parse_nul_string.context(StrContext::Label("filename")).parse_next(input)?;
    let packing_method = le_u32.context(StrContext::Label("packing_method")).parse_next(input)?;
    let original_size = le_u32.context(StrContext::Label("original_size")).parse_next(input)?;
    let reserved = le_u32.context(StrContext::Label("reserved")).parse_next(input)?;
    let timestamp = le_u32.context(StrContext::Label("timestamp")).parse_next(input)?;
    let data_size = le_u32.context(StrContext::Label("data_size")).parse_next(input)?;

    Ok(RawHeaderEntry { filename, packing_method, original_size, reserved, timestamp, data_size })
}

/// Parse a single key-value extension pair (two NUL-terminated strings).
/// An empty key ends the extensions and yields `None`.
fn parse_extension_pair<'i>(input: &mut Stream<'i>) -> WResult<Option<(&'i [u8], &'i [u8])>> {
    let key = parse_nul_string.context(StrContext::Label("extension key")).parse_next(input)?;
    if key.is_empty() {
        return Ok(None);
    }
    let value = parse_nul_string.context(StrContext::Label("extension value")).parse_next(input)?;

    Ok(Some((key, value)))
}

/// Parse the optional trailing checksum: a NUL byte followed by 20 bytes of
/// SHA-1 hash. Returns `None` if we're already at EOF.
fn parse_checksum(input: &mut Stream) -> WResult<Option<[u8; 20]>> {
    if input.is_empty() {
        return Ok(None);
    }

    winnow::binary::u8.context(StrContext::Label("checksum separator")).parse_next(input)?;
    let hash_bytes: &[u8] =
        take(20usize).context(StrContext::Label("sha1 checksum")).parse_next(input)?;

    let mut hash = [0u8; 20];
    hash.copy_from_slice(hash_bytes);

    Ok(Some(hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(buf: &mut Vec<u8>, name: &[u8], method: u32, timestamp: u32, size: u32) {
        buf.extend_from_slice(name);
        buf.push(0);
        buf.extend_from_slice(&method.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // original_size
        buf.extend_from_slice(&0u32.to_le_bytes()); // reserved
        buf.extend_from_slice(&timestamp.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
    }

    /// Build a minimal PBO in memory for unit testing.
    fn build_test_pbo() -> Vec<u8> {
        let mut buf = Vec::new();

        entry(&mut buf, b"", 0x5665_7273, 0, 0);
        buf.extend_from_slice(b"product\0test\0");
        buf.extend_from_slice(b"prefix\0MyMod\0");
        buf.push(0x00); // extensions terminator

        entry(&mut buf, b"hello.txt", 0, 1000, 5);
        entry(&mut buf, b"dir\\sub.bin", 0, 2000, 3);
        entry(&mut buf, b"", 0, 0, 0);

        buf.extend_from_slice(b"hello");
        buf.extend_from_slice(&[0xAA, 0xBB, 0xCC]);

        buf.push(0x00); // separator
        buf.extend_from_slice(&[0u8; 20]); // dummy SHA-1

        buf
    }

    #[test]
    fn parse_synthetic_pbo() {
        let data = build_test_pbo();
        let pbo = PboFile::parse(&data).expect("failed to parse synthetic PBO");

        insta::assert_debug_snapshot!(pbo);
        assert_eq!(pbo.entry_data(&data, 0), Some(b"hello".as_slice()));
        assert_eq!(pbo.entry_data(&data, 1), Some([0xAA, 0xBB, 0xCC].as_slice()));
        assert_eq!(pbo.entry_data(&data, 2), None);
    }

    #[test]
    fn parse_pbo_without_vers() {
        let mut buf = Vec::new();
        entry(&mut buf, b"test.txt", 0, 500, 4);
        entry(&mut buf, b"", 0, 0, 0);
        buf.extend_from_slice(b"abcd");

        let pbo = PboFile::parse(&buf).expect("failed to parse PBO without Vers");
        assert!(pbo.extensions.is_empty());
        assert_eq!(pbo.entries.len(), 1);
        assert_eq!(pbo.entries[0].filename, "test.txt");
        assert_eq!(pbo.entry_data(&buf, 0), Some(b"abcd".as_slice()));
        assert_eq!(pbo.checksum, None);
    }

    #[test]
    fn data_ranges_are_correct() {
        let data = build_test_pbo();
        let pbo = PboFile::parse(&data).expect("failed to parse");

        let r0 = pbo.entry_data_range_by_index(0).unwrap();
        let r1 = pbo.entry_data_range(&pbo.entries[1]).unwrap();

        assert_eq!(r0.end, r1.start);
        assert_eq!(r0.len(), 5);
        assert_eq!(r1.len(), 3);
    }

    #[test]
    fn unknown_packing_method_names_the_value() {
        let mut buf = Vec::new();
        entry(&mut buf, b"secret.bin", u32::from_le_bytes(*b"Encr"), 0, 4);
        entry(&mut buf, b"", 0, 0, 0);
        buf.extend_from_slice(b"abcd");

        let error = PboFile::parse(&buf).unwrap_err();
        insta::assert_snapshot!(error, @r#"unknown packing method 0x72636E45 for "secret.bin" in the header entry at offset 0x0"#);
    }

    #[test]
    fn non_utf8_names_are_lossy_and_flagged() {
        let mut buf = Vec::new();
        entry(&mut buf, b"", 0x5665_7273, 0, 0);
        buf.extend_from_slice(b"prefix\0caf\xE9\0\0");
        entry(&mut buf, b"m\xECsto.txt", 0, 0, 1);
        entry(&mut buf, b"plain.txt", 0, 0, 1);
        entry(&mut buf, b"", 0, 0, 0);
        buf.extend_from_slice(b"ab");

        let pbo = PboFile::parse(&buf).unwrap();
        assert_eq!(pbo.extensions_encoding, NameEncoding::Lossy);
        assert_eq!(pbo.extensions["prefix"], "caf\u{FFFD}");
        assert_eq!(pbo.entries[0].filename, "m\u{FFFD}sto.txt");
        assert_eq!(pbo.entries[0].filename_encoding, NameEncoding::Lossy);
        assert_eq!(pbo.entries[1].filename_encoding, NameEncoding::Utf8);
    }

    #[test]
    fn data_section_past_the_end() {
        let mut buf = Vec::new();
        entry(&mut buf, b"big.bin", 0, 0, 0x1000);
        entry(&mut buf, b"", 0, 0, 0);
        buf.extend_from_slice(b"abcd");

        let error = PboFile::parse(&buf).unwrap_err();
        insta::assert_snapshot!(error, @"data section 0x31..0x1031 runs past the end of the archive at 0x35");
    }

    /// Every cut of a valid archive is either a complete archive (the cut
    /// falls exactly where the optional checksum starts) or a typed error
    /// naming the section and offset where the input ran out.
    #[test]
    fn every_truncation_is_a_typed_error() {
        let data = build_test_pbo();
        let mut report = String::new();
        for len in 0..=data.len() {
            let line = match PboFile::parse(&data[..len]) {
                Ok(pbo) => format!("ok, checksum present: {}", pbo.checksum.is_some()),
                Err(error) => error.to_string(),
            };
            report.push_str(&format!("{len:3}: {line}\n"));
        }

        insta::assert_snapshot!(report);
    }

    #[test]
    fn incremental_parse_resumes_after_continue() {
        let data = build_test_pbo();
        let mut parser = PboParser::new();
        let mut offset = 0;
        let mut window = 7;

        let pbo = loop {
            let end = (offset + window).min(data.len());
            let mut input = Stream::new(&data[offset..end]);
            let start = input.checkpoint();
            match parser.parse(&mut input).unwrap() {
                ParserStateMachine::Done(pbo) => break pbo,
                ParserStateMachine::Skip { count, parser: next } => {
                    offset += input.checkpoint().offset_from(&start) + count;
                    parser = next;
                }
                ParserStateMachine::Continue(next) => {
                    let consumed = input.checkpoint().offset_from(&start);
                    if consumed == 0 {
                        window *= 2;
                    }
                    offset += consumed;
                    parser = next;
                }
            }
        };

        assert_eq!(pbo.entries.len(), 2);
        assert_eq!(pbo.extensions["prefix"], "MyMod");
        assert_eq!(pbo.checksum, Some([0u8; 20]));
    }
}
