use crate::error::{MtpError, Result};

/// Maximum number of UTF-16 code units (excluding NUL) allowed in a 1-byte-length MTP string.
pub const MAX_MTP_STRING_UNITS: usize = 254;

/// Cursor-based little-endian PTP/MTP wire reader.
pub struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    /// Create a new reader over `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Number of unread bytes remaining.
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// Returns `true` if no unread bytes remain.
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// Read a fixed-size byte slice of `len` bytes.
    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8]> {
        if self.remaining() < len {
            return Err(MtpError::Protocol(format!(
                "unexpected EOF: need {len} bytes, have {}",
                self.remaining()
            )));
        }
        let slice = &self.buf[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    /// Read an unsigned 8-bit integer.
    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bytes(1)?[0])
    }

    /// Read a signed 8-bit integer.
    pub fn read_i8(&mut self) -> Result<i8> {
        Ok(self.read_u8()? as i8)
    }

    /// Read a little-endian `u16`.
    pub fn read_u16(&mut self) -> Result<u16> {
        let bytes: [u8; 2] = self.read_bytes(2)?.try_into().expect("2 bytes");
        Ok(u16::from_le_bytes(bytes))
    }

    /// Read a little-endian `i16`.
    pub fn read_i16(&mut self) -> Result<i16> {
        let bytes: [u8; 2] = self.read_bytes(2)?.try_into().expect("2 bytes");
        Ok(i16::from_le_bytes(bytes))
    }

    /// Read a little-endian `u32`.
    pub fn read_u32(&mut self) -> Result<u32> {
        let bytes: [u8; 4] = self.read_bytes(4)?.try_into().expect("4 bytes");
        Ok(u32::from_le_bytes(bytes))
    }

    /// Read a little-endian `i32`.
    pub fn read_i32(&mut self) -> Result<i32> {
        let bytes: [u8; 4] = self.read_bytes(4)?.try_into().expect("4 bytes");
        Ok(i32::from_le_bytes(bytes))
    }

    /// Read a little-endian `u64`.
    pub fn read_u64(&mut self) -> Result<u64> {
        let bytes: [u8; 8] = self.read_bytes(8)?.try_into().expect("8 bytes");
        Ok(u64::from_le_bytes(bytes))
    }

    /// Read a little-endian `i64`.
    pub fn read_i64(&mut self) -> Result<i64> {
        let bytes: [u8; 8] = self.read_bytes(8)?.try_into().expect("8 bytes");
        Ok(i64::from_le_bytes(bytes))
    }

    /// Read a little-endian `u128`.
    pub fn read_u128(&mut self) -> Result<u128> {
        let bytes: [u8; 16] = self.read_bytes(16)?.try_into().expect("16 bytes");
        Ok(u128::from_le_bytes(bytes))
    }

    /// Read a little-endian `i128`.
    pub fn read_i128(&mut self) -> Result<i128> {
        let bytes: [u8; 16] = self.read_bytes(16)?.try_into().expect("16 bytes");
        Ok(i128::from_le_bytes(bytes))
    }

    /// Read a `u32`-length-prefixed array of little-endian `u16` values.
    pub fn read_u16_array(&mut self) -> Result<Vec<u16>> {
        let count = self.read_u32()? as usize;
        let needed = count
            .checked_mul(2)
            .ok_or_else(|| MtpError::Protocol("u16 array length overflow".into()))?;
        if self.remaining() < needed {
            return Err(MtpError::Protocol(format!(
                "truncated u16 array: need {needed} bytes, have {}",
                self.remaining()
            )));
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.read_u16()?);
        }
        Ok(out)
    }

    /// Read a `u32`-length-prefixed array of little-endian `u32` values.
    pub fn read_u32_array(&mut self) -> Result<Vec<u32>> {
        let count = self.read_u32()? as usize;
        let needed = count
            .checked_mul(4)
            .ok_or_else(|| MtpError::Protocol("u32 array length overflow".into()))?;
        if self.remaining() < needed {
            return Err(MtpError::Protocol(format!(
                "truncated u32 array: need {needed} bytes, have {}",
                self.remaining()
            )));
        }
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            out.push(self.read_u32()?);
        }
        Ok(out)
    }

    /// Read a PTP/MTP string (1-byte character count followed by UTF-16LE code units).
    pub fn read_mtp_string(&mut self) -> Result<String> {
        let num_chars = self.read_u8()? as usize;
        if num_chars == 0 {
            return Ok(String::new());
        }
        let byte_len = num_chars * 2;
        if self.remaining() < byte_len {
            return Err(MtpError::Protocol(format!(
                "truncated MTP string: need {byte_len} bytes, have {}",
                self.remaining()
            )));
        }
        let mut units = Vec::with_capacity(num_chars);
        for _ in 0..num_chars {
            units.push(self.read_u16()?);
        }
        if units.last() == Some(&0) {
            units.pop();
        }
        String::from_utf16(&units)
            .map_err(|err| MtpError::Protocol(format!("invalid UTF-16 in MTP string: {err}")))
    }
}

/// Growable little-endian PTP/MTP wire writer.
#[derive(Debug, Default, Clone)]
pub struct WireWriter {
    buf: Vec<u8>,
}

impl WireWriter {
    /// Create an empty wire writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a wire writer with pre-allocated byte capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    /// Consume the writer and return the encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    /// Append raw bytes.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Write an unsigned 8-bit integer.
    pub fn write_u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    /// Write a signed 8-bit integer.
    pub fn write_i8(&mut self, v: i8) {
        self.buf.push(v as u8);
    }

    /// Write a little-endian `u16`.
    pub fn write_u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `i16`.
    pub fn write_i16(&mut self, v: i16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `u32`.
    pub fn write_u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `i32`.
    pub fn write_i32(&mut self, v: i32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `u64`.
    pub fn write_u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `i64`.
    pub fn write_i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `u128`.
    pub fn write_u128(&mut self, v: u128) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a little-endian `i128`.
    pub fn write_i128(&mut self, v: i128) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    /// Write a `u32`-length-prefixed array of little-endian `u16` values.
    pub fn write_u16_array(&mut self, items: &[u16]) {
        self.write_u32(items.len() as u32);
        for &item in items {
            self.write_u16(item);
        }
    }

    /// Write a `u32`-length-prefixed array of little-endian `u32` values.
    pub fn write_u32_array(&mut self, items: &[u32]) {
        self.write_u32(items.len() as u32);
        for &item in items {
            self.write_u32(item);
        }
    }

    /// Write a PTP/MTP string (`0` byte if empty, else `(units + 1)` byte + UTF-16LE + NUL).
    pub fn write_mtp_string(&mut self, s: &str) -> Result<()> {
        if s.is_empty() {
            self.write_u8(0);
            return Ok(());
        }
        let units: Vec<u16> = s.encode_utf16().collect();
        if units.len() > MAX_MTP_STRING_UNITS {
            return Err(MtpError::InvalidArgument(format!(
                "MTP string exceeds {MAX_MTP_STRING_UNITS} UTF-16 code units ({})",
                units.len()
            )));
        }
        self.write_u8((units.len() + 1) as u8);
        for unit in units {
            self.write_u16(unit);
        }
        self.write_u16(0);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mtp_string_round_trip() {
        let cases = ["", "DCIM", "Vacation Photos 2026", "日本語テスト📱"];
        for case in cases {
            let mut writer = WireWriter::new();
            writer.write_mtp_string(case).unwrap();
            let bytes = writer.into_bytes();
            let mut reader = WireReader::new(&bytes);
            let decoded = reader.read_mtp_string().unwrap();
            assert_eq!(decoded, case);
            assert!(reader.is_empty());
        }
    }

    #[test]
    fn mtp_string_max_length_and_overflow() {
        let ok_str = "a".repeat(MAX_MTP_STRING_UNITS);
        let mut writer = WireWriter::new();
        writer.write_mtp_string(&ok_str).unwrap();
        let bytes = writer.into_bytes();
        assert_eq!(bytes[0], 255);
        let mut reader = WireReader::new(&bytes);
        assert_eq!(reader.read_mtp_string().unwrap(), ok_str);

        let too_long = "a".repeat(MAX_MTP_STRING_UNITS + 1);
        let mut writer = WireWriter::new();
        assert!(matches!(
            writer.write_mtp_string(&too_long),
            Err(MtpError::InvalidArgument(_))
        ));
    }

    #[test]
    fn arrays_and_truncated_errors() {
        let mut writer = WireWriter::new();
        writer.write_u16_array(&[0x1001, 0x1002, 0x9805]);
        writer.write_u32_array(&[1, 2, 3, 4]);
        let bytes = writer.into_bytes();

        let mut reader = WireReader::new(&bytes);
        assert_eq!(reader.read_u16_array().unwrap(), vec![0x1001, 0x1002, 0x9805]);
        assert_eq!(reader.read_u32_array().unwrap(), vec![1, 2, 3, 4]);
        assert!(reader.is_empty());

        let truncated = &bytes[..bytes.len() - 2];
        let mut bad_reader = WireReader::new(truncated);
        assert_eq!(
            bad_reader.read_u16_array().unwrap(),
            vec![0x1001, 0x1002, 0x9805]
        );
        assert!(matches!(
            bad_reader.read_u32_array(),
            Err(MtpError::Protocol(_))
        ));
    }

    #[test]
    fn invalid_utf16_rejected() {
        // Length = 2 code units: lone high surrogate 0xD800 + NUL
        let bytes = [2u8, 0x00, 0xD8, 0x00, 0x00];
        let mut reader = WireReader::new(&bytes);
        assert!(matches!(
            reader.read_mtp_string(),
            Err(MtpError::Protocol(_))
        ));
    }
}
