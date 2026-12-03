//! Pathfinding and path following for headless Minecraft bots (F6).
//!
//! Built to be cheap and careful rather than fast on foot. The ideas come
//! from Baritone (block-grid A*, tick costs, partial paths), cut down to
//! what a large swarm can afford:
//!
//! * **Moves:** walk (with step-ups: slabs, carpets, paths), diagonal walk
//!   (level, both corners clear), jump up one block, drop down at most
//!   [`Config::max_fall`] blocks (3: no fall damage), ladders and vines up
//!   and down, and still shallow water. No sprinting, no parkour, no block
//!   breaking or placing.
//! * **Safety:** lava, fire, cactus, magma, cobwebs, berry bushes, powder
//!   snow, portals, flowing water, sculk sensors and the like are never
//!   entered, stood on or stood next to. Unloaded chunks are walls. Head
//!   room is checked for every move, and drops stop short of anything that
//!   could hurt. Every upcoming node is checked against the live world
//!   again before the bot gets there.
//! * **Cost:** a search expands at most [`Config::max_nodes`] nodes in one
//!   go, in a thread-local scratch area shared by every bot on the thread,
//!   so an idle bot holds no search memory. A per-thread node budget
//!   ([`set_thread_node_budget`]) spreads the searches of many bots over
//!   several ticks. Far goals are reached in stretches: a partial path
//!   towards the goal, and the next stretch planned near its end.
//!
//! [`find_path`] is the search alone; [`Navigator`] plans, follows the
//! path tick by tick with plain key presses through [`mc_physics`], and
//! re-plans when the world changes, the bot gets pushed off the path or it
//! stops making progress.

mod blocks;
mod budget;
pub mod cost;
mod follow;
mod goal;
mod search;
mod terrain;

pub use budget::set_thread_node_budget;
pub use follow::{Control, Failure, NavStats, Navigator, Status};
pub use goal::Goal;
pub use search::{find_path, scratch_bytes, SearchError, SearchResult};

/// How a path node is reached from the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// The first node (where the bot stands).
    Start,
    /// One block along an axis, level or stepping up/down less than 0.6.
    Walk,
    /// One block diagonally, level.
    Diagonal,
    /// Jump up onto the next block.
    Ascend,
    /// Walk off an edge and drop.
    Fall,
    ClimbUp,
    ClimbDown,
}

/// One step of a path.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathNode {
    /// Block the feet are in.
    pub pos: [i32; 3],
    /// Height the feet stand at (top of the floor: `pos[1]` for a full
    /// block below, `pos[1] + 0.5` on a slab, ...).
    pub floor: f64,
    pub mv: Move,
}

impl PathNode {
    /// Where the feet stand when centred on the block.
    pub fn center(&self) -> [f64; 3] {
        [
            self.pos[0] as f64 + 0.5,
            self.floor,
            self.pos[2] as f64 + 0.5,
        ]
    }
}

/// Search and follower settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Highest drop allowed, in blocks. 3 takes no fall damage.
    pub max_fall: u8,
    /// Most nodes one search expands before it settles for a partial path.
    pub max_nodes: u32,
    /// Weight on the heuristic (1.0 = shortest paths; more = fewer nodes
    /// expanded, slightly longer paths).
    pub heuristic_weight: f32,
    /// Walk through still, one-block-deep water.
    pub allow_water: bool,
    /// Use ladders and vines.
    pub allow_climbing: bool,
    pub allow_diagonal: bool,
    /// Ticks without getting closer to the next node before re-planning.
    pub stuck_ticks: u32,
    /// Re-plans in a row (without reaching a node in between) before
    /// giving up.
    pub max_replans: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_fall: 3,
            max_nodes: 8_000,
            heuristic_weight: 1.25,
            allow_water: true,
            allow_climbing: true,
            allow_diagonal: true,
            stuck_ticks: 60,
            max_replans: 6,
        }
    }
}

#[cfg(test)]
mod tests;
