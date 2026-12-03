//! Chunk sections (16³ blocks + 4³ biomes) and the per-chunk data around them.

use crate::palette::{PalettedContainer, Strategy};
use mc_protocol::{nbt, ProtocolVersion, Reader, Result, Writer};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Registry-dependent decoding parameters of one world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Codec {
    pub version: ProtocolVersion,
    pub blocks: Strategy,
    pub biomes: Strategy,
}

impl Codec {
    /// `biome_count`: entries in the `minecraft:worldgen/biome` registry.
    pub fn new(version: ProtocolVersion, biome_count: u32) -> Self {
        Self {
            version,
            blocks: Strategy::blocks(mc_data::Blocks::of(version).global_bits()),
            biomes: Strategy::biomes(mc_data::ceil_log2(biome_count)),
        }
    }
}

/// One 16×16×16 section, stored packed as sent and shared (interned) between
/// every chunk and bot that has identical content.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Section {
    /// Non-air blocks, as maintained by the server.
    pub(crate) non_air: u16,
    /// Blocks holding a fluid (water, lava, waterlogged), sent since 26.1.
    pub(crate) fluids: u16,
    pub(crate) blocks: PalettedContainer,
    pub(crate) biomes: PalettedContainer,
}

impl Section {
    pub fn read(r: &mut Reader, c: &Codec) -> Result<Self> {
        let non_air = r.i16()? as u16;
        // 26.1 added the fluid count (blocks whose fluid state is not empty).
        let fluids = if c.version >= ProtocolVersion::V26_1 {
            r.i16()? as u16
        } else {
            0
        };
        let blocks = PalettedContainer::read(r, c.blocks, c.version)?;
        let biomes = PalettedContainer::read(r, c.biomes, c.version)?;
        Ok(Self {
            non_air,
            fluids,
            blocks,
            biomes,
        })
    }

    pub fn write(&self, w: &mut Writer, v: ProtocolVersion) {
        w.i16(self.non_air as i16);
        if v >= ProtocolVersion::V26_1 {
            w.i16(self.fluids as i16);
        }
        self.blocks.write(w, v);
        self.biomes.write(w, v);
    }

    /// Block state id at local coordinates (0..16 each).
    #[inline]
    pub fn block(&self, x: usize, y: usize, z: usize) -> u32 {
        self.blocks.get(y << 8 | z << 4 | x)
    }

    /// Biome id at local quarter coordinates (0..4 each).
    #[inline]
    pub fn biome(&self, qx: usize, qy: usize, qz: usize) -> u32 {
        self.biomes.get(qy << 4 | qz << 2 | qx)
    }

    pub fn non_air_blocks(&self) -> u16 {
        self.non_air
    }

    /// Blocks containing a fluid (26.1+; 0 on older versions).
    pub fn fluid_blocks(&self) -> u16 {
        self.fluids
    }

    pub fn is_empty(&self) -> bool {
        self.non_air == 0
    }

    pub fn blocks(&self) -> &PalettedContainer {
        &self.blocks
    }

    pub fn biomes(&self) -> &PalettedContainer {
        &self.biomes
    }

    /// Set a block; keeps the non-air and fluid counts like vanilla.
    /// Returns the old id.
    pub(crate) fn set_block(&mut self, index: usize, state: u32, c: &Codec) -> u32 {
        let old = self.blocks.set(index, state, c.blocks);
        if old != state {
            let b = mc_data::Blocks::of(c.version);
            let (o, n) = (b.state(old), b.state(state));
            let air = |s: Option<mc_data::BlockState>| s.is_none_or(|s| s.is_air());
            let fluid = |s: Option<mc_data::BlockState>| s.is_some_and(|s| s.fluid().is_some());
            match (air(o), air(n)) {
                (true, false) => self.non_air = self.non_air.saturating_add(1),
                (false, true) => self.non_air = self.non_air.saturating_sub(1),
                _ => {}
            }
            if c.version >= ProtocolVersion::V26_1 {
                match (fluid(o), fluid(n)) {
                    (false, true) => self.fluids = self.fluids.saturating_add(1),
                    (true, false) => self.fluids = self.fluids.saturating_sub(1),
                    _ => {}
                }
            }
        }
        old
    }

    pub fn heap_bytes(&self) -> usize {
        self.blocks.heap_bytes() + self.biomes.heap_bytes()
    }

    pub(crate) fn content_hash(&self) -> u64 {
        let mut h = FxHasher::default();
        self.hash(&mut h);
        h.finish()
    }
}

/// A block entity as sent in chunk data or `block_entity_data`. The NBT is
/// kept as raw network bytes and only parsed when asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntity {
    /// `(x & 15) << 4 | (z & 15)`.
    pub xz: u8,
    pub y: i16,
    /// Id in the `minecraft:block_entity_type` registry.
    pub kind: i32,
    pub(crate) nbt: Box<[u8]>,
}

impl BlockEntity {
    /// Parse the NBT (`None` if the server sent none).
    pub fn nbt(&self) -> Option<nbt::Tag> {
        nbt::read(&mut Reader::new(&self.nbt)).ok().flatten()
    }

    pub fn raw_nbt(&self) -> &[u8] {
        &self.nbt
    }
}

/// One light layer of a section: 4096 nibbles, shared when identical.
pub type LightLayer = Arc<[u8]>;

/// Sky and block light of one chunk: `sections + 2` entries (one below and
/// one above the world). `None` means no light data (read as 0).
#[derive(Debug, Clone, Default)]
pub struct ChunkLight {
    pub sky: Box<[Option<LightLayer>]>,
    pub block: Box<[Option<LightLayer>]>,
}

/// Small, fast, non-cryptographic hasher (rustc's FxHash). Content hashes
/// are only used to find identical sections; equality is always checked.
#[derive(Default)]
pub(crate) struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for c in &mut chunks {
            self.write_u64(u64::from_le_bytes(c.try_into().unwrap()));
        }
        for &b in chunks.remainder() {
            self.write_u64(b as u64);
        }
    }
    #[inline]
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64)
    }
    #[inline]
    fn write_u16(&mut self, v: u16) {
        self.write_u64(v as u64)
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64)
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64)
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
