use crate::error::RapError;

/// Bounds-checked little-endian reads at absolute offsets.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8], position: usize) -> Self {
        Self { data, position }
    }

    pub(crate) fn position(&self) -> usize {
        self.position
    }

    /// Bytes left after the position; zero when the position is past the end.
    pub(crate) fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.position)
    }

    fn take<const N: usize>(&mut self, what: &'static str) -> Result<[u8; N], RapError> {
        let bytes = self
            .position
            .checked_add(N)
            .and_then(|end| self.data.get(self.position..end))
            .ok_or(RapError::Truncated { what, offset: self.position, len: self.data.len() })?;
        self.position += N;

        let mut array = [0; N];
        array.copy_from_slice(bytes);

        Ok(array)
    }

    pub(crate) fn u8(&mut self, what: &'static str) -> Result<u8, RapError> {
        Ok(self.take::<1>(what)?[0])
    }

    pub(crate) fn u32(&mut self, what: &'static str) -> Result<u32, RapError> {
        Ok(u32::from_le_bytes(self.take(what)?))
    }

    pub(crate) fn i32(&mut self, what: &'static str) -> Result<i32, RapError> {
        Ok(i32::from_le_bytes(self.take(what)?))
    }

    pub(crate) fn i64(&mut self, what: &'static str) -> Result<i64, RapError> {
        Ok(i64::from_le_bytes(self.take(what)?))
    }

    pub(crate) fn f32(&mut self, what: &'static str) -> Result<f32, RapError> {
        Ok(f32::from_le_bytes(self.take(what)?))
    }

    /// A NUL-terminated UTF-8 string, without the NUL.
    pub(crate) fn asciiz(&mut self, what: &'static str) -> Result<String, RapError> {
        let start = self.position;
        let truncated = RapError::Truncated { what, offset: start, len: self.data.len() };
        let rest = self.data.get(start..).ok_or(truncated.clone())?;
        let len = rest.iter().position(|&byte| byte == 0).ok_or(truncated)?;
        let text = std::str::from_utf8(&rest[..len])
            .map_err(|_| RapError::InvalidString { offset: start })?;
        self.position += len + 1;

        Ok(text.to_owned())
    }

    /// A compressed integer: seven bits per byte, low bits first, the high
    /// bit set on every byte but the last; at most four bytes.
    pub(crate) fn compressed_int(&mut self, what: &'static str) -> Result<u32, RapError> {
        const MAX_BYTES: u32 = 4;

        let start = self.position;
        let mut value = 0u32;
        for index in 0..MAX_BYTES {
            let byte = self.u8(what)?;
            value |= u32::from(byte & 0x7f) << (7 * index);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }

        Err(RapError::CompressedIntTooLong { offset: start })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compressed(bytes: &[u8]) -> Result<(u32, usize), RapError> {
        let mut reader = Reader::new(bytes, 0);
        let value = reader.compressed_int("count")?;

        Ok((value, reader.position()))
    }

    #[test]
    fn compressed_ints_of_one_to_four_bytes() {
        assert_eq!(compressed(&[0x05]), Ok((5, 1)));
        assert_eq!(compressed(&[0x7f]), Ok((127, 1)));
        assert_eq!(compressed(&[0x80, 0x01]), Ok((128, 2)));
        assert_eq!(compressed(&[0xff, 0x7f]), Ok((16383, 2)));
        assert_eq!(compressed(&[0x80, 0x80, 0x01]), Ok((16384, 3)));
        assert_eq!(compressed(&[0xff, 0xff, 0xff, 0x7f]), Ok((0x0fff_ffff, 4)));
    }

    #[test]
    fn compressed_int_errors() {
        assert_eq!(
            compressed(&[0x80, 0x80, 0x80, 0x80, 0x01]),
            Err(RapError::CompressedIntTooLong { offset: 0 })
        );
        assert_eq!(
            compressed(&[0x80, 0x80]),
            Err(RapError::Truncated { what: "count", offset: 2, len: 2 })
        );
    }

    #[test]
    fn asciiz_reports_where_it_starts() {
        let mut reader = Reader::new(b"ok\0bad\xff\0open", 0);
        assert_eq!(reader.asciiz("name"), Ok("ok".to_owned()));
        assert_eq!(reader.asciiz("name"), Err(RapError::InvalidString { offset: 3 }));

        let mut reader = Reader::new(b"open", 0);
        assert_eq!(
            reader.asciiz("name"),
            Err(RapError::Truncated { what: "name", offset: 0, len: 4 })
        );
    }
}
