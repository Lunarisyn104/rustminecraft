//! Entity types, synced-data layouts and item names per protocol version,
//! generated from the server's own classes (`tools/extract/EntityExtract.java`
//! + `tools/gen_entities.py`).
//!
//! ```
//! use mc_data::EntityTypes;
//! use mc_protocol::ProtocolVersion;
//!
//! let t = EntityTypes::of(ProtocolVersion::V26_3);
//! let zombie = t.by_name("minecraft:zombie").unwrap();
//! assert!(zombie.is("LivingEntity"));
//! assert_eq!(zombie.data_index("DATA_HEALTH_ID"), Some(9));
//! assert_eq!(zombie.height(), 1.95);
//! ```

use crate::generated_entities::{table, CLASSES, KINDS, NAMES};
use mc_protocol::entity_data::DataKind;
use mc_protocol::ProtocolVersion;
use std::fmt;

pub(crate) struct EntityKind {
    pub(crate) name: &'static str,
    pub(crate) class: u16,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) eye_height: f32,
    pub(crate) category: u8,
    pub(crate) tracking_range: u8,
    pub(crate) fire_immune: bool,
}

/// One Java entity class and the synced-data fields it declares.
pub struct EntityClass {
    pub(crate) name: &'static str,
    pub(crate) parent: i16,
    /// (field name, data index, serializer).
    pub(crate) fields: &'static [(&'static str, u8, DataKind)],
}

impl EntityClass {
    /// Simple class name (`LivingEntity`, `Display.ItemDisplay`).
    pub fn name(&self) -> &'static str {
        self.name
    }
    pub fn parent(&self) -> Option<&'static EntityClass> {
        usize::try_from(self.parent).ok().map(|i| &CLASSES[i])
    }
    /// `(field name, index, serializer)` declared by this class itself.
    pub fn fields(&self) -> &'static [(&'static str, u8, DataKind)] {
        self.fields
    }
}

pub(crate) struct VersionEntities {
    pub(crate) types: &'static [u16],
    pub(crate) serializers: &'static [DataKind],
    pub(crate) poses: &'static [&'static str],
    pub(crate) equipment_slots: &'static [&'static str],
    pub(crate) items: &'static [u16],
}

/// Mob category (`MobCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
}

const CATEGORIES: [Category; 8] = [
    Category::Monster,
    Category::Creature,
    Category::Ambient,
    Category::Axolotls,
    Category::UndergroundWaterCreature,
    Category::WaterCreature,
    Category::WaterAmbient,
    Category::Misc,
];

/// Entity type registry and synced-data tables of one protocol version.
#[derive(Clone, Copy)]
pub struct EntityTypes {
    version: ProtocolVersion,
    t: &'static VersionEntities,
}

impl fmt::Debug for EntityTypes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "EntityTypes({}, {} types)",
            self.version.name(),
            self.t.types.len()
        )
    }
}

impl EntityTypes {
    pub fn of(version: ProtocolVersion) -> Self {
        Self {
            version,
            t: table(version),
        }
    }

    pub fn version(self) -> ProtocolVersion {
        self.version
    }

    pub fn len(self) -> usize {
        self.t.types.len()
    }

    pub fn is_empty(self) -> bool {
        self.t.types.is_empty()
    }

    /// Entity type by `minecraft:entity_type` network id.
    pub fn get(self, id: u32) -> Option<EntityType> {
        let k = *self.t.types.get(id as usize)?;
        Some(EntityType {
            id,
            k: &KINDS[k as usize],
        })
    }

    /// Entity type by name (`minecraft:zombie`; the namespace may be omitted).
    pub fn by_name(self, name: &str) -> Option<EntityType> {
        let full = if name.contains(':') {
            std::borrow::Cow::Borrowed(name)
        } else {
            std::borrow::Cow::Owned(format!("minecraft:{name}"))
        };
        self.iter().find(|t| t.name() == full)
    }

    pub fn iter(self) -> impl Iterator<Item = EntityType> {
        (0..self.t.types.len() as u32).filter_map(move |i| self.get(i))
    }

    /// Entity data serializers by network id (for decoding `set_entity_data`).
    pub fn data_serializers(self) -> &'static [DataKind] {
        self.t.serializers
    }

    /// Pose name (`standing`, `crouching`, ...) by network id.
    pub fn pose_name(self, id: u8) -> Option<&'static str> {
        self.t
            .poses
            .get(id as usize)
            .copied()
            .filter(|s| !s.is_empty())
    }

    /// Equipment slot names in wire order (`mainhand`, `offhand`, `feet`,
    /// `legs`, `chest`, `head`, `body`, `saddle` (1.21.5+)).
    pub fn equipment_slots(self) -> &'static [&'static str] {
        self.t.equipment_slots
    }

    /// Item name by `minecraft:item` network id.
    pub fn item_name(self, id: u32) -> Option<&'static str> {
        self.t.items.get(id as usize).map(|&n| NAMES[n as usize])
    }

    /// Item network id by name (`minecraft:stone`).
    pub fn item_id(self, name: &str) -> Option<u32> {
        self.t
            .items
            .iter()
            .position(|&n| NAMES[n as usize] == name)
            .map(|i| i as u32)
    }

    pub fn item_count(self) -> usize {
        self.t.items.len()
    }
}

/// One entity type of one version.
#[derive(Clone, Copy)]
pub struct EntityType {
    id: u32,
    k: &'static EntityKind,
}

impl PartialEq for EntityType {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id && std::ptr::eq(self.k, o.k)
    }
}
impl Eq for EntityType {}

impl fmt::Debug for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EntityType({} #{})", self.k.name, self.id)
    }
}

impl fmt::Display for EntityType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.k.name)
    }
}

impl EntityType {
    pub fn id(self) -> u32 {
        self.id
    }
    pub fn name(self) -> &'static str {
        self.k.name
    }
    /// The Java class that implements it.
    pub fn class(self) -> &'static EntityClass {
        &CLASSES[self.k.class as usize]
    }
    /// Its class and every superclass up to `Entity`.
    pub fn classes(self) -> impl Iterator<Item = &'static EntityClass> {
        std::iter::successors(Some(self.class()), |c| c.parent())
    }
    /// Whether the class or a superclass has this simple name (`Mob`,
    /// `LivingEntity`, `AbstractMinecart`, `Player`, ...).
    pub fn is(self, class: &str) -> bool {
        self.classes().any(|c| c.name == class)
    }
    pub fn is_living(self) -> bool {
        self.is("LivingEntity")
    }
    pub fn is_player(self) -> bool {
        self.is("Player")
    }
    /// Hitbox width (x and z).
    pub fn width(self) -> f32 {
        self.k.width
    }
    pub fn height(self) -> f32 {
        self.k.height
    }
    pub fn eye_height(self) -> f32 {
        self.k.eye_height
    }
    pub fn category(self) -> Category {
        CATEGORIES[self.k.category as usize]
    }
    /// Client tracking range in chunks.
    pub fn tracking_range(self) -> u8 {
        self.k.tracking_range
    }
    pub fn fire_immune(self) -> bool {
        self.k.fire_immune
    }
    /// Data index of a synced field declared by this type's classes, by the
    /// vanilla constant name (`DATA_HEALTH_ID`, `DATA_POSE`, `DATA_ITEM`).
    pub fn data_index(self, field: &str) -> Option<u8> {
        self.data_field(field).map(|(i, _)| i)
    }
    /// Index and serializer of a synced field.
    pub fn data_field(self, field: &str) -> Option<(u8, DataKind)> {
        self.classes()
            .flat_map(|c| c.fields.iter())
            .find(|f| f.0 == field)
            .map(|f| (f.1, f.2))
    }
    /// Name of the synced field at an index.
    pub fn data_field_name(self, index: u8) -> Option<&'static str> {
        self.classes()
            .flat_map(|c| c.fields.iter())
            .find(|f| f.1 == index)
            .map(|f| f.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtocolVersion::*;

    #[test]
    fn layouts() {
        for &v in ProtocolVersion::ALL {
            let t = EntityTypes::of(v);
            let player = t.by_name("player").unwrap();
            assert!(player.is_living() && player.is_player(), "{v:?}");
            assert_eq!(player.data_index("DATA_SHARED_FLAGS_ID"), Some(0));
            assert_eq!(player.data_index("DATA_POSE"), Some(6));
            assert_eq!(player.data_index("DATA_HEALTH_ID"), Some(9));
            assert_eq!((player.width(), player.height()), (0.6, 1.8));
            let item = t.by_name("item").unwrap();
            assert_eq!(item.data_field("DATA_ITEM"), Some((8, DataKind::ItemStack)));
            assert_eq!(t.data_serializers()[0], DataKind::Byte);
            assert_eq!(t.pose_name(5), Some("crouching"));
            assert_eq!(t.equipment_slots()[0], "mainhand");
            assert_eq!(t.item_name(0), Some("minecraft:air"));
            let stone = t.item_id("minecraft:stone").unwrap();
            assert_eq!(t.item_name(stone), Some("minecraft:stone"));
        }
        assert_eq!(EntityTypes::of(V1_21_1).len(), 130);
        assert_eq!(EntityTypes::of(V26_3).len(), 161);
        assert_eq!(EntityTypes::of(V1_21_1).equipment_slots().len(), 7);
        assert_eq!(EntityTypes::of(V1_21_5).equipment_slots().len(), 8);
    }
}
