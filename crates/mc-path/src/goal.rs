//! Where to go.

use crate::cost::{FALL_PER_BLOCK, JUMP, WALK};

/// A navigation goal. Positions are the block the player's feet end up in.
#[derive(Debug, Clone, PartialEq)]
pub enum Goal {
    /// Feet exactly in this block.
    Block([i32; 3]),
    /// Feet within `radius` blocks (straight-line, measured between block
    /// positions) of this block.
    Near { pos: [i32; 3], radius: f32 },
    /// Any height in this block column.
    Xz { x: i32, z: i32 },
    /// Feet at this height, anywhere.
    YLevel(i32),
    /// Whichever of these is closest.
    Any(Vec<Goal>),
}

/// Horizontal distance with diagonal steps (in blocks).
#[inline]
fn octile(dx: i32, dz: i32) -> f32 {
    let (a, b) = (dx.unsigned_abs(), dz.unsigned_abs());
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    (hi - lo) as f32 + lo as f32 * std::f32::consts::SQRT_2
}

#[inline]
fn vertical(dy: i32) -> f32 {
    if dy > 0 {
        dy as f32 * JUMP
    } else {
        -dy as f32 * FALL_PER_BLOCK
    }
}

impl Goal {
    /// Whether a player with its feet in `p` has arrived.
    pub fn is_goal(&self, p: [i32; 3]) -> bool {
        match self {
            Goal::Block(b) => p == *b,
            Goal::Near { pos, radius } => {
                let d = [p[0] - pos[0], p[1] - pos[1], p[2] - pos[2]];
                let sq = d.iter().map(|&v| (v as i64) * (v as i64)).sum::<i64>();
                (sq as f64) <= (*radius as f64) * (*radius as f64)
            }
            Goal::Xz { x, z } => p[0] == *x && p[2] == *z,
            Goal::YLevel(y) => p[1] == *y,
            Goal::Any(g) => g.iter().any(|g| g.is_goal(p)),
        }
    }

    /// Estimated cost (ticks) from `p` to the goal.
    pub fn heuristic(&self, p: [i32; 3]) -> f32 {
        match self {
            Goal::Block(b) => octile(b[0] - p[0], b[2] - p[2]) * WALK + vertical(b[1] - p[1]),
            Goal::Near { pos, radius } => {
                let d = [
                    (p[0] - pos[0]) as f32,
                    (p[1] - pos[1]) as f32,
                    (p[2] - pos[2]) as f32,
                ];
                let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                (dist - radius).max(0.0) * WALK
            }
            Goal::Xz { x, z } => octile(x - p[0], z - p[2]) * WALK,
            Goal::YLevel(y) => vertical(y - p[1]),
            Goal::Any(g) => g
                .iter()
                .map(|g| g.heuristic(p))
                .fold(f32::INFINITY, f32::min),
        }
    }
}
