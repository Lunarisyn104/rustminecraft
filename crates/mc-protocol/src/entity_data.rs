//! Synced entity data (`set_entity_data`) and item stacks.
//!
//! A `set_entity_data` packet is a list of `(index, serializer id, value)`
//! entries ending with `0xFF`. The serializer ids differ per version; the
//! per-version table ([`DataKind`] by id) is generated into `mc-data` from
//! the server's own `EntityDataSerializers`. Which index means what (health,
//! pose, ...) is also per version and per entity class: see
//! `mc_data::EntityTypes`.
//!
//! Values whose length cannot be known without codecs this crate does not
//! have yet (particle options, item data components, inline registry
//! entries, resolvable profiles) stop decoding: the entry is kept as
//! [`DataValue::Undecoded`] and the entries after it in the same packet are
//! skipped. Vanilla sends entries in index order, so the common fields
//! (flags, pose, health, ...) always come first.

use crate::codec::{BlockPos, Reader, Result};
use crate::generated::ProtocolVersion::{self, *};
use crate::{nbt, text};

/// Wire format of one entity data serializer (vanilla
/// `EntityDataSerializers` constant names, CamelCase).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DataKind {
    Byte,
    Int,
    Long,
    Float,
    String,
    Component,
    OptionalComponent,
    ItemStack,
    Boolean,
    Rotations,
    BlockPos,
    OptionalBlockPos,
    Direction,
    /// 1.21.1–1.21.4.
    OptionalUuid,
    /// 1.21.5+ (same wire format as `OptionalUuid`).
    OptionalLivingEntityReference,
    BlockState,
    OptionalBlockState,
    /// ≤ 1.21.8 (player shoulder entities).
    CompoundTag,
    Particle,
    Particles,
    VillagerData,
    OptionalUnsignedInt,
    Pose,
    CatVariant,
    CatSoundVariant,
    CowVariant,
    CowSoundVariant,
    WolfVariant,
    WolfSoundVariant,
    FrogVariant,
    PigVariant,
    PigSoundVariant,
    ChickenVariant,
    ChickenSoundVariant,
    ZombieNautilusVariant,
    OptionalGlobalPos,
    PaintingVariant,
    SnifferState,
    ArmadilloState,
    CopperGolemState,
    WeatheringCopperState,
    Vector3,
    Quaternion,
    ResolvableProfile,
    HumanoidArm,
    DyeColor,
}

/// What a component patch on an item stack contains.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Components {
    /// The item's default components.
    #[default]
    Default,
    /// Only removals of default components (component type ids).
    Removed(Box<[u32]>),
    /// Added components: not decoded yet (data component codecs come with
    /// inventories). Anything after this stack in the packet is skipped.
    Undecoded,
}

/// An item stack. `count == 0` is the empty stack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStack {
    /// Id in the `minecraft:item` registry.
    pub item: u32,
    pub count: i32,
    pub components: Components,
}

impl ItemStack {
    pub fn is_empty(&self) -> bool {
        self.count <= 0
    }

    /// `ItemStack.OPTIONAL_STREAM_CODEC`: count, item, component patch
    /// (added/removed counts, then entries). Stops after the patch header
    /// when components were added (see [`Components::Undecoded`]).
    pub fn decode(r: &mut Reader) -> Result<Self> {
        let count = r.var_i32()?;
        if count <= 0 {
            return Ok(Self::default());
        }
        let item = r.var_i32()? as u32;
        let added = r.len_prefix(0)?;
        let removed = r.len_prefix(1)?;
        let components = if added > 0 {
            Components::Undecoded
        } else if removed > 0 {
            Components::Removed(
                (0..removed)
                    .map(|_| Ok(r.var_i32()? as u32))
                    .collect::<Result<_>>()?,
            )
        } else {
            Components::Default
        };
        Ok(Self {
            item,
            count,
            components,
        })
    }

    /// Whether the rest of the packet can still be read after this stack.
    pub fn fully_decoded(&self) -> bool {
        self.components != Components::Undecoded
    }
}

/// A decoded entity data value.
#[derive(Debug, Clone, PartialEq)]
pub enum DataValue {
    Byte(i8),
    /// VarInt fields, registry ids (variants, villager type), enum ids
    /// (direction, sniffer/armadillo/copper states, arm, dye color).
    Int(i32),
    Long(i64),
    Float(f32),
    String(Box<str>),
    /// Text component, flattened to plain text.
    Text(Box<str>),
    OptionalText(Option<Box<str>>),
    Item(ItemStack),
    Bool(bool),
    /// Rotations / Vector3.
    Vec3([f32; 3]),
    Quaternion([f32; 4]),
    BlockPos(BlockPos),
    OptionalBlockPos(Option<BlockPos>),
    OptionalUuid(Option<u128>),
    BlockState(u32),
    OptionalBlockState(Option<u32>),
    /// Network NBT, raw bytes.
    Nbt(Box<[u8]>),
    VillagerData {
        kind: i32,
        profession: i32,
        level: i32,
    },
    OptionalUnsigned(Option<u32>),
    /// Network pose id (`mc_data::EntityTypes::pose_name`).
    Pose(u8),
    OptionalGlobalPos(Option<(Box<str>, BlockPos)>),
    /// A value this crate cannot size yet; decoding stopped here.
    Undecoded(DataKind),
}

impl DataValue {
    pub fn as_i32(&self) -> Option<i32> {
        match *self {
            Self::Byte(b) => Some(b as i32),
            Self::Int(i) => Some(i),
            Self::Pose(p) => Some(p as i32),
            Self::BlockState(s) => Some(s as i32),
            _ => None,
        }
    }
    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Self::Float(f) => Some(f),
            _ => None,
        }
    }
    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Self::Bool(b) => Some(b),
            _ => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(t) | Self::String(t) => Some(t),
            Self::OptionalText(t) => t.as_deref(),
            _ => None,
        }
    }
    pub fn as_item(&self) -> Option<&ItemStack> {
        match self {
            Self::Item(i) => Some(i),
            _ => None,
        }
    }
}

fn text(r: &mut Reader) -> Result<Box<str>> {
    Ok(nbt::read(r)?
        .as_ref()
        .map(text::nbt_to_plain)
        .unwrap_or_default()
        .into())
}

fn vec3f(r: &mut Reader) -> Result<[f32; 3]> {
    Ok([r.f32()?, r.f32()?, r.f32()?])
}

/// `ByteBufCodecs.holder(registry, direct)`: id + 1, or 0 and an inline
/// value (which we cannot size).
fn holder(r: &mut Reader, kind: DataKind) -> Result<DataValue> {
    match r.var_i32()? {
        0 => Ok(DataValue::Undecoded(kind)),
        id => Ok(DataValue::Int(id - 1)),
    }
}

/// Decode one value of `kind`.
pub fn decode_value(r: &mut Reader, kind: DataKind, v: ProtocolVersion) -> Result<DataValue> {
    use DataKind as K;
    use DataValue as D;
    Ok(match kind {
        K::Byte => D::Byte(r.i8()?),
        K::Int
        | K::Direction
        | K::CatVariant
        | K::CatSoundVariant
        | K::CowVariant
        | K::CowSoundVariant
        | K::WolfSoundVariant
        | K::FrogVariant
        | K::PigVariant
        | K::PigSoundVariant
        | K::ChickenVariant
        | K::ChickenSoundVariant
        | K::ZombieNautilusVariant
        | K::SnifferState
        | K::ArmadilloState
        | K::CopperGolemState
        | K::WeatheringCopperState
        | K::HumanoidArm
        | K::DyeColor => D::Int(r.var_i32()?),
        // 1.21.1–1.21.4: a holder that may be inline; 1.21.5+: registry id.
        K::WolfVariant if v < V1_21_5 => holder(r, kind)?,
        K::WolfVariant => D::Int(r.var_i32()?),
        K::PaintingVariant => holder(r, kind)?,
        K::Long => D::Long(r.var_i64()?),
        K::Float => D::Float(r.f32()?),
        K::String => D::String(r.str()?.into()),
        K::Component => D::Text(text(r)?),
        K::OptionalComponent => D::OptionalText(r.option(text)?),
        K::ItemStack => D::Item(ItemStack::decode(r)?),
        K::Boolean => D::Bool(r.bool()?),
        K::Rotations | K::Vector3 => D::Vec3(vec3f(r)?),
        K::Quaternion => D::Quaternion([r.f32()?, r.f32()?, r.f32()?, r.f32()?]),
        K::BlockPos => D::BlockPos(r.position()?),
        K::OptionalBlockPos => D::OptionalBlockPos(r.option(|r| r.position())?),
        K::OptionalUuid | K::OptionalLivingEntityReference => {
            D::OptionalUuid(r.option(|r| r.uuid())?)
        }
        K::BlockState => D::BlockState(r.var_i32()? as u32),
        K::OptionalBlockState => D::OptionalBlockState(match r.var_i32()? {
            0 => None,
            s => Some(s as u32),
        }),
        K::CompoundTag => {
            let start = r.rest();
            nbt::skip(r)?;
            D::Nbt(start[..start.len() - r.remaining()].into())
        }
        K::VillagerData => D::VillagerData {
            kind: r.var_i32()?,
            profession: r.var_i32()?,
            level: r.var_i32()?,
        },
        K::OptionalUnsignedInt => D::OptionalUnsigned(match r.var_i32()? {
            0 => None,
            n => Some(n as u32 - 1),
        }),
        K::Pose => D::Pose(r.var_i32()? as u8),
        K::OptionalGlobalPos => {
            D::OptionalGlobalPos(r.option(|r| Ok((r.str()?.into(), r.position()?)))?)
        }
        K::Particle | K::Particles | K::ResolvableProfile => D::Undecoded(kind),
    })
}

/// One entry of a `set_entity_data` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DataEntry {
    pub index: u8,
    pub value: DataValue,
}

/// Decode the entries of `set_entity_data` (after the entity id) with the
/// version's serializer table. Stops at the first value it cannot size
/// (kept as [`DataValue::Undecoded`]) or an unknown serializer id.
pub fn decode_entries(
    r: &mut Reader,
    kinds: &[DataKind],
    v: ProtocolVersion,
) -> Result<Vec<DataEntry>> {
    let mut out = Vec::new();
    loop {
        let index = r.u8()?;
        if index == 0xFF {
            break;
        }
        let ser = r.var_i32()?;
        let Some(&kind) = usize::try_from(ser).ok().and_then(|i| kinds.get(i)) else {
            break;
        };
        let value = decode_value(r, kind, v)?;
        let stop = match &value {
            DataValue::Undecoded(_) => true,
            DataValue::Item(i) => !i.fully_decoded(),
            _ => false,
        };
        out.push(DataEntry { index, value });
        if stop {
            break;
        }
    }
    Ok(out)
}

/// `minecraft:set_equipment`: entity id and `(wire slot, item)` pairs
/// (slot byte with bit 7 = "more follow"). Stops after an item whose
/// components could not be decoded.
pub fn decode_set_equipment(r: &mut Reader) -> Result<(i32, Vec<(u8, ItemStack)>)> {
    let id = r.var_i32()?;
    let mut out = Vec::new();
    loop {
        let b = r.u8()?;
        let item = ItemStack::decode(r)?;
        let full = item.fully_decoded();
        out.push((b & 0x7F, item));
        if b & 0x80 == 0 || !full {
            break;
        }
    }
    Ok((id, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Writer;

    #[test]
    fn entries_and_item_stacks() {
        let kinds = [
            DataKind::Byte,
            DataKind::Int,
            DataKind::Float,
            DataKind::ItemStack,
            DataKind::Pose,
        ];
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.u8(0).var_i32(0).i8(0x02); // flags: crouching
        w.u8(6).var_i32(4).var_i32(5); // pose
        w.u8(8)
            .var_i32(3)
            .var_i32(3)
            .var_i32(42)
            .var_i32(0)
            .var_i32(1)
            .var_i32(7); // 3x item 42, -component 7
        w.u8(9).var_i32(2).f32(20.0);
        w.u8(0xFF);
        let e = decode_entries(&mut Reader::new(&b), &kinds, V26_3).unwrap();
        assert_eq!(e.len(), 4);
        assert_eq!(e[1].value, DataValue::Pose(5));
        assert_eq!(
            e[2].value,
            DataValue::Item(ItemStack {
                item: 42,
                count: 3,
                components: Components::Removed([7].into())
            })
        );
        assert_eq!(e[3].value.as_f32(), Some(20.0));

        // An item with added components ends decoding.
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.u8(8)
            .var_i32(3)
            .var_i32(1)
            .var_i32(5)
            .var_i32(1)
            .var_i32(0)
            .var_i32(9)
            .u8(1);
        w.u8(9).var_i32(2).f32(1.0).u8(0xFF);
        let e = decode_entries(&mut Reader::new(&b), &kinds, V26_3).unwrap();
        assert_eq!(e.len(), 1);
        assert!(!e[0].value.as_item().unwrap().fully_decoded());
    }
}
