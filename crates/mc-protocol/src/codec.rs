//! Primitive wire types: a zero-copy [`Reader`] over a packet body and a
//! [`Writer`] that appends to a `Vec<u8>`.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Ran out of bytes while decoding.
    Eof,
    /// VarInt/VarLong longer than allowed.
    VarIntTooLong,
    /// String longer than the protocol limit or not UTF-8.
    BadString,
    /// Structurally invalid data (bad NBT tag, bad length, ...).
    Invalid(&'static str),
    /// Packet frame exceeded the 2 MiB (uncompressed 8 MiB) limit.
    TooLarge,
    /// zlib error.
    Compression(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Eof => f.write_str("unexpected end of packet"),
            Error::VarIntTooLong => f.write_str("varint too long"),
            Error::BadString => f.write_str("invalid string"),
            Error::Invalid(s) => write!(f, "invalid data: {s}"),
            Error::TooLarge => f.write_str("packet too large"),
            Error::Compression(s) => write!(f, "compression: {s}"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Cursor over a borrowed byte slice. All reads are bounds-checked and never
/// allocate unless the caller asks for an owned value.
#[derive(Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
}

impl<'a> Reader<'a> {
    #[inline]
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    #[inline]
    pub fn remaining(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// The bytes not yet consumed.
    #[inline]
    pub fn rest(&self) -> &'a [u8] {
        self.buf
    }

    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.buf.len() < n {
            return Err(Error::Eof);
        }
        let (a, b) = self.buf.split_at(n);
        self.buf = b;
        Ok(a)
    }

    #[inline]
    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    #[inline]
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().unwrap())
    }

    #[inline]
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    #[inline]
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }
    #[inline]
    pub fn bool(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }
    #[inline]
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn u128(&mut self) -> Result<u128> {
        Ok(u128::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_be_bytes(self.array()?))
    }
    #[inline]
    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_be_bytes(self.array()?))
    }

    pub fn var_i32(&mut self) -> Result<i32> {
        let mut value: u32 = 0;
        for i in 0..5 {
            let b = self.u8()?;
            value |= ((b & 0x7F) as u32) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(Error::VarIntTooLong)
    }

    pub fn var_i64(&mut self) -> Result<i64> {
        let mut value: u64 = 0;
        for i in 0..10 {
            let b = self.u8()?;
            value |= ((b & 0x7F) as u64) << (7 * i);
            if b & 0x80 == 0 {
                return Ok(value as i64);
            }
        }
        Err(Error::VarIntTooLong)
    }

    /// A non-negative VarInt used as a length / count, bounded by what is left
    /// in the buffer (each element is at least `min_elem` bytes) so a hostile
    /// length can never trigger a huge allocation.
    pub fn len_prefix(&mut self, min_elem: usize) -> Result<usize> {
        let n = self.var_i32()?;
        if n < 0 {
            return Err(Error::Invalid("negative length"));
        }
        let n = n as usize;
        if min_elem > 0 && n > self.remaining() / min_elem {
            return Err(Error::Eof);
        }
        Ok(n)
    }

    /// Borrowed UTF-8 string (VarInt length prefix).
    pub fn str(&mut self) -> Result<&'a str> {
        let len = self.len_prefix(1)?;
        std::str::from_utf8(self.take(len)?).map_err(|_| Error::BadString)
    }

    pub fn string(&mut self) -> Result<String> {
        self.str().map(str::to_owned)
    }

    /// VarInt length-prefixed byte array.
    pub fn byte_array(&mut self) -> Result<&'a [u8]> {
        let len = self.len_prefix(1)?;
        self.take(len)
    }

    pub fn uuid(&mut self) -> Result<u128> {
        self.u128()
    }

    /// Optional value prefixed by a boolean.
    pub fn option<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        if self.bool()? {
            f(self).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Packed block position (x:26, z:26, y:12).
    pub fn position(&mut self) -> Result<BlockPos> {
        Ok(BlockPos::unpack(self.i64()?))
    }
}

/// Appends wire-encoded values to a `Vec<u8>`.
pub struct Writer<'a> {
    pub buf: &'a mut Vec<u8>,
}

impl<'a> Writer<'a> {
    #[inline]
    pub fn new(buf: &'a mut Vec<u8>) -> Self {
        Self { buf }
    }
    #[inline]
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    #[inline]
    pub fn i8(&mut self, v: i8) -> &mut Self {
        self.u8(v as u8)
    }
    #[inline]
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    #[inline]
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn u128(&mut self, v: u128) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    #[inline]
    pub fn f64(&mut self, v: f64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }
    pub fn var_i32(&mut self, v: i32) -> &mut Self {
        write_var_i32(self.buf, v);
        self
    }
    pub fn var_i64(&mut self, v: i64) -> &mut Self {
        let mut v = v as u64;
        loop {
            if v & !0x7F == 0 {
                self.buf.push(v as u8);
                return self;
            }
            self.buf.push((v as u8 & 0x7F) | 0x80);
            v >>= 7;
        }
    }
    pub fn str(&mut self, s: &str) -> &mut Self {
        self.var_i32(s.len() as i32);
        self.buf.extend_from_slice(s.as_bytes());
        self
    }
    pub fn byte_array(&mut self, b: &[u8]) -> &mut Self {
        self.var_i32(b.len() as i32);
        self.buf.extend_from_slice(b);
        self
    }
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }
    pub fn uuid(&mut self, v: u128) -> &mut Self {
        self.u128(v)
    }
    pub fn position(&mut self, p: BlockPos) -> &mut Self {
        self.i64(p.pack())
    }
}

#[inline]
pub fn write_var_i32(buf: &mut Vec<u8>, v: i32) {
    let mut v = v as u32;
    loop {
        if v & !0x7F == 0 {
            buf.push(v as u8);
            return;
        }
        buf.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
}

#[inline]
pub const fn var_i32_len(v: i32) -> usize {
    let v = v as u32;
    match v {
        0..=0x7F => 1,
        0x80..=0x3FFF => 2,
        0x4000..=0x1F_FFFF => 3,
        0x20_0000..=0xFFF_FFFF => 4,
        _ => 5,
    }
}

/// Integer block coordinates.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
    pub fn pack(self) -> i64 {
        ((self.x as i64 & 0x3FF_FFFF) << 38)
            | ((self.z as i64 & 0x3FF_FFFF) << 12)
            | (self.y as i64 & 0xFFF)
    }
    pub fn unpack(v: i64) -> Self {
        Self {
            x: (v >> 38) as i32,
            y: ((v << 52) >> 52) as i32,
            z: ((v << 26) >> 38) as i32,
        }
    }
}

/// UUID formatted the usual 8-4-4-4-12 way.
pub fn uuid_to_string(u: u128) -> String {
    let h = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// The UUID an offline-mode server assigns: UUID v3 of `OfflinePlayer:<name>`.
pub fn offline_uuid(name: &str) -> u128 {
    use md5::{Digest, Md5};
    let mut h: [u8; 16] = Md5::digest(format!("OfflinePlayer:{name}").as_bytes()).into();
    h[6] = (h[6] & 0x0F) | 0x30;
    h[8] = (h[8] & 0x3F) | 0x80;
    u128::from_be_bytes(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_roundtrip() {
        for v in [0, 1, 127, 128, 255, 25565, 2097151, i32::MAX, -1, i32::MIN] {
            let mut b = Vec::new();
            Writer::new(&mut b).var_i32(v);
            assert_eq!(b.len(), var_i32_len(v));
            assert_eq!(Reader::new(&b).var_i32().unwrap(), v);
        }
        let mut b = Vec::new();
        Writer::new(&mut b).var_i32(-1);
        assert_eq!(b, [0xff, 0xff, 0xff, 0xff, 0x0f]);
    }

    #[test]
    fn position_roundtrip() {
        for p in [
            BlockPos::new(0, 0, 0),
            BlockPos::new(-1, -64, -1),
            BlockPos::new(30_000_000, 319, -30_000_000),
        ] {
            assert_eq!(BlockPos::unpack(p.pack()), p);
        }
    }

    #[test]
    fn offline_uuid_matches_vanilla() {
        // Known value: Notch's offline UUID.
        assert_eq!(
            uuid_to_string(offline_uuid("Notch")),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
    }
}
