//! Packet framing: `VarInt length | [VarInt data_length] | id | payload`.
//!
//! Sans-IO: the caller feeds raw socket bytes into [`FrameDecoder`] and pulls
//! complete packet bodies (`id + payload`) out of it; [`FrameEncoder`] turns a
//! packet body into wire bytes. Buffers are reused between packets and shrunk
//! back after rare large packets, so a mostly idle bot keeps only a few KiB.
//!
//! After the login key exchange both sides switch on AES-128-CFB8
//! ([`FrameDecoder::enable_encryption`], [`FrameEncoder::enable_encryption`]);
//! like vanilla's netty pipeline, the cipher sits below framing and compression.

use crate::codec::{var_i32_len, write_var_i32, Error, Reader, Result};
use crate::crypt::Cfb8;
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

/// Vanilla caps a frame at 3 VarInt bytes (2 MiB).
pub const MAX_FRAME: usize = (1 << 21) - 1;
/// Vanilla's maximum decompressed packet size (8 MiB).
pub const MAX_UNCOMPRESSED: usize = 8 * 1024 * 1024;

/// Buffers above this are shrunk back once they are empty again.
const KEEP_CAPACITY: usize = 16 * 1024;
const READ_CHUNK: usize = 4 * 1024;

pub struct FrameDecoder {
    buf: Vec<u8>,
    start: usize,
    /// `buf[..plain_end]` is already decrypted (only meaningful with a cipher).
    plain_end: usize,
    cipher: Option<Box<Cfb8>>,
    threshold: Option<usize>,
    inflate: Option<Box<Decompress>>,
    scratch: Vec<u8>,
}

impl Default for FrameDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            start: 0,
            plain_end: 0,
            cipher: None,
            threshold: None,
            inflate: None,
            scratch: Vec::new(),
        }
    }

    /// Enable compression (Set Compression packet). Negative disables it.
    pub fn set_compression(&mut self, threshold: i32) {
        if threshold >= 0 {
            self.threshold = Some(threshold as usize);
            if self.inflate.is_none() {
                self.inflate = Some(Box::new(Decompress::new(true)));
            }
        } else {
            self.threshold = None;
            self.inflate = None;
        }
    }

    /// Turn on decryption. Every byte not consumed yet (including bytes
    /// already buffered after the packet that triggered this) is ciphertext.
    pub fn enable_encryption(&mut self, shared_secret: &[u8; 16]) {
        self.cipher = Some(Box::new(Cfb8::new(shared_secret)));
        self.plain_end = self.start;
    }

    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// Bytes buffered but not yet consumed.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }

    /// Prepare the buffer for a socket read and return it. New bytes must be
    /// appended (e.g. with tokio's `read_buf`).
    pub fn read_buffer(&mut self) -> &mut Vec<u8> {
        self.decrypt_pending();
        if self.start > 0 {
            if self.start == self.buf.len() {
                self.buf.clear();
            } else {
                self.buf.drain(..self.start);
            }
            self.plain_end -= self.start;
            self.start = 0;
        }
        if self.buf.is_empty() && self.buf.capacity() > KEEP_CAPACITY {
            self.buf = Vec::with_capacity(READ_CHUNK);
        }
        // If a large frame is pending, reserve for all of it at once.
        let want = match peek_frame_len(&self.buf) {
            Some((len, hdr)) => (len + hdr).saturating_sub(self.buf.len()).max(READ_CHUNK),
            None => READ_CHUNK,
        };
        self.buf.reserve(want);
        &mut self.buf
    }

    /// Append bytes (alternative to [`Self::read_buffer`]).
    pub fn feed(&mut self, data: &[u8]) {
        self.read_buffer().extend_from_slice(data);
    }

    /// Decrypt everything appended since the last call.
    fn decrypt_pending(&mut self) {
        if let Some(c) = &mut self.cipher {
            c.decrypt(&mut self.buf[self.plain_end..]);
        }
        self.plain_end = self.buf.len();
    }

    /// Pop the next complete packet body (`id + payload`), if any.
    pub fn next_packet(&mut self) -> Result<Option<&[u8]>> {
        self.decrypt_pending();
        if self.scratch.capacity() > KEEP_CAPACITY {
            self.scratch = Vec::new();
        }
        let avail = &self.buf[self.start..];
        let Some((len, hdr)) = peek_frame_len(avail) else {
            if avail.len() >= 3 && avail[..3].iter().all(|b| b & 0x80 != 0) {
                return Err(Error::TooLarge);
            }
            return Ok(None);
        };
        if len > MAX_FRAME {
            return Err(Error::TooLarge);
        }
        if avail.len() < hdr + len {
            return Ok(None);
        }
        let frame_start = self.start + hdr;
        let frame_end = frame_start + len;
        self.start = frame_end;

        let Some(threshold) = self.threshold else {
            return Ok(Some(&self.buf[frame_start..frame_end]));
        };

        let mut r = Reader::new(&self.buf[frame_start..frame_end]);
        let data_len = r.var_i32()?;
        let compressed = r.rest();
        if data_len == 0 {
            return Ok(Some(compressed));
        }
        let data_len =
            usize::try_from(data_len).map_err(|_| Error::Invalid("negative data length"))?;
        if data_len < threshold || data_len > MAX_UNCOMPRESSED {
            return Err(Error::Invalid("bad compressed data length"));
        }
        let inflate = self.inflate.as_mut().expect("compression enabled");
        inflate.reset(true);
        self.scratch.clear();
        self.scratch.reserve_exact(data_len);
        let status = inflate
            .decompress_vec(compressed, &mut self.scratch, FlushDecompress::Finish)
            .map_err(|e| Error::Compression(e.to_string()))?;
        if status != Status::StreamEnd || self.scratch.len() != data_len {
            return Err(Error::Compression("length mismatch".into()));
        }
        Ok(Some(&self.scratch))
    }
}

/// Returns (frame length, header length) if the length VarInt is complete.
fn peek_frame_len(b: &[u8]) -> Option<(usize, usize)> {
    let mut value: u32 = 0;
    for (i, &byte) in b.iter().take(3).enumerate() {
        value |= ((byte & 0x7F) as u32) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((value as usize, i + 1));
        }
    }
    None
}

#[derive(Default)]
pub struct FrameEncoder {
    threshold: Option<usize>,
    cipher: Option<Box<Cfb8>>,
}

impl FrameEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_compression(&mut self, threshold: i32) {
        self.threshold = (threshold >= 0).then_some(threshold as usize);
    }

    /// Encrypt everything encoded from now on.
    pub fn enable_encryption(&mut self, shared_secret: &[u8; 16]) {
        self.cipher = Some(Box::new(Cfb8::new(shared_secret)));
    }

    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// Append the framed (and, once enabled, encrypted) form of `body`
    /// (`id + payload`) to `out`.
    pub fn encode(&mut self, body: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        self.frame(body, out)?;
        if let Some(c) = &mut self.cipher {
            c.encrypt(&mut out[start..]);
        }
        Ok(())
    }

    fn frame(&self, body: &[u8], out: &mut Vec<u8>) -> Result<()> {
        match self.threshold {
            None => {
                if body.len() > MAX_FRAME {
                    return Err(Error::TooLarge);
                }
                write_var_i32(out, body.len() as i32);
                out.extend_from_slice(body);
            }
            Some(t) if body.len() < t => {
                write_var_i32(out, body.len() as i32 + 1);
                out.push(0);
                out.extend_from_slice(body);
            }
            Some(_) => {
                // Large serverbound packets are rare: build a compressor on demand
                // rather than keeping ~300 KiB of deflate state per bot.
                let mut c = Compress::new(Compression::fast(), true);
                let mut z = Vec::with_capacity(body.len() / 2 + 64);
                loop {
                    let consumed = c.total_in() as usize;
                    match c.compress_vec(&body[consumed..], &mut z, FlushCompress::Finish) {
                        Ok(Status::StreamEnd) => break,
                        Ok(_) => z.reserve(z.capacity().max(64)),
                        Err(e) => return Err(Error::Compression(e.to_string())),
                    }
                }
                let data_len = body.len() as i32;
                let frame_len = var_i32_len(data_len) + z.len();
                if frame_len > MAX_FRAME {
                    return Err(Error::TooLarge);
                }
                write_var_i32(out, frame_len as i32);
                write_var_i32(out, data_len);
                out.extend_from_slice(&z);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(threshold: i32, bodies: &[Vec<u8>]) {
        roundtrip_with(threshold, None, bodies)
    }

    fn roundtrip_with(threshold: i32, secret: Option<[u8; 16]>, bodies: &[Vec<u8>]) {
        let mut enc = FrameEncoder::new();
        let mut dec = FrameDecoder::new();
        enc.set_compression(threshold);
        dec.set_compression(threshold);
        if let Some(s) = secret {
            enc.enable_encryption(&s);
            dec.enable_encryption(&s);
        }
        let mut wire = Vec::new();
        for b in bodies {
            enc.encode(b, &mut wire).unwrap();
        }
        // Feed one byte at a time to exercise partial frames.
        let mut got = Vec::new();
        for byte in wire {
            dec.feed(&[byte]);
            while let Some(p) = dec.next_packet().unwrap() {
                got.push(p.to_vec());
            }
        }
        assert_eq!(&got, bodies);
    }

    #[test]
    fn frames() {
        let bodies = vec![
            vec![0x00],
            vec![0x01; 300],
            (0..5000u32).map(|i| (i * 7) as u8).collect(),
            vec![0x02, 1, 2, 3],
        ];
        roundtrip(-1, &bodies);
        roundtrip(256, &bodies);
        roundtrip(0, &bodies);
        roundtrip_with(-1, Some([3; 16]), &bodies);
        roundtrip_with(256, Some([9; 16]), &bodies);
    }

    #[test]
    fn encryption_switches_mid_buffer() {
        // The server's first encrypted bytes can arrive in the same read as the
        // last plaintext packet; they must be decrypted once encryption is on.
        let secret = [5u8; 16];
        let mut plain_enc = FrameEncoder::new();
        let mut enc = FrameEncoder::new();
        enc.enable_encryption(&secret);
        let mut wire = Vec::new();
        plain_enc.encode(&[1, 2, 3], &mut wire).unwrap();
        enc.encode(&[4, 5, 6, 7], &mut wire).unwrap();
        enc.encode(&[8; 100], &mut wire).unwrap();

        let mut dec = FrameDecoder::new();
        dec.feed(&wire[..wire.len() - 10]);
        assert_eq!(dec.next_packet().unwrap().unwrap(), &[1, 2, 3]);
        dec.enable_encryption(&secret);
        assert_eq!(dec.next_packet().unwrap().unwrap(), &[4, 5, 6, 7]);
        assert_eq!(dec.next_packet().unwrap(), None);
        dec.feed(&wire[wire.len() - 10..]);
        assert_eq!(dec.next_packet().unwrap().unwrap(), &[8; 100][..]);
    }
}
