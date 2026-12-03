//! Paletted containers, kept packed exactly as the server sends them
//! (vanilla `PalettedContainer` + `SimpleBitStorage`): entries never span
//! two longs, `64 / bits` entries per long, lowest bits first.

use mc_protocol::{Error, ProtocolVersion, Reader, Result, Writer};

/// How a container maps wire bit counts to storage (vanilla `Strategy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Strategy {
    /// log2 of the number of entries (12 for 16³ blocks, 6 for 4³ biomes).
    pub size_bits: u8,
    /// Smallest bit count of an indirect palette (4 for blocks, 1 for biomes).
    pub min_indirect: u8,
    /// Largest bit count of an indirect palette (8 for blocks, 3 for biomes).
    pub max_indirect: u8,
    /// Bits of the global palette: `ceil(log2(registry size))`.
    pub global_bits: u8,
}

impl Strategy {
    pub const fn blocks(global_bits: u8) -> Self {
        Self {
            size_bits: 12,
            min_indirect: 4,
            max_indirect: 8,
            global_bits,
        }
    }

    pub const fn biomes(global_bits: u8) -> Self {
        Self {
            size_bits: 6,
            min_indirect: 1,
            max_indirect: 3,
            global_bits,
        }
    }

    pub const fn size(self) -> usize {
        1 << self.size_bits
    }

    /// Storage bits and palette type for a bit count read from the wire.
    fn storage(self, wire_bits: u8) -> (Kind, u8) {
        match wire_bits {
            0 => (Kind::Single, 0),
            b if b <= self.max_indirect => (Kind::Indirect, b.max(self.min_indirect)),
            _ => (Kind::Direct, self.global_bits),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Single,
    Indirect,
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Palette {
    Single(u32),
    Indirect(Box<[u32]>),
    Direct,
}

/// Number of longs holding `size` entries of `bits` bits.
const fn longs_for(size: usize, bits: u8) -> usize {
    if bits == 0 {
        0
    } else {
        let per = 64 / bits as usize;
        size.div_ceil(per)
    }
}

/// A packed 16³ (blocks) or 4³ (biomes) array of registry ids.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PalettedContainer {
    bits: u8,
    palette: Palette,
    data: Box<[u64]>,
}

impl PalettedContainer {
    /// A container where every entry is `value`.
    pub fn single(value: u32) -> Self {
        Self {
            bits: 0,
            palette: Palette::Single(value),
            data: Box::new([]),
        }
    }

    /// Decode from the wire (vanilla `PalettedContainer.read`).
    pub fn read(r: &mut Reader, s: Strategy, v: ProtocolVersion) -> Result<Self> {
        let wire_bits = r.u8()?;
        let (kind, bits) = s.storage(wire_bits);
        let palette = match kind {
            Kind::Single => Palette::Single(r.var_i32()? as u32),
            Kind::Indirect => {
                let n = r.len_prefix(1)?;
                if n == 0 || n > 1 << bits {
                    return Err(Error::Invalid("bad palette length"));
                }
                Palette::Indirect(
                    (0..n)
                        .map(|_| r.var_i32().map(|v| v as u32))
                        .collect::<Result<_>>()?,
                )
            }
            Kind::Direct => Palette::Direct,
        };
        let expected = longs_for(s.size(), bits);
        // Before 1.21.5 the long array carries its own length (0 for a
        // single-value palette); since then it is implied by the bit count.
        let n = if v < ProtocolVersion::V1_21_5 {
            let n = r.len_prefix(8)?;
            if n != expected && kind != Kind::Single {
                return Err(Error::Invalid("paletted container size mismatch"));
            }
            n
        } else {
            expected
        };
        let raw = r.take(n * 8)?;
        let data: Box<[u64]> = if kind == Kind::Single {
            Box::new([])
        } else {
            raw.chunks_exact(8)
                .map(|c| u64::from_be_bytes(c.try_into().unwrap()))
                .collect()
        };
        Ok(Self {
            bits,
            palette,
            data,
        })
    }

    /// Encode in the wire format of `v` (the inverse of [`read`](Self::read)).
    pub fn write(&self, w: &mut Writer, v: ProtocolVersion) {
        w.u8(self.bits);
        match &self.palette {
            Palette::Single(x) => {
                w.var_i32(*x as i32);
            }
            Palette::Indirect(p) => {
                w.var_i32(p.len() as i32);
                for &x in p.iter() {
                    w.var_i32(x as i32);
                }
            }
            Palette::Direct => {}
        }
        if v < ProtocolVersion::V1_21_5 {
            w.var_i32(self.data.len() as i32);
        }
        for &l in self.data.iter() {
            w.i64(l as i64);
        }
    }

    #[inline]
    fn raw(&self, i: usize) -> u32 {
        let bits = self.bits as usize;
        let per = 64 / bits;
        let word = self.data[i / per];
        ((word >> ((i % per) * bits)) & ((1u64 << bits) - 1)) as u32
    }

    #[inline]
    fn set_raw(&mut self, i: usize, v: u32) {
        let bits = self.bits as usize;
        let per = 64 / bits;
        let shift = (i % per) * bits;
        let mask = ((1u64 << bits) - 1) << shift;
        let word = &mut self.data[i / per];
        *word = (*word & !mask) | ((v as u64) << shift & mask);
    }

    /// Registry id at `index` (`y << 8 | z << 4 | x` for blocks,
    /// `y << 4 | z << 2 | x` for biomes).
    #[inline]
    pub fn get(&self, index: usize) -> u32 {
        match &self.palette {
            Palette::Single(v) => *v,
            Palette::Indirect(p) => p.get(self.raw(index) as usize).copied().unwrap_or(0),
            Palette::Direct => self.raw(index),
        }
    }

    /// Set one entry, growing the palette like vanilla does. Returns the
    /// previous value.
    pub fn set(&mut self, index: usize, value: u32, s: Strategy) -> u32 {
        let old = self.get(index);
        if old == value {
            return old;
        }
        let slot = match &self.palette {
            Palette::Single(_) => None,
            Palette::Indirect(p) => match p.iter().position(|&x| x == value) {
                Some(i) => Some(i as u32),
                None if p.len() < 1 << self.bits => {
                    let mut np = p.to_vec();
                    np.push(value);
                    let i = p.len() as u32;
                    self.palette = Palette::Indirect(np.into_boxed_slice());
                    Some(i)
                }
                None => None,
            },
            Palette::Direct => Some(value),
        };
        match slot {
            Some(raw) => self.set_raw(index, raw),
            None => {
                self.grow(s, value);
                self.set(index, value, s);
            }
        }
        old
    }

    /// Re-pack into a larger palette that also has room for `value`.
    fn grow(&mut self, s: Strategy, value: u32) {
        let size = s.size();
        let values: Vec<u32> = (0..size).map(|i| self.get(i)).collect();
        let mut palette: Vec<u32> = match &self.palette {
            Palette::Single(v) => vec![*v],
            Palette::Indirect(p) => p.to_vec(),
            Palette::Direct => unreachable!("direct palettes never grow"),
        };
        palette.push(value);
        let need = mc_data::ceil_log2(palette.len() as u32).max(s.min_indirect);
        let (bits, direct) = if need <= s.max_indirect {
            (need, false)
        } else {
            (s.global_bits, true)
        };
        let mut c = Self {
            bits,
            palette: if direct {
                Palette::Direct
            } else {
                Palette::Indirect(palette.clone().into_boxed_slice())
            },
            data: vec![0u64; longs_for(size, bits)].into_boxed_slice(),
        };
        for (i, v) in values.into_iter().enumerate() {
            let raw = if direct {
                v
            } else {
                palette.iter().position(|&x| x == v).unwrap() as u32
            };
            c.set_raw(i, raw);
        }
        *self = c;
    }

    /// Storage bits per entry (0 for a single value).
    pub fn bits(&self) -> u8 {
        self.bits
    }

    /// The single value, if every entry is the same palette entry.
    pub fn single_value(&self) -> Option<u32> {
        match self.palette {
            Palette::Single(v) => Some(v),
            _ => None,
        }
    }

    /// Heap bytes owned by this container.
    pub fn heap_bytes(&self) -> usize {
        let pal = match &self.palette {
            Palette::Indirect(p) => p.len() * 4,
            _ => 0,
        };
        pal + self.data.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProtocolVersion::*;

    fn check_roundtrip(c: &PalettedContainer, s: Strategy) {
        for v in [V1_21_1, V26_3] {
            let mut buf = Vec::new();
            c.write(&mut Writer::new(&mut buf), v);
            let mut r = Reader::new(&buf);
            let d = PalettedContainer::read(&mut r, s, v).unwrap();
            assert!(r.is_empty());
            assert_eq!(&d, c);
        }
    }

    #[test]
    fn grows_through_every_palette_kind() {
        let s = Strategy::blocks(15);
        let mut c = PalettedContainer::single(0);
        let mut expect = vec![0u32; 4096];
        // 1 -> indirect 4 bits -> ... -> 8 bits -> direct.
        for i in 0..600usize {
            let idx = (i * 7919) % 4096;
            let val = (i as u32 * 31) % 20000 + 1;
            assert_eq!(c.set(idx, val, s), expect[idx]);
            expect[idx] = val;
            if i == 10 {
                assert_eq!(c.bits(), 4);
                check_roundtrip(&c, s);
            }
            if i == 100 {
                assert_eq!(c.bits(), 7);
                check_roundtrip(&c, s);
            }
        }
        assert_eq!(c.bits(), 15);
        for (i, &v) in expect.iter().enumerate() {
            assert_eq!(c.get(i), v);
        }
        check_roundtrip(&c, s);
        check_roundtrip(&PalettedContainer::single(5), s);
    }

    #[test]
    fn biomes() {
        let s = Strategy::biomes(7);
        let mut c = PalettedContainer::single(3);
        c.set(0, 9, s);
        assert_eq!(c.bits(), 1);
        for i in 0..64 {
            c.set(i, i as u32 % 5, s);
        }
        assert_eq!(c.bits(), 3);
        c.set(1, 60, s);
        c.set(2, 61, s);
        c.set(3, 62, s);
        c.set(4, 63, s);
        assert_eq!(c.bits(), 7);
        assert_eq!((c.get(1), c.get(4), c.get(5)), (60, 63, 0));
        check_roundtrip(&c, s);
    }
}
