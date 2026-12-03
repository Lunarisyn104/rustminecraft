//! Synced registries (from `registry_data`). We keep only entry names, plus the
//! dimension-type numbers needed to interpret chunks. NBT bodies are skipped.

use mc_protocol::nbt::Tag;
use mc_protocol::packets::RegistryData;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionType {
    pub min_y: i32,
    pub height: i32,
}

impl DimensionType {
    /// Vanilla values, used when the server relies on the known `core` pack
    /// and omits the data (unchanged since 1.18).
    pub fn vanilla(name: &str) -> Self {
        match name {
            "minecraft:overworld" | "minecraft:overworld_caves" => Self {
                min_y: -64,
                height: 384,
            },
            _ => Self {
                min_y: 0,
                height: 256,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct Registry {
    pub id: Box<str>,
    pub entries: Vec<Box<str>>,
}

#[derive(Debug, Default, Clone)]
pub struct Registries {
    regs: Vec<Registry>,
    dimension_types: Vec<DimensionType>,
}

impl Registries {
    pub(crate) fn ingest(&mut self, data: RegistryData) -> mc_protocol::Result<()> {
        let id: Box<str> = data.registry.into();
        let mut entries = Vec::with_capacity(data.count);
        if &*id == "minecraft:dimension_type" {
            let mut dims = Vec::with_capacity(data.count);
            data.for_each(|name, nbt| {
                let dim = match nbt {
                    Some(t) => DimensionType {
                        min_y: t.get("min_y").and_then(Tag::as_i64).unwrap_or(0) as i32,
                        height: t.get("height").and_then(Tag::as_i64).unwrap_or(256) as i32,
                    },
                    None => DimensionType::vanilla(name),
                };
                dims.push(dim);
                entries.push(name.into());
            })?;
            self.dimension_types = dims;
        } else {
            data.for_each_id(|name| entries.push(name.into()))?;
        }
        entries.shrink_to_fit();
        match self.regs.iter_mut().find(|r| r.id == id) {
            Some(r) => r.entries = entries,
            None => self.regs.push(Registry { id, entries }),
        }
        Ok(())
    }

    pub fn get(&self, registry: &str) -> Option<&Registry> {
        self.regs.iter().find(|r| &*r.id == registry)
    }

    pub fn all(&self) -> &[Registry] {
        &self.regs
    }

    /// Entry name for a network id in a registry.
    pub fn name(&self, registry: &str, id: i32) -> Option<&str> {
        self.get(registry)?
            .entries
            .get(usize::try_from(id).ok()?)
            .map(|s| &**s)
    }

    pub fn dimension_type(&self, id: i32) -> Option<DimensionType> {
        self.dimension_types.get(usize::try_from(id).ok()?).copied()
    }
}
