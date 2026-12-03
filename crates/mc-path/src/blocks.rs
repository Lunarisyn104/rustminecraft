//! What the pathfinder needs to know about every block state, packed into
//! two bytes per state and built once per protocol version (shared by every
//! bot in the process).

use mc_data::{Blocks, FluidKind, PhysicsData};
use mc_protocol::ProtocolVersion;
use std::sync::OnceLock;

/// Never stand in, walk through or fall through it (lava, fire, cobwebs,
/// berry bushes, powder snow, portals, flowing water, ...).
pub(crate) const AVOID: u8 = 1;
/// Not something to stand on (magma, slime, beds, dripleaf, cactus, ...).
pub(crate) const BAD_FLOOR: u8 = 1 << 1;
/// Ladders, vines and the other `climbable` blocks.
pub(crate) const CLIMB: u8 = 1 << 2;
/// Still water (sources, waterlogged blocks).
pub(crate) const WATER: u8 = 1 << 3;
/// Dangerous to stand next to (lava, fire, cactus).
pub(crate) const HAZARD: u8 = 1 << 4;
/// Slows walking down (soul sand, honey).
pub(crate) const SLOW: u8 = 1 << 5;
/// Slippery (ice): harder to stop on.
pub(crate) const ICE: u8 = 1 << 6;

/// One block state as the pathfinder sees it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Info {
    /// Top of the collision shape in 1/16 block (0 = no collision, 16 =
    /// full height, 24 = fences and walls).
    pub top: u8,
    pub flags: u8,
}

impl Info {
    #[inline]
    pub fn has(self, f: u8) -> bool {
        self.flags & f != 0
    }
    #[inline]
    pub fn solid(self) -> bool {
        self.top != 0
    }
}

/// Info for an id that is not in the registry: treat it like a wall.
pub(crate) const UNKNOWN: Info = Info {
    top: 16,
    flags: AVOID | BAD_FLOOR,
};

/// Per-state table of a version (`table[state_id]`).
pub(crate) fn table(v: ProtocolVersion) -> &'static [Info] {
    static T: [OnceLock<Box<[Info]>>; ProtocolVersion::ALL.len()] =
        [const { OnceLock::new() }; ProtocolVersion::ALL.len()];
    T[v as usize].get_or_init(|| build(v))
}

fn build(v: ProtocolVersion) -> Box<[Info]> {
    let blocks = Blocks::of(v);
    let data = PhysicsData::of(v);
    let mut out = vec![Info::default(); blocks.state_count() as usize].into_boxed_slice();
    let tagged = |tag: &str, name: &str| data.block_has_tag(name, tag);
    for b in blocks.iter() {
        let full = b.name();
        let name = full.strip_prefix("minecraft:").unwrap_or(full);
        let mut base = 0u8;
        if tagged("climbable", full) {
            base |= CLIMB;
        }
        if tagged("ice", full) {
            base |= ICE;
        }
        if b.physics().speed_factor < 0.99 {
            base |= SLOW;
        }
        match name {
            "fire" | "soul_fire" => base |= AVOID | HAZARD | BAD_FLOOR,
            "cactus" => base |= AVOID | HAZARD | BAD_FLOOR,
            "campfire" | "soul_campfire" | "magma_block" | "pointed_dripstone" => {
                base |= AVOID | BAD_FLOOR
            }
            "cobweb"
            | "sweet_berry_bush"
            | "wither_rose"
            | "powder_snow"
            | "nether_portal"
            | "end_portal"
            | "end_gateway"
            | "bubble_column"
            | "moving_piston"
            | "scaffolding"
            | "tripwire"
            | "sculk_sensor"
            | "calibrated_sculk_sensor"
            | "sculk_shrieker"
            | "lava_cauldron"
            | "big_dripleaf"
            | "big_dripleaf_stem"
            | "turtle_egg"
            | "sniffer_egg" => base |= AVOID | BAD_FLOOR,
            "slime_block" | "honey_block" => base |= BAD_FLOOR,
            _ if tagged("beds", full) => base |= BAD_FLOOR,
            _ => {}
        }
        for s in b.states() {
            let mut flags = base;
            if let Some(f) = s.fluid() {
                match f.kind {
                    FluidKind::Lava => flags |= AVOID | HAZARD | BAD_FLOOR,
                    // Flowing water pushes the player around: stay out.
                    FluidKind::Water if f.source => flags |= WATER,
                    FluidKind::Water => flags |= AVOID,
                }
            }
            let top = s
                .collision()
                .iter()
                .map(|b| b.max[1])
                .fold(0.0f64, f64::max);
            // Ladders have a thin collision plate against their wall; the
            // player climbs in the rest of the block.
            let top = if s.collision().is_empty() || flags & CLIMB != 0 {
                0
            } else {
                // Rounded up to 1/16; at least 1 so "has collision" is
                // never lost to rounding.
                ((top * 16.0 - 1e-6).ceil() as i32).clamp(1, 32) as u8
            };
            out[s.id() as usize] = Info { top, flags };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        for &v in ProtocolVersion::ALL {
            let b = Blocks::of(v);
            let t = table(v);
            let get = |s: &str| t[b.parse(s).unwrap().id() as usize];
            assert_eq!(get("air"), Info::default(), "{v:?}");
            assert_eq!(get("stone").top, 16);
            assert_eq!(get("smooth_stone_slab[type=bottom]").top, 8);
            assert_eq!(get("smooth_stone_slab[type=top]").top, 16);
            assert_eq!(get("oak_fence").top, 24);
            assert_eq!(get("white_carpet").top, 1);
            assert_eq!(get("soul_sand").top, 14);
            assert!(get("soul_sand").has(SLOW));
            assert!(get("lava").has(AVOID | HAZARD));
            assert!(get("water").has(WATER) && !get("water").has(AVOID));
            assert!(get("water[level=3]").has(AVOID));
            assert!(get("ladder[facing=west]").has(CLIMB) && get("ladder[facing=west]").top == 0);
            assert!(get("vine").has(CLIMB));
            assert!(get("ice").has(ICE));
            assert!(get("magma_block").has(BAD_FLOOR));
            assert!(get("red_bed").has(BAD_FLOOR));
            assert!(get("cactus").has(HAZARD));
            assert!(get("short_grass").flags == 0 && get("short_grass").top == 0);
        }
    }
}
