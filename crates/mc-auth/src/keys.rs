//! RSA: the login key exchange and the profile key pair for signed chat.

use crate::{time, Error};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use rand_core::{OsRng, RngCore};
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePublicKey};
use rsa::signature::{SignatureEncoding, Signer};
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey};
use serde_json::{json, Value};

/// Result of the client side of the login key exchange.
pub struct KeyExchange {
    /// The AES key (and IV) for both directions.
    pub shared_secret: [u8; 16],
    pub encrypted_secret: Vec<u8>,
    pub encrypted_challenge: Vec<u8>,
}

/// Vanilla `ClientHandshakePacketListenerImpl.handleHello`: a random 128-bit
/// AES key, then the key and the server's challenge each RSA-encrypted
/// (PKCS#1 v1.5) with the server's public key (X.509 DER).
pub fn key_exchange(server_public_key_der: &[u8], challenge: &[u8]) -> Result<KeyExchange, Error> {
    let pk = RsaPublicKey::from_public_key_der(server_public_key_der)
        .map_err(|e| Error::Crypto(format!("server public key: {e}")))?;
    let mut shared_secret = [0u8; 16];
    OsRng.fill_bytes(&mut shared_secret);
    let enc = |data: &[u8]| {
        pk.encrypt(&mut OsRng, Pkcs1v15Encrypt, data)
            .map_err(|e| Error::Crypto(e.to_string()))
    };
    Ok(KeyExchange {
        shared_secret,
        encrypted_secret: enc(&shared_secret)?,
        encrypted_challenge: enc(challenge)?,
    })
}

/// The Mojang-issued key pair for signed chat (`POST /player/certificates`).
#[derive(Clone)]
pub struct ProfileKeys {
    private_key: RsaPrivateKey,
    private_der: Vec<u8>,
    /// X.509 `SubjectPublicKeyInfo` DER, as sent in `chat_session_update`.
    pub public_key_der: Vec<u8>,
    /// `publicKeySignatureV2`: Mojang's signature over
    /// `profile uuid || expires_at (ms) || public_key_der`.
    pub signature_v2: Vec<u8>,
    /// Epoch milliseconds.
    pub expires_at: i64,
    /// Epoch milliseconds after which vanilla fetches a new pair.
    pub refreshed_after: i64,
}

impl std::fmt::Debug for ProfileKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileKeys")
            .field("expires_at", &time::format_rfc3339_millis(self.expires_at))
            .field(
                "public_key_der",
                &format!("{} bytes", self.public_key_der.len()),
            )
            .finish_non_exhaustive()
    }
}

impl ProfileKeys {
    /// Parse the `/player/certificates` response. Despite the "RSA PRIVATE KEY"
    /// PEM labels, Mojang sends PKCS#8 and X.509 bodies (vanilla `Crypt`
    /// parses them that way); PKCS#1 is accepted too.
    pub fn from_certificates_json(j: &Value) -> Result<Self, Error> {
        let field = |v: &Value, name: &str| -> Result<String, Error> {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| Error::Services(format!("certificates without {name}")))
        };
        let private_der = pem_body(&field(&j["keyPair"]["privateKey"], "privateKey")?)?;
        let public_der = pem_body(&field(&j["keyPair"]["publicKey"], "publicKey")?)?;
        let signature_v2 = B64
            .decode(field(&j["publicKeySignatureV2"], "publicKeySignatureV2")?)
            .map_err(|e| Error::Crypto(format!("key signature: {e}")))?;
        let expires_at = time::parse_rfc3339_millis(&field(&j["expiresAt"], "expiresAt")?)
            .ok_or_else(|| Error::Services("bad expiresAt".into()))?;
        let refreshed_after = j["refreshedAfter"]
            .as_str()
            .and_then(time::parse_rfc3339_millis)
            .unwrap_or(expires_at - 8 * 3600 * 1000);
        Self::from_parts(
            &private_der,
            &public_der,
            signature_v2,
            expires_at,
            refreshed_after,
        )
    }

    fn from_parts(
        private_der: &[u8],
        public_der: &[u8],
        signature_v2: Vec<u8>,
        expires_at: i64,
        refreshed_after: i64,
    ) -> Result<Self, Error> {
        let private_key = RsaPrivateKey::from_pkcs8_der(private_der)
            .or_else(|_| RsaPrivateKey::from_pkcs1_der(private_der))
            .map_err(|e| Error::Crypto(format!("profile private key: {e}")))?;
        let public = RsaPublicKey::from_public_key_der(public_der)
            .or_else(|_| RsaPublicKey::from_pkcs1_der(public_der))
            .map_err(|e| Error::Crypto(format!("profile public key: {e}")))?;
        let public_key_der = public
            .to_public_key_der()
            .map_err(|e| Error::Crypto(e.to_string()))?
            .into_vec();
        Ok(Self {
            private_key,
            private_der: private_der.to_vec(),
            public_key_der,
            signature_v2,
            expires_at,
            refreshed_after,
        })
    }

    /// Expired (or within `margin_ms` of expiring).
    pub fn expired(&self, margin_ms: i64) -> bool {
        time::now_millis() + margin_ms >= self.expires_at
    }

    /// Past `refreshedAfter`: vanilla would fetch a new pair now.
    pub fn should_refresh(&self) -> bool {
        time::now_millis() >= self.refreshed_after
    }

    /// `SHA256withRSA` signature with the profile private key (what vanilla
    /// signs chat messages with).
    pub fn sign(&self, data: &[u8]) -> Vec<u8> {
        SigningKey::<sha2::Sha256>::new(self.private_key.clone())
            .sign(data)
            .to_vec()
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "private_key": B64.encode(&self.private_der),
            "public_key": B64.encode(&self.public_key_der),
            "signature_v2": B64.encode(&self.signature_v2),
            "expires_at": self.expires_at,
            "refreshed_after": self.refreshed_after,
        })
    }

    pub(crate) fn from_json(j: &Value) -> Result<Self, Error> {
        let b = |k: &str| -> Result<Vec<u8>, Error> {
            B64.decode(j[k].as_str().unwrap_or(""))
                .map_err(|e| Error::Store(format!("{k}: {e}")))
        };
        let i = |k: &str| {
            j[k].as_i64()
                .ok_or_else(|| Error::Store(format!("missing {k}")))
        };
        Self::from_parts(
            &b("private_key")?,
            &b("public_key")?,
            b("signature_v2")?,
            i("expires_at")?,
            i("refreshed_after")?,
        )
    }
}

/// Base64 body of a PEM block (header/footer lines dropped, any label).
fn pem_body(pem: &str) -> Result<Vec<u8>, Error> {
    let b64: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .flat_map(|l| l.chars().filter(|c| !c.is_whitespace()))
        .collect();
    B64.decode(b64)
        .map_err(|e| Error::Crypto(format!("bad PEM: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::EncodePrivateKey;
    use rsa::traits::PublicKeyParts;

    fn test_key() -> RsaPrivateKey {
        // Small key: these tests check plumbing, not strength.
        RsaPrivateKey::new(&mut OsRng, 1024).unwrap()
    }

    #[test]
    fn key_exchange_decrypts() {
        let sk = test_key();
        let der = sk.to_public_key().to_public_key_der().unwrap();
        let kx = key_exchange(der.as_bytes(), &[1, 2, 3, 4]).unwrap();
        assert_eq!(kx.encrypted_secret.len(), sk.size());
        let secret = sk.decrypt(Pkcs1v15Encrypt, &kx.encrypted_secret).unwrap();
        assert_eq!(secret, kx.shared_secret);
        let ch = sk
            .decrypt(Pkcs1v15Encrypt, &kx.encrypted_challenge)
            .unwrap();
        assert_eq!(ch, [1, 2, 3, 4]);
    }

    #[test]
    fn certificates_parse_and_cache_roundtrip() {
        let sk = test_key();
        let priv_pem = format!(
            "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----\n",
            B64.encode(sk.to_pkcs8_der().unwrap().as_bytes())
        );
        let pub_pem = format!(
            "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            B64.encode(sk.to_public_key().to_public_key_der().unwrap().as_bytes())
        );
        let j = json!({
            "keyPair": { "privateKey": priv_pem, "publicKey": pub_pem },
            "publicKeySignature": B64.encode([1u8; 8]),
            "publicKeySignatureV2": B64.encode([2u8; 8]),
            "expiresAt": "2030-01-02T03:04:05.678901Z",
            "refreshedAfter": "2030-01-01T19:04:05.678901Z",
        });
        let k = ProfileKeys::from_certificates_json(&j).unwrap();
        assert_eq!(k.signature_v2, [2u8; 8]);
        assert_eq!(
            k.expires_at,
            time::parse_rfc3339_millis("2030-01-02T03:04:05.678Z").unwrap()
        );
        assert!(!k.expired(0));
        let k2 = ProfileKeys::from_json(&k.to_json()).unwrap();
        assert_eq!(k2.public_key_der, k.public_key_der);
        assert_eq!(k2.refreshed_after, k.refreshed_after);

        // Signatures verify with the public key.
        use rsa::pkcs1v15::VerifyingKey;
        use rsa::signature::Verifier;
        let sig = k.sign(b"hello");
        let vk = VerifyingKey::<sha2::Sha256>::new(
            RsaPublicKey::from_public_key_der(&k.public_key_der).unwrap(),
        );
        vk.verify(
            b"hello",
            &rsa::pkcs1v15::Signature::try_from(&sig[..]).unwrap(),
        )
        .unwrap();
    }
}
