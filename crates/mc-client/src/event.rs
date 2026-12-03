use mc_data::EntityType;
use mc_protocol::packets::GameMode;
use mc_protocol::{BlockPos, ProtocolVersion, State};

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
    /// A chunk column arrived (`level_chunk_with_light`).
    ChunkLoaded {
        x: i32,
        z: i32,
    },
    /// The server told us to forget a chunk column.
    ChunkUnloaded {
        x: i32,
        z: i32,
    },
    /// A block changed (`block_update` / `section_blocks_update`). `old` is
    /// the state in the shared world before the update; it equals `new` when
    /// another bot sharing the world already applied the same change.
    BlockChanged {
        pos: BlockPos,
        old: u32,
        new: u32,
    },
    /// Block entity data (signs, chests, ...) arrived for a position.
    BlockEntityChanged {
        pos: BlockPos,
    },
    /// Break-progress animation of another player (`stage` 0..=9, other
    /// values: stopped).
    BlockBreakProgress {
        entity_id: i32,
        pos: BlockPos,
        stage: u8,
    },
    /// An entity started being tracked (`add_entity`, `add_experience_orb`).
    /// Its state is in [`crate::Bot::entity`].
    EntitySpawned {
        id: i32,
        kind: EntityType,
    },
    /// An entity is no longer tracked (`remove_entities`).
    EntityRemoved {
        id: i32,
    },
    /// A tracked entity moved, turned or teleported. With several bots
    /// sharing the store, the position is updated by one of them (the
    /// entity's leader), so it can lag this event by the time other bots
    /// take to read the same packet.
    EntityMoved {
        id: i32,
    },
    /// Velocity of a tracked entity (`set_entity_motion`).
    EntityVelocity {
        id: i32,
        velocity: [f64; 3],
    },
    /// Synced data changed (`set_entity_data`): health, pose, flags, item...
    EntityDataChanged {
        id: i32,
    },
    /// Equipment changed (`set_equipment`).
    EntityEquipmentChanged {
        id: i32,
    },
    /// Vanilla entity status byte (`entity_event`: 2 hurt, 3 death, ...).
    EntityStatus {
        id: i32,
        status: i8,
    },
    /// `animate` (0 swing main hand, 2 wake up, 3 swing off hand, 4 critical
    /// hit, 5 magic critical hit) and 26.3 `swing_animation` (0 or 3).
    EntityAnimation {
        id: i32,
        action: u8,
    },
    /// Hurt animation (`hurt_animation`); `yaw` is the hit direction.
    EntityHurt {
        id: i32,
        yaw: f32,
    },
    /// An entity took damage (`damage_event`). `damage_type` is a
    /// `minecraft:damage_type` registry id.
    EntityDamaged {
        id: i32,
        damage_type: i32,
        cause: Option<i32>,
        direct: Option<i32>,
    },
    /// `collector` picked up `item` (`take_item_entity`).
    ItemPickedUp {
        item: i32,
        collector: i32,
        count: i32,
    },
    /// Riders of `vehicle` changed (`set_passengers`).
    PassengersChanged {
        vehicle: i32,
    },
    /// The bot's own velocity was set (knockback, explosions, launches).
    VelocityChanged {
        velocity: [f64; 3],
    },
    /// A player was added to the tab list.
    PlayerAdded {
        uuid: u128,
        name: &'a str,
    },
    /// A tab-list entry changed (game mode, latency, display name...).
    PlayerUpdated {
        uuid: u128,
    },
    PlayerRemoved {
        uuid: u128,
    },
    /// Navigation ([`crate::Bot::goto`]) reached its goal.
    NavigationArrived,
    /// Navigation ended without reaching its goal (or was cancelled by a
    /// death or dimension change).
    NavigationFailed {
        reason: mc_path::Failure,
    },
    /// A team was created, changed, removed or its members changed.
    TeamChanged {
        name: &'a str,
    },
    /// An objective was created, changed, removed or (re)displayed.
    ObjectiveChanged {
        name: &'a str,
    },
    /// A score was set or reset (`objective` `None`: every objective).
    ScoreChanged {
        owner: &'a str,
        objective: Option<&'a str>,
    },
    /// A container screen opened (`open_screen`, `mount_screen_open`).
    /// `kind` is `None` for menu types this client does not model.
    WindowOpened {
        id: i32,
        kind: Option<mc_inventory::MenuKind>,
    },
    /// The server closed the open container.
    WindowClosed {
        id: i32,
    },
    /// Every slot of a menu arrived (`container_set_content`; id 0 is the
    /// player inventory).
    InventoryLoaded {
        container_id: i32,
    },
    /// One slot changed (`container_set_slot`, `set_player_inventory`).
    /// `slot` is a menu slot of `container_id` (inventory-menu slot for id
    /// 0); -1 is the cursor.
    SlotChanged {
        container_id: i32,
        slot: i32,
    },
    /// The server selected a hotbar slot.
    HeldSlotChanged {
        slot: u8,
    },
    /// A container property changed (furnace progress, enchantment costs,
    /// ...).
    WindowDataChanged {
        id: i32,
        property: usize,
        value: i32,
    },
    /// A villager's trades arrived ([`crate::Bot::merchant_offers`]).
    MerchantOffers {
        id: i32,
    },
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
