//! Network NBT (1.20.2+: the root compound has no name).
//!
//! Two ways to consume it:
//! * [`skip`] walks over a tag without allocating (used for everything the
//!   bot does not care about, which is most of it).
//! * [`read`] builds an owned [`Tag`] tree for the few places that need values.

use crate::codec::{Error, Reader, Result};

pub const END: u8 = 0;
pub const BYTE: u8 = 1;
pub const SHORT: u8 = 2;
pub const INT: u8 = 3;
pub const LONG: u8 = 4;
pub const FLOAT: u8 = 5;
pub const DOUBLE: u8 = 6;
pub const BYTE_ARRAY: u8 = 7;
pub const STRING: u8 = 8;
pub const LIST: u8 = 9;
pub const COMPOUND: u8 = 10;
pub const INT_ARRAY: u8 = 11;
pub const LONG_ARRAY: u8 = 12;

const MAX_DEPTH: u32 = 512;

#[derive(Debug, Clone, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<Tag>),
    Compound(Vec<(String, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(c) => c.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }
    /// Any numeric tag widened to i64.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Tag::Byte(v) => Some(v as i64),
            Tag::Short(v) => Some(v as i64),
            Tag::Int(v) => Some(v as i64),
            Tag::Long(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Tag::Float(v) => Some(v as f64),
            Tag::Double(v) => Some(v),
            _ => self.as_i64().map(|v| v as f64),
        }
    }
    pub fn as_list(&self) -> Option<&[Tag]> {
        match self {
            Tag::List(l) => Some(l),
            _ => None,
        }
    }
}

/// Java "modified UTF-8" string with a u16 length. We decode it leniently as
/// UTF-8 (the two only differ for NUL and supplementary characters).
fn nbt_str<'a>(r: &mut Reader<'a>) -> Result<&'a [u8]> {
    let len = r.u16()? as usize;
    r.take(len)
}

fn nbt_string(r: &mut Reader) -> Result<String> {
    Ok(String::from_utf8_lossy(nbt_str(r)?).into_owned())
}

fn arr_len(r: &mut Reader, elem: usize) -> Result<usize> {
    let n = r.i32()?;
    if n < 0 {
        return Err(Error::Invalid("negative nbt array length"));
    }
    let n = n as usize;
    if n > r.remaining() / elem.max(1) {
        return Err(Error::Eof);
    }
    Ok(n)
}

/// Skip a network NBT value (type byte + nameless payload). Returns `false`
/// if the value was the empty (TAG_End) marker.
pub fn skip(r: &mut Reader) -> Result<bool> {
    let ty = r.u8()?;
    if ty == END {
        return Ok(false);
    }
    skip_payload(r, ty, 0)?;
    Ok(true)
}

pub fn skip_payload(r: &mut Reader, ty: u8, depth: u32) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("nbt too deep"));
    }
    match ty {
        BYTE => r.skip(1),
        SHORT => r.skip(2),
        INT | FLOAT => r.skip(4),
        LONG | DOUBLE => r.skip(8),
        BYTE_ARRAY => {
            let n = arr_len(r, 1)?;
            r.skip(n)
        }
        STRING => nbt_str(r).map(|_| ()),
        LIST => {
            let et = r.u8()?;
            let n = arr_len(r, 0)?;
            for _ in 0..n {
                skip_payload(r, et, depth + 1)?;
            }
            Ok(())
        }
        COMPOUND => loop {
            let t = r.u8()?;
            if t == END {
                return Ok(());
            }
            nbt_str(r)?;
            skip_payload(r, t, depth + 1)?;
        },
        INT_ARRAY => {
            let n = arr_len(r, 4)?;
            r.skip(n * 4)
        }
        LONG_ARRAY => {
            let n = arr_len(r, 8)?;
            r.skip(n * 8)
        }
        _ => Err(Error::Invalid("bad nbt tag type")),
    }
}

/// Read a network NBT value. `None` for the empty (TAG_End) marker.
pub fn read(r: &mut Reader) -> Result<Option<Tag>> {
    let ty = r.u8()?;
    if ty == END {
        return Ok(None);
    }
    read_payload(r, ty, 0).map(Some)
}

pub fn read_payload(r: &mut Reader, ty: u8, depth: u32) -> Result<Tag> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("nbt too deep"));
    }
    Ok(match ty {
        BYTE => Tag::Byte(r.i8()?),
        SHORT => Tag::Short(r.i16()?),
        INT => Tag::Int(r.i32()?),
        LONG => Tag::Long(r.i64()?),
        FLOAT => Tag::Float(r.f32()?),
        DOUBLE => Tag::Double(r.f64()?),
        BYTE_ARRAY => {
            let n = arr_len(r, 1)?;
            Tag::ByteArray(r.take(n)?.to_vec())
        }
        STRING => Tag::String(nbt_string(r)?),
        LIST => {
            let et = r.u8()?;
            let n = arr_len(r, 0)?;
            let mut v = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                v.push(read_payload(r, et, depth + 1)?);
            }
            Tag::List(v)
        }
        COMPOUND => {
            let mut v = Vec::new();
            loop {
                let t = r.u8()?;
                if t == END {
                    break;
                }
                let k = nbt_string(r)?;
                v.push((k, read_payload(r, t, depth + 1)?));
            }
            Tag::Compound(v)
        }
        INT_ARRAY => {
            let n = arr_len(r, 4)?;
            (0..n)
                .map(|_| r.i32())
                .collect::<Result<_>>()
                .map(Tag::IntArray)?
        }
        LONG_ARRAY => {
            let n = arr_len(r, 8)?;
            (0..n)
                .map(|_| r.i64())
                .collect::<Result<_>>()
                .map(Tag::LongArray)?
        }
        _ => return Err(Error::Invalid("bad nbt tag type")),
    })
}

/// Encode an empty compound in network form (`{}`).
pub fn write_empty_compound(buf: &mut Vec<u8>) {
    buf.extend_from_slice(&[COMPOUND, END]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_and_skip_agree() {
        // {"a": 1b, "s": "hi", "l": [1, 2]}
        let data = [
            COMPOUND, BYTE, 0, 1, b'a', 1, STRING, 0, 1, b's', 0, 2, b'h', b'i', LIST, 0, 1, b'l',
            INT, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 2, END, 0xAA,
        ];
        let mut r = Reader::new(&data);
        let t = read(&mut r).unwrap().unwrap();
        assert_eq!(r.rest(), &[0xAA]);
        assert_eq!(t.get("s").and_then(Tag::as_str), Some("hi"));
        assert_eq!(t.get("l").and_then(Tag::as_list).map(|l| l.len()), Some(2));
        let mut r = Reader::new(&data);
        assert!(skip(&mut r).unwrap());
        assert_eq!(r.rest(), &[0xAA]);
    }
}
