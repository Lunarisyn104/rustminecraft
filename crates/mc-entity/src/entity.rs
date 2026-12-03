//! [`Entity`]: one tracked entity, with typed access to its synced data.

use mc_data::{EntityType, EntityTypes};
use mc_protocol::entity::VecDeltaCodec;
use mc_protocol::entity_data::{DataEntry, DataValue, ItemStack};
use mc_protocol::ProtocolVersion;

/// Bits of the shared flags byte (`Entity.DATA_SHARED_FLAGS_ID`, index 0).
pub mod flags {
    pub const ON_FIRE: u8 = 1 << 0;
    pub const CROUCHING: u8 = 1 << 1;
    pub const SPRINTING: u8 = 1 << 3;
    pub const SWIMMING: u8 = 1 << 4;
    pub const INVISIBLE: u8 = 1 << 5;
    pub const GLOWING: u8 = 1 << 6;
    pub const FALL_FLYING: u8 = 1 << 7;
}

/// An entity as the vanilla client knows it (without interpolation: the
/// position is where the server last put it).
#[derive(Debug, Clone)]
pub struct Entity {
    pub id: i32,
    pub uuid: u128,
    pub kind: EntityType,
    pub pos: [f64; 3],
    /// Delta movement (blocks per tick) from `add_entity`,
    /// `set_entity_motion` and teleports.
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub head_yaw: f32,
    pub on_ground: bool,
    /// The type-specific `data` of `add_entity`.
    pub spawn_data: i32,
    /// Entity this one rides, from `set_passengers`.
    pub vehicle: Option<i32>,
    pub passengers: Box<[i32]>,
    /// Holder of the leash (`set_entity_link`).
    pub leash_holder: Option<i32>,
    pub(crate) codec: VecDeltaCodec,
    pub(crate) version: ProtocolVersion,
    /// Synced data, sorted by index.
    pub(crate) data: Vec<DataEntry>,
    /// Equipment by wire slot index (`EntityTypes::equipment_slots`).
    pub(crate) equipment: Vec<(u8, ItemStack)>,
}

impl Entity {
    pub(crate) fn new(
        version: ProtocolVersion,
        id: i32,
        uuid: u128,
        kind: EntityType,
        pos: [f64; 3],
    ) -> Self {
        Self {
            id,
            uuid,
            kind,
            pos,
            velocity: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            head_yaw: 0.0,
            on_ground: false,
            spawn_data: 0,
            vehicle: None,
            passengers: Box::new([]),
            leash_holder: None,
            codec: VecDeltaCodec { base: pos },
            version,
            data: Vec::new(),
            equipment: Vec::new(),
        }
    }

    /// The packet position base (`VecDeltaCodec`) relative moves apply to.
    pub fn packet_base(&self) -> [f64; 3] {
        self.codec.base
    }

    pub fn types(&self) -> EntityTypes {
        EntityTypes::of(self.version)
    }

    // ------------------------------------------------------------ data

    /// Every synced data entry received, by index.
    pub fn data(&self) -> &[DataEntry] {
        &self.data
    }

    /// Synced data value at an index.
    pub fn data_at(&self, index: u8) -> Option<&DataValue> {
        self.data
            .binary_search_by_key(&index, |e| e.index)
            .ok()
            .map(|i| &self.data[i].value)
    }

    /// Synced data value by vanilla field name (`DATA_HEALTH_ID`), looked up
    /// in this entity's class chain for its version.
    pub fn field(&self, name: &str) -> Option<&DataValue> {
        self.data_at(self.kind.data_index(name)?)
    }

    /// Merge `set_entity_data` entries (vanilla `assignValues`).
    pub fn apply_data(&mut self, entries: Vec<DataEntry>) {
        for e in entries {
            match self.data.binary_search_by_key(&e.index, |d| d.index) {
                Ok(i) => self.data[i] = e,
                Err(i) => self.data.insert(i, e),
            }
        }
    }

    /// Shared flags byte ([`flags`]).
    pub fn flags(&self) -> u8 {
        self.field("DATA_SHARED_FLAGS_ID")
            .and_then(DataValue::as_i32)
            .unwrap_or(0) as u8
    }
    pub fn is_crouching(&self) -> bool {
        self.flags() & flags::CROUCHING != 0
    }
    pub fn is_sprinting(&self) -> bool {
        self.flags() & flags::SPRINTING != 0
    }
    pub fn is_invisible(&self) -> bool {
        self.flags() & flags::INVISIBLE != 0
    }
    pub fn is_on_fire(&self) -> bool {
        self.flags() & flags::ON_FIRE != 0
    }
    pub fn is_glowing(&self) -> bool {
        self.flags() & flags::GLOWING != 0
    }

    /// Pose name (`standing`, `crouching`, `sleeping`, ...).
    pub fn pose(&self) -> &'static str {
        match self.field("DATA_POSE") {
            Some(DataValue::Pose(p)) => self.types().pose_name(*p).unwrap_or("standing"),
            _ => "standing",
        }
    }

    /// Health of living entities (synced value; `None` before it arrived or
    /// for non-living entities).
    pub fn health(&self) -> Option<f32> {
        self.field("DATA_HEALTH_ID").and_then(DataValue::as_f32)
    }

    pub fn custom_name(&self) -> Option<&str> {
        self.field("DATA_CUSTOM_NAME").and_then(DataValue::as_text)
    }

    /// The item of item entities, item frames, eyes of ender, fireworks...
    pub fn item(&self) -> Option<&ItemStack> {
        ["DATA_ITEM", "DATA_ITEM_STACK", "DATA_ID_FIREWORKS_ITEM"]
            .iter()
            .find_map(|f| self.field(f))
            .and_then(DataValue::as_item)
            .filter(|i| !i.is_empty())
    }

    /// Item name (`minecraft:diamond`) of [`Entity::item`].
    pub fn item_name(&self) -> Option<&'static str> {
        self.types().item_name(self.item()?.item)
    }

    // ------------------------------------------------------------ equipment

    /// Equipment by slot name (`mainhand`, `head`, ...).
    pub fn equipment(&self, slot: &str) -> Option<&ItemStack> {
        let i = self
            .types()
            .equipment_slots()
            .iter()
            .position(|s| *s == slot)? as u8;
        self.equipment
            .iter()
            .find(|(s, _)| *s == i)
            .map(|(_, it)| it)
            .filter(|it| !it.is_empty())
    }

    /// Every non-empty equipment slot: `(slot name, item)`.
    pub fn equipment_all(&self) -> impl Iterator<Item = (&'static str, &ItemStack)> + '_ {
        let names = self.types().equipment_slots();
        self.equipment
            .iter()
            .filter(|(_, it)| !it.is_empty())
            .filter_map(move |(s, it)| Some((*names.get(*s as usize)?, it)))
    }

    pub(crate) fn set_equipment(&mut self, slot: u8, item: ItemStack) {
        match self.equipment.iter_mut().find(|(s, _)| *s == slot) {
            Some(e) => e.1 = item,
            None => self.equipment.push((slot, item)),
        }
    }

    // ------------------------------------------------------------ geometry

    /// Bounding box `(min, max)` from the type's size (vanilla
    /// `EntityDimensions.makeBoundingBox`).
    pub fn bounding_box(&self) -> ([f64; 3], [f64; 3]) {
        let w = self.kind.width() as f64 / 2.0;
        let h = self.kind.height() as f64;
        let p = self.pos;
        ([p[0] - w, p[1], p[2] - w], [p[0] + w, p[1] + h, p[2] + w])
    }

    /// Eye position.
    pub fn eye_pos(&self) -> [f64; 3] {
        [
            self.pos[0],
            self.pos[1] + self.kind.eye_height() as f64,
            self.pos[2],
        ]
    }

    pub fn distance_sq(&self, p: [f64; 3]) -> f64 {
        (0..3).map(|i| (self.pos[i] - p[i]).powi(2)).sum()
    }

    /// Rough heap + inline size, for memory accounting.
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.data.capacity() * std::mem::size_of::<DataEntry>()
            + self.equipment.capacity() * std::mem::size_of::<(u8, ItemStack)>()
            + self.passengers.len() * 4
    }
}
