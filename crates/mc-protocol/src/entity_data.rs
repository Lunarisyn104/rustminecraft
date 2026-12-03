//! Synced entity data (`set_entity_data`) and item stacks.
//!
//! A `set_entity_data` packet is a list of `(index, serializer id, value)`
//! entries ending with `0xFF`. The serializer ids differ per version; the
//! per-version table ([`DataKind`] by id) is generated into `mc-data` from
//! the server's own `EntityDataSerializers`. Which index means what (health,
//! pose, ...) is also per version and per entity class: see
//! `mc_data::EntityTypes`.
//!
//! Item stacks, particle options, profiles and inline registry entries are
//! read with the version's codec [`Schema`]. An unknown serializer id
//! stops decoding (kept as [`DataValue::Undecoded`]).

use crate::codec::{BlockPos, Reader, Result};
use crate::generated::ProtocolVersion::{self, *};
use crate::schema::{Schema, Value};
use crate::{nbt, text};

pub use crate::item::ItemStack;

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
    /// Particle options, profiles, inline variants: a generic value
    /// (see [`Schema`]); particles are `Case(particle type id, options)`.
    Other(Value),
    /// An unknown serializer; decoding stopped here.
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
/// value.
fn holder(r: &mut Reader, s: Schema, codec: &str) -> Result<DataValue> {
    match r.var_i32()? {
        0 => Ok(DataValue::Other(Value::Direct(Box::new(
            s.codec(codec)
                .ok_or(crate::Error::Invalid("no codec for inline variant"))?
                .read(r)?,
        )))),
        id => Ok(DataValue::Int(id - 1)),
    }
}

fn codec(s: Schema, name: &str) -> Result<crate::schema::Codec> {
    s.codec(name)
        .ok_or(crate::Error::Invalid("no codec for entity data value"))
}

/// Decode one value of `kind`.
pub fn decode_value(r: &mut Reader, kind: DataKind, v: ProtocolVersion) -> Result<DataValue> {
    use DataKind as K;
    use DataValue as D;
    let s = Schema::of(v);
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
        K::WolfVariant if v < V1_21_5 => holder(r, s, "wolf_variant")?,
        K::WolfVariant => D::Int(r.var_i32()?),
        K::PaintingVariant => holder(r, s, "painting_variant")?,
        K::Long => D::Long(r.var_i64()?),
        K::Float => D::Float(r.f32()?),
        K::String => D::String(r.str()?.into()),
        K::Component => D::Text(text(r)?),
        K::OptionalComponent => D::OptionalText(r.option(text)?),
        K::ItemStack => D::Item(ItemStack::decode(r, s)?),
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
        K::Particle => D::Other(codec(s, "particle")?.read(r)?),
        K::Particles => {
            let p = codec(s, "particle")?;
            let n = r.len_prefix(1)?;
            D::Other(Value::List(
                (0..n).map(|_| p.read(r)).collect::<Result<_>>()?,
            ))
        }
        K::ResolvableProfile => D::Other(codec(s, "resolvable_profile")?.read(r)?),
    })
}

/// One entry of a `set_entity_data` packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DataEntry {
    pub index: u8,
    pub value: DataValue,
}

/// Decode the entries of `set_entity_data` (after the entity id) with the
/// version's serializer table. Stops at an unknown serializer id.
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
        out.push(DataEntry { index, value });
    }
    Ok(out)
}

/// `minecraft:set_equipment`: entity id and `(wire slot, item)` pairs
/// (slot byte with bit 7 = "more follow").
pub fn decode_set_equipment(
    r: &mut Reader,
    v: ProtocolVersion,
) -> Result<(i32, Vec<(u8, ItemStack)>)> {
    let s = Schema::of(v);
    let id = r.var_i32()?;
    let mut out = Vec::new();
    loop {
        let b = r.u8()?;
        out.push((b & 0x7F, ItemStack::decode(r, s)?));
        if b & 0x80 == 0 {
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
        let s = Schema::of(V26_3);
        let damage = s.component_id("damage").unwrap() as i32;
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.u8(0).var_i32(0).i8(0x02); // flags: crouching
        w.u8(6).var_i32(4).var_i32(5); // pose
        w.u8(8)
            .var_i32(3)
            .var_i32(3)
            .var_i32(42)
            .var_i32(1)
            .var_i32(1)
            .var_i32(damage)
            .var_i32(9)
            .var_i32(7); // 3x item 42, +damage 9, -component 7
        w.u8(9).var_i32(2).f32(20.0);
        w.u8(0xFF);
        let e = decode_entries(&mut Reader::new(&b), &kinds, V26_3).unwrap();
        assert_eq!(e.len(), 4);
        assert_eq!(e[1].value, DataValue::Pose(5));
        let item = e[2].value.as_item().unwrap();
        assert_eq!((item.item, item.count), (42, 3));
        assert_eq!(
            item.component(s, "damage").unwrap().unwrap().as_i64(),
            Some(9)
        );
        assert_eq!(e[3].value.as_f32(), Some(20.0));
    }

    #[test]
    fn particles() {
        // dust: color (int) + scale (float) in 26.3
        let s = Schema::of(V26_3);
        let dust = (0..200)
            .find(|&i| s.particle_name(i) == Some("dust"))
            .unwrap();
        let mut b = Vec::new();
        Writer::new(&mut b)
            .var_i32(dust as i32)
            .i32(0xFF0000)
            .f32(1.5);
        let mut r = Reader::new(&b);
        let v = decode_value(&mut r, DataKind::Particle, V26_3).unwrap();
        assert!(r.is_empty());
        match v {
            DataValue::Other(Value::Case(id, _)) => assert_eq!(id, dust),
            v => panic!("{v:?}"),
        }
    }
}
