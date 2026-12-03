//! Move costs in client ticks (what a move takes at walking speed), plus
//! penalties that make the search prefer flat, dry, boring routes.

/// One block at walking speed (4.317 m/s).
pub const WALK: f32 = 20.0 / 4.317;
/// Extra for jumping up a block.
pub const JUMP: f32 = 2.0;
/// Extra per block dropped (beyond the fall time itself): prefer stairs.
pub const FALL_PER_BLOCK: f32 = 1.0;
/// One block up a ladder (0.2 - gravity, then drag: 0.1176 b/t).
pub const LADDER_UP: f32 = 20.0 / 2.35;
/// One block down a ladder (0.15 b/t).
pub const LADDER_DOWN: f32 = 20.0 / 3.0;
/// Multipliers on the walking part of a move.
pub const WATER_MUL: f32 = 2.0;
pub const SLOW_MUL: f32 = 2.5;
pub const ICE_MUL: f32 = 1.5;

/// Ticks a player takes to fall `blocks` blocks from rest.
pub fn fall_ticks(blocks: f32) -> f32 {
    let (mut y, mut vy, mut t) = (0.0f32, 0.0f32, 0u32);
    while -y < blocks && t < 200 {
        vy = (vy - 0.08) * 0.98;
        y += vy;
        t += 1;
    }
    t as f32
}

#[cfg(test)]
mod tests {
    #[test]
    fn falls() {
        assert_eq!(super::fall_ticks(0.0), 0.0);
        assert_eq!(super::fall_ticks(1.0), 5.0);
        assert_eq!(super::fall_ticks(3.0), 9.0);
    }
}
