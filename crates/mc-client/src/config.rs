use mc_auth::Session;
use mc_entity::EntityHub;
use mc_protocol::packets::ClientInformation;
use mc_protocol::ProtocolVersion;
use mc_world::WorldHub;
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

/// World (chunk) storage settings.
#[derive(Clone)]
pub struct WorldConfig {
    /// Keep chunks at all. Off: chunk packets are acknowledged and dropped.
    pub enabled: bool,
    /// Also keep sky/block light (2 KiB per lit section, shared when equal).
    pub light: bool,
    /// Where worlds are shared. `None`: the process-wide
    /// [`WorldHub::global`], so every bot on the same server and dimension
    /// shares one store.
    pub hub: Option<Arc<WorldHub>>,
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            light: false,
            hub: None,
        }
    }
}

impl std::fmt::Debug for WorldConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldConfig")
            .field("enabled", &self.enabled)
            .field("light", &self.light)
            .field("private_hub", &self.hub.is_some())
            .finish()
    }
}

/// Entity tracking settings.
#[derive(Clone)]
pub struct EntityConfig {
    /// Track entities at all. Off: entity packets only raise events.
    pub enabled: bool,
    /// Where entity stores are shared. `None`: [`EntityHub::global`].
    pub hub: Option<Arc<EntityHub>>,
}

impl Default for EntityConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hub: None,
        }
    }
}

impl std::fmt::Debug for EntityConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityConfig")
            .field("enabled", &self.enabled)
            .field("private_hub", &self.hub.is_some())
            .finish()
    }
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
    pub world: WorldConfig,
    pub entities: EntityConfig,
    /// Simulate vanilla player movement (gravity, collisions, walking).
    /// Needs world storage. Off: the bot stands still where the server put
    /// it and only sends the position reminder.
    pub physics: bool,
    /// Pathfinding limits for [`crate::Bot::goto`] (max drop, search
    /// size, water, ladders, ...).
    pub path: mc_path::Config,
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
            world: WorldConfig::default(),
            entities: EntityConfig::default(),
            physics: true,
            path: mc_path::Config::default(),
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
