//! The shared world store.
//!
//! * [`World`]: all chunks of one dimension on one server, shared by every
//!   bot there. Chunks are refcounted by the bots that have them loaded and
//!   freed when the last one forgets them. Sections and light layers are
//!   interned by content: identical data (all-air sections, the same terrain
//!   sent to 100 bots) is stored once.
//! * [`WorldHub`]: finds the `World` for a (server, dimension).
//! * [`WorldView`]: one bot's handle: the set of chunks it has loaded, plus
//!   the ingest functions the client calls for world packets.
//!
//! Updates are copy-on-write: a block change clones the affected section,
//! applies it and interns the result, so other chunks that shared the old
//! section are untouched.

use crate::section::{BlockEntity, ChunkLight, Codec, FxHasher, LightLayer, Section};
use crate::wire::{self, ChunkPacket, LightData, SectionBlocksUpdate};
use mc_protocol::{BlockPos, Error, Reader, Result};
use std::collections::{HashMap, HashSet};
use std::hash::Hasher;
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

/// Packed chunk position key.
#[inline]
pub fn chunk_key(x: i32, z: i32) -> u64 {
    (x as u32 as u64) | (z as u32 as u64) << 32
}

#[inline]
fn key_xz(k: u64) -> (i32, i32) {
    (k as u32 as i32, (k >> 32) as u32 as i32)
}

/// One loaded chunk column.
#[derive(Debug, Clone)]
pub struct Chunk {
    sections: Box<[Arc<Section>]>,
    block_entities: Vec<BlockEntity>,
    light: Option<Box<ChunkLight>>,
}

impl Chunk {
    pub fn sections(&self) -> &[Arc<Section>] {
        &self.sections
    }

    pub fn block_entities(&self) -> &[BlockEntity] {
        &self.block_entities
    }

    pub fn light(&self) -> Option<&ChunkLight> {
        self.light.as_deref()
    }
}

struct Entry {
    chunk: Chunk,
    viewers: u32,
}

/// Identifies a shared world. Bots share a [`World`] only when all fields
/// match; the hashed seed keeps two backend servers behind one proxy apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorldKey {
    /// `host:port` the bots connected to.
    pub server: String,
    /// Dimension name, e.g. `minecraft:overworld`.
    pub dimension: String,
    pub hashed_seed: i64,
    pub min_y: i32,
    pub height: u32,
    pub codec: Codec,
}

/// All chunks of one dimension on one server.
pub struct World {
    key: WorldKey,
    sections: usize,
    chunks: HashMap<u64, Entry>,
    section_pool: HashMap<u64, Arc<Section>>,
    light_pool: HashMap<u64, LightLayer>,
    /// Pool entries that may have become garbage since the last prune.
    garbage: usize,
    /// Store light (some bot asked for it).
    light: bool,
}

/// Memory accounting of one world (or a sum over worlds).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStats {
    pub worlds: usize,
    pub chunks: usize,
    /// Sum over chunks of the bots that have them loaded.
    pub chunk_views: usize,
    /// Section slots in all chunks.
    pub section_refs: usize,
    /// Distinct sections actually stored.
    pub unique_sections: usize,
    /// Bytes used by the distinct sections and their pool/chunk bookkeeping.
    pub stored_bytes: usize,
    /// What the same chunks would take if every bot kept its own copy of
    /// every section.
    pub unshared_bytes: usize,
    pub light_layers: usize,
    pub block_entities: usize,
}

impl std::ops::AddAssign for WorldStats {
    fn add_assign(&mut self, o: Self) {
        self.worlds += o.worlds;
        self.chunks += o.chunks;
        self.chunk_views += o.chunk_views;
        self.section_refs += o.section_refs;
        self.unique_sections += o.unique_sections;
        self.stored_bytes += o.stored_bytes;
        self.unshared_bytes += o.unshared_bytes;
        self.light_layers += o.light_layers;
        self.block_entities += o.block_entities;
    }
}

const SECTION_OVERHEAD: usize = std::mem::size_of::<Section>() + 16;

impl World {
    fn new(key: WorldKey) -> Self {
        Self {
            sections: (key.height / 16) as usize,
            key,
            chunks: HashMap::new(),
            section_pool: HashMap::new(),
            light_pool: HashMap::new(),
            garbage: 0,
            light: false,
        }
    }

    pub fn key(&self) -> &WorldKey {
        &self.key
    }

    pub fn min_y(&self) -> i32 {
        self.key.min_y
    }

    pub fn height(&self) -> u32 {
        self.key.height
    }

    pub fn chunk(&self, x: i32, z: i32) -> Option<&Chunk> {
        self.chunks.get(&chunk_key(x, z)).map(|e| &e.chunk)
    }

    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Positions of every loaded chunk (by any bot).
    pub fn chunk_positions(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.chunks.keys().map(|&k| key_xz(k))
    }

    fn section_index(&self, y: i32) -> Option<usize> {
        let i = (y - self.key.min_y) >> 4;
        (i >= 0 && (i as usize) < self.sections).then_some(i as usize)
    }

    fn section_at(&self, pos: BlockPos) -> Option<&Section> {
        let c = self.chunk(pos.x >> 4, pos.z >> 4)?;
        Some(&c.sections[self.section_index(pos.y)?])
    }

    /// Block state id at a position; `None` if the chunk is not loaded or
    /// `y` is outside the world.
    #[inline]
    pub fn block_state(&self, pos: BlockPos) -> Option<u32> {
        let s = self.section_at(pos)?;
        Some(s.block(
            (pos.x & 15) as usize,
            (pos.y & 15) as usize,
            (pos.z & 15) as usize,
        ))
    }

    /// Biome id (in the `minecraft:worldgen/biome` registry) at a position.
    pub fn biome(&self, pos: BlockPos) -> Option<u32> {
        let s = self.section_at(pos)?;
        Some(s.biome(
            ((pos.x & 15) >> 2) as usize,
            ((pos.y & 15) >> 2) as usize,
            ((pos.z & 15) >> 2) as usize,
        ))
    }

    pub fn block_entity(&self, pos: BlockPos) -> Option<&BlockEntity> {
        let c = self.chunk(pos.x >> 4, pos.z >> 4)?;
        let xz = ((pos.x & 15) << 4 | (pos.z & 15)) as u8;
        c.block_entities
            .iter()
            .find(|b| b.xz == xz && b.y as i32 == pos.y)
    }

    fn light_at(&self, pos: BlockPos, sky: bool) -> Option<u8> {
        let c = self.chunk(pos.x >> 4, pos.z >> 4)?;
        let l = c.light.as_ref()?;
        let i = ((pos.y - self.key.min_y) >> 4) + 1;
        let layers = if sky { &l.sky } else { &l.block };
        let layer = layers.get(usize::try_from(i).ok()?)?;
        Some(match layer {
            None => 0,
            Some(d) => {
                let idx = ((pos.y & 15) << 8 | (pos.z & 15) << 4 | (pos.x & 15)) as usize;
                d[idx >> 1] >> ((idx & 1) * 4) & 15
            }
        })
    }

    /// Sky light (0..=15). `None` unless light storage is enabled and the
    /// chunk is loaded.
    pub fn sky_light(&self, pos: BlockPos) -> Option<u8> {
        self.light_at(pos, true)
    }

    pub fn block_light(&self, pos: BlockPos) -> Option<u8> {
        self.light_at(pos, false)
    }

    pub fn stats(&self) -> WorldStats {
        let mut st = WorldStats {
            worlds: 1,
            chunks: self.chunks.len(),
            ..Default::default()
        };
        let mut seen: HashSet<*const Section> = HashSet::new();
        let mut seen_light: HashSet<*const u8> = HashSet::new();
        for e in self.chunks.values() {
            st.chunk_views += e.viewers as usize;
            st.section_refs += e.chunk.sections.len();
            st.block_entities += e.chunk.block_entities.len();
            let mut chunk_bytes = std::mem::size_of::<Chunk>() + e.chunk.sections.len() * 8;
            for s in e.chunk.sections.iter() {
                chunk_bytes += SECTION_OVERHEAD + s.heap_bytes();
                if seen.insert(Arc::as_ptr(s)) {
                    st.unique_sections += 1;
                    st.stored_bytes += SECTION_OVERHEAD + s.heap_bytes() + 24;
                }
            }
            st.stored_bytes += std::mem::size_of::<Chunk>() + e.chunk.sections.len() * 8 + 32;
            for b in &e.chunk.block_entities {
                let n = std::mem::size_of::<BlockEntity>() + b.nbt.len();
                st.stored_bytes += n;
                chunk_bytes += n;
            }
            if let Some(l) = &e.chunk.light {
                for d in l.sky.iter().chain(l.block.iter()).flatten() {
                    chunk_bytes += d.len();
                    if seen_light.insert(d.as_ptr()) {
                        st.light_layers += 1;
                        st.stored_bytes += d.len() + 40;
                    }
                }
            }
            st.unshared_bytes += chunk_bytes * e.viewers as usize;
        }
        st
    }

    // ------------------------------------------------------------ mutation

    fn intern_section(&mut self, s: Section) -> Arc<Section> {
        let h = s.content_hash();
        match self.section_pool.get(&h) {
            Some(a) if **a == s => a.clone(),
            Some(_) => Arc::new(s), // hash collision: keep it private
            None => {
                let a = Arc::new(s);
                self.section_pool.insert(h, a.clone());
                a
            }
        }
    }

    fn intern_light(&mut self, d: &[u8]) -> LightLayer {
        let mut h = FxHasher::default();
        h.write(d);
        let h = h.finish();
        match self.light_pool.get(&h) {
            Some(a) if **a == *d => a.clone(),
            Some(_) => d.into(),
            None => {
                let a: LightLayer = d.into();
                self.light_pool.insert(h, a.clone());
                a
            }
        }
    }

    /// Drop pool entries nobody else uses, once enough may have piled up.
    fn maybe_prune(&mut self) {
        if self.garbage > 256 && self.garbage > self.section_pool.len() / 2 {
            self.section_pool.retain(|_, a| Arc::strong_count(a) > 1);
            self.light_pool.retain(|_, a| Arc::strong_count(a) > 1);
            self.section_pool.shrink_to_fit();
            self.light_pool.shrink_to_fit();
            self.garbage = 0;
        }
    }

    fn apply_light(&mut self, light: &mut ChunkLight, d: &LightData, full: bool) {
        let n = self.sections + 2;
        if light.sky.len() != n {
            light.sky = vec![None; n].into();
            light.block = vec![None; n].into();
        }
        let (mut si, mut bi) = (0, 0);
        for i in 0..n {
            if wire::bit(&d.sky_mask, i) {
                if let Some(a) = d.sky.get(si) {
                    light.sky[i] = Some(self.intern_light(a));
                }
                si += 1;
            } else if full || wire::bit(&d.empty_sky_mask, i) {
                light.sky[i] = None;
            }
            if wire::bit(&d.block_mask, i) {
                if let Some(a) = d.block.get(bi) {
                    light.block[i] = Some(self.intern_light(a));
                }
                bi += 1;
            } else if full || wire::bit(&d.empty_block_mask, i) {
                light.block[i] = None;
            }
        }
        self.garbage += 1;
    }

    fn set_block(&mut self, pos: BlockPos, state: u32) -> Option<u32> {
        let si = self.section_index(pos.y)?;
        let codec = self.key.codec;
        let e = self.chunks.get_mut(&chunk_key(pos.x >> 4, pos.z >> 4))?;
        let idx = ((pos.y & 15) << 8 | (pos.z & 15) << 4 | (pos.x & 15)) as usize;
        let cur = e.chunk.sections[si].blocks.get(idx);
        if cur == state {
            return Some(cur);
        }
        let mut s = (*e.chunk.sections[si]).clone();
        s.set_block(idx, state, &codec);
        replace_block_entity(&mut e.chunk.block_entities, codec.version, pos, cur, state);
        let s = self.intern_section(s);
        let e = self.chunks.get_mut(&chunk_key(pos.x >> 4, pos.z >> 4))?;
        e.chunk.sections[si] = s;
        self.garbage += 1;
        Some(cur)
    }
}

/// Registry of shared worlds. [`WorldHub::global`] is what bots use unless
/// their config names another hub (e.g. a private one for testing).
#[derive(Default)]
pub struct WorldHub {
    worlds: Mutex<HashMap<WorldKey, Weak<RwLock<World>>>>,
}

impl WorldHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide hub.
    pub fn global() -> &'static Arc<WorldHub> {
        static HUB: OnceLock<Arc<WorldHub>> = OnceLock::new();
        HUB.get_or_init(|| Arc::new(WorldHub::new()))
    }

    /// The world for `key`, created if nobody has it open.
    pub fn open(&self, key: WorldKey) -> Arc<RwLock<World>> {
        let mut m = self.worlds.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(w) = m.get(&key).and_then(Weak::upgrade) {
            return w;
        }
        m.retain(|_, w| w.strong_count() > 0);
        let w = Arc::new(RwLock::new(World::new(key.clone())));
        m.insert(key, Arc::downgrade(&w));
        w
    }

    /// Open worlds.
    pub fn worlds(&self) -> Vec<Arc<RwLock<World>>> {
        let m = self.worlds.lock().unwrap_or_else(|e| e.into_inner());
        m.values().filter_map(Weak::upgrade).collect()
    }

    /// Memory accounting summed over every open world.
    pub fn stats(&self) -> WorldStats {
        let mut st = WorldStats::default();
        for w in self.worlds() {
            st += read(&w).stats();
        }
        st
    }
}

fn read(w: &RwLock<World>) -> RwLockReadGuard<'_, World> {
    w.read().unwrap_or_else(|e| e.into_inner())
}

fn write(w: &RwLock<World>) -> RwLockWriteGuard<'_, World> {
    w.write().unwrap_or_else(|e| e.into_inner())
}

/// What a world packet changed, for the client's events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockChange {
    pub pos: BlockPos,
    /// State in the shared store before this packet. Equal to `new` when
    /// another bot sharing the world already applied the same update.
    pub old: u32,
    pub new: u32,
}

/// One bot's handle on a shared [`World`]: the chunks this bot has loaded.
/// Dropping it releases them.
pub struct WorldView {
    world: Arc<RwLock<World>>,
    loaded: HashSet<u64>,
    center: (i32, i32),
    radius: i32,
}

impl WorldView {
    /// Open (or join) the world for `key` in `hub`. `light`: store light.
    pub fn open(hub: &WorldHub, key: WorldKey, light: bool) -> Self {
        let world = hub.open(key);
        if light {
            write(&world).light = true;
        }
        Self {
            world,
            loaded: HashSet::new(),
            center: (0, 0),
            radius: 0,
        }
    }

    /// Read access to the shared world (one lock for many lookups).
    pub fn read(&self) -> RwLockReadGuard<'_, World> {
        read(&self.world)
    }

    pub fn world(&self) -> &Arc<RwLock<World>> {
        &self.world
    }

    pub fn block_state(&self, pos: BlockPos) -> Option<u32> {
        if !self.loaded.contains(&chunk_key(pos.x >> 4, pos.z >> 4)) {
            return None;
        }
        self.read().block_state(pos)
    }

    pub fn biome(&self, pos: BlockPos) -> Option<u32> {
        if !self.loaded.contains(&chunk_key(pos.x >> 4, pos.z >> 4)) {
            return None;
        }
        self.read().biome(pos)
    }

    /// Whether this bot has the chunk loaded.
    pub fn is_loaded(&self, x: i32, z: i32) -> bool {
        self.loaded.contains(&chunk_key(x, z))
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// Chunks this bot has loaded.
    pub fn loaded(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.loaded.iter().map(|&k| key_xz(k))
    }

    /// Last `set_chunk_cache_center`.
    pub fn center(&self) -> (i32, i32) {
        self.center
    }

    /// Last `set_chunk_cache_radius` (or the join view distance).
    pub fn radius(&self) -> i32 {
        self.radius
    }

    pub fn set_center(&mut self, x: i32, z: i32) {
        self.center = (x, z);
    }

    pub fn set_radius(&mut self, r: i32) {
        self.radius = r;
    }

    // ------------------------------------------------------------ ingest

    /// `level_chunk_with_light` payload (after the packet id). Returns the
    /// chunk position.
    pub fn load_chunk(&mut self, r: &mut Reader) -> Result<(i32, i32)> {
        let codec = self.read().key.codec;
        let mut p = ChunkPacket::decode(r, codec.version)?;
        let n = self.read().sections;
        // Decode outside the lock; intern under it.
        let mut sr = Reader::new(p.sections);
        let mut secs = Vec::with_capacity(n);
        for _ in 0..n {
            secs.push(Section::read(&mut sr, &codec)?);
        }
        // 1.21.5 sizes the buffer as if the removed long-array lengths were
        // still there and sends the zero padding; vanilla ignores it.
        if sr.rest().iter().any(|&b| b != 0) {
            return Err(Error::Invalid("chunk data longer than its sections"));
        }
        let key = chunk_key(p.x, p.z);
        let mut w = write(&self.world);
        let light = if w.light {
            let d = LightData::decode(&mut p.light)?;
            let mut l = ChunkLight::default();
            w.apply_light(&mut l, &d, true);
            Some(Box::new(l))
        } else {
            None
        };
        let sections: Box<[Arc<Section>]> = secs.into_iter().map(|s| w.intern_section(s)).collect();
        let mut block_entities = p.block_entities;
        block_entities.shrink_to_fit();
        let chunk = Chunk {
            sections,
            block_entities,
            light,
        };
        let newly = self.loaded.insert(key);
        match w.chunks.get_mut(&key) {
            Some(e) => {
                e.chunk = chunk;
                e.viewers += newly as u32;
                w.garbage += n;
            }
            None => {
                w.chunks.insert(key, Entry { chunk, viewers: 1 });
            }
        }
        w.maybe_prune();
        Ok((p.x, p.z))
    }

    /// `forget_level_chunk`. Returns whether this bot had it.
    pub fn forget_chunk(&mut self, x: i32, z: i32) -> bool {
        let key = chunk_key(x, z);
        if !self.loaded.remove(&key) {
            return false;
        }
        let mut w = write(&self.world);
        release(&mut w, key);
        w.maybe_prune();
        true
    }

    /// Forget every chunk (dimension change, reconfiguration, disconnect).
    pub fn clear(&mut self) {
        if self.loaded.is_empty() {
            return;
        }
        let mut w = write(&self.world);
        for key in self.loaded.drain() {
            release(&mut w, key);
        }
        w.maybe_prune();
        self.loaded.shrink_to_fit();
    }

    /// `block_update`.
    pub fn block_update(&mut self, pos: BlockPos, state: u32) -> Option<BlockChange> {
        if !self.loaded.contains(&chunk_key(pos.x >> 4, pos.z >> 4)) {
            return None;
        }
        let mut w = write(&self.world);
        let old = w.set_block(pos, state)?;
        w.maybe_prune();
        Some(BlockChange {
            pos,
            old,
            new: state,
        })
    }

    /// `section_blocks_update`; calls `f` for every change.
    pub fn section_update(&mut self, r: &mut Reader, mut f: impl FnMut(BlockChange)) -> Result<()> {
        let u = SectionBlocksUpdate::decode(r)?;
        let [sx, sy, sz] = u.section;
        if !self.loaded.contains(&chunk_key(sx, sz)) {
            return Ok(());
        }
        let codec = self.read().key.codec;
        let mut w = write(&self.world);
        let Some(si) = w.section_index(sy * 16) else {
            return Ok(());
        };
        let Some(e) = w.chunks.get(&chunk_key(sx, sz)) else {
            return Ok(());
        };
        // One copy of the section for the whole batch.
        let mut s = (*e.chunk.sections[si]).clone();
        let mut changed = Vec::new();
        for c in u.changes() {
            let (pos, state) = c?;
            let idx = ((pos.y & 15) << 8 | (pos.z & 15) << 4 | (pos.x & 15)) as usize;
            let old = s.set_block(idx, state, &codec);
            if old != state {
                changed.push((pos, old, state));
            }
            f(BlockChange {
                pos,
                old,
                new: state,
            });
        }
        let s = w.intern_section(s);
        let e = w.chunks.get_mut(&chunk_key(sx, sz)).expect("checked above");
        for (pos, old, new) in changed {
            replace_block_entity(&mut e.chunk.block_entities, codec.version, pos, old, new);
        }
        e.chunk.sections[si] = s;
        w.garbage += 1;
        w.maybe_prune();
        Ok(())
    }

    /// `block_entity_data`.
    pub fn block_entity_update(&mut self, r: &mut Reader) -> Result<Option<BlockPos>> {
        let (pos, be) = wire::decode_block_entity_data(r)?;
        if !self.loaded.contains(&chunk_key(pos.x >> 4, pos.z >> 4)) {
            return Ok(None);
        }
        let mut w = write(&self.world);
        let Some(e) = w.chunks.get_mut(&chunk_key(pos.x >> 4, pos.z >> 4)) else {
            return Ok(None);
        };
        let list = &mut e.chunk.block_entities;
        match list.iter_mut().find(|b| b.xz == be.xz && b.y == be.y) {
            Some(b) => *b = be,
            None => list.push(be),
        }
        Ok(Some(pos))
    }

    /// `chunks_biomes`.
    pub fn biomes_update(&mut self, r: &mut Reader) -> Result<()> {
        let list = wire::decode_chunks_biomes(r)?;
        let mut w = write(&self.world);
        let codec = w.key.codec;
        for (x, z, data) in list {
            let key = chunk_key(x, z);
            if !self.loaded.contains(&key) || !w.chunks.contains_key(&key) {
                continue;
            }
            let mut br = Reader::new(data);
            for si in 0..w.sections {
                let biomes =
                    crate::palette::PalettedContainer::read(&mut br, codec.biomes, codec.version)?;
                let mut s = (*w.chunks[&key].chunk.sections[si]).clone();
                s.biomes = biomes;
                let s = w.intern_section(s);
                w.chunks.get_mut(&key).expect("checked").chunk.sections[si] = s;
                w.garbage += 1;
            }
        }
        w.maybe_prune();
        Ok(())
    }

    /// `light_update` (ignored unless light storage is on).
    pub fn light_update(&mut self, r: &mut Reader) -> Result<()> {
        let x = r.var_i32()?;
        let z = r.var_i32()?;
        let key = chunk_key(x, z);
        if !self.loaded.contains(&key) {
            return Ok(());
        }
        let mut w = write(&self.world);
        if !w.light {
            return Ok(());
        }
        let d = LightData::decode(r)?;
        let Some(e) = w.chunks.get_mut(&key) else {
            return Ok(());
        };
        let mut l = e.chunk.light.take().map(|b| *b).unwrap_or_default();
        w.apply_light(&mut l, &d, false);
        w.chunks.get_mut(&key).expect("checked").chunk.light = Some(Box::new(l));
        w.maybe_prune();
        Ok(())
    }
}

/// Like the vanilla client level: when a different block appears, its old
/// block entity goes away and, if the new block has one, an empty one is
/// created (the server only sends data for some of them).
fn replace_block_entity(
    list: &mut Vec<BlockEntity>,
    v: mc_protocol::ProtocolVersion,
    pos: BlockPos,
    old: u32,
    new: u32,
) {
    let blocks = mc_data::Blocks::of(v);
    let (ob, nb) = (
        blocks.state(old).map(|s| s.block()),
        blocks.state(new).map(|s| s.block()),
    );
    if ob == nb {
        return;
    }
    let xz = ((pos.x & 15) << 4 | (pos.z & 15)) as u8;
    list.retain(|b| !(b.xz == xz && b.y as i32 == pos.y));
    if let Some(kind) = nb.and_then(|b| b.block_entity_type()) {
        list.push(BlockEntity {
            xz,
            y: pos.y as i16,
            kind: kind as i32,
            nbt: Box::new([mc_protocol::nbt::END]),
        });
    }
}

fn release(w: &mut World, key: u64) {
    if let Some(e) = w.chunks.get_mut(&key) {
        e.viewers -= 1;
        if e.viewers == 0 {
            let e = w.chunks.remove(&key).expect("present");
            w.garbage += e.chunk.sections.len();
        }
    }
}

impl Drop for WorldView {
    fn drop(&mut self) {
        self.clear();
    }
}

impl std::fmt::Debug for WorldView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldView")
            .field("loaded", &self.loaded.len())
            .field("center", &self.center)
            .finish()
    }
}
