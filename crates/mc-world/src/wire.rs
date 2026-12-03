//! Decoding of the world packets (layouts as in vanilla's
//! `ClientboundLevelChunkPacketData`, `ClientboundLightUpdatePacketData`,
//! `ClientboundSectionBlocksUpdatePacket`, ...).

use crate::section::BlockEntity;
use mc_protocol::{nbt, BlockPos, Error, ProtocolVersion, Reader, Result};

/// `level_chunk_with_light`, with the section data still undecoded.
pub struct ChunkPacket<'a> {
    pub x: i32,
    pub z: i32,
    /// Concatenated sections, bottom to top.
    pub sections: &'a [u8],
    pub block_entities: Vec<BlockEntity>,
    /// The light part (decode with [`LightData::decode`] if needed).
    pub light: Reader<'a>,
}

impl<'a> ChunkPacket<'a> {
    pub fn decode(r: &mut Reader<'a>, v: ProtocolVersion) -> Result<Self> {
        let x = r.i32()?;
        let z = r.i32()?;
        skip_heightmaps(r, v)?;
        let sections = r.byte_array()?;
        let n = r.len_prefix(4)?;
        let mut block_entities = Vec::with_capacity(n);
        for _ in 0..n {
            block_entities.push(read_block_entity(r)?);
        }
        Ok(Self {
            x,
            z,
            sections,
            block_entities,
            light: r.clone(),
        })
    }
}

fn read_block_entity(r: &mut Reader) -> Result<BlockEntity> {
    let xz = r.u8()?;
    let y = r.i16()?;
    let kind = r.var_i32()?;
    let start = r.rest();
    nbt::skip(r)?;
    let len = start.len() - r.remaining();
    Ok(BlockEntity {
        xz,
        y,
        kind,
        nbt: start[..len].into(),
    })
}

/// Heightmaps: an NBT compound before 1.21.5, then a map of
/// `Heightmap.Types` id → long array. The bot computes nothing from them.
fn skip_heightmaps(r: &mut Reader, v: ProtocolVersion) -> Result<()> {
    if v < ProtocolVersion::V1_21_5 {
        nbt::skip(r)?;
        return Ok(());
    }
    let n = r.len_prefix(2)?;
    for _ in 0..n {
        r.var_i32()?;
        let longs = r.len_prefix(8)?;
        r.skip(longs * 8)?;
    }
    Ok(())
}

/// Light masks and arrays (`ClientboundLightUpdatePacketData`). Bit `i`
/// refers to section `i - 1` of the world (bit 0 is the one below it).
pub struct LightData<'a> {
    pub sky_mask: Vec<u64>,
    pub block_mask: Vec<u64>,
    pub empty_sky_mask: Vec<u64>,
    pub empty_block_mask: Vec<u64>,
    pub sky: Vec<&'a [u8]>,
    pub block: Vec<&'a [u8]>,
}

fn bitset(r: &mut Reader) -> Result<Vec<u64>> {
    let n = r.len_prefix(8)?;
    (0..n).map(|_| r.i64().map(|v| v as u64)).collect()
}

fn arrays<'a>(r: &mut Reader<'a>) -> Result<Vec<&'a [u8]>> {
    let n = r.len_prefix(1)?;
    (0..n)
        .map(|_| {
            let a = r.byte_array()?;
            if a.len() != 2048 {
                return Err(Error::Invalid("light array is not 2048 bytes"));
            }
            Ok(a)
        })
        .collect()
}

pub fn bit(mask: &[u64], i: usize) -> bool {
    mask.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 != 0)
}

impl<'a> LightData<'a> {
    pub fn decode(r: &mut Reader<'a>) -> Result<Self> {
        Ok(Self {
            sky_mask: bitset(r)?,
            block_mask: bitset(r)?,
            empty_sky_mask: bitset(r)?,
            empty_block_mask: bitset(r)?,
            sky: arrays(r)?,
            block: arrays(r)?,
        })
    }
}

/// `section_blocks_update`: section position + `(state << 12 | x << 8 | z << 4 | y)` entries.
pub struct SectionBlocksUpdate<'a> {
    /// Section coordinates.
    pub section: [i32; 3],
    count: usize,
    r: Reader<'a>,
}

impl<'a> SectionBlocksUpdate<'a> {
    pub fn decode(r: &mut Reader<'a>) -> Result<Self> {
        let p = r.i64()?;
        let section = [
            (p >> 42) as i32,
            (p << 44 >> 44) as i32,
            (p << 22 >> 42) as i32,
        ];
        let count = r.len_prefix(1)?;
        Ok(Self {
            section,
            count,
            r: r.clone(),
        })
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// `(world position, state id)` of every change.
    pub fn changes(&self) -> impl Iterator<Item = Result<(BlockPos, u32)>> + 'a {
        let mut r = self.r.clone();
        let [sx, sy, sz] = self.section;
        (0..self.count).map(move |_| {
            let e = r.var_i64()?;
            let local = (e & 0xFFF) as i32;
            Ok((
                BlockPos::new(
                    sx * 16 + (local >> 8 & 15),
                    sy * 16 + (local & 15),
                    sz * 16 + (local >> 4 & 15),
                ),
                (e >> 12) as u32,
            ))
        })
    }
}

/// Chunk position as written by `FriendlyByteBuf.writeChunkPos`
/// (one long: x in the low half, z in the high half).
pub fn read_chunk_pos(r: &mut Reader) -> Result<(i32, i32)> {
    let l = r.i64()?;
    Ok((l as i32, (l >> 32) as i32))
}

/// `chunks_biomes`: `(chunk x, chunk z, per-section biome containers)`.
pub fn decode_chunks_biomes<'a>(r: &mut Reader<'a>) -> Result<Vec<(i32, i32, &'a [u8])>> {
    let n = r.len_prefix(9)?;
    (0..n)
        .map(|_| {
            let (x, z) = read_chunk_pos(r)?;
            Ok((x, z, r.byte_array()?))
        })
        .collect()
}

/// `block_entity_data`: position, type and NBT (kept raw).
pub fn decode_block_entity_data(r: &mut Reader) -> Result<(BlockPos, BlockEntity)> {
    let pos = r.position()?;
    let kind = r.var_i32()?;
    let start = r.rest();
    nbt::skip(r)?;
    let len = start.len() - r.remaining();
    Ok((
        pos,
        BlockEntity {
            xz: ((pos.x & 15) << 4 | (pos.z & 15)) as u8,
            y: pos.y as i16,
            kind,
            nbt: start[..len].into(),
        },
    ))
}
