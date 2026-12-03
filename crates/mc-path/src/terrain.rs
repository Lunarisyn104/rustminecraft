//! The world as the pathfinder sees it: where a player can stand, how much
//! room there is above a spot, and which columns are clear to walk or fall
//! through. Every height is in 1/16 block, so slabs, carpets, soul sand and
//! paths are exact without floating point.
//!
//! Everything errs on the side of caution: an unloaded block is a wall, any
//! collision above the floor blocks the body, and a spot next to lava, fire or
//! cactus (any of the 8 neighbours) is not a spot.

use crate::blocks::{self, Info, AVOID, BAD_FLOOR, CLIMB, HAZARD, ICE, SLOW, WATER};
use mc_physics::BlockGetter;
use mc_protocol::ProtocolVersion;

/// Player height (1.8) in 1/16 block, rounded up.
pub(crate) const BODY: i32 = 29;
/// Room needed above the floor to jump up a block (three blocks of air,
/// like vanilla players and Baritone need).
pub(crate) const JUMP_ROOM: i32 = 48;

// Spot kinds (`Spot::kind`).
pub(crate) const K_CLIMB: u8 = 1;
pub(crate) const K_WATER: u8 = 1 << 1;
pub(crate) const K_SLOW: u8 = 1 << 2;
pub(crate) const K_ICE: u8 = 1 << 3;

/// A place where the player can stand (or hang on a ladder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    /// Floor height inside the feet block, 0..16 (1/16 block).
    pub t: u8,
    /// Free room above the floor, capped at [`JUMP_ROOM`].
    pub head: u8,
    pub kind: u8,
}

pub(crate) struct Terrain<'a, G: ?Sized> {
    g: &'a G,
    table: &'static [Info],
}

impl<'a, G: BlockGetter + ?Sized> Terrain<'a, G> {
    pub fn new(g: &'a G, v: ProtocolVersion) -> Self {
        Self {
            g,
            table: blocks::table(v),
        }
    }

    /// `None` for unloaded chunks.
    #[inline]
    pub fn info(&self, x: i32, y: i32, z: i32) -> Option<Info> {
        let id = self.g.block_state(x, y, z)?;
        Some(
            self.table
                .get(id as usize)
                .copied()
                .unwrap_or(blocks::UNKNOWN),
        )
    }

    /// Free room above height `lo` (absolute, 1/16 block) in column `x, z`,
    /// up to `cap`. A block blocks from its bottom as soon as anything of it
    /// reaches above `lo`, water blocks above the feet block, and unloaded
    /// blocks block.
    pub fn room(&self, x: i32, z: i32, lo: i32, cap: i32) -> i32 {
        let y0 = lo >> 4;
        // Fences and walls reach 0.5 into the block above them.
        match self.info(x, y0 - 1, z) {
            Some(b) if (y0 - 1) * 16 + b.top as i32 <= lo => {}
            _ => return 0,
        }
        let mut yb = y0;
        while yb * 16 < lo + cap {
            let Some(i) = self.info(x, yb, z) else {
                return (yb * 16 - lo).clamp(0, cap);
            };
            let blocked = i.has(AVOID)
                || (i.solid() && yb * 16 + i.top as i32 > lo)
                || (i.has(WATER) && yb != y0);
            if blocked {
                return (yb * 16 - lo).clamp(0, cap);
            }
            yb += 1;
        }
        cap
    }

    #[inline]
    pub fn clear(&self, x: i32, z: i32, lo: i32, height: i32) -> bool {
        self.room(x, z, lo, height) >= height
    }

    /// Can the player stand with its feet in block `x, y, z`?
    pub fn spot(&self, x: i32, y: i32, z: i32) -> Option<Spot> {
        let f = self.info(x, y, z)?;
        if f.has(AVOID) {
            return None;
        }
        let mut kind = 0u8;
        let floor = if f.has(CLIMB) && !f.solid() {
            // Standing at the foot of a ladder or hanging on it.
            kind |= K_CLIMB;
            0
        } else if f.solid() {
            // A low block is the floor itself: slabs, carpets, soul sand,
            // paths, farmland, chests, ...
            if f.top >= 16 || f.has(BAD_FLOOR) {
                return None;
            }
            kind |= floor_kind(f);
            f.top
        } else {
            let b = self.info(x, y - 1, z)?;
            if b.top != 16 || b.has(AVOID | BAD_FLOOR) {
                return None;
            }
            kind |= floor_kind(b);
            0
        };
        if f.has(WATER) {
            kind |= K_WATER;
        }
        let lo = y * 16 + floor as i32;
        let head = self.room(x, z, lo, JUMP_ROOM);
        if head < BODY {
            return None;
        }
        // Nothing that burns or pricks next to the feet or the floor (a
        // knock-back must not end in lava).
        for (dx, dz) in crate::search::DIRS {
            for yy in [y, y - 1] {
                match self.info(x + dx, yy, z + dz) {
                    Some(n) if !n.has(HAZARD) => {}
                    _ => return None,
                }
            }
        }
        Some(Spot {
            t: floor,
            head: head as u8,
            kind,
        })
    }

    /// Can the player fall through block `x, y, z`?
    pub fn fall_through(&self, x: i32, y: i32, z: i32) -> bool {
        self.info(x, y, z)
            .is_some_and(|i| !i.solid() && !i.has(AVOID | WATER | CLIMB))
    }

    /// Friction of the block under a position (vanilla
    /// `getBlockPosBelowThatAffectsMyMovement`: 0.5 below the feet).
    pub fn friction_below(&self, v: ProtocolVersion, p: [f64; 3]) -> f32 {
        let (x, y, z) = (
            p[0].floor() as i32,
            (p[1] - 0.5000001).floor() as i32,
            p[2].floor() as i32,
        );
        self.g
            .block_state(x, y, z)
            .and_then(|id| mc_data::Blocks::of(v).state(id))
            .map_or(0.6, |s| s.block().friction())
    }

    pub fn is_climbable(&self, x: i32, y: i32, z: i32) -> bool {
        self.info(x, y, z).is_some_and(|i| i.has(CLIMB))
    }
}

fn floor_kind(i: Info) -> u8 {
    let mut k = 0;
    if i.has(SLOW) {
        k |= K_SLOW;
    }
    if i.has(ICE) {
        k |= K_ICE;
    }
    k
}
