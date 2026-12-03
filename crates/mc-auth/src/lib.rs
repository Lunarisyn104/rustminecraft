//! Minecraft: Java Edition authentication for bots.
//!
//! The chain is the one the vanilla launcher uses:
//!
//! 1. **Microsoft account** ([`msa`]): OAuth device-code login, then refresh
//!    tokens kept in an [`AccountStore`] so the user signs in once.
//! 2. **Xbox Live** ([`xbox`]): user token, then an XSTS token for
//!    `rp://api.minecraftservices.com/`.
//! 3. **Minecraft services** ([`services`]): `login_with_xbox` gives the game
//!    access token; then the profile (UUID + name) and the profile key pair
//!    used for signed chat.
//! 4. **Joining a server**: [`keys::key_exchange`] builds the encryption
//!    response and [`Session::join_server`] posts the server hash
//!    (`mc_protocol::crypt::server_hash`) to the session server.
//!
//! Every URL lives in [`Endpoints`], so tests can point the whole chain at a
//! local stub (see `examples/auth_stub.rs`).

pub mod http;
pub mod keys;
pub mod msa;
pub mod services;
pub mod store;
pub mod time;
pub mod xbox;

pub use keys::{key_exchange, KeyExchange, ProfileKeys};
pub use msa::{DeviceCode, MsaConfig, MsaFlow};
pub use store::{AccountStore, StoredAccount};

use std::fmt;
use std::sync::Arc;

#[derive(Debug)]
pub enum Error {
    /// Transport problem or unexpected response.
    Http(String),
    /// Microsoft OAuth error (`error` / `error_description`).
    Msa(String),
    /// Xbox Live refused (e.g. no Xbox profile, child account).
    Xbox(String),
    /// Signed in, but the account does not own Minecraft: Java Edition.
    NoMinecraft,
    /// Minecraft services or the session server refused.
    Services(String),
    /// The device code expired or was declined before sign-in finished.
    LoginAborted(String),
    /// No cached account with this name; run a device-code login first.
    UnknownAccount(String),
    /// Account cache could not be read or written.
    Store(String),
    /// RSA / key parsing problem.
    Crypto(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http(s) => write!(f, "http: {s}"),
            Error::Msa(s) => write!(f, "microsoft login: {s}"),
            Error::Xbox(s) => write!(f, "xbox live: {s}"),
            Error::NoMinecraft => f.write_str("this account does not own Minecraft: Java Edition"),
            Error::Services(s) => write!(f, "minecraft services: {s}"),
            Error::LoginAborted(s) => write!(f, "login aborted: {s}"),
            Error::UnknownAccount(s) => {
                write!(f, "no saved account {s:?}; log in with it first")
            }
            Error::Store(s) => write!(f, "account cache: {s}"),
            Error::Crypto(s) => write!(f, "crypto: {s}"),
        }
    }
}

impl std::error::Error for Error {}

/// Every remote endpoint used. [`Endpoints::production`] are the real ones;
/// [`Endpoints::with_base`] points all of them at one test server.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub live_device_code: String,
    pub live_token: String,
    pub azure_device_code: String,
    pub azure_token: String,
    pub xbox_user_auth: String,
    pub xsts_authorize: String,
    pub mc_login_with_xbox: String,
    pub mc_profile: String,
    pub mc_certificates: String,
    pub session_join: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self::production()
    }
}

impl Endpoints {
    pub fn production() -> Self {
        Self {
            live_device_code: "https://login.live.com/oauth20_connect.srf".into(),
            live_token: "https://login.live.com/oauth20_token.srf".into(),
            azure_device_code: "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode"
                .into(),
            azure_token: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token".into(),
            xbox_user_auth: "https://user.auth.xboxlive.com/user/authenticate".into(),
            xsts_authorize: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
            mc_login_with_xbox: "https://api.minecraftservices.com/authentication/login_with_xbox"
                .into(),
            mc_profile: "https://api.minecraftservices.com/minecraft/profile".into(),
            mc_certificates: "https://api.minecraftservices.com/player/certificates".into(),
            session_join: "https://sessionserver.mojang.com/session/minecraft/join".into(),
        }
    }

    /// The production paths, all on `base` (e.g. `http://127.0.0.1:8080`).
    pub fn with_base(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        let mut e = Self::production();
        for url in [
            &mut e.live_device_code,
            &mut e.live_token,
            &mut e.azure_device_code,
            &mut e.azure_token,
            &mut e.xbox_user_auth,
            &mut e.xsts_authorize,
            &mut e.mc_login_with_xbox,
            &mut e.mc_profile,
            &mut e.mc_certificates,
            &mut e.session_join,
        ] {
            let path_start = url[8..].find('/').map_or(url.len(), |i| i + 8);
            *url = format!("{base}{}", &url[path_start..]);
        }
        e
    }
}

/// An authenticated Minecraft session: what a bot needs to join
/// online-mode servers. Cheap to share between tasks via `Arc`.
#[derive(Debug)]
pub struct Session {
    pub name: String,
    pub uuid: u128,
    pub access_token: String,
    /// Access token expiry (unix seconds).
    pub expires_at: u64,
    /// Profile key pair for signed chat; `None` if the services did not
    /// provide one (then the bot simply has no chat session, like vanilla).
    pub keys: Option<Arc<ProfileKeys>>,
    pub endpoints: Arc<Endpoints>,
}

impl Session {
    /// Tell the session server we are joining (vanilla
    /// `ClientHandshakePacketListenerImpl.authenticateServer`).
    pub async fn join_server(&self, server_hash: &str) -> Result<(), Error> {
        services::join_server(&self.endpoints, &self.access_token, self.uuid, server_hash).await
    }
}

/// A random (version 4) UUID, e.g. a chat session id.
pub fn random_uuid() -> u128 {
    use rand_core::RngCore;
    let mut b = [0u8; 16];
    rand_core::OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    u128::from_be_bytes(b)
}

/// Undashed lowercase hex, as the Mojang APIs write UUIDs.
pub fn uuid_simple(u: u128) -> String {
    format!("{u:032x}")
}

/// Parse a UUID with or without dashes.
pub fn parse_uuid(s: &str) -> Option<u128> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    if hex.len() != 32 {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_with_base() {
        let e = Endpoints::with_base("http://127.0.0.1:9000/");
        assert_eq!(
            e.session_join,
            "http://127.0.0.1:9000/session/minecraft/join"
        );
        assert_eq!(
            e.azure_device_code,
            "http://127.0.0.1:9000/consumers/oauth2/v2.0/devicecode"
        );
        assert_eq!(e.live_token, "http://127.0.0.1:9000/oauth20_token.srf");
    }

    #[test]
    fn uuids() {
        let u = 0x069a79f444e94726a5befca90e38aaf5u128;
        assert_eq!(uuid_simple(u), "069a79f444e94726a5befca90e38aaf5");
        assert_eq!(parse_uuid("069a79f4-44e9-4726-a5be-fca90e38aaf5"), Some(u));
        assert_eq!(parse_uuid("069a79f444e94726a5befca90e38aaf5"), Some(u));
        assert_eq!(parse_uuid("nope"), None);
    }
}
