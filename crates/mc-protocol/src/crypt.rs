//! Protocol encryption: the AES-128-CFB8 stream cipher vanilla uses after the
//! login key exchange, and the "server hash" sent to the session server.
//!
//! Vanilla (`net.minecraft.util.Crypt` + `CipherEncoder/CipherDecoder`) uses
//! `AES/CFB8/NoPadding` with the 16-byte shared secret as both key and IV, one
//! cipher per direction. RSA (wrapping the shared secret for the server) lives
//! in `mc-auth`, so this crate stays free of big-integer code.

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use sha1::{Digest, Sha1};

/// AES-128 in CFB8 mode, one direction of the connection.
///
/// CFB8 works byte by byte, so data can be fed in arbitrary chunks (whatever
/// the socket returned) and decrypted in place.
#[derive(Clone)]
pub struct Cfb8 {
    cipher: Aes128,
    iv: [u8; 16],
}

impl Cfb8 {
    /// Vanilla: key = IV = the shared secret.
    pub fn new(shared_secret: &[u8; 16]) -> Self {
        Self {
            cipher: Aes128::new(shared_secret.into()),
            iv: *shared_secret,
        }
    }

    pub fn encrypt(&mut self, data: &mut [u8]) {
        for b in data {
            let mut block = self.iv.into();
            self.cipher.encrypt_block(&mut block);
            let c = *b ^ block[0];
            self.iv.copy_within(1.., 0);
            self.iv[15] = c;
            *b = c;
        }
    }

    pub fn decrypt(&mut self, data: &mut [u8]) {
        for b in data {
            let mut block = self.iv.into();
            self.cipher.encrypt_block(&mut block);
            let c = *b;
            self.iv.copy_within(1.., 0);
            self.iv[15] = c;
            *b = c ^ block[0];
        }
    }
}

/// The `serverId` hash for the session server's `join` / `hasJoined`:
/// SHA-1 over `server_id || shared_secret || server public key (DER)`,
/// printed like Java's `new BigInteger(digest).toString(16)` (signed, no
/// leading zeros). Mirrors vanilla `Crypt.digestData` + its caller.
pub fn server_hash(server_id: &str, shared_secret: &[u8], public_key_der: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(server_id.as_bytes());
    h.update(shared_secret);
    h.update(public_key_der);
    java_hex_digest(h.finalize().into())
}

/// Java `BigInteger(bytes).toString(16)` for a 20-byte digest.
fn java_hex_digest(mut d: [u8; 20]) -> String {
    let negative = d[0] & 0x80 != 0;
    if negative {
        // Two's complement negation.
        let mut carry = true;
        for b in d.iter_mut().rev() {
            *b = !*b;
            if carry {
                let (v, c) = b.overflowing_add(1);
                *b = v;
                carry = c;
            }
        }
    }
    let mut s = String::with_capacity(41);
    if negative {
        s.push('-');
    }
    let hex: String = d.iter().map(|b| format!("{b:02x}")).collect();
    let trimmed = hex.trim_start_matches('0');
    s.push_str(if trimmed.is_empty() { "0" } else { trimmed });
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha1_digest(s: &str) -> String {
        java_hex_digest(Sha1::digest(s.as_bytes()).into())
    }

    #[test]
    fn minecraft_hex_digest() {
        // Well-known reference values for Minecraft's signed SHA-1 digest.
        assert_eq!(
            sha1_digest("Notch"),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            sha1_digest("jeb_"),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            sha1_digest("simon"),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
        assert_eq!(server_hash("", b"Not", b"ch"), sha1_digest("Notch"));
    }

    #[test]
    fn cfb8_known_vector() {
        // NIST SP 800-38A, F.3.7 CFB8-AES128.Encrypt (key and IV differ there,
        // so drive the cipher directly).
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c");
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f");
        let pt: [u8; 18] = hex("6bc1bee22e409f96e93d7e117393172aae2d");
        let ct: [u8; 18] = hex("3b79424c9c0dd436bace9e0ed4586a4f32b9");
        let mut c = Cfb8 {
            cipher: Aes128::new(&key.into()),
            iv,
        };
        let mut buf = pt;
        // Uneven chunks: CFB8 is a byte stream.
        let (a, b) = buf.split_at_mut(5);
        c.encrypt(a);
        c.encrypt(b);
        assert_eq!(buf, ct);
        let mut d = Cfb8 {
            cipher: Aes128::new(&key.into()),
            iv,
        };
        d.decrypt(&mut buf);
        assert_eq!(buf, pt);
    }

    #[test]
    fn cfb8_roundtrip_shared_secret() {
        let secret = [7u8; 16];
        let (mut e, mut d) = (Cfb8::new(&secret), Cfb8::new(&secret));
        let mut data: Vec<u8> = (0..1000u32).map(|i| (i * 31) as u8).collect();
        let orig = data.clone();
        e.encrypt(&mut data);
        assert_ne!(data, orig);
        for chunk in data.chunks_mut(37) {
            d.decrypt(chunk);
        }
        assert_eq!(data, orig);
    }

    fn hex<const N: usize>(s: &str) -> [u8; N] {
        let mut out = [0u8; N];
        for (i, o) in out.iter_mut().enumerate() {
            *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }
}
