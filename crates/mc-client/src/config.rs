use mc_auth::Session;
use mc_protocol::packets::ClientInformation;
use mc_protocol::ProtocolVersion;
use std::sync::Arc;
use std::time::Duration;

/// How to answer server resource packs. Bots never download them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourcePackPolicy {
    /// Report accepted -> downloaded -> loaded, like a client that has the pack.
    Pretend,
    /// Decline (servers that require the pack will kick).
    Decline,
}

#[derive(Debug, Clone)]
pub struct BotConfig {
    /// Host name sent in the handshake (and used to connect).
    pub host: String,
    pub port: u16,
    pub username: String,
    /// Authenticated Microsoft/Minecraft session for online-mode servers.
    /// `None` = offline account (offline-mode servers only).
    pub session: Option<Arc<Session>>,
    /// `None` = detect from the server's status response.
    pub version: Option<ProtocolVersion>,
    /// Sent during configuration. A small view distance keeps RAM low.
    pub client_info: ClientInformation,
    /// `minecraft:brand` payload; `None` sends nothing.
    pub brand: Option<String>,
    pub resource_packs: ResourcePackPolicy,
    /// Send `perform_respawn` automatically after dying.
    pub auto_respawn: bool,
    /// Answer to chunk batches: how many chunks per tick we want.
    pub chunks_per_tick: f32,
    /// Disconnect if the server is silent for this long (vanilla: 30s).
    pub read_timeout: Duration,
    pub connect_timeout: Duration,
}

impl BotConfig {
    pub fn new(host: impl Into<String>, port: u16, username: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            port,
            username: username.into(),
            session: None,
            version: None,
            client_info: ClientInformation::default(),
            brand: Some("vanilla".into()),
            resource_packs: ResourcePackPolicy::Pretend,
            auto_respawn: true,
            chunks_per_tick: 10.0,
            read_timeout: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
        }
    }

    /// A bot that logs in with an authenticated account (username and UUID
    /// come from the Minecraft profile).
    pub fn online(host: impl Into<String>, port: u16, session: Arc<Session>) -> Self {
        let mut c = Self::new(host, port, session.name.clone());
        c.session = Some(session);
        c
    }
}
