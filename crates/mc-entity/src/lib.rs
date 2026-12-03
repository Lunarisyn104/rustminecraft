//! Shared entity store for Minecraft bots (Java Edition 1.21 – 26.3).
//!
//! A vanilla server keeps one `ServerEntity` per entity and broadcasts the
//! same packets (spawn, moves, data, equipment) to every player tracking it,
//! and entity ids are unique per server. So bots on one server can keep one
//! copy of every entity:
//!
//! * [`Entities`]: all entities of one dimension on one server that at
//!   least one bot tracks. Each entry counts the bots tracking it and is
//!   freed when the last one stops.
//! * [`EntityView`]: one bot's handle: the ids *it* tracks (what it can
//!   see), plus the ingest functions for entity packets.
//! * [`EntityHub`]: finds the store for a (server, dimension, seed).
//!
//! Updates to an entity are applied by one bot only, its *leader* (the first
//! tracker to apply an update; when it stops tracking, the next bot to
//! receive an update takes over). Every tracker receives the same update
//! stream, so applying it once keeps the shared copy exactly like a single
//! client's, and relative moves are not applied twice. A bot that is not
//! the leader still sees the update as an event. One packet of drift is
//! possible right at a leader hand-over; the next absolute position sync
//! (vanilla sends one at least every 60 ticks for moving entities) clears it.

mod entity;

pub use entity::{flags, Entity};

use mc_data::EntityTypes;
use mc_protocol::entity::{
    AddEntity, EntityPositionSync, MinecartStep, MoveEntity, PositionMoveRotation, TeleportEntity,
};
use mc_protocol::entity_data::{DataEntry, ItemStack};
use mc_protocol::ProtocolVersion;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};

/// Identifies a shared entity store.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EntityKey {
    /// `host:port` the bots connected to.
    pub server: String,
    pub dimension: String,
    pub hashed_seed: i64,
    pub version: ProtocolVersion,
}

struct Slot {
    entity: Entity,
    viewers: u32,
    /// View id of the bot that applies updates; 0 = none (next one claims).
    leader: u64,
}

/// All tracked entities of one dimension on one server.
pub struct Entities {
    key: EntityKey,
    types: EntityTypes,
    map: HashMap<i32, Slot>,
}

/// Memory accounting of entity stores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntityStats {
    pub stores: usize,
    pub entities: usize,
    /// Sum over entities of the bots tracking them.
    pub views: usize,
    pub stored_bytes: usize,
    /// What private copies (one per tracking bot) would take.
    pub unshared_bytes: usize,
}

impl std::ops::AddAssign for EntityStats {
    fn add_assign(&mut self, o: Self) {
        self.stores += o.stores;
        self.entities += o.entities;
        self.views += o.views;
        self.stored_bytes += o.stored_bytes;
        self.unshared_bytes += o.unshared_bytes;
    }
}

impl Entities {
    fn new(key: EntityKey) -> Self {
        Self {
            types: EntityTypes::of(key.version),
            key,
            map: HashMap::new(),
        }
    }

    pub fn key(&self) -> &EntityKey {
        &self.key
    }

    pub fn types(&self) -> EntityTypes {
        self.types
    }

    /// An entity tracked by any bot.
    pub fn get(&self, id: i32) -> Option<&Entity> {
        self.map.get(&id).map(|s| &s.entity)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entity> {
        self.map.values().map(|s| &s.entity)
    }

    pub fn stats(&self) -> EntityStats {
        let mut st = EntityStats {
            stores: 1,
            entities: self.map.len(),
            ..Default::default()
        };
        for s in self.map.values() {
            let b = s.entity.bytes() + 24;
            st.views += s.viewers as usize;
            st.stored_bytes += b;
            st.unshared_bytes += b * s.viewers as usize;
        }
        st
    }
}

/// Registry of shared entity stores.
#[derive(Default)]
pub struct EntityHub {
    stores: Mutex<HashMap<EntityKey, Weak<RwLock<Entities>>>>,
}

impl EntityHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// The process-wide hub.
    pub fn global() -> &'static Arc<EntityHub> {
        static HUB: OnceLock<Arc<EntityHub>> = OnceLock::new();
        HUB.get_or_init(|| Arc::new(EntityHub::new()))
    }

    pub fn open(&self, key: EntityKey) -> Arc<RwLock<Entities>> {
        let mut m = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = m.get(&key).and_then(Weak::upgrade) {
            return s;
        }
        m.retain(|_, s| s.strong_count() > 0);
        let s = Arc::new(RwLock::new(Entities::new(key.clone())));
        m.insert(key, Arc::downgrade(&s));
        s
    }

    pub fn stores(&self) -> Vec<Arc<RwLock<Entities>>> {
        let m = self.stores.lock().unwrap_or_else(|e| e.into_inner());
        m.values().filter_map(Weak::upgrade).collect()
    }

    pub fn stats(&self) -> EntityStats {
        let mut st = EntityStats::default();
        for s in self.stores() {
            st += read(&s).stats();
        }
        st
    }
}

fn read(s: &RwLock<Entities>) -> RwLockReadGuard<'_, Entities> {
    s.read().unwrap_or_else(|e| e.into_inner())
}

fn write(s: &RwLock<Entities>) -> RwLockWriteGuard<'_, Entities> {
    s.write().unwrap_or_else(|e| e.into_inner())
}

static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

/// One bot's handle on a shared [`Entities`] store. Dropping it releases
/// every entity it tracks.
pub struct EntityView {
    store: Arc<RwLock<Entities>>,
    id: u64,
    tracked: HashSet<i32>,
}

/// Read access to the entities one bot tracks (one lock for many lookups).
pub struct EntitiesRead<'a> {
    guard: RwLockReadGuard<'a, Entities>,
    tracked: &'a HashSet<i32>,
}

impl EntitiesRead<'_> {
    pub fn get(&self, id: i32) -> Option<&Entity> {
        if !self.tracked.contains(&id) {
            return None;
        }
        self.guard.get(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entity> {
        self.tracked.iter().filter_map(|id| self.guard.get(*id))
    }

    pub fn len(&self) -> usize {
        self.tracked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracked.is_empty()
    }

    /// Tracked entity with this UUID.
    pub fn by_uuid(&self, uuid: u128) -> Option<&Entity> {
        self.iter().find(|e| e.uuid == uuid)
    }

    /// Closest tracked entity to `pos` matching `filter`.
    pub fn nearest(
        &self,
        pos: [f64; 3],
        mut filter: impl FnMut(&Entity) -> bool,
    ) -> Option<&Entity> {
        self.iter()
            .filter(|e| filter(e))
            .min_by(|a, b| a.distance_sq(pos).total_cmp(&b.distance_sq(pos)))
    }

    /// The whole shared store (entities other bots track too).
    pub fn store(&self) -> &Entities {
        &self.guard
    }
}

impl EntityView {
    pub fn open(hub: &EntityHub, key: EntityKey) -> Self {
        Self {
            store: hub.open(key),
            id: NEXT_VIEW.fetch_add(1, Ordering::Relaxed),
            tracked: HashSet::new(),
        }
    }

    pub fn read(&self) -> EntitiesRead<'_> {
        EntitiesRead {
            guard: read(&self.store),
            tracked: &self.tracked,
        }
    }

    pub fn store(&self) -> &Arc<RwLock<Entities>> {
        &self.store
    }

    pub fn is_tracked(&self, id: i32) -> bool {
        self.tracked.contains(&id)
    }

    pub fn tracked_count(&self) -> usize {
        self.tracked.len()
    }

    /// Copy of a tracked entity.
    pub fn get(&self, id: i32) -> Option<Entity> {
        self.read().get(id).cloned()
    }

    /// Run `f` on a tracked entity this bot leads (applies updates for).
    fn update<R>(&mut self, id: i32, f: impl FnOnce(&mut Entity) -> R) -> Option<R> {
        if !self.tracked.contains(&id) {
            return None;
        }
        let mut s = write(&self.store);
        let slot = s.map.get_mut(&id)?;
        if slot.leader != self.id {
            if slot.leader != 0 {
                return None;
            }
            slot.leader = self.id;
        }
        Some(f(&mut slot.entity))
    }

    // ------------------------------------------------------------ ingest

    /// `add_entity` (vanilla `recreateFromPacket`). Returns `false` for an
    /// unknown entity type.
    pub fn add(&mut self, p: &AddEntity) -> bool {
        let mut s = write(&self.store);
        let Some(kind) = s.types.get(p.kind) else {
            return false;
        };
        let version = s.key.version;
        let newly = self.tracked.insert(p.id);
        let fresh = || {
            let mut e = Entity::new(version, p.id, p.uuid, kind, p.pos);
            e.velocity = p.velocity;
            e.yaw = p.yaw;
            e.pitch = p.pitch;
            e.head_yaw = p.head_yaw;
            e.spawn_data = p.data;
            e
        };
        match s.map.get_mut(&p.id) {
            // Another bot already tracks it: just join (its state is current).
            Some(slot) if slot.entity.uuid == p.uuid && slot.entity.kind == kind => {
                slot.viewers += newly as u32;
            }
            Some(slot) => {
                // A different entity under the same id: this packet is newer.
                slot.entity = fresh();
                slot.viewers += newly as u32;
                slot.leader = self.id;
            }
            None => {
                s.map.insert(
                    p.id,
                    Slot {
                        entity: fresh(),
                        viewers: 1,
                        leader: self.id,
                    },
                );
            }
        }
        true
    }

    /// `remove_entities` (one id). Returns whether this bot tracked it.
    pub fn remove(&mut self, id: i32) -> bool {
        if !self.tracked.remove(&id) {
            return false;
        }
        let mut s = write(&self.store);
        release(&mut s, id, self.id);
        true
    }

    /// `move_entity_pos` / `_pos_rot` / `_rot`.
    pub fn move_entity(&mut self, m: &MoveEntity) -> bool {
        self.update(m.id, |e| {
            if let Some(p) = e.codec.apply(&m.delta) {
                e.pos = p;
            }
            if let Some((yaw, pitch)) = m.rot {
                e.yaw = yaw;
                e.pitch = pitch;
            }
            e.on_ground = m.on_ground;
        })
        .is_some()
    }

    /// `teleport_entity` (vanilla `setValuesFromPositionPacket`; 1.21.1 also
    /// resets the packet position base).
    pub fn teleport(&mut self, t: &TeleportEntity) -> bool {
        let v = self.read().store().key.version;
        self.update(t.id, |e| {
            let cur = PositionMoveRotation {
                pos: e.pos,
                delta: e.velocity,
                yaw: e.yaw,
                pitch: e.pitch,
            };
            let n = t.change.absolute(&cur, t.relatives);
            e.pos = n.pos;
            e.velocity = n.delta;
            e.yaw = n.yaw;
            e.pitch = n.pitch;
            e.on_ground = t.on_ground;
            if v == ProtocolVersion::V1_21_1 {
                e.codec.base = n.pos;
            }
        })
        .is_some()
    }

    /// `entity_position_sync`.
    pub fn sync(&mut self, p: &EntityPositionSync) -> bool {
        self.update(p.id, |e| {
            e.codec.base = p.pos;
            e.pos = p.pos;
            e.yaw = p.yaw;
            e.pitch = p.pitch;
            e.on_ground = p.on_ground;
        })
        .is_some()
    }

    /// `set_entity_motion`.
    pub fn motion(&mut self, id: i32, velocity: [f64; 3]) -> bool {
        self.update(id, |e| e.velocity = velocity).is_some()
    }

    /// `rotate_head`.
    pub fn head(&mut self, id: i32, yaw: f32) -> bool {
        self.update(id, |e| e.head_yaw = yaw).is_some()
    }

    /// `set_entity_data`.
    pub fn data(&mut self, id: i32, entries: Vec<DataEntry>) -> bool {
        self.update(id, |e| e.apply_data(entries)).is_some()
    }

    /// `set_equipment`: `(wire slot, item)` pairs.
    pub fn equipment(&mut self, id: i32, slots: Vec<(u8, ItemStack)>) -> bool {
        self.update(id, |e| {
            for (s, it) in slots {
                e.set_equipment(s, it);
            }
        })
        .is_some()
    }

    /// `set_passengers`.
    pub fn passengers(&mut self, vehicle: i32, passengers: &[i32]) -> bool {
        if !self.tracked.contains(&vehicle) {
            return false;
        }
        let old = match self.update(vehicle, |e| {
            std::mem::replace(&mut e.passengers, passengers.into())
        }) {
            Some(o) => o,
            None => return true, // another bot leads it
        };
        let mut s = write(&self.store);
        for id in old.iter() {
            if let Some(slot) = s.map.get_mut(id) {
                if slot.entity.vehicle == Some(vehicle) {
                    slot.entity.vehicle = None;
                }
            }
        }
        for id in passengers {
            if let Some(slot) = s.map.get_mut(id) {
                slot.entity.vehicle = Some(vehicle);
            }
        }
        true
    }

    /// `set_entity_link` (leash): `holder` 0 = none.
    pub fn link(&mut self, id: i32, holder: i32) -> bool {
        self.update(id, |e| e.leash_holder = (holder != 0).then_some(holder))
            .is_some()
    }

    /// `move_minecart_along_track`: snap to the last step.
    pub fn minecart(&mut self, id: i32, step: &MinecartStep) -> bool {
        self.update(id, |e| {
            e.pos = step.pos;
            e.velocity = step.movement;
            e.yaw = step.yaw;
            e.pitch = step.pitch;
        })
        .is_some()
    }

    /// Forget every entity (dimension change, reconfiguration, disconnect).
    pub fn clear(&mut self) {
        if self.tracked.is_empty() {
            return;
        }
        let mut s = write(&self.store);
        for id in self.tracked.drain() {
            release(&mut s, id, self.id);
        }
        self.tracked.shrink_to_fit();
    }
}

fn release(s: &mut Entities, id: i32, view: u64) {
    if let Some(slot) = s.map.get_mut(&id) {
        slot.viewers -= 1;
        if slot.leader == view {
            slot.leader = 0;
        }
        if slot.viewers == 0 {
            s.map.remove(&id);
            if s.map.capacity() > 64 && s.map.len() < s.map.capacity() / 4 {
                s.map.shrink_to_fit();
            }
        }
    }
}

impl Drop for EntityView {
    fn drop(&mut self) {
        self.clear();
    }
}

impl std::fmt::Debug for EntityView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EntityView")
            .field("tracked", &self.tracked.len())
            .finish()
    }
}

#[cfg(test)]
mod tests;
