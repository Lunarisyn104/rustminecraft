//! Network codec schemas, interpreted at runtime.
//!
//! The wire layout of every data component, particle option and a few
//! other values (slot displays, merchant offers, profiles, ...) is taken
//! from the server jar by `tools/extract/ItemExtract.java`, which walks
//! Mojang's `StreamCodec` objects by reflection, and compiled by
//! `tools/gen_items.py` into [`generated_schema`](crate::generated_schema):
//! one node array shared by every version, plus per-version tables that
//! point into it. This module reads values with those schemas: [`skip`]
//! to find where a value ends (no allocation), [`read`] for a generic
//! [`Value`] tree.
//!
//! ```
//! use mc_protocol::{schema::Schema, ProtocolVersion, Reader};
//!
//! let s = Schema::of(ProtocolVersion::V26_3);
//! let damage = s.component_id("damage").unwrap();
//! let codec = s.component(damage).unwrap();
//! let v = codec.read(&mut Reader::new(&[5])).unwrap();
//! assert_eq!(v.as_i64(), Some(5));
//! ```

use crate::codec::{Error, Reader, Result, Writer};
use crate::generated::ProtocolVersion;
use crate::generated_schema::{ALL, NODES, REGISTRIES};
use crate::item::ItemStack;
use crate::nbt::{self, Tag};

/// One schema node (see `tools/gen_items.py` for the wire meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub enum N {
    /// Hand-written vanilla code this crate has no schema for.
    Custom,
    Unit,
    Bool,
    Byte,
    Short,
    Int,
    VarInt,
    Long,
    VarLong,
    Float,
    Double,
    Bytes,
    Longs,
    Str,
    Nbt,
    Vec3f,
    Quat,
    Uuid,
    Text,
    Item,
    ItemDelimited,
    Patch,
    PatchDelimited,
    TypedComponent,
    ProfileProps,
    GameProfile,
    FixBytes(u16),
    Opt(u16),
    List(u16),
    FixList(u16, u16),
    Map(u16, u16),
    Either(u16, u16),
    LenPrefixed(u16),
    Reg(u16),
    Holder(u16, u16),
    HolderSet(u16),
    Bounds(u16),
    Struct(&'static [u16]),
    /// Key node, number of left cases (either keys), cases by key index.
    Dispatch(u16, u16, &'static [u16]),
    Ref(u16),
}

const NONE: u16 = u16::MAX;
const MAX_DEPTH: u32 = 512;

#[doc(hidden)]
pub struct VersionSchema {
    pub(crate) components: &'static [(&'static str, u16)],
    pub(crate) particles: &'static [(&'static str, u16)],
    pub(crate) codecs: &'static [(&'static str, u16)],
}

/// The schemas of one protocol version.
#[derive(Clone, Copy)]
pub struct Schema {
    v: &'static VersionSchema,
    version: ProtocolVersion,
}

impl std::fmt::Debug for Schema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Schema({})", self.version.name())
    }
}

impl Schema {
    pub fn of(version: ProtocolVersion) -> Self {
        Self {
            v: ALL[(version.protocol() - 767) as usize],
            version,
        }
    }

    pub fn version(self) -> ProtocolVersion {
        self.version
    }

    /// Number of data component types (`minecraft:data_component_type`).
    pub fn component_count(self) -> usize {
        self.v.components.len()
    }

    /// Component type name (without `minecraft:`) by network id.
    pub fn component_name(self, id: u32) -> Option<&'static str> {
        self.v.components.get(id as usize).map(|c| c.0)
    }

    pub fn component_id(self, name: &str) -> Option<u32> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        self.v
            .components
            .iter()
            .position(|c| c.0 == name)
            .map(|i| i as u32)
    }

    /// The network codec of a component type (`None`: unknown id, or a
    /// component that is never sent).
    pub fn component(self, id: u32) -> Option<Codec> {
        self.v
            .components
            .get(id as usize)
            .and_then(|c| self.codec_at(c.1))
    }

    /// Particle type name by network id.
    pub fn particle_name(self, id: u32) -> Option<&'static str> {
        self.v.particles.get(id as usize).map(|c| c.0)
    }

    /// The options codec of a particle type.
    pub fn particle(self, id: u32) -> Option<Codec> {
        self.v
            .particles
            .get(id as usize)
            .and_then(|c| self.codec_at(c.1))
    }

    /// A named codec: `particle`, `slot_display`, `recipe_display`,
    /// `recipe_display_entry`, `merchant_offers`, `resolvable_profile`,
    /// `painting_variant`, `wolf_variant`, `recipe_property_set`,
    /// `select_recipes`, `hashed_stack` (those the version has).
    pub fn codec(self, name: &str) -> Option<Codec> {
        self.v
            .codecs
            .iter()
            .find(|c| c.0 == name)
            .and_then(|c| self.codec_at(c.1))
    }

    fn codec_at(self, node: u16) -> Option<Codec> {
        (node != NONE).then_some(Codec { s: self, node })
    }
}

/// A codec of one version: read or skip one value.
#[derive(Clone, Copy, Debug)]
pub struct Codec {
    s: Schema,
    node: u16,
}

impl Codec {
    /// Advance past one value.
    pub fn skip(self, r: &mut Reader) -> Result<()> {
        skip(r, self.s, self.node, 0)
    }

    /// The bytes of one value.
    pub fn take<'a>(self, r: &mut Reader<'a>) -> Result<&'a [u8]> {
        let start = r.rest();
        self.skip(r)?;
        Ok(&start[..start.len() - r.remaining()])
    }

    /// Read one value as a generic tree.
    pub fn read(self, r: &mut Reader) -> Result<Value> {
        read(r, self.s, self.node, 0)
    }

    /// Read a value that must use all of `bytes`.
    pub fn read_all(self, bytes: &[u8]) -> Result<Value> {
        let mut r = Reader::new(bytes);
        let v = self.read(&mut r)?;
        if !r.is_empty() {
            return Err(Error::Invalid("trailing bytes after value"));
        }
        Ok(v)
    }
}

fn node(n: u16) -> N {
    NODES[n as usize]
}

/// Smallest possible encoding of a node, to bound hostile list lengths.
fn min_len(n: u16, depth: u32) -> usize {
    if depth > 8 {
        return 0;
    }
    match node(n) {
        N::Custom | N::Unit => 0,
        N::Struct(fs) => fs.iter().map(|&f| min_len(f, depth + 1)).sum(),
        N::Ref(x) => min_len(x, depth + 1),
        N::FixList(k, x) => k as usize * min_len(x, depth + 1),
        N::FixBytes(k) => k as usize,
        N::Short => 2,
        N::Int | N::Float => 4,
        N::Long | N::Double => 8,
        N::Vec3f => 12,
        N::Quat | N::Uuid => 16,
        _ => 1,
    }
}

fn count(r: &mut Reader, elem: u16) -> Result<usize> {
    let m = min_len(elem, 0);
    let n = r.len_prefix(m)?;
    if m == 0 && n > 1 << 16 {
        return Err(Error::Invalid("collection too large"));
    }
    Ok(n)
}

/// Read a dispatch key; returns the case index.
fn dispatch_key(r: &mut Reader, s: Schema, key: u16, left: u16, depth: u32) -> Result<usize> {
    let mut k = key;
    loop {
        match node(k) {
            N::Ref(x) => k = x,
            N::Reg(_) | N::VarInt => return Ok(r.var_i32()? as u32 as usize),
            N::Either(..) => {
                let is_left = r.bool()?;
                let id = r.var_i32()? as u32 as usize;
                return Ok(if is_left { id } else { left as usize + id });
            }
            _ => {
                // Unusual key: skip it, cannot select a case.
                skip(r, s, k, depth + 1)?;
                return Err(Error::Invalid("unsupported dispatch key"));
            }
        }
    }
}

fn case(cases: &[u16], i: usize) -> Result<u16> {
    match cases.get(i) {
        Some(&c) if c != NONE => Ok(c),
        _ => Err(Error::Invalid("unknown dispatch case")),
    }
}

/// Advance past one value of node `n`.
pub(crate) fn skip(r: &mut Reader, s: Schema, n: u16, depth: u32) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("value nested too deeply"));
    }
    let d = depth + 1;
    match node(n) {
        N::Custom => return Err(Error::Invalid("value without a schema")),
        N::Unit => {}
        N::Bool | N::Byte => r.skip(1)?,
        N::Short => r.skip(2)?,
        N::Int | N::Float => r.skip(4)?,
        N::Long | N::Double => r.skip(8)?,
        N::VarInt => {
            r.var_i32()?;
        }
        N::VarLong => {
            r.var_i64()?;
        }
        N::Bytes => {
            r.byte_array()?;
        }
        N::Longs => {
            let n = r.len_prefix(8)?;
            r.skip(n * 8)?;
        }
        N::Str => {
            r.str()?;
        }
        N::Nbt | N::Text => {
            nbt::skip(r)?;
        }
        N::Vec3f => r.skip(12)?,
        N::Quat | N::Uuid => r.skip(16)?,
        N::FixBytes(k) => r.skip(k as usize)?,
        N::Item => ItemStack::skip(r, s, false, d)?,
        N::ItemDelimited => ItemStack::skip(r, s, true, d)?,
        N::Patch => skip_patch(r, s, false, d)?,
        N::PatchDelimited => skip_patch(r, s, true, d)?,
        N::TypedComponent => {
            let id = r.var_i32()? as u32;
            let c = s
                .component(id)
                .ok_or(Error::Invalid("unknown component type"))?;
            skip(r, s, c.node, d)?;
        }
        N::ProfileProps => {
            let n = r.len_prefix(3)?;
            for _ in 0..n {
                r.str()?;
                r.str()?;
                if r.bool()? {
                    r.str()?;
                }
            }
        }
        N::GameProfile => {
            r.skip(16)?;
            r.str()?;
            skip_props(r)?;
        }
        N::Opt(x) => {
            if r.bool()? {
                skip(r, s, x, d)?;
            }
        }
        N::List(x) => {
            for _ in 0..count(r, x)? {
                skip(r, s, x, d)?;
            }
        }
        N::FixList(k, x) => {
            for _ in 0..k {
                skip(r, s, x, d)?;
            }
        }
        N::Map(k, v) => {
            let n = r.len_prefix(1)?;
            for _ in 0..n {
                skip(r, s, k, d)?;
                skip(r, s, v, d)?;
            }
        }
        N::Either(a, b) => {
            let x = if r.bool()? { a } else { b };
            skip(r, s, x, d)?;
        }
        N::LenPrefixed(_) => {
            r.byte_array()?;
        }
        N::Reg(_) => {
            r.var_i32()?;
        }
        N::Holder(_, x) => {
            if r.var_i32()? == 0 {
                skip(r, s, x, d)?;
            }
        }
        N::HolderSet(_) => {
            let n = r.var_i32()?;
            if n == 0 {
                r.str()?;
            } else {
                for _ in 0..(n - 1).min(r.remaining() as i32) {
                    r.var_i32()?;
                }
            }
        }
        N::Bounds(x) => {
            let flags = r.u8()?;
            if flags & 1 != 0 {
                skip(r, s, x, d)?;
            }
            if flags & 2 != 0 {
                skip(r, s, x, d)?;
            }
        }
        N::Struct(fs) => {
            for &f in fs {
                skip(r, s, f, d)?;
            }
        }
        N::Dispatch(k, left, cases) => {
            let i = dispatch_key(r, s, k, left, d)?;
            skip(r, s, case(cases, i)?, d)?;
        }
        N::Ref(x) => skip(r, s, x, d)?,
    }
    Ok(())
}

fn skip_props(r: &mut Reader) -> Result<()> {
    let n = r.len_prefix(3)?;
    for _ in 0..n {
        r.str()?;
        r.str()?;
        if r.bool()? {
            r.str()?;
        }
    }
    Ok(())
}

/// `DataComponentPatch`: added count, removed count, added entries
/// (type id + value, or + length-prefixed value when delimited), removed
/// type ids.
pub(crate) fn skip_patch(r: &mut Reader, s: Schema, delimited: bool, depth: u32) -> Result<()> {
    let added = r.len_prefix(2)?;
    let removed = r.len_prefix(1)?;
    for _ in 0..added {
        let id = r.var_i32()? as u32;
        if delimited {
            r.byte_array()?;
        } else {
            let c = s
                .component(id)
                .ok_or(Error::Invalid("unknown component type"))?;
            skip(r, s, c.node, depth + 1)?;
        }
    }
    for _ in 0..removed {
        r.var_i32()?;
    }
    Ok(())
}

/// A decoded value. Registry references stay numeric ids (their names
/// depend on the registry, which for data-driven registries comes from the
/// server).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Unit,
    Bool(bool),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Str(Box<str>),
    Bytes(Box<[u8]>),
    Longs(Box<[i64]>),
    /// NBT (also text components, which travel as NBT).
    Nbt(Option<Tag>),
    Uuid(u128),
    Item(ItemStack),
    /// A component patch: `(type id, value)` set, type ids removed.
    Patch(Vec<(u32, Value)>, Vec<u32>),
    /// A component with its type id.
    Typed(u32, Box<Value>),
    List(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Opt(Option<Box<Value>>),
    Either(bool, Box<Value>),
    /// Registry id (`reg`, or a holder that refers to a registry entry).
    Id(i32),
    /// An inline (direct) holder value.
    Direct(Box<Value>),
    /// A holder set given by tag name.
    Tag(Box<str>),
    Struct(Vec<Value>),
    /// Dispatched value: case index (key id) and value.
    Case(u32, Box<Value>),
}

impl Value {
    pub fn as_i64(&self) -> Option<i64> {
        Some(match *self {
            Value::Byte(v) => v as i64,
            Value::Short(v) => v as i64,
            Value::Int(v) | Value::Id(v) => v as i64,
            Value::Long(v) => v,
            Value::Bool(b) => b as i64,
            _ => return None,
        })
    }
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Value::Float(v) => Some(v as f64),
            Value::Double(v) => Some(v),
            _ => self.as_i64().map(|v| v as f64),
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Tag(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) | Value::Struct(l) => Some(l),
            _ => None,
        }
    }
    /// Field `i` of a struct.
    pub fn field(&self, i: usize) -> Option<&Value> {
        match self {
            Value::Struct(f) => f.get(i),
            _ => None,
        }
    }
    pub fn as_nbt(&self) -> Option<&Tag> {
        match self {
            Value::Nbt(t) => t.as_ref(),
            _ => None,
        }
    }
    /// Unwrap `Opt(Some(_))` / `Direct(_)`.
    pub fn inner(&self) -> Option<&Value> {
        match self {
            Value::Opt(v) => v.as_deref(),
            Value::Direct(v) | Value::Typed(_, v) | Value::Case(_, v) | Value::Either(_, v) => {
                Some(v)
            }
            _ => Some(self),
        }
    }
}

/// Read one value of node `n`.
pub(crate) fn read(r: &mut Reader, s: Schema, n: u16, depth: u32) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(Error::Invalid("value nested too deeply"));
    }
    let d = depth + 1;
    Ok(match node(n) {
        N::Custom => return Err(Error::Invalid("value without a schema")),
        N::Unit => Value::Unit,
        N::Bool => Value::Bool(r.bool()?),
        N::Byte => Value::Byte(r.i8()?),
        N::Short => Value::Short(r.i16()?),
        N::Int => Value::Int(r.i32()?),
        N::Float => Value::Float(r.f32()?),
        N::Long => Value::Long(r.i64()?),
        N::Double => Value::Double(r.f64()?),
        N::VarInt => Value::Int(r.var_i32()?),
        N::VarLong => Value::Long(r.var_i64()?),
        N::Bytes => Value::Bytes(r.byte_array()?.into()),
        N::Longs => {
            let n = r.len_prefix(8)?;
            Value::Longs((0..n).map(|_| r.i64()).collect::<Result<_>>()?)
        }
        N::Str => Value::Str(r.str()?.into()),
        N::Nbt | N::Text => Value::Nbt(nbt::read(r)?),
        N::Vec3f => Value::Struct(vec![
            Value::Float(r.f32()?),
            Value::Float(r.f32()?),
            Value::Float(r.f32()?),
        ]),
        N::Quat => Value::Struct(vec![
            Value::Float(r.f32()?),
            Value::Float(r.f32()?),
            Value::Float(r.f32()?),
            Value::Float(r.f32()?),
        ]),
        N::Uuid => Value::Uuid(r.uuid()?),
        N::FixBytes(k) => Value::Bytes(r.take(k as usize)?.into()),
        N::Item => Value::Item(ItemStack::decode_depth(r, s, d)?),
        N::ItemDelimited => {
            let start = r.rest();
            ItemStack::skip(r, s, true, d)?;
            Value::Bytes(start[..start.len() - r.remaining()].into())
        }
        N::Patch => read_patch(r, s, d)?,
        N::PatchDelimited => {
            let added = r.len_prefix(2)?;
            let removed = r.len_prefix(1)?;
            let mut set = Vec::with_capacity(added);
            for _ in 0..added {
                let id = r.var_i32()? as u32;
                let bytes = r.byte_array()?;
                let c = s
                    .component(id)
                    .ok_or(Error::Invalid("unknown component type"))?;
                set.push((id, read(&mut Reader::new(bytes), s, c.node, d)?));
            }
            let rem = (0..removed)
                .map(|_| Ok(r.var_i32()? as u32))
                .collect::<Result<_>>()?;
            Value::Patch(set, rem)
        }
        N::TypedComponent => {
            let id = r.var_i32()? as u32;
            let c = s
                .component(id)
                .ok_or(Error::Invalid("unknown component type"))?;
            Value::Typed(id, Box::new(read(r, s, c.node, d)?))
        }
        N::ProfileProps => read_props(r)?,
        N::GameProfile => Value::Struct(vec![
            Value::Uuid(r.uuid()?),
            Value::Str(r.str()?.into()),
            read_props(r)?,
        ]),
        N::Opt(x) => Value::Opt(if r.bool()? {
            Some(Box::new(read(r, s, x, d)?))
        } else {
            None
        }),
        N::List(x) => {
            let n = count(r, x)?;
            let mut out = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                out.push(read(r, s, x, d)?);
            }
            Value::List(out)
        }
        N::FixList(k, x) => Value::List((0..k).map(|_| read(r, s, x, d)).collect::<Result<_>>()?),
        N::Map(k, v) => {
            let n = r.len_prefix(1)?;
            let mut out = Vec::with_capacity(n.min(1024));
            for _ in 0..n {
                out.push((read(r, s, k, d)?, read(r, s, v, d)?));
            }
            Value::Map(out)
        }
        N::Either(a, b) => {
            let left = r.bool()?;
            Value::Either(left, Box::new(read(r, s, if left { a } else { b }, d)?))
        }
        N::LenPrefixed(x) => {
            let bytes = r.byte_array()?;
            read(&mut Reader::new(bytes), s, x, d)?
        }
        N::Reg(_) => Value::Id(r.var_i32()?),
        N::Holder(_, x) => match r.var_i32()? {
            0 => Value::Direct(Box::new(read(r, s, x, d)?)),
            id => Value::Id(id - 1),
        },
        N::HolderSet(_) => {
            let n = r.var_i32()?;
            if n == 0 {
                Value::Tag(r.str()?.into())
            } else {
                let n = (n - 1) as usize;
                if n > r.remaining() {
                    return Err(Error::Eof);
                }
                Value::List(
                    (0..n)
                        .map(|_| Ok(Value::Id(r.var_i32()?)))
                        .collect::<Result<_>>()?,
                )
            }
        }
        N::Bounds(x) => {
            let flags = r.u8()?;
            let min = if flags & 1 != 0 {
                Some(Box::new(read(r, s, x, d)?))
            } else {
                None
            };
            let max = if flags & 2 != 0 {
                Some(Box::new(read(r, s, x, d)?))
            } else {
                None
            };
            Value::Struct(vec![Value::Opt(min), Value::Opt(max)])
        }
        N::Struct(fs) => Value::Struct(
            fs.iter()
                .map(|&f| read(r, s, f, d))
                .collect::<Result<_>>()?,
        ),
        N::Dispatch(k, left, cases) => {
            let i = dispatch_key(r, s, k, left, d)?;
            Value::Case(i as u32, Box::new(read(r, s, case(cases, i)?, d)?))
        }
        N::Ref(x) => read(r, s, x, d)?,
    })
}

fn read_props(r: &mut Reader) -> Result<Value> {
    let n = r.len_prefix(3)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let name = Value::Str(r.str()?.into());
        let value = Value::Str(r.str()?.into());
        let sig = Value::Opt(r.option(|r| Ok(Box::new(Value::Str(r.str()?.into()))))?);
        out.push(Value::Struct(vec![name, value, sig]));
    }
    Ok(Value::List(out))
}

fn read_patch(r: &mut Reader, s: Schema, d: u32) -> Result<Value> {
    let added = r.len_prefix(2)?;
    let removed = r.len_prefix(1)?;
    let mut set = Vec::with_capacity(added.min(256));
    for _ in 0..added {
        let id = r.var_i32()? as u32;
        let c = s
            .component(id)
            .ok_or(Error::Invalid("unknown component type"))?;
        set.push((id, read(r, s, c.node, d)?));
    }
    let rem = (0..removed)
        .map(|_| Ok(r.var_i32()? as u32))
        .collect::<Result<_>>()?;
    Ok(Value::Patch(set, rem))
}

/// Registry names used by `reg`/`holder`/`holderset` nodes.
pub fn registry_name(index: u16) -> Option<&'static str> {
    REGISTRIES.get(index as usize).copied()
}

/// Write a VarInt-length-prefixed copy of `value` (for delimited patches).
pub(crate) fn write_delimited(w: &mut Writer, value: &[u8]) {
    w.byte_array(value);
}
