//! A* over the block grid.
//!
//! Lightweight by construction:
//! * one search runs to completion inside a tick, with a hard node cap
//!   ([`Config::max_nodes`]); a goal further away gets a partial path
//!   towards it, and the follower plans the next stretch near its end;
//! * the open set, node table and hash map live in one thread-local scratch
//!   area reused by every bot on the thread, so an idle bot holds no search
//!   memory and a busy thread holds one search's worth;
//! * a node remembers whether its block is standable, so every position is
//!   looked at once per search however many neighbours reach it.

use crate::cost::{self, FALL_PER_BLOCK, JUMP, LADDER_DOWN, LADDER_UP, WALK};
use crate::terrain::{Spot, Terrain, BODY, JUMP_ROOM, K_CLIMB, K_ICE, K_SLOW, K_WATER};
use crate::{Config, Goal, Move, PathNode};
use mc_physics::BlockGetter;
use mc_protocol::ProtocolVersion;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

/// The 8 horizontal directions, cardinals first.
pub(crate) const DIRS: [(i32, i32); 8] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
];

/// Highest step that needs no jump (step height 0.6), in 1/16 block.
const STEP: i32 = 9;

/// Result of a search.
#[derive(Debug, Clone)]
pub struct SearchResult {
    /// From the start node (included, `Move::Start`) to the goal or, for a
    /// partial path, to the explored node closest to it.
    pub path: Vec<PathNode>,
    /// The goal was not reached within the node budget (or is not
    /// reachable in the loaded world): the path ends as close as it got.
    pub partial: bool,
    /// Estimated cost of the path in ticks.
    pub cost: f32,
    /// Nodes expanded.
    pub expanded: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchError {
    /// The start block is not a place to stand.
    BadStart,
    /// Nothing explored gets closer to the goal.
    NoPath,
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SearchError::BadStart => "not standing anywhere a path can start",
            SearchError::NoPath => "no path towards the goal",
        })
    }
}

impl std::error::Error for SearchError {}

/// Not standable (memoized negative answer).
const NO_SPOT: u8 = 0xff;

#[derive(Clone, Copy)]
struct Node {
    pos: [i32; 3],
    g: f32,
    parent: u32,
    t: u8,
    head: u8,
    kind: u8,
    mv: Move,
    closed: bool,
}

#[derive(Default)]
struct PosHasher(u64);

impl Hasher for PosHasher {
    #[inline]
    fn write(&mut self, _: &[u8]) {
        unreachable!("only u64 keys")
    }
    #[inline]
    fn write_u64(&mut self, k: u64) {
        self.0 = (k ^ (k >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

#[inline]
fn key(p: [i32; 3]) -> u64 {
    (p[0] as u64 & 0x3ff_ffff) << 38 | (p[2] as u64 & 0x3ff_ffff) << 12 | (p[1] as u64 & 0xfff)
}

#[derive(Default)]
struct Scratch {
    nodes: Vec<Node>,
    map: HashMap<u64, u32, BuildHasherDefault<PosHasher>>,
    /// (f, tie-break) → node; lazily deleted.
    open: BinaryHeap<Reverse<(u64, u32)>>,
}

impl Scratch {
    fn clear(&mut self) {
        // Do not keep a big search's worth of memory around for good.
        const KEEP: usize = 1 << 15;
        if self.nodes.capacity() > KEEP {
            *self = Scratch::default();
        } else {
            self.nodes.clear();
            self.map.clear();
            self.open.clear();
        }
    }
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::new(Scratch::default());
}

/// Bytes of search scratch memory held by this thread.
pub fn scratch_bytes() -> usize {
    SCRATCH.with(|s| {
        let s = s.borrow();
        s.nodes.capacity() * std::mem::size_of::<Node>()
            + s.map.capacity() * (std::mem::size_of::<(u64, u32)>() + 1)
            + s.open.capacity() * std::mem::size_of::<Reverse<(u64, u32)>>()
    })
}

struct Search<'a, 'w, G: ?Sized> {
    t: Terrain<'w, G>,
    s: &'a mut Scratch,
    goal: &'a Goal,
    cfg: &'a Config,
}

#[inline]
fn heap_key(f: f32, g: f32) -> u64 {
    // Both non-negative: their bit patterns order like the values. Ties go
    // to the deeper node (larger g), which finishes straight runs fast.
    (f.to_bits() as u64) << 32 | (u32::MAX - g.to_bits()) as u64
}

impl<G: BlockGetter + ?Sized> Search<'_, '_, G> {
    /// Node index for a position, looking at the world the first time.
    fn node(&mut self, p: [i32; 3]) -> u32 {
        let k = key(p);
        if let Some(&i) = self.s.map.get(&k) {
            return i;
        }
        let spot = self.t.spot(p[0], p[1], p[2]);
        let allowed = spot.filter(|s| {
            (self.cfg.allow_water || s.kind & K_WATER == 0)
                && (self.cfg.allow_climbing || s.kind & K_CLIMB == 0)
        });
        let (t, head, kind) = allowed.map_or((NO_SPOT, 0, 0), |s| (s.t, s.head, s.kind));
        let i = self.s.nodes.len() as u32;
        self.s.nodes.push(Node {
            pos: p,
            g: f32::INFINITY,
            parent: u32::MAX,
            t,
            head,
            kind,
            mv: Move::Start,
            closed: false,
        });
        self.s.map.insert(k, i);
        i
    }

    fn relax(&mut self, from: u32, to: u32, mv: Move, cost: f32) {
        let g = self.s.nodes[from as usize].g + cost;
        let n = &mut self.s.nodes[to as usize];
        if n.closed || g >= n.g {
            return;
        }
        n.g = g;
        n.parent = from;
        n.mv = mv;
        let f = g + self.cfg.heuristic_weight * self.goal.heuristic(n.pos);
        self.s.open.push(Reverse((heap_key(f, g), to)));
    }

    /// Walking cost multiplier of a spot.
    fn mul(kind: u8) -> f32 {
        let mut m = 1.0;
        if kind & K_WATER != 0 {
            m *= cost::WATER_MUL;
        }
        if kind & K_SLOW != 0 {
            m *= cost::SLOW_MUL;
        }
        if kind & K_ICE != 0 {
            m *= cost::ICE_MUL;
        }
        m
    }

    fn expand(&mut self, i: u32) {
        let n = self.s.nodes[i as usize];
        let [x, y, z] = n.pos;
        let floor = y * 16 + n.t as i32;
        let src_mul = Self::mul(n.kind);
        for (d, &(dx, dz)) in DIRS.iter().enumerate() {
            let (cx, cz) = (x + dx, z + dz);
            if d >= 4 {
                if !self.cfg.allow_diagonal {
                    continue;
                }
                // Diagonal: level moves only, both corners clear.
                let j = self.node([cx, y, cz]);
                let m = self.s.nodes[j as usize];
                if m.t == NO_SPOT {
                    continue;
                }
                let to = y * 16 + m.t as i32;
                if (to - floor).abs() > STEP || (m.kind | n.kind) & (K_CLIMB | K_WATER) != 0 {
                    continue;
                }
                let lo = floor.max(to);
                if (n.head as i32) < lo - floor + BODY
                    || !self.t.clear(cx, z, lo, BODY)
                    || !self.t.clear(x, cz, lo, BODY)
                {
                    continue;
                }
                let c = WALK * std::f32::consts::SQRT_2 * src_mul.max(Self::mul(m.kind));
                self.relax(i, j, Move::Diagonal, c);
                continue;
            }
            // Cardinal: one block up, level, or a drop.
            let mut found = false;
            for yy in [y + 1, y] {
                let j = self.node([cx, yy, cz]);
                let m = self.s.nodes[j as usize];
                if m.t == NO_SPOT {
                    continue;
                }
                found = true;
                let to = yy * 16 + m.t as i32;
                let rise = to - floor;
                if rise > 16 {
                    continue;
                }
                let jump = rise > STEP;
                let need = if jump { JUMP_ROOM } else { rise.max(0) + BODY };
                if (n.head as i32) < need {
                    continue;
                }
                let walk = WALK * src_mul.max(Self::mul(m.kind));
                let (mv, c) = if jump {
                    (Move::Ascend, walk + JUMP)
                } else {
                    (Move::Walk, walk)
                };
                self.relax(i, j, mv, c);
            }
            if found {
                continue;
            }
            // Walk off the edge into column (cx, cz) and fall.
            if n.kind & K_CLIMB != 0 || !self.t.clear(cx, cz, floor, BODY) {
                continue;
            }
            let lowest = y - 1 - self.cfg.max_fall as i32;
            let mut yy = y - 1;
            while yy >= lowest {
                let j = self.node([cx, yy, cz]);
                let m = self.s.nodes[j as usize];
                if m.t != NO_SPOT {
                    let to = yy * 16 + m.t as i32;
                    let drop = floor - to;
                    // Ladders stop a fall; anything else must be within
                    // the safe height.
                    if drop <= self.cfg.max_fall as i32 * 16 || m.kind & K_CLIMB != 0 {
                        let blocks = drop as f32 / 16.0;
                        let c = WALK * src_mul + cost::fall_ticks(blocks) + FALL_PER_BLOCK * blocks;
                        self.relax(i, j, Move::Fall, c);
                    }
                    break;
                }
                if !self.t.fall_through(cx, yy, cz) {
                    break;
                }
                yy -= 1;
            }
        }
        // Ladders.
        if n.kind & K_CLIMB != 0 {
            let up = self.node([x, y + 1, z]);
            let m = self.s.nodes[up as usize];
            let rise = 16 + m.t as i32 - n.t as i32;
            if m.t != NO_SPOT && rise + BODY <= n.head as i32 {
                self.relax(i, up, Move::ClimbUp, LADDER_UP * rise as f32 / 16.0);
            }
        }
        let down = self.node([x, y - 1, z]);
        let m = self.s.nodes[down as usize];
        if m.t != NO_SPOT && m.kind & K_CLIMB != 0 && n.t == 0 {
            self.relax(i, down, Move::ClimbDown, LADDER_DOWN);
        }
    }

    fn path(&self, mut i: u32) -> Vec<PathNode> {
        let mut out = Vec::new();
        loop {
            let n = &self.s.nodes[i as usize];
            out.push(PathNode {
                pos: n.pos,
                floor: n.pos[1] as f64 + n.t as f64 / 16.0,
                mv: n.mv,
            });
            if n.parent == u32::MAX {
                break;
            }
            i = n.parent;
        }
        out.reverse();
        out.shrink_to_fit();
        out
    }

    fn run(&mut self, start: [i32; 3], expanded: &mut u32) -> Result<SearchResult, SearchError> {
        let s = self.node(start);
        if self.s.nodes[s as usize].t == NO_SPOT {
            return Err(SearchError::BadStart);
        }
        self.s.nodes[s as usize].g = 0.0;
        let h0 = self.goal.heuristic(start);
        self.s.open.push(Reverse((heap_key(h0, 0.0), s)));
        let (mut best, mut best_h) = (s, h0);
        while let Some(Reverse((k, i))) = self.s.open.pop() {
            let n = self.s.nodes[i as usize];
            if n.closed || (u32::MAX - k as u32) != n.g.to_bits() {
                continue; // stale entry
            }
            self.s.nodes[i as usize].closed = true;
            if self.goal.is_goal(n.pos) {
                return Ok(SearchResult {
                    path: self.path(i),
                    partial: false,
                    cost: n.g,
                    expanded: *expanded,
                });
            }
            let h = self.goal.heuristic(n.pos);
            if h < best_h || (h == best_h && n.g < self.s.nodes[best as usize].g) {
                (best, best_h) = (i, h);
            }
            if *expanded >= self.cfg.max_nodes {
                break;
            }
            *expanded += 1;
            self.expand(i);
        }
        // Partial: only worth it if it gets meaningfully closer.
        if best == s || h0 - best_h < WALK {
            return Err(SearchError::NoPath);
        }
        Ok(SearchResult {
            path: self.path(best),
            partial: true,
            cost: self.s.nodes[best as usize].g,
            expanded: *expanded,
        })
    }
}

/// Find a path for a player whose feet are in block `start`.
pub fn find_path<G: BlockGetter + ?Sized>(
    world: &G,
    version: ProtocolVersion,
    start: [i32; 3],
    goal: &Goal,
    cfg: &Config,
) -> Result<SearchResult, SearchError> {
    find_path_counted(world, version, start, goal, cfg).0
}

/// [`find_path`], plus the nodes expanded (also when it fails).
pub(crate) fn find_path_counted<G: BlockGetter + ?Sized>(
    world: &G,
    version: ProtocolVersion,
    start: [i32; 3],
    goal: &Goal,
    cfg: &Config,
) -> (Result<SearchResult, SearchError>, u32) {
    SCRATCH.with(|s| {
        let mut s = s.borrow_mut();
        s.clear();
        let mut expanded = 0;
        let r = Search {
            t: Terrain::new(world, version),
            s: &mut s,
            goal,
            cfg,
        }
        .run(start, &mut expanded);
        (r, expanded)
    })
}

/// Whether `n` is still standable the way the path expects (the world may
/// have changed since the search).
pub(crate) fn still_valid<G: BlockGetter + ?Sized>(t: &Terrain<G>, n: &PathNode) -> bool {
    let [x, y, z] = n.pos;
    t.spot(x, y, z)
        .is_some_and(|s: Spot| (y as f64 + s.t as f64 / 16.0 - n.floor).abs() < 1e-9)
}
