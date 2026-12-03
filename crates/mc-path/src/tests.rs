//! Search checks on small hand-built worlds, and end-to-end runs where the
//! [`Navigator`] drives the real vanilla physics ([`PlayerPhysics`]) on
//! every supported version.

use crate::cost::WALK;
use crate::*;
use mc_data::Blocks;
use mc_physics::{BlockGetter, PlayerPhysics};
use mc_protocol::ProtocolVersion;
use std::collections::HashMap;

/// Stone up to y = -1 (feet stand at y = 0), loaded within |x|, |z| < 48.
struct World {
    blocks: Blocks,
    stone: u32,
    set: HashMap<[i32; 3], u32>,
    radius: i32,
}

impl World {
    fn new(v: ProtocolVersion) -> Self {
        let blocks = Blocks::of(v);
        Self {
            stone: blocks.parse("stone").unwrap().id(),
            blocks,
            set: HashMap::new(),
            radius: 48,
        }
    }
    fn put(&mut self, p: [i32; 3], state: &str) {
        let id = self.blocks.parse(state).unwrap().id();
        self.set.insert(p, id);
    }
    fn fill(&mut self, a: [i32; 3], b: [i32; 3], state: &str) {
        for x in a[0].min(b[0])..=a[0].max(b[0]) {
            for y in a[1].min(b[1])..=a[1].max(b[1]) {
                for z in a[2].min(b[2])..=a[2].max(b[2]) {
                    self.put([x, y, z], state);
                }
            }
        }
    }
}

impl BlockGetter for World {
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        if x.abs() >= self.radius || z.abs() >= self.radius {
            return None;
        }
        if let Some(&s) = self.set.get(&[x, y, z]) {
            return Some(s);
        }
        Some(if y < 0 && y > -10 { self.stone } else { 0 })
    }
}

const V: ProtocolVersion = ProtocolVersion::V26_3;

fn search(w: &World, start: [i32; 3], goal: Goal) -> Result<SearchResult, SearchError> {
    find_path(w, V, start, &goal, &Config::default())
}

fn moves(r: &SearchResult) -> Vec<Move> {
    r.path.iter().map(|n| n.mv).collect()
}

#[test]
fn straight_and_diagonal() {
    let w = World::new(V);
    let r = search(&w, [0, 0, 0], Goal::Block([10, 0, 0])).unwrap();
    assert!(!r.partial);
    assert_eq!(r.path.len(), 11);
    assert!(r.path[1..]
        .iter()
        .all(|n| n.mv == Move::Walk && n.floor == 0.0));
    assert!((r.cost - 10.0 * WALK).abs() < 1e-3);
    // Straight lines are cheap: barely more nodes than the path.
    assert!(r.expanded <= 12, "expanded {}", r.expanded);

    let r = search(&w, [0, 0, 0], Goal::Block([5, 0, 5])).unwrap();
    assert_eq!(r.path.len(), 6);
    assert!(r.path[1..].iter().all(|n| n.mv == Move::Diagonal));
}

#[test]
fn wall_with_a_gap() {
    let mut w = World::new(V);
    w.fill([5, 0, -20], [5, 1, 20], "stone");
    w.put([5, 0, 3], "air");
    w.put([5, 1, 3], "air");
    let r = search(&w, [0, 0, 0], Goal::Block([10, 0, 0])).unwrap();
    assert!(!r.partial);
    assert!(r.path.iter().any(|n| n.pos == [5, 0, 3]));
    // Never squeezes diagonally past the wall's corners.
    for p in r.path.windows(2) {
        if p[1].mv == Move::Diagonal {
            assert!(p[0].pos[0] != 5 && p[1].pos[0] != 5, "{p:?}");
        }
    }
}

#[test]
fn step_up_slabs_and_jumps() {
    let mut w = World::new(V);
    // A bottom slab, then a full block: both steps without jumping from
    // the slab (0.5 each), a full-block step needs a jump from the floor.
    w.put([2, 0, 0], "smooth_stone_slab[type=bottom]");
    w.fill([3, 0, 0], [6, 0, 0], "stone");
    w.fill([3, 0, -5], [6, 0, -1], "stone");
    w.fill([3, 0, 1], [6, 0, 5], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([5, 1, 0])).unwrap();
    let m = moves(&r);
    assert_eq!(r.path[2].floor, 0.5, "{:?}", r.path);
    assert!(!m.contains(&Move::Ascend), "{m:?}");

    // A full block from the ground: one Ascend.
    let mut w = World::new(V);
    w.fill([3, 0, -5], [6, 0, 5], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([5, 1, 0])).unwrap();
    assert_eq!(moves(&r).iter().filter(|&&m| m == Move::Ascend).count(), 1);

    // No room to jump (ceiling at 2 blocks above the floor): go around.
    w.fill([2, 2, -1], [2, 2, 1], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([5, 1, 0])).unwrap();
    let up = r.path.iter().position(|n| n.mv == Move::Ascend).unwrap();
    assert!(r.path[up - 1].pos[2].abs() >= 2, "{:?}", r.path);

    // Two blocks high: not climbable.
    let mut w = World::new(V);
    w.fill([3, 0, -60], [3, 1, 60], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([5, 0, 0])).unwrap();
    assert!(r.partial, "should stop at the wall");
    assert_eq!(r.path.last().unwrap().pos[0], 2);
}

#[test]
fn drops_are_limited() {
    let mut w = World::new(V);
    // Standing on a 3-high pillar: one safe drop.
    w.fill([0, 0, 0], [0, 2, 0], "stone");
    let r = search(&w, [0, 3, 0], Goal::Block([3, 0, 0])).unwrap();
    assert_eq!(r.path[1].mv, Move::Fall);
    assert_eq!(r.path[1].floor, 0.0);

    // Four high: no way down.
    w.put([0, 3, 0], "stone");
    assert_eq!(
        search(&w, [0, 4, 0], Goal::Block([3, 0, 0])).unwrap_err(),
        SearchError::NoPath
    );
    // ... unless there is a step on the way.
    w.put([1, 0, 0], "stone");
    let r = search(&w, [0, 4, 0], Goal::Block([3, 0, 0])).unwrap();
    let falls: Vec<f64> = r
        .path
        .windows(2)
        .filter(|p| p[1].mv == Move::Fall)
        .map(|p| p[0].floor - p[1].floor)
        .collect();
    assert!(falls.iter().all(|&d| d <= 3.0), "{falls:?}");

    // A higher limit is honoured too.
    let mut w = World::new(V);
    w.fill([0, 0, 0], [0, 3, 0], "stone");
    let cfg = Config {
        max_fall: 4,
        ..Config::default()
    };
    let r = find_path(&w, V, [0, 4, 0], &Goal::Block([3, 0, 0]), &cfg).unwrap();
    assert_eq!(r.path[1].mv, Move::Fall);
}

#[test]
fn hazards_are_avoided() {
    let mut w = World::new(V);
    // A lava moat across the loaded world, with a one-block stone bridge:
    // lava on both sides of every bridge block, so it is not used.
    w.fill([4, -1, -60], [5, -1, 60], "lava");
    w.fill([4, -1, 12], [5, -1, 12], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([9, 0, 0])).unwrap();
    assert!(r.partial);
    for n in &r.path {
        // Never on the moat, and never next to it.
        assert!(!(3..=6).contains(&n.pos[0]), "{n:?}");
    }
    // A five-wide bridge: its three middle lanes are safe.
    w.fill([4, -1, 10], [5, -1, 14], "stone");
    let r = search(&w, [0, 0, 0], Goal::Block([9, 0, 0])).unwrap();
    assert!(!r.partial);
    assert!(r
        .path
        .iter()
        .all(|n| !(3..=6).contains(&n.pos[0]) || (11..=13).contains(&n.pos[2])));

    // Fire, cactus, magma, cobweb and berry bushes are walked around.
    let mut w = World::new(V);
    w.put([2, 0, 0], "fire");
    w.put([2, 0, 3], "cactus");
    w.put([2, -1, -3], "magma_block");
    w.put([2, 0, 6], "cobweb");
    w.put([2, 0, -6], "sweet_berry_bush[age=3]");
    let r = search(&w, [0, 0, 0], Goal::Block([4, 0, 0])).unwrap();
    for n in &r.path {
        assert!(
            ![[2, 0, 0], [2, 0, 3], [2, 0, -3], [2, 0, 6], [2, 0, -6]].contains(&n.pos),
            "{n:?}"
        );
        // Not next to the fire or the cactus either.
        let near = |c: [i32; 3]| (n.pos[0] - c[0]).abs() <= 1 && (n.pos[2] - c[2]).abs() <= 1;
        assert!(!near([2, 0, 0]) && !near([2, 0, 3]), "{n:?}");
    }
}

#[test]
fn ladders_and_water() {
    let mut w = World::new(V);
    // A 5-high wall with a ladder on its west face.
    w.fill([3, 0, -60], [3, 4, 60], "stone");
    w.fill([2, 0, 0], [2, 4, 0], "ladder[facing=west]");
    let r = search(&w, [0, 0, 0], Goal::Block([3, 5, 0])).unwrap();
    let m = moves(&r);
    assert!(!r.partial);
    assert!(
        m.iter().filter(|&&m| m == Move::ClimbUp).count() >= 3,
        "{m:?}"
    );
    assert_eq!(*m.last().unwrap(), Move::Ascend);
    // And back down.
    let r = search(&w, [3, 5, 0], Goal::Block([0, 0, 0])).unwrap();
    assert!(moves(&r).contains(&Move::ClimbDown), "{:?}", moves(&r));
    let no = Config {
        allow_climbing: false,
        ..Config::default()
    };
    assert!(
        find_path(&w, V, [0, 0, 0], &Goal::Block([3, 5, 0]), &no)
            .is_err_and(|e| e == SearchError::NoPath)
            || find_path(&w, V, [0, 0, 0], &Goal::Block([3, 5, 0]), &no)
                .unwrap()
                .partial
    );

    // Shallow still water is walkable; deep or flowing water is not.
    let mut w = World::new(V);
    w.fill([2, 0, -2], [4, 0, 2], "water");
    let r = search(&w, [0, 0, 0], Goal::Block([6, 0, 0])).unwrap();
    assert!(r.path.iter().any(|n| n.pos == [3, 0, 0]));
    w.fill([2, -2, -60], [4, -1, 60], "water");
    let r = search(&w, [0, 0, 0], Goal::Block([6, 0, 0])).unwrap();
    assert!(r.partial);
    let mut w = World::new(V);
    w.fill([2, 0, -60], [4, 0, 60], "water[level=1]");
    assert!(
        search(&w, [0, 0, 0], Goal::Block([6, 0, 0]))
            .unwrap()
            .partial
    );
}

#[test]
fn goals_and_unloaded_chunks() {
    let w = World::new(V);
    let r = search(
        &w,
        [0, 0, 0],
        Goal::Near {
            pos: [10, 0, 0],
            radius: 3.0,
        },
    )
    .unwrap();
    assert_eq!(r.path.last().unwrap().pos, [7, 0, 0]);
    let r = search(&w, [0, 0, 0], Goal::Xz { x: -4, z: 2 }).unwrap();
    assert_eq!(r.path.last().unwrap().pos, [-4, 0, 2]);
    let r = search(
        &w,
        [0, 0, 0],
        Goal::Any(vec![Goal::Block([20, 0, 0]), Goal::Block([0, 0, -3])]),
    )
    .unwrap();
    assert_eq!(r.path.last().unwrap().pos, [0, 0, -3]);
    // Beyond the loaded area: a partial path to its edge.
    let r = search(&w, [0, 0, 0], Goal::Block([200, 0, 0])).unwrap();
    assert!(r.partial);
    assert_eq!(r.path.last().unwrap().pos[0], 46);
    // Standing in mid-air is no start.
    assert_eq!(
        search(&w, [0, 5, 0], Goal::Block([3, 0, 0])).unwrap_err(),
        SearchError::BadStart
    );
}

#[test]
fn node_cap_gives_partial_paths() {
    let mut w = World::new(V);
    // A maze-ish field of pillars.
    for x in -40..40 {
        for z in -40..40 {
            if (x * 7 + z * 13) % 5 == 0 && (x, z) != (0, 0) {
                w.fill([x, 0, z], [x, 1, z], "stone");
            }
        }
    }
    let cfg = Config {
        max_nodes: 40,
        ..Config::default()
    };
    let r = find_path(&w, V, [0, 0, 0], &Goal::Block([40, 0, 40]), &cfg);
    let r = r.unwrap();
    assert!(
        r.partial && r.expanded <= 40,
        "{} {}",
        r.partial,
        r.expanded
    );
    assert!(scratch_bytes() > 0);
}

// ------------------------------------------------------------- simulation

struct Run {
    ticks: u32,
    max_fall: f64,
    status: Status,
    pos: [f64; 3],
}

/// Drive the vanilla physics with the navigator until it is done.
fn drive(w: &World, v: ProtocolVersion, start: [f64; 3], goal: Goal, limit: u32) -> Run {
    set_thread_node_budget(u32::MAX);
    let mut p = PlayerPhysics::new(v);
    p.set_position(start);
    for _ in 0..5 {
        p.tick(w);
    }
    let mut nav = Navigator::new(goal, Config::default());
    let mut run = Run {
        ticks: 0,
        max_fall: 0.0,
        status: Status::Planning,
        pos: start,
    };
    while run.ticks < limit {
        let c = nav.tick(w, &p);
        run.status = nav.status();
        if nav.is_done() {
            break;
        }
        p.input = c.input;
        p.yaw = c.yaw;
        p.pitch = c.pitch;
        assert!(!c.input.sprint);
        p.tick(w);
        run.max_fall = run.max_fall.max(p.fall_distance);
        assert!(!p.is_in_lava(), "{v:?} walked into lava at {:?}", p.pos);
        run.ticks += 1;
    }
    run.pos = p.pos;
    run
}

fn course(v: ProtocolVersion) -> World {
    let mut w = World::new(v);
    // A wall with one gap, a two-step staircase up to a platform, a 3-block
    // drop back down, a lava moat beside the route, a slab step and a
    // ladder up a 4-high wall.
    w.fill([4, 0, -10], [4, 1, 10], "stone");
    w.fill([4, 0, -1], [4, 1, -1], "air");
    w.put([7, 0, 0], "stone");
    w.fill([8, 0, -3], [8, 1, 3], "stone");
    w.fill([9, 0, -3], [11, 2, 3], "stone");
    w.fill([12, -1, -3], [14, -1, 3], "stone");
    w.fill([9, -1, 6], [14, -1, 8], "lava");
    w.put([16, 0, 0], "smooth_stone_slab[type=bottom]");
    w.fill([17, 0, -10], [17, 0, 10], "stone");
    w.fill([20, 0, -10], [20, 3, 10], "stone");
    w.fill([19, 1, 2], [19, 3, 2], "ladder[facing=west]");
    w.put([19, 0, 2], "ladder[facing=west]");
    w
}

#[test]
fn physics_follows_paths_on_every_version() {
    for &v in ProtocolVersion::ALL {
        let w = course(v);
        // Up the stairs, along the platform, off the 3-block edge.
        let r = drive(&w, v, [0.5, 0.0, 0.5], Goal::Block([13, 0, 0]), 600);
        assert_eq!(
            r.status,
            Status::Arrived,
            "{v:?} stairs: at {:?} after {} ticks",
            r.pos,
            r.ticks
        );
        assert!(r.max_fall <= 3.05, "{v:?} fell {}", r.max_fall);
        // Through the gap and up the ladder.
        let r = drive(&w, v, [0.5, 0.0, 0.5], Goal::Block([20, 4, 2]), 900);
        assert_eq!(
            r.status,
            Status::Arrived,
            "{v:?} ladder: at {:?} after {} ticks",
            r.pos,
            r.ticks
        );
        assert!((r.pos[1] - 4.0).abs() < 1e-6);
        // Diagonal run on open ground: close to walking speed.
        let w = World::new(v);
        let r = drive(&w, v, [0.5, 0.0, 0.5], Goal::Block([-20, 0, -20]), 600);
        assert_eq!(r.status, Status::Arrived, "{v:?} open: at {:?}", r.pos);
        let ideal = 20.0 * std::f64::consts::SQRT_2 / 4.317 * 20.0;
        assert!(
            (r.ticks as f64) < ideal * 1.3,
            "{v:?} took {} ticks (ideal {ideal:.0})",
            r.ticks
        );
        // Gives up cleanly on an unreachable goal.
        let mut w = World::new(v);
        w.fill([-60, 0, 5], [60, 2, 5], "stone");
        let r = drive(&w, v, [0.5, 0.0, 0.5], Goal::Block([0, 0, 10]), 1200);
        assert_eq!(
            r.status,
            Status::Failed(Failure::NoPath),
            "{v:?} at {:?}",
            r.pos
        );
    }
}

#[test]
fn replans_when_the_world_changes() {
    set_thread_node_budget(u32::MAX);
    let mut w = World::new(V);
    let mut p = PlayerPhysics::new(V);
    p.set_position([0.5, 0.0, 0.5]);
    let mut nav = Navigator::new(Goal::Block([12, 0, 0]), Config::default());
    for t in 0..400 {
        if t == 20 {
            // Wall the route off ahead of the bot.
            w.fill([8, 0, -2], [8, 1, 2], "stone");
        }
        let c = nav.tick(&w, &p);
        if nav.is_done() {
            break;
        }
        p.input = c.input;
        p.yaw = c.yaw;
        p.tick(&w);
    }
    assert_eq!(nav.status(), Status::Arrived);
    assert!(nav.stats().replans >= 1);
    assert!(p.pos[0] > 12.0 && p.pos[0] < 13.0);
}

#[test]
fn block_goal_inside_a_wall_fails_without_searching() {
    let mut w = World::new(V);
    w.fill([5, 0, -2], [5, 2, 2], "stone");
    let mut p = PlayerPhysics::new(V);
    p.set_position([0.5, 0.0, 0.5]);
    for _ in 0..5 {
        p.tick(&w);
    }
    let mut nav = Navigator::new(Goal::Block([5, 1, 0]), Config::default());
    nav.tick(&w, &p);
    assert_eq!(nav.status(), Status::Failed(Failure::NoPath));
    assert_eq!(nav.stats().searches, 0);
}
