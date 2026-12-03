//! Checks against numbers measured on vanilla clients (walking 4.317 m/s,
//! sprinting 5.612 m/s, jump apex 1.2522, terminal fall speed 3.92 b/t...).

use crate::*;
use mc_data::Blocks;
use mc_protocol::ProtocolVersion;
use std::collections::HashMap;

/// Stone floor at y = 63 everywhere, plus placed blocks.
struct World {
    blocks: Blocks,
    stone: u32,
    set: HashMap<[i32; 3], u32>,
}

impl World {
    fn new(v: ProtocolVersion) -> Self {
        let blocks = Blocks::of(v);
        let stone = blocks.parse("stone").unwrap().id();
        Self {
            blocks,
            stone,
            set: HashMap::new(),
        }
    }
    fn put(&mut self, p: [i32; 3], state: &str) {
        let id = self.blocks.parse(state).unwrap().id();
        self.set.insert(p, id);
    }
}

impl BlockGetter for World {
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        if let Some(&s) = self.set.get(&[x, y, z]) {
            return Some(s);
        }
        Some(if y == 63 { self.stone } else { 0 })
    }
}

fn spawn(v: ProtocolVersion) -> PlayerPhysics {
    let mut p = PlayerPhysics::new(v);
    p.set_position([0.5, 64.0, 0.5]);
    p
}

fn speed_over(p: &mut PlayerPhysics, w: &World, warm: usize, n: usize) -> f64 {
    for _ in 0..warm {
        p.tick(w);
    }
    let a = p.pos;
    for _ in 0..n {
        p.tick(w);
    }
    let b = p.pos;
    ((b[0] - a[0]).powi(2) + (b[2] - a[2]).powi(2)).sqrt() / n as f64 * 20.0
}

#[test]
fn walk_sprint_sneak_speeds() {
    for &v in ProtocolVersion::ALL {
        let w = World::new(v);
        let mut p = spawn(v);
        p.input.forward = true;
        let s = speed_over(&mut p, &w, 40, 100);
        assert!((s - 4.317).abs() < 0.002, "{v:?} walk {s}");
        assert!(p.on_ground && (p.pos[1] - 64.0).abs() < 1e-9);

        let mut p = spawn(v);
        p.input.forward = true;
        p.input.sprint = true;
        let s = speed_over(&mut p, &w, 40, 100);
        assert!(p.sprinting, "{v:?} sprint flag");
        assert!((s - 5.612).abs() < 0.002, "{v:?} sprint {s}");

        let mut p = spawn(v);
        p.input.forward = true;
        p.input.shift = true;
        let s = speed_over(&mut p, &w, 40, 100);
        assert!((s - 1.295).abs() < 0.003, "{v:?} sneak {s}");
        assert_eq!(p.pose, Pose::Crouching);
    }
}

#[test]
fn jump_apex_and_landing() {
    for &v in ProtocolVersion::ALL {
        let w = World::new(v);
        let mut p = spawn(v);
        for _ in 0..5 {
            p.tick(&w);
        }
        assert!(p.on_ground);
        p.input.jump = true;
        p.tick(&w);
        p.input.jump = false;
        let mut top: f64 = 0.0;
        let mut ticks = 1;
        while !p.on_ground {
            top = top.max(p.pos[1] - 64.0);
            p.tick(&w);
            ticks += 1;
            assert!(ticks < 40);
        }
        assert!((top - 1.2522).abs() < 1e-4, "{v:?} apex {top}");
        assert_eq!(ticks, 12, "{v:?} airtime");
        assert_eq!(p.pos[1], 64.0);
    }
}

#[test]
fn falls_at_vanilla_terminal_speed() {
    for &v in ProtocolVersion::ALL {
        let w = World::new(v);
        let mut p = spawn(v);
        p.set_position([0.5, 5000.0, 0.5]);
        let mut last = p.pos[1];
        let mut dy = 0.0;
        for _ in 0..600 {
            p.tick(&w);
            dy = last - p.pos[1];
            last = p.pos[1];
        }
        assert!((dy - 3.92).abs() < 0.01, "{v:?} terminal {dy}");
        // Vanilla fall: 0, 0.0784, 0.155232, 0.2305 ... per tick.
        let mut p = spawn(v);
        p.set_position([0.5, 100.0, 0.5]);
        let mut ys = vec![];
        for _ in 0..4 {
            p.tick(&w);
            ys.push(100.0 - p.pos[1]);
        }
        let want = [0.0, 0.0784, 0.2336, 0.4641];
        for (a, b) in ys.iter().zip(want) {
            assert!((a - b).abs() < 1e-4, "{v:?} {ys:?}");
        }
    }
}

#[test]
fn walls_stop_and_steps_climb() {
    for &v in ProtocolVersion::ALL {
        let mut w = World::new(v);
        // Wall two blocks east, a slab step north.
        for y in 64..67 {
            w.put([3, y, 0], "stone");
        }
        w.put([0, 64, -3], "stone_slab[type=bottom]");
        let mut p = spawn(v);
        p.yaw = -90.0; // east
        p.input.forward = true;
        for _ in 0..40 {
            p.tick(&w);
        }
        // Half width is the float 0.6F / 2.
        assert_eq!(p.pos[0], 3.0 - (0.6_f32 / 2.0) as f64, "{v:?} wall x");
        assert!(p.horizontal_collision);

        let mut p = spawn(v);
        p.yaw = 180.0; // north
        p.input.forward = true;
        for _ in 0..40 {
            p.tick(&w);
        }
        assert!(p.pos[2] < -2.5, "{v:?} slab z {}", p.pos[2]);
    }
}

#[test]
fn sneaking_stops_at_edges() {
    for &v in ProtocolVersion::ALL {
        let mut w = World::new(v);
        // A pillar platform: only (0,63,0) has ground, the rest is a pit.
        for x in -3..=3 {
            for z in -3..=3 {
                if (x, z) != (0, 0) {
                    w.put([x, 63, z], "air");
                }
            }
        }
        let mut p = spawn(v);
        p.input.shift = true;
        for _ in 0..3 {
            p.tick(&w);
        }
        p.input.forward = true;
        for _ in 0..60 {
            p.tick(&w);
        }
        assert!(p.on_ground && p.pos[1] == 64.0, "{v:?} fell");
        assert!(
            p.pos[2] > 1.0 && p.pos[2] < 1.31,
            "{v:?} edge z {}",
            p.pos[2]
        );
    }
}

#[test]
fn ice_is_slippery_and_soul_sand_slow() {
    for &v in ProtocolVersion::ALL {
        let mut w = World::new(v);
        for z in -200..200 {
            w.put([0, 63, z], "soul_sand");
        }
        let mut p = spawn(v);
        p.input.forward = true;
        let s = speed_over(&mut p, &w, 40, 60);
        // Soul sand: speed factor 0.4 -> (0.098 / (1 - 0.4 * 0.546)) * 20.
        assert!((s - 2.5077).abs() < 0.001, "{v:?} soul sand {s}");

        let mut w = World::new(v);
        for z in -200..200 {
            w.put([0, 63, z], "ice");
        }
        let mut p = spawn(v);
        p.input.forward = true;
        p.input.sprint = true;
        for _ in 0..60 {
            p.tick(&w);
        }
        p.input = Input::default();
        let z0 = p.pos[2];
        for _ in 0..40 {
            p.tick(&w);
        }
        // Sprint speed on ice ~0.241 b/t, then x0.8918 per tick: ~2.2 blocks.
        let glide = p.pos[2] - z0;
        assert!(glide > 2.1 && glide < 2.3, "{v:?} ice glide {glide}");
    }
}

#[test]
fn ladders_climb() {
    for &v in ProtocolVersion::ALL {
        let mut w = World::new(v);
        for y in 64..70 {
            w.put([0, y, -1], "stone");
            w.put([0, y, 0], "ladder[facing=south]");
        }
        let mut p = spawn(v);
        p.yaw = 180.0;
        p.input.forward = true;
        for _ in 0..30 {
            p.tick(&w);
        }
        // Climbing speed 0.2 * 0.98 per tick after drag ≈ 2.35 m/s.
        assert!(p.pos[1] > 67.0, "{v:?} ladder y {}", p.pos[1]);
    }
}

#[test]
fn water_swim_up_and_sink() {
    for &v in ProtocolVersion::ALL {
        let mut w = World::new(v);
        for x in -3..=3 {
            for y in 60..70 {
                for z in -3..=3 {
                    w.put([x, y, z], "water");
                }
            }
        }
        let mut p = spawn(v);
        p.set_position([0.5, 62.0, 0.5]);
        for _ in 0..40 {
            p.tick(&w);
        }
        assert!(p.in_water);
        let y0 = p.pos[1];
        assert!(y0 < 62.0, "{v:?} should sink {y0}");
        p.input.jump = true;
        for _ in 0..40 {
            p.tick(&w);
        }
        assert!(p.pos[1] > y0 + 1.0, "{v:?} should swim up {}", p.pos[1]);
    }
}

#[test]
fn creative_flight_toggles() {
    for &v in ProtocolVersion::ALL {
        let w = World::new(v);
        let mut p = spawn(v);
        p.abilities.may_fly = true;
        for _ in 0..3 {
            p.tick(&w);
        }
        let mut toggled = false;
        for press in [true, false, true] {
            p.input.jump = press;
            toggled |= p.tick(&w).abilities_changed;
        }
        assert!(toggled && p.abilities.flying, "{v:?} flight");
        p.input.jump = true;
        for _ in 0..20 {
            p.tick(&w);
        }
        assert!(p.pos[1] > 66.0, "{v:?} fly up {}", p.pos[1]);
    }
}
