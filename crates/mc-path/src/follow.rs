//! Following a path with plain key presses, the way a careful player would.
//!
//! Every tick the [`Navigator`] looks at where the player is and how fast it
//! moves, and presses the keys that bring its predicted resting point onto
//! the next node: it walks, never sprints, slows down before turns and
//! drops so it does not overshoot, and jumps only when the next node is
//! higher. Straight runs are followed without stopping at every block.

use crate::budget;
use crate::search::{find_path_counted, still_valid, SearchError};
use crate::terrain::Terrain;
use crate::{Config, Goal, Move, PathNode};
use mc_physics::{BlockGetter, Input, PlayerPhysics};

/// What the navigator is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Waiting to plan (no footing yet, or the thread's search budget is
    /// used up this tick).
    Planning,
    Moving,
    Arrived,
    Failed(Failure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The goal cannot be reached (in the loaded world, within the limits).
    NoPath,
    /// Re-planned [`Config::max_replans`] times without getting anywhere.
    Stuck,
    /// Never got a footing to plan from (falling, swimming, flying...).
    NoFooting,
    /// Cancelled from outside: death, a dimension change, physics off.
    Interrupted,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Failure::NoPath => "no path",
            Failure::Stuck => "stuck",
            Failure::NoFooting => "no footing",
            Failure::Interrupted => "interrupted",
        })
    }
}

/// What to do this tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Control {
    pub input: Input,
    pub yaw: f32,
    pub pitch: f32,
}

/// Counters for one navigation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NavStats {
    pub searches: u32,
    pub expanded: u64,
    pub replans: u32,
    /// Nodes reached.
    pub nodes: u32,
}

/// Most degrees the head turns per tick.
const MAX_TURN: f32 = 45.0;
/// Most nodes of a straight run aimed at in one go.
const LOOKAHEAD: usize = 8;
/// Ticks to wait for a footing before giving up.
const FOOTING_TICKS: u32 = 200;
/// Ticks between full re-checks of the remaining path.
const VALIDATE_EVERY: u32 = 20;

/// Plans and follows a path to a [`Goal`]. Call [`Navigator::tick`] once per
/// client tick, before the physics tick, and apply the returned [`Control`].
#[derive(Debug, Clone)]
pub struct Navigator {
    goal: Goal,
    cfg: Config,
    status: Status,
    path: Vec<PathNode>,
    /// Next node to reach (`path[idx - 1]` is the one we come from).
    idx: usize,
    partial: bool,
    /// A follow-up search from the end of the partial path was tried.
    extended: bool,
    best: f64,
    idle: u32,
    failed_replans: u32,
    waited: u32,
    validate_in: u32,
    stats: NavStats,
}

impl Navigator {
    pub fn new(goal: Goal, cfg: Config) -> Self {
        Self {
            goal,
            cfg,
            status: Status::Planning,
            path: Vec::new(),
            idx: 0,
            partial: false,
            extended: false,
            best: f64::INFINITY,
            idle: 0,
            failed_replans: 0,
            waited: 0,
            validate_in: VALIDATE_EVERY,
            stats: NavStats::default(),
        }
    }

    pub fn goal(&self) -> &Goal {
        &self.goal
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn stats(&self) -> NavStats {
        self.stats
    }

    /// Nodes still ahead (the next one first).
    pub fn remaining(&self) -> &[PathNode] {
        self.path.get(self.idx..).unwrap_or_default()
    }

    /// The whole current path (the node behind the bot first).
    pub fn path(&self) -> &[PathNode] {
        &self.path
    }

    /// Change the goal and plan again (also after it arrived or failed).
    pub fn set_goal(&mut self, goal: Goal) {
        *self = Self::new(goal, std::mem::take(&mut self.cfg));
    }

    /// Throw the path away and plan again from where the bot is (after a
    /// teleport, for example).
    pub fn replan(&mut self) {
        if matches!(self.status, Status::Moving | Status::Planning) {
            self.path.clear();
            self.status = Status::Planning;
            self.stats.replans += 1;
        }
    }

    pub fn is_done(&self) -> bool {
        matches!(self.status, Status::Arrived | Status::Failed(_))
    }

    fn fail(&mut self, f: Failure) {
        self.status = Status::Failed(f);
        self.path = Vec::new();
    }

    /// One tick: plan if needed, check the path, and say which keys to hold.
    pub fn tick<G: BlockGetter + ?Sized>(&mut self, world: &G, phys: &PlayerPhysics) -> Control {
        let mut c = Control {
            input: Input::default(),
            yaw: phys.yaw,
            pitch: phys.pitch,
        };
        if self.is_done() {
            return c;
        }
        let t = Terrain::new(world, phys.version);
        if self.path.is_empty() && !self.plan(world, &t, phys) {
            return c;
        }
        self.advance(&t, phys);
        if self.idx >= self.path.len() {
            let last = self.path[self.path.len() - 1].pos;
            if self.goal.is_goal(last) {
                self.status = Status::Arrived;
                self.path = Vec::new();
            } else {
                // End of a partial path: plan the next stretch.
                self.path.clear();
            }
            return c;
        }
        if !self.check(&t, phys) {
            return c;
        }
        self.extend(world, phys.version);
        self.steer(&t, phys, &mut c);
        c
    }

    /// The block the player stands in, as a path start: its own column if
    /// that holds a spot at the feet, else a neighbour its box overlaps.
    fn start<G: BlockGetter + ?Sized>(t: &Terrain<G>, p: [f64; 3]) -> Option<[i32; 3]> {
        let y = (p[1] + 1e-3).floor() as i32;
        let mut best: Option<([i32; 3], f64)> = None;
        // `y - 1`: standing on the plate of a ladder (its thin collision
        // box), right above the ladder cell to climb down into.
        for yy in [y, y - 1] {
            for (ox, oz) in [
                (0.0, 0.0),
                (0.3, 0.3),
                (0.3, -0.3),
                (-0.3, 0.3),
                (-0.3, -0.3),
            ] {
                let (x, z) = ((p[0] + ox).floor() as i32, (p[2] + oz).floor() as i32);
                let Some(s) = t.spot(x, yy, z) else { continue };
                let floor = yy as f64 + s.t as f64 / 16.0;
                let hanging = s.kind & crate::terrain::K_CLIMB != 0;
                if (yy != y && !hanging) || (!hanging && (floor - p[1]).abs() > 0.6) {
                    continue;
                }
                let d = (x as f64 + 0.5 - p[0]).powi(2) + (z as f64 + 0.5 - p[2]).powi(2);
                if best.is_none_or(|(_, bd)| d < bd) {
                    best = Some(([x, yy, z], d));
                }
            }
            if best.is_some() {
                break;
            }
        }
        best.map(|b| b.0)
    }

    fn plan<G: BlockGetter + ?Sized>(
        &mut self,
        world: &G,
        t: &Terrain<G>,
        phys: &PlayerPhysics,
    ) -> bool {
        let p = phys.pos;
        let climbing = t.is_climbable(
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        );
        let start = if phys.on_ground || climbing || phys.in_water {
            Self::start(t, p)
        } else {
            None
        };
        let Some(start) = start else {
            self.waited += 1;
            if self.waited > FOOTING_TICKS {
                self.fail(Failure::NoFooting);
            }
            return false;
        };
        if self.goal.is_goal(start) {
            self.status = Status::Arrived;
            return false;
        }
        // A block goal nobody can stand in fails without searching.
        if let Goal::Block([x, y, z]) = self.goal {
            if t.info(x, y, z).is_some() && t.spot(x, y, z).is_none() {
                self.fail(Failure::NoPath);
                return false;
            }
        }
        if !budget::try_reserve(self.cfg.max_nodes) {
            self.status = Status::Planning;
            return false;
        }
        self.stats.searches += 1;
        let (r, expanded) = find_path_counted(world, phys.version, start, &self.goal, &self.cfg);
        budget::spend(expanded);
        self.stats.expanded += expanded as u64;
        match r {
            Ok(r) => {
                self.path = r.path;
                self.idx = 1;
                self.partial = r.partial;
                self.extended = false;
                self.best = f64::INFINITY;
                self.idle = 0;
                self.waited = 0;
                self.validate_in = VALIDATE_EVERY;
                self.status = Status::Moving;
                true
            }
            Err(SearchError::BadStart) => {
                self.waited += 1;
                if self.waited > FOOTING_TICKS {
                    self.fail(Failure::NoFooting);
                }
                false
            }
            Err(SearchError::NoPath) => {
                self.fail(Failure::NoPath);
                false
            }
        }
    }

    /// Last node of the straight, level run starting at `idx`: the bot
    /// aims there without slowing down at every block.
    fn aim(&self) -> usize {
        let p = &self.path;
        let flat = |m: Move| matches!(m, Move::Walk | Move::Diagonal);
        let delta = |a: &PathNode, b: &PathNode| (b.pos[0] - a.pos[0], b.pos[2] - a.pos[2]);
        let mut j = self.idx;
        while j + 1 < p.len()
            && j - self.idx < LOOKAHEAD
            && flat(p[j].mv)
            && flat(p[j + 1].mv)
            && p[j + 1].floor == p[j].floor
            && delta(&p[j - 1], &p[j]) == delta(&p[j], &p[j + 1])
        {
            j += 1;
        }
        j
    }

    fn arrived<G: BlockGetter + ?Sized>(
        &self,
        t: &Terrain<G>,
        phys: &PlayerPhysics,
        n: &PathNode,
        passing: bool,
    ) -> bool {
        let p = phys.pos;
        let c = n.center();
        let (dx, dz) = (p[0] - c[0], p[2] - c[2]);
        let dy = p[1] - n.floor;
        let in_column = dx.abs() < 0.5 && dz.abs() < 0.5;
        match n.mv {
            Move::ClimbUp | Move::ClimbDown => in_column && dy.abs() < 0.25,
            _ if passing => in_column && dy.abs() < 0.4,
            _ => {
                let footing =
                    phys.on_ground || phys.in_water || t.is_climbable(n.pos[0], n.pos[1], n.pos[2]);
                dx * dx + dz * dz < 0.3 * 0.3 && dy.abs() < 0.4 && footing
            }
        }
    }

    fn advance<G: BlockGetter + ?Sized>(&mut self, t: &Terrain<G>, phys: &PlayerPhysics) {
        while self.idx < self.path.len() {
            let passing = self.aim() > self.idx;
            if !self.arrived(t, phys, &self.path[self.idx], passing) {
                break;
            }
            self.idx += 1;
            self.stats.nodes += 1;
            self.best = f64::INFINITY;
            self.idle = 0;
            self.failed_replans = 0;
        }
        // Forget what is behind us on long trips.
        if self.idx > 64 {
            self.path.drain(..self.idx - 1);
            self.idx = 1;
        }
    }

    fn give_up_or_replan(&mut self) {
        self.failed_replans += 1;
        if self.failed_replans > self.cfg.max_replans {
            self.fail(Failure::Stuck);
        } else {
            self.replan();
        }
    }

    /// Re-check the path against the world and the bot's position.
    fn check<G: BlockGetter + ?Sized>(&mut self, t: &Terrain<G>, phys: &PlayerPhysics) -> bool {
        let next = self.path[self.idx];
        let mut ok = still_valid(t, &next)
            && self
                .path
                .get(self.idx + 1)
                .is_none_or(|n| still_valid(t, n));
        self.validate_in = self.validate_in.saturating_sub(1);
        if ok && self.validate_in == 0 {
            self.validate_in = VALIDATE_EVERY;
            ok = self.path[self.idx..].iter().all(|n| still_valid(t, n));
        }
        if !ok {
            // The world changed under the path: not the bot's fault.
            self.replan();
            return false;
        }
        let p = phys.pos;
        let c = next.center();
        let horiz = ((p[0] - c[0]).powi(2) + (p[2] - c[2]).powi(2)).sqrt();
        let fell = phys.on_ground && p[1] < next.floor - 1.0;
        if horiz > 2.5 || fell {
            self.give_up_or_replan();
            return false;
        }
        let d = (horiz * horiz + (p[1] - c[1]).powi(2)).sqrt();
        if d < self.best - 0.05 {
            self.best = d;
            self.idle = 0;
        } else {
            self.idle += 1;
            if self.idle > self.cfg.stuck_ticks {
                self.give_up_or_replan();
                return false;
            }
        }
        true
    }

    /// Near the end of a partial path, plan the next stretch from its last
    /// node so the bot keeps walking.
    fn extend<G: BlockGetter + ?Sized>(&mut self, world: &G, v: mc_protocol::ProtocolVersion) {
        if !self.partial || self.extended || self.path.len() - self.idx > 3 {
            return;
        }
        if !budget::try_reserve(self.cfg.max_nodes) {
            return; // next tick
        }
        self.extended = true;
        let last = self.path[self.path.len() - 1].pos;
        self.stats.searches += 1;
        let (r, expanded) = find_path_counted(world, v, last, &self.goal, &self.cfg);
        budget::spend(expanded);
        self.stats.expanded += expanded as u64;
        if let Ok(r) = r {
            if r.path.len() > 1 {
                self.path.extend_from_slice(&r.path[1..]);
                self.partial = r.partial;
                self.extended = false;
            }
        }
    }

    fn steer<G: BlockGetter + ?Sized>(
        &mut self,
        t: &Terrain<G>,
        phys: &PlayerPhysics,
        c: &mut Control,
    ) {
        let n = self.path[self.idx];
        let j = self.aim();
        let a = self.path[j].center();
        let p = phys.pos;
        let climbing = t.is_climbable(
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        );
        // Where would the bot stop if it let go of every key now?
        let leaving_ground = n.mv == Move::Fall && j == self.idx;
        let k = if phys.in_water {
            4.0
        } else if !phys.on_ground || leaving_ground {
            0.91 / (1.0 - 0.91)
        } else {
            let f = t.friction_below(phys.version, p) as f64 * 0.91;
            f / (1.0 - f)
        };
        let v = phys.velocity;
        let (dx, dz) = (a[0] - (p[0] + v[0] * k), a[2] - (p[2] + v[2] * k));
        // Face the aim point, turning at most MAX_TURN a tick.
        let (tx, tz) = (a[0] - p[0], a[2] - p[2]);
        if tx * tx + tz * tz > 0.3 * 0.3 {
            let want = (tz.atan2(tx).to_degrees() - 90.0) as f32;
            let diff = wrap(want - phys.yaw).clamp(-MAX_TURN, MAX_TURN);
            c.yaw = phys.yaw + diff;
        }
        // Going down: centre closely, or the box may stay caught on a
        // ledge (a ladder's plate) instead of dropping.
        // (On a ladder itself keep well clear of its wall: touching it
        // climbs.)
        let nc = n.center();
        let over = (p[0] - nc[0]).abs() < 0.5 && (p[2] - nc[2]).abs() < 0.5;
        let dead = if n.floor < p[1] - 0.5 && over && phys.on_ground {
            0.02
        } else if matches!(n.mv, Move::ClimbUp | Move::ClimbDown) {
            0.2
        } else {
            0.1
        };
        let dist = (dx * dx + dz * dz).sqrt();
        if dist > dead {
            let yaw = (c.yaw as f64).to_radians();
            let (fx, fz) = (-yaw.sin(), yaw.cos());
            let (lx, lz) = (yaw.cos(), yaw.sin());
            let f = (dx * fx + dz * fz) / dist;
            let l = (dx * lx + dz * lz) / dist;
            c.input.forward = f > 0.38;
            c.input.backward = f < -0.38;
            c.input.left = l > 0.38;
            c.input.right = l < -0.38;
        }
        // Jump when the next node is higher (or to hold on to a ladder
        // while leaving it).
        let rise = n.floor - p[1];
        let near = ((p[0] - n.center()[0]).powi(2) + (p[2] - n.center()[2]).powi(2)).sqrt() < 1.3;
        c.input.jump = n.mv == Move::ClimbUp
            || (climbing && n.mv != Move::ClimbDown && rise > -0.1)
            || (rise > 0.55 && near && (phys.on_ground || phys.in_water || climbing));
    }
}

/// Angle difference wrapped to -180..180.
fn wrap(d: f32) -> f32 {
    let d = d % 360.0;
    if d > 180.0 {
        d - 360.0
    } else if d < -180.0 {
        d + 360.0
    } else {
        d
    }
}
