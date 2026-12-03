//! Component hashes for 1.21.5+ container clicks.
//!
//! From 1.21.5 the client no longer sends whole item stacks in
//! `container_click`: it sends a *hashed* stack (item, count, and for each
//! patched component a CRC32C hash of the component's value in its
//! serialization (codec) form, as vanilla's `HashOps` computes it). If a
//! hash does not match, the server simply resends the slot, so a hash we
//! cannot compute degrades to one extra slot update, never a kick.
//!
//! This module hashes the components gameplay touches: integer and boolean
//! properties (`damage`, `repair_cost`, `max_stack_size`, ...), `rarity`,
//! unit flags (`unbreakable`, `glider`), enchantments, names and lore (text
//! components) and `custom_data` (NBT).

use crate::codec::Writer;
use crate::item::{ItemStack, PatchEntry};
use crate::nbt::Tag;
use crate::schema::{Schema, Value};

/// CRC32C (Castagnoli), as Guava's `Hashing.crc32c()`.
fn crc32c(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0x82F6_3B78 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    let mut c = !0u32;
    for &b in data {
        c = t[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// A `HashOps` hash (the int vanilla sends; `asBytes` is little-endian).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(pub u32);

impl Hash {
    fn of(bytes: &[u8]) -> Hash {
        Hash(crc32c(bytes))
    }

    pub fn as_i32(self) -> i32 {
        self.0 as i32
    }

    pub fn empty() -> Hash {
        Hash::of(&[1])
    }

    pub fn byte(v: i8) -> Hash {
        Hash::of(&[6, v as u8])
    }

    pub fn short(v: i16) -> Hash {
        let mut b = vec![7];
        b.extend_from_slice(&v.to_le_bytes());
        Hash::of(&b)
    }

    pub fn int(v: i32) -> Hash {
        let mut b = vec![8];
        b.extend_from_slice(&v.to_le_bytes());
        Hash::of(&b)
    }

    pub fn long(v: i64) -> Hash {
        let mut b = vec![9];
        b.extend_from_slice(&v.to_le_bytes());
        Hash::of(&b)
    }

    pub fn float(v: f32) -> Hash {
        let mut b = vec![10];
        b.extend_from_slice(&v.to_bits().to_le_bytes());
        Hash::of(&b)
    }

    pub fn double(v: f64) -> Hash {
        let mut b = vec![11];
        b.extend_from_slice(&v.to_bits().to_le_bytes());
        Hash::of(&b)
    }

    pub fn bool(v: bool) -> Hash {
        Hash::of(&[13, v as u8])
    }

    /// Tag, UTF-16 length, UTF-16 code units (little-endian).
    pub fn string(s: &str) -> Hash {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut b = Vec::with_capacity(5 + units.len() * 2);
        b.push(12);
        b.extend_from_slice(&(units.len() as i32).to_le_bytes());
        for u in units {
            b.extend_from_slice(&u.to_le_bytes());
        }
        Hash::of(&b)
    }

    /// Entries sorted by key hash, then value hash (unsigned).
    pub fn map(mut entries: Vec<(Hash, Hash)>) -> Hash {
        entries.sort();
        let mut b = Vec::with_capacity(2 + entries.len() * 8);
        b.push(2);
        for (k, v) in entries {
            b.extend_from_slice(&k.0.to_le_bytes());
            b.extend_from_slice(&v.0.to_le_bytes());
        }
        b.push(3);
        Hash::of(&b)
    }

    pub fn list(items: impl IntoIterator<Item = Hash>) -> Hash {
        let mut b = vec![4];
        for h in items {
            b.extend_from_slice(&h.0.to_le_bytes());
        }
        b.push(5);
        Hash::of(&b)
    }

    fn array<T: Copy, const N: usize>(open: u8, items: &[T], le: impl Fn(T) -> [u8; N]) -> Hash {
        let mut b = vec![open];
        for &x in items {
            b.extend_from_slice(&le(x));
        }
        b.push(open + 1);
        Hash::of(&b)
    }

    /// An NBT tag as `NbtOps.convertTo(HashOps)` hashes it.
    pub fn nbt(tag: &Tag) -> Hash {
        match tag {
            Tag::Byte(v) => Hash::byte(*v),
            Tag::Short(v) => Hash::short(*v),
            Tag::Int(v) => Hash::int(*v),
            Tag::Long(v) => Hash::long(*v),
            Tag::Float(v) => Hash::float(*v),
            Tag::Double(v) => Hash::double(*v),
            Tag::String(s) => Hash::string(s),
            Tag::ByteArray(a) => Hash::array(14, a, |x: u8| [x]),
            Tag::IntArray(a) => Hash::array(16, a, i32::to_le_bytes),
            Tag::LongArray(a) => Hash::array(18, a, i64::to_le_bytes),
            Tag::List(l) => Hash::list(l.iter().map(Hash::nbt)),
            Tag::Compound(c) => Hash::map(
                c.iter()
                    .map(|(k, v)| (Hash::string(k), Hash::nbt(v)))
                    .collect(),
            ),
        }
    }

    /// A text component sent as NBT, hashed in its codec form: style flags
    /// are booleans there (bytes in NBT), and mixed lists are not wrapped in
    /// `{"": ...}` compounds.
    pub fn text(tag: &Tag) -> Hash {
        const BOOLS: [&str; 6] = [
            "bold",
            "italic",
            "underlined",
            "strikethrough",
            "obfuscated",
            "interpret",
        ];
        match tag {
            Tag::Compound(c) if c.len() == 1 && c[0].0.is_empty() => Hash::text(&c[0].1),
            Tag::Compound(c) => Hash::map(
                c.iter()
                    .map(|(k, v)| {
                        let h = match v {
                            Tag::Byte(b) if BOOLS.contains(&k.as_str()) => Hash::bool(*b != 0),
                            _ => Hash::text(v),
                        };
                        (Hash::string(k), h)
                    })
                    .collect(),
            ),
            Tag::List(l) => Hash::list(l.iter().map(Hash::text)),
            other => Hash::nbt(other),
        }
    }
}

/// Registry entry names, for components that refer to registry entries
/// (enchantments are hashed by name, e.g. `minecraft:sharpness`).
pub trait RegistryNames {
    /// Full name (`minecraft:...`) of entry `id` of `registry` (given
    /// without namespace, e.g. `enchantment`).
    fn entry_name(&self, registry: &str, id: u32) -> Option<String>;
}

/// No registry knowledge: registry-dependent components are not hashed.
pub struct NoRegistries;

impl RegistryNames for NoRegistries {
    fn entry_name(&self, _: &str, _: u32) -> Option<String> {
        None
    }
}

const RARITY: [&str; 4] = ["common", "uncommon", "rare", "epic"];

/// The hash of a component value (raw network bytes), or `None` if this
/// component's codec form is not known here.
pub fn component_hash(s: Schema, id: u32, bytes: &[u8], names: &dyn RegistryNames) -> Option<Hash> {
    let name = s.component_name(id)?;
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let v = s.component(id)?.read_all(bytes).ok()?;
    Some(match name {
        "damage"
        | "max_damage"
        | "max_stack_size"
        | "repair_cost"
        | "ominous_bottle_amplifier"
        | "map_id" => Hash::int(v.as_i64()? as i32),
        "enchantment_glint_override" => match v {
            Value::Bool(b) => Hash::bool(b),
            _ => return None,
        },
        "rarity" => Hash::string(RARITY.get(v.as_i64()? as usize)?),
        "unbreakable" | "glider" | "creative_slot_lock" | "intangible_projectile" => match v {
            Value::Unit => Hash::map(Vec::new()),
            _ => return None,
        },
        "custom_name" | "item_name" => Hash::text(v.as_nbt()?),
        "lore" => {
            let l = v.as_list()?;
            let mut out = Vec::with_capacity(l.len());
            for t in l {
                out.push(Hash::text(t.as_nbt()?));
            }
            Hash::list(out)
        }
        "custom_data" => Hash::nbt(v.as_nbt()?),
        "enchantments" | "stored_enchantments" => {
            // 1.21.5+: a plain map name -> level
            let m = match &v {
                Value::Struct(f) => f.first()?,
                other => other,
            };
            let Value::Map(m) = m else {
                return None;
            };
            let mut out = Vec::with_capacity(m.len());
            for (k, lvl) in m {
                let key = match k.inner()? {
                    Value::Id(i) => names.entry_name("enchantment", *i as u32)?,
                    _ => return None,
                };
                out.push((Hash::string(&key), Hash::int(lvl.as_i64()? as i32)));
            }
            Hash::map(out)
        }
        _ => return None,
    })
}

/// Write a stack as `HashedStack.STREAM_CODEC` (1.21.5+ container clicks).
/// Components whose hash is unknown are sent with hash 0; the server then
/// resends that slot.
pub fn write_hashed_stack(w: &mut Writer, stack: &ItemStack, s: Schema, names: &dyn RegistryNames) {
    if stack.is_empty() {
        w.bool(false);
        return;
    }
    w.bool(true);
    w.var_i32(stack.item as i32).var_i32(stack.count);
    let entries = stack.entries(s).unwrap_or_default();
    let mut set = Vec::new();
    let mut removed = Vec::new();
    for e in entries {
        match e {
            PatchEntry::Set(id, b) => {
                set.push((id, component_hash(s, id, b, names).map_or(0, Hash::as_i32)))
            }
            PatchEntry::Removed(id) => removed.push(id),
        }
    }
    w.var_i32(set.len() as i32);
    for (id, h) in set {
        w.var_i32(id as i32).i32(h);
    }
    w.var_i32(removed.len() as i32);
    for id in removed {
        w.var_i32(id as i32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32c_check_value() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn primitives() {
        // Map entries are sorted, so building order does not matter.
        let a = Hash::map(vec![
            (Hash::string("a"), Hash::int(1)),
            (Hash::string("b"), Hash::int(2)),
        ]);
        let b = Hash::map(vec![
            (Hash::string("b"), Hash::int(2)),
            (Hash::string("a"), Hash::int(1)),
        ]);
        assert_eq!(a, b);
        assert_ne!(Hash::bool(true), Hash::byte(1));
        assert_eq!(Hash::text(&Tag::Byte(1)), Hash::byte(1));
    }
}
