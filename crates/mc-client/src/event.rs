use mc_protocol::packets::GameMode;
use mc_protocol::{ProtocolVersion, State};

/// High-level things that happened to the bot. Delivered to [`crate::Handler::on_event`]
/// inline on the bot's task: no channels, no allocation for most events.
#[derive(Debug, Clone)]
pub enum Event<'a> {
    /// The login key exchange finished; traffic is encrypted from here on.
    /// `authenticated`: the session server was told about the join
    /// (online-mode server).
    EncryptionEnabled {
        authenticated: bool,
    },
    /// Login finished; the server accepted us.
    LoggedIn {
        version: ProtocolVersion,
        uuid: u128,
        name: &'a str,
    },
    /// Configuration phase finished; entering play.
    Configured,
    /// Play `login` received: we are in the world.
    Joined {
        entity_id: i32,
        dimension: &'a str,
        game_mode: GameMode,
    },
    /// Server moved us (initial spawn, teleports, corrections).
    Teleported {
        pos: [f64; 3],
        yaw: f32,
        pitch: f32,
    },
    /// First position after join/respawn: the bot is fully spawned and ticking.
    Spawned,
    Health {
        health: f32,
        food: i32,
        saturation: f32,
    },
    Died,
    Respawned {
        dimension: &'a str,
    },
    /// System chat / command feedback / action bar (`overlay`).
    SystemChat {
        text: &'a str,
        overlay: bool,
    },
    /// Server asked us to re-enter the configuration phase.
    Reconfiguring,
}

/// A raw packet as received, for plugins that want packets the client does not
/// model yet. `payload` excludes the packet id.
#[derive(Debug, Clone, Copy)]
pub struct RawPacket<'a> {
    pub state: State,
    pub id: i32,
    /// Mojang packet name (`minecraft:keep_alive`), or `"unknown"`.
    pub name: &'static str,
    pub payload: &'a [u8],
}
