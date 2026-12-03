//! [`Bot`]: per-bot state plus the control API handed to handlers/plugins.

use crate::config::BotConfig;
use crate::players::{PlayerList, Scoreboard};
use crate::registry::{DimensionType, Registries};
use mc_entity::{EntitiesRead, Entity, EntityView};
use mc_physics::{Input, PlayerPhysics};
use mc_protocol::entity_data::DataEntry;
use mc_protocol::frame::FrameEncoder;
use mc_protocol::packets::{self, GameMode};
use mc_protocol::{
    write_body, BlockPos, ConfigSb, PacketKind, PlaySb, ProtocolVersion, State, UnsupportedPacket,
    Writer,
};
use mc_world::WorldView;

/// Outgoing packet path: one reusable body buffer + the wire buffer that the
/// connection flushes after every event-loop iteration.
pub(crate) struct Outgoing {
    body: Vec<u8>,
    pub(crate) wire: Vec<u8>,
    pub(crate) enc: FrameEncoder,
}

impl Outgoing {
    fn new() -> Self {
        Self {
            body: Vec::with_capacity(256),
            wire: Vec::with_capacity(512),
            enc: FrameEncoder::new(),
        }
    }

    pub(crate) fn send<K: PacketKind>(
        &mut self,
        v: ProtocolVersion,
        kind: K,
        payload: impl FnOnce(&mut Writer),
    ) -> Result<(), UnsupportedPacket> {
        write_body(&mut self.body, v, kind, payload)?;
        // Encoding only fails for > 2 MiB packets, which the bot never builds.
        self.enc
            .encode(&self.body, &mut self.wire)
            .expect("serverbound packet too large");
        if self.body.capacity() > 16 * 1024 {
            self.body = Vec::with_capacity(256);
        }
        Ok(())
    }
}

/// The bot's view of itself. Kept deliberately small: world, entities and
/// inventory live in their own (shared) stores in later features.
#[derive(Debug, Clone)]
pub struct PlayerState {
    pub uuid: u128,
    pub entity_id: i32,
    pub dimension: String,
    pub dimension_type: DimensionType,
    pub game_mode: GameMode,
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    /// Last velocity the server set (`set_entity_motion` for our own id).
    pub velocity: [f64; 3],
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            uuid: 0,
            entity_id: 0,
            dimension: String::new(),
            dimension_type: DimensionType::vanilla("minecraft:overworld"),
            game_mode: GameMode::Survival,
            pos: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
            velocity: [0.0; 3],
            health: 20.0,
            food: 20,
            saturation: 5.0,
        }
    }
}

pub struct Bot {
    pub(crate) cfg: BotConfig,
    pub(crate) version: ProtocolVersion,
    pub(crate) state: State,
    pub(crate) out: Outgoing,
    pub(crate) player: PlayerState,
    pub(crate) registries: Registries,
    /// Waiting for the first position after join/respawn.
    pub(crate) awaiting_spawn: bool,
    pub(crate) spawned: bool,
    pub(crate) dead: bool,
    pub(crate) ticks_since_move: u32,
    pub(crate) ticks_since_join: u32,
    pub(crate) seen_chunk_batch: bool,
    pub(crate) pending_teleports: Vec<i32>,
    pub(crate) tick_count: u64,
    pub(crate) quit: bool,
    pub(crate) pending_compression: Option<i32>,
    /// Encryption request waiting for the (async) key exchange.
    pub(crate) pending_encryption: Option<EncryptionRequest>,
    /// Chat session announced with `chat_session_update` (F9 signs with it).
    pub(crate) chat_session: Option<u128>,
    /// This bot's handle on the shared world of its current dimension.
    pub(crate) world: Option<WorldView>,
    /// This bot's handle on the shared entities of its current dimension.
    pub(crate) entities: Option<EntityView>,
    /// Synced data of the bot's own player entity.
    pub(crate) self_data: Vec<DataEntry>,
    pub(crate) players: PlayerList,
    pub(crate) scoreboard: Scoreboard,
    /// Vanilla player movement (F5).
    pub(crate) phys: PlayerPhysics,
    /// What the server last heard about our movement.
    pub(crate) sync: MoveSync,
    /// Pathfinding and path following (F6), while navigating.
    pub(crate) nav: Option<Box<crate::nav::Nav>>,
    /// Inventory, open container, recipe property sets (F7).
    pub(crate) invs: crate::inv::InvState,
}

/// `LocalPlayer`'s "last sent" fields: what decides which movement packets
/// a tick sends.
#[derive(Debug, Clone, Default)]
pub(crate) struct MoveSync {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub horizontal_collision: bool,
    pub position_reminder: u32,
    pub sprinting: bool,
    pub shift: bool,
    pub input: Input,
}

/// Owned copy of the server's encryption request.
pub(crate) struct EncryptionRequest {
    pub server_id: String,
    pub public_key: Vec<u8>,
    pub challenge: Vec<u8>,
    pub should_authenticate: bool,
}

impl Bot {
    pub(crate) fn new(cfg: BotConfig, version: ProtocolVersion) -> Self {
        Self {
            cfg,
            version,
            state: State::Handshake,
            out: Outgoing::new(),
            player: PlayerState::default(),
            registries: Registries::default(),
            awaiting_spawn: false,
            spawned: false,
            dead: false,
            ticks_since_move: 0,
            ticks_since_join: 0,
            seen_chunk_batch: false,
            pending_teleports: Vec::new(),
            tick_count: 0,
            quit: false,
            pending_compression: None,
            pending_encryption: None,
            chat_session: None,
            world: None,
            entities: None,
            self_data: Vec::new(),
            players: PlayerList::default(),
            scoreboard: Scoreboard::default(),
            phys: PlayerPhysics::new(version),
            sync: MoveSync::default(),
            nav: None,
            invs: Default::default(),
        }
    }

    // ------------------------------------------------------------ queries

    pub fn version(&self) -> ProtocolVersion {
        self.version
    }
    pub fn username(&self) -> &str {
        &self.cfg.username
    }
    pub fn config(&self) -> &BotConfig {
        &self.cfg
    }
    /// The authenticated session, if the bot uses an online account.
    pub fn session(&self) -> Option<&mc_auth::Session> {
        self.cfg.session.as_deref()
    }
    /// Id of the chat session announced to the server (online accounts with
    /// profile keys only).
    pub fn chat_session_id(&self) -> Option<u128> {
        self.chat_session
    }
    pub fn state(&self) -> State {
        self.state
    }
    pub fn player(&self) -> &PlayerState {
        &self.player
    }
    pub fn position(&self) -> [f64; 3] {
        self.player.pos
    }
    pub fn registries(&self) -> &Registries {
        &self.registries
    }
    /// In the world, position known, ticking.
    pub fn is_spawned(&self) -> bool {
        self.spawned
    }
    pub fn is_dead(&self) -> bool {
        self.dead
    }
    /// Client ticks since joining (20 per second).
    pub fn ticks(&self) -> u64 {
        self.tick_count
    }

    // ------------------------------------------------------------ world

    /// The block-state registry of the connected version.
    pub fn blocks(&self) -> mc_data::Blocks {
        mc_data::Blocks::of(self.version)
    }

    /// The bot's view of the (shared) world of its current dimension.
    /// `None` before joining or when world storage is disabled.
    pub fn world(&self) -> Option<&WorldView> {
        self.world.as_ref()
    }

    /// Block state id at a position, if that chunk is loaded.
    pub fn block_state(&self, pos: BlockPos) -> Option<u32> {
        self.world.as_ref()?.block_state(pos)
    }

    /// Block state (name, properties, shapes, ...) at a position.
    pub fn block(&self, pos: BlockPos) -> Option<mc_data::BlockState> {
        self.blocks().state(self.block_state(pos)?)
    }

    /// Biome name at a position, if that chunk is loaded.
    pub fn biome(&self, pos: BlockPos) -> Option<&str> {
        let id = self.world.as_ref()?.biome(pos)?;
        self.registries.name("minecraft:worldgen/biome", id as i32)
    }

    // ------------------------------------------------------------ entities

    /// The entity type registry of the connected version.
    pub fn entity_types(&self) -> mc_data::EntityTypes {
        mc_data::EntityTypes::of(self.version)
    }

    /// The bot's handle on the shared entity store of its dimension. `None`
    /// before joining or when entity tracking is disabled.
    pub fn entity_view(&self) -> Option<&EntityView> {
        self.entities.as_ref()
    }

    /// Read-locked access to the entities this bot tracks: use it for many
    /// lookups at once. Do not hold it across `.await`s.
    pub fn entities(&self) -> Option<EntitiesRead<'_>> {
        Some(self.entities.as_ref()?.read())
    }

    /// Copy of a tracked entity.
    pub fn entity(&self, id: i32) -> Option<Entity> {
        self.entities.as_ref()?.get(id)
    }

    /// Copy of the tracked entity closest to the bot that matches `filter`.
    pub fn nearest_entity(&self, filter: impl FnMut(&Entity) -> bool) -> Option<Entity> {
        self.entities()?.nearest(self.player.pos, filter).cloned()
    }

    /// Synced data of the bot's own entity (flags, pose, absorption, ...).
    pub fn self_data(&self) -> &[DataEntry] {
        &self.self_data
    }

    /// The tab list.
    pub fn players(&self) -> &PlayerList {
        &self.players
    }

    /// Teams, objectives and scores.
    pub fn scoreboard(&self) -> &Scoreboard {
        &self.scoreboard
    }

    // ------------------------------------------------------------ actions

    /// Send any play packet; `payload` writes the fields after the id.
    /// This is the escape hatch plugins use for packets without a typed API.
    pub fn send_play(
        &mut self,
        kind: PlaySb,
        payload: impl FnOnce(&mut Writer),
    ) -> Result<(), UnsupportedPacket> {
        self.out.send(self.version, kind, payload)
    }

    /// Send any configuration-phase packet.
    pub fn send_config(
        &mut self,
        kind: ConfigSb,
        payload: impl FnOnce(&mut Writer),
    ) -> Result<(), UnsupportedPacket> {
        self.out.send(self.version, kind, payload)
    }

    /// Run a command without the leading slash (unsigned, works on
    /// offline-mode servers and for commands without signed arguments).
    pub fn command(&mut self, command: &str) -> Result<(), UnsupportedPacket> {
        let cmd = command.strip_prefix('/').unwrap_or(command);
        self.send_play(PlaySb::ChatCommand, |w| {
            w.str(cmd);
        })
    }

    /// Ask to respawn (after death).
    pub fn respawn(&mut self) -> Result<(), UnsupportedPacket> {
        self.send_play(PlaySb::ClientCommand, |w| {
            w.var_i32(packets::CLIENT_COMMAND_PERFORM_RESPAWN);
        })
    }

    /// Turn the head. With physics on, the rotation goes out with the next
    /// tick's movement packet (like vanilla); without, a rotation packet is
    /// sent right away.
    pub fn look(&mut self, yaw: f32, pitch: f32) -> Result<(), UnsupportedPacket> {
        self.player.yaw = yaw;
        self.player.pitch = pitch.clamp(-90.0, 90.0);
        self.phys.yaw = self.player.yaw;
        self.phys.pitch = self.player.pitch;
        if self.physics_active() {
            return Ok(());
        }
        let (v, p) = (self.version, self.player.clone());
        self.out.send(v, PlaySb::MovePlayerRot, |w| {
            w.f32(p.yaw).f32(p.pitch);
            packets::encode_move_flags(w, v, p.on_ground, false);
        })
    }

    /// Turn to look at a point (eye height taken into account).
    pub fn look_at(&mut self, target: [f64; 3]) -> Result<(), UnsupportedPacket> {
        let eye = self.phys.eye_y();
        let p = self.player.pos;
        let (dx, dy, dz) = (target[0] - p[0], target[1] - eye, target[2] - p[2]);
        let h = (dx * dx + dz * dz).sqrt();
        let yaw = (dz.atan2(dx).to_degrees() - 90.0) as f32;
        let pitch = (-(dy.atan2(h).to_degrees())) as f32;
        self.look(yaw, pitch)
    }

    // ------------------------------------------------------------ movement

    /// Movement keys held from the next tick on (forward, jump, sneak, ...).
    /// They stay held until changed.
    pub fn controls(&self) -> Input {
        self.phys.input
    }

    pub fn set_controls(&mut self, input: Input) {
        self.phys.input = input;
    }

    /// Change held keys in place: `bot.controls_mut().forward = true`.
    pub fn controls_mut(&mut self) -> &mut Input {
        &mut self.phys.input
    }

    /// Release every movement key.
    pub fn stop_moving(&mut self) {
        self.phys.input = Input::default();
    }

    /// The bot's movement state (velocity, collisions, pose, abilities,
    /// attributes, effects).
    pub fn physics(&self) -> &PlayerPhysics {
        &self.phys
    }

    /// Whether this bot simulates its own movement: physics enabled in the
    /// config and a world to collide with.
    pub fn physics_active(&self) -> bool {
        self.cfg.physics && self.world.is_some()
    }

    // ------------------------------------------------------------ navigation

    /// Walk to a goal (F6). The bot plans a path and follows it with key
    /// presses from the next tick on, overriding [`Bot::set_controls`]
    /// while it does; [`Event::NavigationArrived`] or
    /// [`Event::NavigationFailed`] tells how it ended. Replaces any
    /// current navigation. Needs physics (and with it world storage).
    ///
    /// [`Event::NavigationArrived`]: crate::Event::NavigationArrived
    /// [`Event::NavigationFailed`]: crate::Event::NavigationFailed
    pub fn goto(&mut self, goal: mc_path::Goal) {
        self.nav = Some(Box::new(crate::nav::Nav {
            nav: mc_path::Navigator::new(goal, self.cfg.path.clone()),
            follow: None,
        }));
    }

    /// Keep within `range` blocks of an entity, re-planning as it moves,
    /// until [`Bot::stop_navigation`]. Fails with
    /// [`mc_path::Failure::NoPath`] once the entity is no longer tracked.
    pub fn follow(&mut self, entity_id: i32, range: f32) {
        let at = self
            .entity(entity_id)
            .map(|e| e.pos)
            .unwrap_or(self.player.pos)
            .map(|c| c.floor() as i32);
        self.nav = Some(Box::new(crate::nav::Nav {
            nav: mc_path::Navigator::new(
                mc_path::Goal::Near {
                    pos: at,
                    radius: range,
                },
                self.cfg.path.clone(),
            ),
            follow: Some(crate::nav::Follow {
                id: entity_id,
                range,
                at,
                retry_at: 0,
            }),
        }));
    }

    /// Stop navigating and release every movement key.
    pub fn stop_navigation(&mut self) {
        if self.nav.take().is_some() {
            self.stop_moving();
        }
    }

    /// The current navigation: status, path, counters.
    pub fn navigation(&self) -> Option<&mc_path::Navigator> {
        self.nav.as_ref().map(|n| &n.nav)
    }

    /// Navigating (or following) right now.
    pub fn is_navigating(&self) -> bool {
        self.nav.is_some()
    }

    /// Close the connection after flushing queued packets.
    pub fn disconnect(&mut self) {
        self.quit = true;
    }

    // ------------------------------------------------------------ internals

    pub(crate) fn send_position(&mut self, with_rot: bool) -> Result<(), UnsupportedPacket> {
        self.send_position_with(with_rot, self.player.on_ground)
    }

    pub(crate) fn send_position_with(
        &mut self,
        with_rot: bool,
        on_ground: bool,
    ) -> Result<(), UnsupportedPacket> {
        let (v, p) = (self.version, &self.player);
        let (pos, yaw, pitch) = (p.pos, p.yaw, p.pitch);
        self.ticks_since_move = 0;
        let kind = if with_rot {
            PlaySb::MovePlayerPosRot
        } else {
            PlaySb::MovePlayerPos
        };
        self.out.send(v, kind, |w| {
            w.f64(pos[0]).f64(pos[1]).f64(pos[2]);
            if with_rot {
                w.f32(yaw).f32(pitch);
            }
            packets::encode_move_flags(w, v, on_ground, false);
        })
    }
}
