//! Item stacks.
//!
//! A stack is an item id, a count and a *component patch*: the changes to
//! the item's default components (added or replaced values, removed
//! types). The patch is kept exactly as the server sent it (raw bytes,
//! sized with the version's [`Schema`]), which keeps stacks small, makes
//! re-encoding byte-exact and lets callers decode only the components they
//! look at ([`ItemStack::component`]).

use crate::codec::{Error, Reader, Result, Writer};
use crate::schema::{self, Schema, Value};

/// An item stack. `count <= 0` is the empty stack.
#[derive(Debug, Clone, PartialEq, Eq, Default, Hash)]
pub struct ItemStack {
    /// Id in the `minecraft:item` registry.
    pub item: u32,
    pub count: i32,
    /// Raw `DataComponentPatch` (non-delimited form); `None` when empty.
    patch: Option<Box<[u8]>>,
}

/// One entry of a component patch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchEntry<'a> {
    /// A component set to a value (type id, raw value bytes).
    Set(u32, &'a [u8]),
    /// A default component removed (type id).
    Removed(u32),
}

const EMPTY_PATCH: [u8; 2] = [0, 0];

impl ItemStack {
    pub const EMPTY: ItemStack = ItemStack {
        item: 0,
        count: 0,
        patch: None,
    };

    /// A stack with the item's default components.
    pub fn new(item: u32, count: i32) -> Self {
        Self {
            item,
            count,
            patch: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count <= 0
    }

    /// `ItemStack.OPTIONAL_STREAM_CODEC`: count, item, component patch.
    pub fn decode(r: &mut Reader, s: Schema) -> Result<Self> {
        Self::decode_depth(r, s, 0)
    }

    pub(crate) fn decode_depth(r: &mut Reader, s: Schema, depth: u32) -> Result<Self> {
        let count = r.var_i32()?;
        if count <= 0 {
            return Ok(Self::EMPTY);
        }
        let item = r.var_i32()? as u32;
        let start = r.rest();
        schema::skip_patch(r, s, false, depth + 1)?;
        let bytes = &start[..start.len() - r.remaining()];
        Ok(Self {
            item,
            count,
            patch: (bytes != EMPTY_PATCH).then(|| bytes.into()),
        })
    }

    pub(crate) fn skip(r: &mut Reader, s: Schema, delimited: bool, depth: u32) -> Result<()> {
        if r.var_i32()? <= 0 {
            return Ok(());
        }
        r.var_i32()?;
        schema::skip_patch(r, s, delimited, depth + 1)
    }

    /// Encode as `OPTIONAL_STREAM_CODEC` (what the server sends).
    pub fn encode(&self, w: &mut Writer) {
        if self.is_empty() {
            w.var_i32(0);
            return;
        }
        w.var_i32(self.count).var_i32(self.item as i32);
        w.bytes(self.patch.as_deref().unwrap_or(&EMPTY_PATCH));
    }

    /// Encode as `OPTIONAL_UNTRUSTED_STREAM_CODEC`: every added component
    /// value length-prefixed (serverbound creative slots, 1.21.5+).
    pub fn encode_delimited(&self, w: &mut Writer, s: Schema) -> Result<()> {
        if self.is_empty() {
            w.var_i32(0);
            return Ok(());
        }
        w.var_i32(self.count).var_i32(self.item as i32);
        let (added, removed) = self.counts();
        w.var_i32(added as i32).var_i32(removed as i32);
        let mut rem = Vec::new();
        for e in self.entries(s)? {
            match e {
                PatchEntry::Set(id, bytes) => {
                    w.var_i32(id as i32);
                    schema::write_delimited(w, bytes);
                }
                PatchEntry::Removed(id) => rem.push(id),
            }
        }
        for id in rem {
            w.var_i32(id as i32);
        }
        Ok(())
    }

    /// The raw patch bytes (`[0, 0]` when there is none).
    pub fn patch_bytes(&self) -> &[u8] {
        self.patch.as_deref().unwrap_or(&EMPTY_PATCH)
    }

    /// Whether the stack carries no component changes.
    pub fn has_default_components(&self) -> bool {
        self.patch.is_none()
    }

    fn counts(&self) -> (usize, usize) {
        let mut r = Reader::new(self.patch_bytes());
        (
            r.var_i32().unwrap_or(0) as usize,
            r.var_i32().unwrap_or(0) as usize,
        )
    }

    /// The patch entries: set components first, then removed ones.
    pub fn entries(&self, s: Schema) -> Result<Vec<PatchEntry<'_>>> {
        let mut r = Reader::new(self.patch_bytes());
        let added = r.len_prefix(2)?;
        let removed = r.len_prefix(1)?;
        let mut out = Vec::with_capacity(added + removed);
        for _ in 0..added {
            let id = r.var_i32()? as u32;
            let c = s
                .component(id)
                .ok_or(Error::Invalid("unknown component type"))?;
            out.push(PatchEntry::Set(id, c.take(&mut r)?));
        }
        for _ in 0..removed {
            out.push(PatchEntry::Removed(r.var_i32()? as u32));
        }
        Ok(out)
    }

    /// What the patch says about a component: `Some(Some(value))` set,
    /// `Some(None)` removed, `None` not in the patch (the item's default).
    pub fn component(&self, s: Schema, name: &str) -> Option<Option<Value>> {
        let id = s.component_id(name)?;
        for e in self.entries(s).ok()? {
            match e {
                PatchEntry::Set(i, bytes) if i == id => {
                    return Some(s.component(id)?.read_all(bytes).ok());
                }
                PatchEntry::Removed(i) if i == id => return Some(None),
                _ => {}
            }
        }
        None
    }

    /// Set (replace) a component's raw value.
    pub fn set_component_raw(&mut self, s: Schema, id: u32, value: &[u8]) -> Result<()> {
        self.edit(s, |set, rem| {
            rem.retain(|&r| r != id);
            match set.iter_mut().find(|e| e.0 == id) {
                Some(e) => e.1 = value.to_vec(),
                None => set.push((id, value.to_vec())),
            }
        })
    }

    /// Drop a component from the patch (back to the item's default).
    pub fn reset_component(&mut self, s: Schema, id: u32) -> Result<()> {
        self.edit(s, |set, rem| {
            set.retain(|e| e.0 != id);
            rem.retain(|&r| r != id);
        })
    }

    fn edit(
        &mut self,
        s: Schema,
        f: impl FnOnce(&mut Vec<(u32, Vec<u8>)>, &mut Vec<u32>),
    ) -> Result<()> {
        let mut set = Vec::new();
        let mut rem = Vec::new();
        for e in self.entries(s)? {
            match e {
                PatchEntry::Set(id, b) => set.push((id, b.to_vec())),
                PatchEntry::Removed(id) => rem.push(id),
            }
        }
        f(&mut set, &mut rem);
        if set.is_empty() && rem.is_empty() {
            self.patch = None;
            return Ok(());
        }
        let mut buf = Vec::new();
        let mut w = Writer::new(&mut buf);
        w.var_i32(set.len() as i32).var_i32(rem.len() as i32);
        for (id, b) in &set {
            w.var_i32(*id as i32).bytes(b);
        }
        for id in &rem {
            w.var_i32(*id as i32);
        }
        self.patch = Some(buf.into());
        Ok(())
    }

    /// Same item and same components (vanilla `isSameItemSameComponents`):
    /// the patches hold the same entries, in any order.
    pub fn same_item_same_components(&self, other: &ItemStack, s: Schema) -> bool {
        if self.item != other.item {
            return false;
        }
        if self.patch == other.patch {
            return true;
        }
        match (self.entries(s), other.entries(s)) {
            (Ok(mut a), Ok(mut b)) => {
                if a.len() != b.len() {
                    return false;
                }
                let key = |e: &PatchEntry| match *e {
                    PatchEntry::Set(id, b) => (0, id, b.to_vec()),
                    PatchEntry::Removed(id) => (1, id, Vec::new()),
                };
                a.sort_by_key(key);
                b.sort_by_key(key);
                a == b
            }
            _ => false,
        }
    }

    /// Bytes this stack owns on the heap.
    pub fn heap_size(&self) -> usize {
        self.patch.as_ref().map_or(0, |p| p.len())
    }

    /// A copy with another count (empty when `count <= 0`).
    pub fn with_count(&self, count: i32) -> ItemStack {
        if count <= 0 {
            return ItemStack::EMPTY;
        }
        ItemStack {
            count,
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProtocolVersion;

    #[test]
    fn plain_and_patched_stacks_roundtrip() {
        let s = Schema::of(ProtocolVersion::V26_3);
        let damage = s.component_id("damage").unwrap();
        let name = s.component_id("custom_name").unwrap();
        let mut buf = Vec::new();
        let mut w = Writer::new(&mut buf);
        // 1x item 7: +damage 5, +custom_name "x" (NBT string), -name
        w.var_i32(1).var_i32(7).var_i32(2).var_i32(1);
        w.var_i32(damage as i32).var_i32(5);
        w.var_i32(name as i32).u8(8).u16(1).u8(b'x');
        w.var_i32(name as i32);
        w.var_i32(0); // a second, empty stack
        let mut r = Reader::new(&buf);
        let a = ItemStack::decode(&mut r, s).unwrap();
        let b = ItemStack::decode(&mut r, s).unwrap();
        assert!(r.is_empty());
        assert!(b.is_empty());
        assert_eq!(a.component(s, "damage").unwrap().unwrap().as_i64(), Some(5));
        assert_eq!(a.entries(s).unwrap().len(), 3);
        let mut out = Vec::new();
        a.encode(&mut Writer::new(&mut out));
        assert_eq!(out, buf[..out.len()]);

        let mut c = a.clone();
        c.reset_component(s, name).unwrap();
        c.reset_component(s, damage).unwrap();
        assert!(c.has_default_components());
        assert!(!c.same_item_same_components(&a, s));
        c.set_component_raw(s, damage, &[5]).unwrap();
        assert_eq!(c.component(s, "damage").unwrap().unwrap().as_i64(), Some(5));
    }

    #[test]
    fn delimited_encoding() {
        let s = Schema::of(ProtocolVersion::V1_21_5);
        let damage = s.component_id("damage").unwrap();
        let mut a = ItemStack::new(3, 1);
        a.set_component_raw(s, damage, &[0x96, 0x01]).unwrap();
        let mut out = Vec::new();
        a.encode_delimited(&mut Writer::new(&mut out), s).unwrap();
        assert_eq!(out, [1, 3, 1, 0, damage as u8, 2, 0x96, 0x01]);
        let mut r = Reader::new(&out);
        ItemStack::skip(&mut r, s, true, 0).unwrap();
        assert!(r.is_empty());
    }
}
