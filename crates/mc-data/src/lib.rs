//! Static, per-version game data generated from Mojang's own server jar
//! (`tools/fetch_reports.sh` + `tools/gen_blocks.py`), compiled into
//! `.rodata` and shared by every bot in the process.
//!
//! * Block states: id ↔ block + property values, for every supported
//!   protocol version (1.21 → 26.3).
//! * Per-state collision and outline shapes, flags (air, replaceable, needs
//!   the correct tool), fluids (water/lava amount, source).
//! * Per-block physics numbers: hardness, explosion resistance, friction,
//!   speed and jump factors.
//! * Entity types (size, category, Java class chain), the synced-data
//!   fields of every entity class, entity data serializer ids, poses,
//!   equipment slots and item names ([`EntityTypes`]).
//! * Items (default max stack size and durability) and menu types
//!   ([`Items`]).
//! * Attribute and mob effect registries and the vanilla block tags the
//!   movement code reads ([`PhysicsData`]).
//!
//! No table is built at runtime: lookups are binary searches over sorted
//! static arrays. Block definitions that are identical across versions are
//! stored once.
//!
//! ```
//! use mc_data::Blocks;
//! use mc_protocol::ProtocolVersion;
//!
//! let blocks = Blocks::of(ProtocolVersion::V26_3);
//! let s = blocks.parse("oak_stairs[facing=east,half=top]").unwrap();
//! assert_eq!(s.get("facing"), Some("east"));
//! assert_eq!(blocks.state(s.id()).unwrap().name(), "minecraft:oak_stairs");
//! ```

mod entities;
#[rustfmt::skip]
mod generated;
#[rustfmt::skip]
mod generated_entities;
#[rustfmt::skip]
mod generated_physics;
#[rustfmt::skip]
mod generated_items;
mod items;
mod physics;

pub use entities::{Category, EntityClass, EntityType, EntityTypes};
pub use items::{EquipSlot, Items};
pub use physics::PhysicsData;

use mc_protocol::ProtocolVersion;
use std::fmt;

/// Axis-aligned box in block-local coordinates (usually within 0..=1, some
/// shapes such as fences reach up to 1.5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// Per-block numbers (vanilla `BlockBehaviour.Properties`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysProps {
    /// Slipperiness (0.6 for most blocks, 0.98 for ice, 0.989 blue ice).
    pub friction: f32,
    pub speed_factor: f32,
    pub jump_factor: f32,
    pub explosion_resistance: f32,
    /// Destroy time; -1 means unbreakable (bedrock).
    pub hardness: f32,
}

/// A block-state property and its values, in state-id order.
#[derive(Debug, Clone, Copy)]
pub struct Prop {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FluidKind {
    Water,
    Lava,
}

/// The fluid inside a block state (water, lava, or a waterlogged block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fluid {
    pub kind: FluidKind,
    /// 1..=8 (8 = full block of fluid; sources are 8).
    pub amount: u8,
    pub source: bool,
}

const F_AIR: u8 = 1;
const F_TOOL: u8 = 2;
const F_REPLACEABLE: u8 = 4;
const F_SOURCE: u8 = 16;

pub(crate) struct StateRec {
    collision: u16,
    outline: u16,
    flags: u8,
    fluid: u8,
    amount: u8,
}

pub(crate) struct Kind {
    name: &'static str,
    props: &'static [u16],
    states: u32,
    default: u32,
    phys: u16,
    /// Distinct state records of this block.
    recs: &'static [u16],
    /// Per-state index into `recs` (empty when all states share one record).
    idx: &'static [u16],
    /// `minecraft:block_entity_type` id, -1 for none.
    block_entity: i16,
}

pub(crate) struct VersionBlocks {
    state_count: u32,
    kinds: &'static [u16],
    firsts: &'static [u32],
    by_name: &'static [u16],
}

/// Block-state registry of one protocol version.
#[derive(Clone, Copy)]
pub struct Blocks {
    version: ProtocolVersion,
    t: &'static VersionBlocks,
}

impl fmt::Debug for Blocks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Blocks({}, {} states)",
            self.version.name(),
            self.t.state_count
        )
    }
}

impl Blocks {
    pub fn of(version: ProtocolVersion) -> Self {
        Self {
            version,
            t: generated::table(version),
        }
    }

    pub fn version(self) -> ProtocolVersion {
        self.version
    }

    /// Number of block states (ids are `0..state_count`).
    pub fn state_count(self) -> u32 {
        self.t.state_count
    }

    /// Bits per entry of the global (direct) block palette in chunk data:
    /// `ceil(log2(state_count))`, like vanilla `Mth.ceillog2`.
    pub fn global_bits(self) -> u8 {
        ceil_log2(self.t.state_count)
    }

    /// Number of blocks.
    pub fn len(self) -> usize {
        self.t.kinds.len()
    }

    pub fn is_empty(self) -> bool {
        self.t.kinds.is_empty()
    }

    pub fn iter(self) -> impl Iterator<Item = Block> {
        (0..self.t.kinds.len()).map(move |i| Block {
            blocks: self,
            index: i as u16,
        })
    }

    /// Block by registry name, with or without the `minecraft:` prefix.
    pub fn block(self, name: &str) -> Option<Block> {
        let full;
        let name = if name.contains(':') {
            name
        } else {
            full = format!("minecraft:{name}");
            &full
        };
        let by = self.t.by_name;
        let i = by
            .binary_search_by(|&i| self.kind(i as usize).name.cmp(name))
            .ok()?;
        Some(Block {
            blocks: self,
            index: by[i],
        })
    }

    /// The state with this network id.
    pub fn state(self, id: u32) -> Option<BlockState> {
        if id >= self.t.state_count {
            return None;
        }
        let i = self.t.firsts.partition_point(|&f| f <= id) - 1;
        Some(BlockState {
            block: Block {
                blocks: self,
                index: i as u16,
            },
            id,
        })
    }

    /// Parse `name[prop=value,...]` (the `/setblock` syntax, without NBT).
    /// Unlisted properties keep their default value.
    pub fn parse(self, s: &str) -> Option<BlockState> {
        let s = s.trim();
        let (name, props) = match s.split_once('[') {
            Some((n, rest)) => (n, rest.strip_suffix(']')?),
            None => (s, ""),
        };
        let mut st = self.block(name)?.default_state();
        for kv in props.split(',').filter(|p| !p.trim().is_empty()) {
            let (k, v) = kv.split_once('=')?;
            st = st.with(k.trim(), v.trim())?;
        }
        Some(st)
    }

    /// Whether `id` is air (air, cave_air, void_air). Unknown ids are not.
    pub fn is_air(self, id: u32) -> bool {
        self.state(id).is_some_and(|s| s.is_air())
    }

    fn kind(self, index: usize) -> &'static Kind {
        &generated::KINDS[self.t.kinds[index] as usize]
    }
}

/// `ceil(log2(n))` (0 for n <= 1).
pub const fn ceil_log2(n: u32) -> u8 {
    if n <= 1 {
        0
    } else {
        (32 - (n - 1).leading_zeros()) as u8
    }
}

/// A block (all of its states).
#[derive(Clone, Copy)]
pub struct Block {
    blocks: Blocks,
    index: u16,
}

impl fmt::Debug for Block {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl PartialEq for Block {
    fn eq(&self, o: &Self) -> bool {
        self.index == o.index && self.blocks.version == o.blocks.version
    }
}
impl Eq for Block {}

impl Block {
    fn kind(self) -> &'static Kind {
        self.blocks.kind(self.index as usize)
    }

    /// Registry name, e.g. `minecraft:stone`.
    pub fn name(self) -> &'static str {
        self.kind().name
    }

    /// Position in the block registry (the block's network id).
    pub fn index(self) -> usize {
        self.index as usize
    }

    pub fn first_state_id(self) -> u32 {
        self.blocks.t.firsts[self.index as usize]
    }

    pub fn state_count(self) -> u32 {
        self.kind().states
    }

    pub fn states(self) -> impl Iterator<Item = BlockState> {
        let first = self.first_state_id();
        (first..first + self.state_count()).map(move |id| BlockState { block: self, id })
    }

    pub fn default_state(self) -> BlockState {
        BlockState {
            block: self,
            id: self.first_state_id() + self.kind().default,
        }
    }

    /// Properties in state-id order (the last one varies fastest).
    pub fn properties(self) -> impl Iterator<Item = &'static Prop> {
        self.kind()
            .props
            .iter()
            .map(|&p| &generated::PROPS[p as usize])
    }

    /// Id of the block entity type this block carries (chests, signs,
    /// furnaces, ...) in the `minecraft:block_entity_type` registry. Vanilla
    /// clients create the block entity themselves when the block appears.
    pub fn block_entity_type(self) -> Option<u32> {
        u32::try_from(self.kind().block_entity).ok()
    }

    pub fn physics(self) -> &'static PhysProps {
        &generated::PHYS[self.kind().phys as usize]
    }

    pub fn hardness(self) -> f32 {
        self.physics().hardness
    }

    pub fn friction(self) -> f32 {
        self.physics().friction
    }
}

/// One block state.
#[derive(Clone, Copy)]
pub struct BlockState {
    block: Block,
    id: u32,
}

impl PartialEq for BlockState {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id && self.block.blocks.version == o.block.blocks.version
    }
}
impl Eq for BlockState {}

impl BlockState {
    pub fn id(self) -> u32 {
        self.id
    }

    pub fn block(self) -> Block {
        self.block
    }

    pub fn name(self) -> &'static str {
        self.block.name()
    }

    fn offset(self) -> u32 {
        self.id - self.block.first_state_id()
    }

    /// `(property, value)` pairs.
    pub fn properties(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let props = self.block.kind().props;
        let off = self.offset();
        let mut stride: u32 = props
            .iter()
            .map(|&p| generated::PROPS[p as usize].values.len() as u32)
            .product();
        props.iter().map(move |&p| {
            let prop = &generated::PROPS[p as usize];
            let n = prop.values.len() as u32;
            stride /= n;
            (prop.name, prop.values[((off / stride) % n) as usize])
        })
    }

    /// Value of one property.
    pub fn get(self, property: &str) -> Option<&'static str> {
        self.properties()
            .find(|(k, _)| *k == property)
            .map(|(_, v)| v)
    }

    /// The state with one property changed.
    pub fn with(self, property: &str, value: &str) -> Option<BlockState> {
        let props = self.block.kind().props;
        let mut stride = 1u32;
        for &p in props.iter().rev() {
            let prop = &generated::PROPS[p as usize];
            let n = prop.values.len() as u32;
            if prop.name == property {
                let cur = (self.offset() / stride) % n;
                let new = prop.values.iter().position(|v| *v == value)? as u32;
                return Some(BlockState {
                    block: self.block,
                    id: self.id - cur * stride + new * stride,
                });
            }
            stride *= n;
        }
        None
    }

    fn rec(self) -> &'static StateRec {
        let k = self.block.kind();
        let r = if k.idx.is_empty() {
            k.recs[0]
        } else {
            k.recs[k.idx[self.offset() as usize] as usize]
        };
        &generated::RECS[r as usize]
    }

    pub fn is_air(self) -> bool {
        self.rec().flags & F_AIR != 0
    }

    /// Drops only when mined with the right tool (stone, ores, ...).
    pub fn requires_correct_tool(self) -> bool {
        self.rec().flags & F_TOOL != 0
    }

    /// Can be placed into (air, water, grass, snow layer 1, ...).
    pub fn is_replaceable(self) -> bool {
        self.rec().flags & F_REPLACEABLE != 0
    }

    /// Collision boxes (vanilla `getCollisionShape` with an empty context).
    /// Empty for passable blocks.
    pub fn collision(self) -> &'static [Aabb] {
        generated::SHAPES[self.rec().collision as usize]
    }

    /// Outline (selection) boxes, used for ray casts when interacting.
    pub fn outline(self) -> &'static [Aabb] {
        generated::SHAPES[self.rec().outline as usize]
    }

    /// Full solid cube collision.
    pub fn is_full_cube(self) -> bool {
        matches!(
            self.collision(),
            [Aabb {
                min: [0.0, 0.0, 0.0],
                max: [1.0, 1.0, 1.0]
            }]
        )
    }

    pub fn fluid(self) -> Option<Fluid> {
        let r = self.rec();
        let kind = match r.fluid {
            1 => FluidKind::Water,
            2 => FluidKind::Lava,
            _ => return None,
        };
        Some(Fluid {
            kind,
            amount: r.amount,
            source: r.flags & F_SOURCE != 0,
        })
    }

    pub fn hardness(self) -> f32 {
        self.block.hardness()
    }
}

impl fmt::Display for BlockState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())?;
        let mut first = true;
        for (k, v) in self.properties() {
            f.write_str(if first { "[" } else { "," })?;
            first = false;
            write!(f, "{k}={v}")?;
        }
        if !first {
            f.write_str("]")?;
        }
        Ok(())
    }
}

impl fmt::Debug for BlockState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (#{})", self, self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtocolVersion::*;

    #[test]
    fn every_version_roundtrips() {
        for &v in ProtocolVersion::ALL {
            let b = Blocks::of(v);
            assert_eq!(b.state(0).unwrap().name(), "minecraft:air");
            assert!(b.is_air(0));
            let mut next = 0;
            for blk in b.iter() {
                assert_eq!(blk.first_state_id(), next, "{v:?} {}", blk.name());
                next += blk.state_count();
                assert_eq!(b.block(blk.name()).unwrap(), blk);
                for st in blk.states() {
                    assert_eq!(b.state(st.id()).unwrap().block(), blk);
                    // Every state can be rebuilt from its properties.
                    let mut s = blk.default_state();
                    for (k, val) in st.properties() {
                        s = s.with(k, val).unwrap();
                    }
                    assert_eq!(s.id(), st.id());
                }
            }
            assert_eq!(next, b.state_count());
            assert!(b.state(b.state_count()).is_none());
        }
    }

    #[test]
    fn known_values() {
        let b = Blocks::of(V26_3);
        assert_eq!(b.state_count(), 35723);
        assert_eq!(b.global_bits(), 16);
        assert_eq!(Blocks::of(V1_21_1).global_bits(), 15);
        let stone = b.block("stone").unwrap().default_state();
        assert!(stone.is_full_cube() && stone.requires_correct_tool());
        assert_eq!(stone.hardness(), 1.5);
        assert!(b.parse("air").unwrap().is_air());
        assert!(b.parse("cave_air").unwrap().is_air());
        assert!(!stone.is_air());
        let ice = b.block("blue_ice").unwrap();
        assert_eq!(ice.friction(), 0.989);
        let water = b.parse("water").unwrap();
        assert_eq!(
            water.fluid(),
            Some(Fluid {
                kind: FluidKind::Water,
                amount: 8,
                source: true
            })
        );
        assert!(water.collision().is_empty() && water.is_replaceable());
        assert_eq!(b.block("stone").unwrap().block_entity_type(), None);
        let chest = b.block("chest").unwrap().block_entity_type().unwrap();
        assert_eq!(
            b.block("trapped_chest").unwrap().block_entity_type(),
            Some(chest + 1)
        );
        assert!(b.block("oak_sign").unwrap().block_entity_type().is_some());
        let slab = b.parse("oak_slab[type=bottom]").unwrap();
        assert_eq!(slab.collision()[0].max[1], 0.5);
        let wl = slab.with("waterlogged", "true").unwrap();
        assert_eq!(wl.fluid().map(|f| f.kind), Some(FluidKind::Water));
        // The report lists piston_head's properties alphabetically; state ids
        // follow a different order.
        let ph = b
            .parse("piston_head[type=sticky,facing=up,short=false]")
            .unwrap();
        assert_eq!(b.parse(&ph.to_string()), Some(ph));
        assert_eq!(ph.get("type"), Some("sticky"));
        assert_eq!(ph.get("short"), Some("false"));
        assert_eq!(b.parse("oak_stairs[facing=sideways]"), None);
        assert_eq!(b.parse("not_a_block"), None);
    }
}
