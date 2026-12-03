//! Synced registries (from `registry_data`). We keep only entry names, plus the
//! dimension-type numbers needed to interpret chunks. NBT bodies are skipped.
//!
//! Every bot on a server receives the same registries, so after the
//! configuration phase they are interned: identical sets are stored once per
//! process and shared by `Arc`.

use mc_protocol::nbt::Tag;
use mc_protocol::packets::RegistryData;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DimensionType {
    pub min_y: i32,
    pub height: i32,
    /// Lava flows and pushes faster (`ultrawarm`, from 26.1 the
    /// `minecraft:gameplay/fast_lava` attribute): the Nether.
    pub fast_lava: bool,
}

impl DimensionType {
    /// Vanilla values, used when the server relies on the known `core` pack
    /// and omits the data (unchanged since 1.18).
    pub fn vanilla(name: &str) -> Self {
        match name {
            "minecraft:overworld" | "minecraft:overworld_caves" => Self {
                min_y: -64,
                height: 384,
                fast_lava: false,
            },
            _ => Self {
                min_y: 0,
                height: 256,
                fast_lava: name == "minecraft:the_nether",
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Registry {
    pub id: Box<str>,
    pub entries: Vec<Box<str>>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
struct Inner {
    regs: Vec<Registry>,
    dimension_types: Vec<DimensionType>,
}

/// The registries a server synced (entry names in network-id order).
/// Cheap to clone: the data is shared.
#[derive(Debug, Default, Clone)]
pub struct Registries {
    inner: Arc<Inner>,
}

impl Registries {
    /// Replace our copy with an identical one another bot already holds, if
    /// any (called when the configuration phase ends).
    pub(crate) fn share(&mut self) {
        static POOL: OnceLock<Mutex<HashMap<u64, Weak<Inner>>>> = OnceLock::new();
        let mut h = DefaultHasher::new();
        self.inner.hash(&mut h);
        let key = h.finish();
        let mut pool = POOL
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(other) = pool.get(&key).and_then(Weak::upgrade) {
            if *other == *self.inner {
                self.inner = other;
                return;
            }
        }
        pool.retain(|_, w| w.strong_count() > 0);
        pool.insert(key, Arc::downgrade(&self.inner));
    }

    /// Whether another bot shares this exact set (for tests and stats).
    pub fn is_shared(&self) -> bool {
        Arc::strong_count(&self.inner) > 1
    }

    pub(crate) fn ingest(&mut self, data: RegistryData) -> mc_protocol::Result<()> {
        let this = Arc::make_mut(&mut self.inner);
        let id: Box<str> = data.registry.into();
        let mut entries = Vec::with_capacity(data.count);
        if &*id == "minecraft:dimension_type" {
            let mut dims = Vec::with_capacity(data.count);
            data.for_each(|name, nbt| {
                let dim = match nbt {
                    Some(t) => DimensionType {
                        min_y: t.get("min_y").and_then(Tag::as_i64).unwrap_or(0) as i32,
                        height: t.get("height").and_then(Tag::as_i64).unwrap_or(256) as i32,
                        fast_lava: t
                            .get("ultrawarm")
                            .or_else(|| t.get("attributes")?.get("minecraft:gameplay/fast_lava"))
                            .and_then(Tag::as_i64)
                            .is_some_and(|b| b != 0),
                    },
                    None => DimensionType::vanilla(name),
                };
                dims.push(dim);
                entries.push(name.into());
            })?;
            this.dimension_types = dims;
        } else {
            data.for_each_id(|name| entries.push(name.into()))?;
        }
        entries.shrink_to_fit();
        match this.regs.iter_mut().find(|r| r.id == id) {
            Some(r) => r.entries = entries,
            None => this.regs.push(Registry { id, entries }),
        }
        Ok(())
    }

    pub fn get(&self, registry: &str) -> Option<&Registry> {
        self.inner.regs.iter().find(|r| &*r.id == registry)
    }

    pub fn all(&self) -> &[Registry] {
        &self.inner.regs
    }

    /// Entry name for a network id in a registry.
    pub fn name(&self, registry: &str, id: i32) -> Option<&str> {
        self.get(registry)?
            .entries
            .get(usize::try_from(id).ok()?)
            .map(|s| &**s)
    }

    pub fn dimension_type(&self, id: i32) -> Option<DimensionType> {
        self.inner
            .dimension_types
            .get(usize::try_from(id).ok()?)
            .copied()
    }
}
