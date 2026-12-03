//! Real-server check of the movement physics (F5). Needs an offline-mode
//! server on a fresh superflat world where `PC1` is an operator
//! (tools/test_physics.sh sets that up):
//!
//!   cargo run --release -p mc-client --example physics_check -- 127.0.0.1:25565
//!
//! `PC1` builds small test courses with commands next to its spawn point and
//! runs through them with plain key presses: walking, sprint-jumping,
//! sneaking at an edge, slabs and a wall, ice, soul sand, a water pool, a
//! ladder, a slime block, fall damage, jump boost / speed effects and
//! creative flight. After each course it checks the outcome against vanilla
//! numbers and asks the server (`/data get entity`) where it thinks the bot
//! is: the two must agree exactly. Any position correction from the server
//! (a "moved wrongly" teleport) or a kick fails the check.
//!
//! Prints `PHYSICS CHECK PASS` or `PHYSICS CHECK FAIL: ...` (exit code 1).

use mc_client::{Bot, BotConfig, Event, Handler, Input};
use std::time::Duration;

/// One step of a course.
enum Step {
    /// Run a command (no slash).
    Cmd(String),
    /// Teleport to a position relative to the base and wait for it.
    Tp([f64; 3], f32),
    /// Do nothing for some ticks.
    Wait(u32),
    /// Hold keys for some ticks.
    Keys(Input, u32),
    /// Remember the current position as the course start.
    Mark,
    /// Check the outcome.
    Check(&'static str, fn(&Rec, &Bot) -> Result<String, String>),
    /// Compare our position with the server's.
    ServerPos,
}

/// What a course recorded.
#[derive(Default)]
struct Rec {
    base: [f64; 3],
    start: [f64; 3],
    max_y: f64,
    min_health: f32,
    flew: bool,
    /// Touched the ground since the mark; highest point after that.
    touched: bool,
    rebound: f64,
}

impl Rec {
    fn d(&self, bot: &Bot) -> [f64; 3] {
        let p = bot.position();
        [
            p[0] - self.start[0],
            p[1] - self.start[1],
            p[2] - self.start[2],
        ]
    }
}

struct Checker {
    steps: Vec<Step>,
    at: usize,
    /// Ticks left in the current wait / key hold.
    left: u32,
    started: bool,
    expect_tp: bool,
    tp_wait: u32,
    awaiting_pos: Option<u32>,
    prev_pos: [f64; 3],
    still_wait: u32,
    /// Where we were when we asked: the server handles the command after
    /// the movement packets sent before it.
    asked_pos: [f64; 3],
    rec: Rec,
    log: Vec<String>,
    failure: Option<String>,
    done: bool,
    teleports: u32,
}

const FWD: Input = Input {
    forward: true,
    backward: false,
    left: false,
    right: false,
    jump: false,
    shift: false,
    sprint: false,
};

fn keys(f: impl FnOnce(&mut Input)) -> Input {
    let mut i = Input::default();
    f(&mut i);
    i
}

/// The courses, relative to the base block (spawn x/z, ground at y = 0).
/// Each course has its own lane along +z, 6 blocks apart in x.
fn courses() -> Vec<Step> {
    use Step::*;
    let mut s = Vec::new();
    let c = |s: &mut Vec<Step>, cmd: String| s.push(Cmd(cmd));
    // Base block coordinates are substituted for {X}, {Y}, {Z} at run time.
    c(&mut s, "gamemode survival".into());
    c(&mut s, "effect clear @s".into());
    // Peaceful heals 1 HP a second, sometimes in the same tick as fall
    // damage; turn it off (the rule was renamed in 1.21.11, one of these
    // two fails).
    c(&mut s, "gamerule naturalRegeneration false".into());
    c(&mut s, "gamerule natural_health_regeneration false".into());

    // 1. walk 40 ticks, then let go.
    let lane = |n: i32| (n * 6) as f64 + 0.5;
    s.push(Tp([lane(0), 0.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Keys(FWD, 40));
    s.push(Wait(20));
    s.push(Check("walk", |r, b| {
        let d = r.d(b);
        // 40 ticks at 4.317 m/s minus acceleration plus the slide out.
        if (8.3..9.2).contains(&d[2]) && d[0].abs() < 1e-9 && d[1] == 0.0 {
            Ok(format!("walked {:.4} blocks in 40 ticks", d[2]))
        } else {
            Err(format!("walk moved {d:?}"))
        }
    }));
    s.push(ServerPos);

    // 2. sprint-jump 40 ticks.
    s.push(Tp([lane(1), 0.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Keys(
        keys(|i| {
            i.forward = true;
            i.sprint = true;
            i.jump = true;
        }),
        40,
    ));
    s.push(Wait(30));
    s.push(Check("sprint-jump", |r, b| {
        let d = r.d(b);
        let apex = r.max_y - r.start[1];
        if d[2] > 11.0 && d[2] < 16.0 && (apex - 1.2522).abs() < 1e-3 && d[1] == 0.0 {
            Ok(format!("sprint-jumped {:.4} blocks, apex {apex:.4}", d[2]))
        } else {
            Err(format!("sprint-jump moved {d:?}, apex {apex}"))
        }
    }));
    s.push(ServerPos);

    // 3. sneak off a 3x3 platform two blocks up: must stop at the edge.
    c(
        &mut s,
        "fill {X+12} {Y} {Z+2} {X+14} {Y+1} {Z+4} stone".into(),
    );
    s.push(Tp([lane(2) + 1.0, 2.0, 3.5], 0.0));
    s.push(Wait(5));
    s.push(Mark);
    s.push(Keys(
        keys(|i| {
            i.forward = true;
            i.shift = true;
        }),
        60,
    ));
    // Keep sneaking while the last of the speed runs out.
    s.push(Keys(keys(|i| i.shift = true), 10));
    s.push(Check("sneak edge", |r, b| {
        let p = b.position();
        let edge = r.base[2] + 5.0 + 0.3;
        let d = r.d(b);
        if d[1] == 0.0 && b.player().on_ground && p[2] <= edge && p[2] > edge - 0.1 {
            Ok(format!("sneaked to z = edge - {:.4}", edge - p[2]))
        } else {
            Err(format!("sneak ended at {p:?} (edge z {edge})"))
        }
    }));
    s.push(ServerPos);

    // 4. slabs, then a wall: step up 0.5 and stop at the wall face.
    c(
        &mut s,
        "fill {X+18} {Y} {Z+3} {X+18} {Y} {Z+5} smooth_stone_slab".into(),
    );
    c(
        &mut s,
        "fill {X+18} {Y} {Z+6} {X+18} {Y+2} {Z+6} stone".into(),
    );
    s.push(Tp([lane(3), 0.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Keys(FWD, 50));
    s.push(Wait(10));
    s.push(Check("step+wall", |r, b| {
        let p = b.position();
        let face = r.base[2] + 6.0 - 0.3;
        if p[1] - r.base[1] == 0.5 && (p[2] - face).abs() < 1e-7 {
            Ok("stepped onto slabs, stopped at the wall face".into())
        } else {
            Err(format!("ended at {p:?}, wall face z {face}"))
        }
    }));
    s.push(ServerPos);

    // 5. ice: sprint 20 ticks, let go, slide.
    c(
        &mut s,
        "fill {X+24} {Y-1} {Z} {X+24} {Y-1} {Z+30} packed_ice".into(),
    );
    s.push(Tp([lane(4), 0.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Keys(
        keys(|i| {
            i.forward = true;
            i.sprint = true;
        }),
        20,
    ));
    s.push(Check("ice (sprint)", |r, b| {
        Ok(format!("sprinted {:.4} on ice", r.d(b)[2]))
    }));
    s.push(Mark);
    s.push(Wait(60));
    s.push(Check("ice glide", |r, b| {
        let d = r.d(b)[2];
        // Ice keeps 0.8918 of the speed per tick; grass would stop in ~0.3.
        if d > 1.5 {
            Ok(format!("glided {d:.4} blocks after letting go"))
        } else {
            Err(format!("glided only {d}"))
        }
    }));
    s.push(ServerPos);

    // 6. soul sand: walking is slow.
    c(
        &mut s,
        "fill {X+30} {Y-1} {Z} {X+30} {Y-1} {Z+20} soul_sand".into(),
    );
    s.push(Tp([lane(5), 0.0, 0.5], 0.0));
    s.push(Wait(5));
    s.push(Mark);
    s.push(Keys(FWD, 40));
    s.push(Wait(10));
    s.push(Check("soul sand", |r, b| {
        let d = r.d(b)[2];
        if (3.0..5.5).contains(&d) {
            Ok(format!("walked {d:.4} on soul sand in 40 ticks"))
        } else {
            Err(format!("walked {d} on soul sand"))
        }
    }));
    s.push(ServerPos);

    // 7. water pool: swim up, then sink.
    c(
        &mut s,
        "fill {X+35} {Y} {Z+2} {X+39} {Y+4} {Z+6} glass".into(),
    );
    c(
        &mut s,
        "fill {X+36} {Y} {Z+3} {X+38} {Y+4} {Z+5} water".into(),
    );
    s.push(Tp([lane(6), 0.0, 4.5], 0.0));
    s.push(Wait(10));
    s.push(Mark);
    s.push(Keys(keys(|i| i.jump = true), 60));
    s.push(Check("swim up", |r, b| {
        let d = r.d(b)[1];
        if d > 3.0 {
            Ok(format!("swam up {d:.4}"))
        } else {
            Err(format!("swam up only {d}"))
        }
    }));
    // Idle sinking is slow (~0.025 a tick): sneak to dive.
    s.push(Keys(keys(|i| i.shift = true), 60));
    s.push(Wait(10));
    s.push(Check("sink", |r, b| {
        let y = b.position()[1] - r.base[1];
        if y == 0.0 && b.player().on_ground {
            Ok("dived back to the pool floor".into())
        } else {
            Err(format!("in the pool at y {y}"))
        }
    }));
    s.push(ServerPos);

    // 8. ladder: climb by walking into it.
    c(
        &mut s,
        "fill {X+42} {Y} {Z+2} {X+42} {Y+12} {Z+2} stone".into(),
    );
    c(
        &mut s,
        "fill {X+42} {Y} {Z+1} {X+42} {Y+12} {Z+1} ladder[facing=north]".into(),
    );
    s.push(Tp([lane(7), 0.0, 1.5], 0.0));
    s.push(Wait(5));
    s.push(Mark);
    s.push(Keys(FWD, 40));
    s.push(Check("ladder", |r, b| {
        let d = r.d(b)[1];
        // 0.2 up, minus gravity, times drag: 0.1176 a tick (2.35 m/s).
        if (4.4..4.8).contains(&d) {
            Ok(format!("climbed {d:.4} in 40 ticks"))
        } else {
            Err(format!("climbed {d}"))
        }
    }));
    s.push(Mark);
    s.push(Keys(keys(|i| i.shift = true), 20));
    s.push(Check("ladder hold", |r, b| {
        // The upward speed runs out, then sneaking stops the slide down.
        let d = r.d(b)[1];
        if (0.0..0.5).contains(&d) && b.physics().velocity[1] < 0.0 {
            Ok("held on while sneaking".into())
        } else {
            Err(format!("sneaking on the ladder moved to {d}"))
        }
    }));
    s.push(Tp([lane(7), 0.0, 0.5], 0.0));

    // 9. slime: drop 10 blocks onto it and bounce, no damage.
    c(
        &mut s,
        "fill {X+48} {Y-1} {Z+2} {X+48} {Y-1} {Z+2} slime_block".into(),
    );
    s.push(Tp([lane(8), 10.0, 2.5], 0.0));
    s.push(Mark);
    s.push(Wait(60));
    s.push(Check("slime", |r, b| {
        let hp = b.player().health;
        if hp < 20.0 {
            Err(format!("took damage on slime: health {hp}"))
        } else if r.rebound > 5.0 {
            Ok(format!(
                "10-block drop bounced back {:.4} up, no damage",
                r.rebound
            ))
        } else {
            Err(format!("rebound only {}", r.rebound))
        }
    }));
    s.push(Wait(80));
    s.push(ServerPos);

    // 10. fall 10 blocks on grass: 7 damage, as the server computes it.
    s.push(Tp([lane(9), 10.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Wait(40));
    s.push(Check("fall damage", |r, b| {
        let lost = 20.0 - r.min_health;
        let p = b.position();
        if lost == 7.0 && p[1] == r.base[1] {
            Ok("10-block fall: 7 damage".into())
        } else {
            Err(format!("10-block fall: lost {lost} health, at {p:?}"))
        }
    }));
    s.push(ServerPos);
    c(&mut s, "effect give @s instant_health 1 5 true".into());
    s.push(Wait(10));

    // 11. effects: jump boost II and speed II reach the physics.
    c(&mut s, "effect give @s jump_boost 60 1 true".into());
    s.push(Wait(5));
    s.push(Tp([lane(10), 0.0, 0.5], 0.0));
    s.push(Mark);
    s.push(Keys(keys(|i| i.jump = true), 2));
    s.push(Wait(30));
    s.push(Check("jump boost", |r, _| {
        let apex = r.max_y - r.start[1];
        if apex > 2.0 && apex < 2.6 {
            Ok(format!("jump boost II apex {apex:.4}"))
        } else {
            Err(format!("jump boost II apex {apex}"))
        }
    }));
    c(&mut s, "effect clear @s".into());
    c(&mut s, "effect give @s speed 60 1 true".into());
    s.push(Wait(5));
    s.push(Mark);
    s.push(Keys(FWD, 40));
    s.push(Wait(20));
    s.push(Check("speed", |r, b| {
        let d = r.d(b)[2];
        if d > 11.5 {
            Ok(format!("speed II walked {d:.4} in 40 ticks"))
        } else {
            Err(format!("speed II walked {d}"))
        }
    }));
    s.push(ServerPos);
    c(&mut s, "effect clear @s".into());

    // 12. creative flight: double-tap jump, rise, fly forward, land.
    c(&mut s, "gamemode creative".into());
    s.push(Tp([lane(11), 0.0, 0.5], 0.0));
    s.push(Wait(5));
    s.push(Mark);
    s.push(Keys(keys(|i| i.jump = true), 1));
    s.push(Keys(Input::default(), 1));
    s.push(Keys(keys(|i| i.jump = true), 20));
    s.push(Keys(FWD, 30));
    s.push(Check("flight", |r, b| {
        let d = r.d(b);
        if r.flew && b.physics().abilities.flying && d[1] > 3.0 && d[2] > 5.0 {
            Ok(format!("flew up {:.4} and forward {:.4}", d[1], d[2]))
        } else {
            Err(format!(
                "flight: flying {} moved {d:?}",
                b.physics().abilities.flying
            ))
        }
    }));
    s.push(ServerPos);
    s.push(Keys(keys(|i| i.shift = true), 60));
    s.push(Wait(10));
    s.push(Check("flight landing", |r, b| {
        let y = b.position()[1] - r.base[1];
        if y == 0.0 && !b.physics().abilities.flying {
            Ok("descended and landed (flight off on touchdown)".into())
        } else {
            Err(format!(
                "after descending y {y}, flying {}",
                b.physics().abilities.flying
            ))
        }
    }));
    s.push(ServerPos);
    c(&mut s, "gamemode survival".into());
    s.push(Wait(10));
    s
}

impl Checker {
    fn fail(&mut self, msg: String) {
        if self.failure.is_none() {
            self.failure = Some(msg);
        }
    }

    fn subst(&self, cmd: &str) -> String {
        let b = self.rec.base;
        let mut out = String::new();
        let mut rest = cmd;
        while let Some(i) = rest.find('{') {
            out.push_str(&rest[..i]);
            let j = rest[i..].find('}').unwrap() + i;
            let expr = &rest[i + 1..j];
            let (axis, off) = match expr.find(['+', '-']) {
                Some(k) => (&expr[..k], expr[k..].parse::<i32>().unwrap()),
                None => (expr, 0),
            };
            let base = match axis {
                "X" => b[0],
                "Y" => b[1],
                _ => b[2],
            } as i32;
            out.push_str(&(base + off).to_string());
            rest = &rest[j + 1..];
        }
        out.push_str(rest);
        out
    }

    fn step(&mut self, bot: &mut Bot) {
        let p = bot.position();
        self.rec.max_y = self.rec.max_y.max(p[1]);
        self.rec.min_health = self.rec.min_health.min(bot.player().health);
        self.rec.flew |= bot.physics().abilities.flying;
        if bot.player().on_ground {
            self.rec.touched = true;
        } else if self.rec.touched {
            self.rec.rebound = self.rec.rebound.max(p[1] - self.rec.base[1]);
        }
        if self.expect_tp {
            self.tp_wait += 1;
            if self.tp_wait > 100 {
                self.fail("teleport did not arrive".into());
            }
            return;
        }
        if self.awaiting_pos.is_some() {
            let w = self.awaiting_pos.as_mut().unwrap();
            *w += 1;
            if *w > 100 {
                self.fail("no answer to /data get".into());
            }
            return;
        }
        if self.left > 0 {
            self.left -= 1;
            if self.left == 0 {
                bot.stop_moving();
            } else {
                return;
            }
        }
        while self.at < self.steps.len() {
            let i = self.at;
            self.at += 1;
            match &self.steps[i] {
                Step::Cmd(c) => {
                    let c = self.subst(c);
                    let _ = bot.command(&c);
                    self.left = 3; // let the change arrive
                    return;
                }
                Step::Tp(rel, yaw) => {
                    let b = self.rec.base;
                    let (x, y, z) = (b[0] + rel[0], b[1] + rel[1], b[2] + rel[2]);
                    let _ = bot.command(&format!("tp @s {x} {y} {z} {yaw} 0"));
                    bot.stop_moving();
                    self.expect_tp = true;
                    self.tp_wait = 0;
                    self.left = 3;
                    return;
                }
                Step::Wait(n) => {
                    self.left = *n;
                    return;
                }
                Step::Keys(k, n) => {
                    bot.set_controls(*k);
                    self.left = *n;
                    return;
                }
                Step::Mark => {
                    self.rec.start = p;
                    self.rec.max_y = p[1];
                    self.rec.min_health = bot.player().health;
                    self.rec.flew = false;
                    self.rec.touched = false;
                    self.rec.rebound = 0.0;
                }
                Step::Check(name, f) => match f(&self.rec, bot) {
                    Ok(msg) => self.log.push(format!("{name}: {msg}")),
                    Err(e) => {
                        self.fail(format!("{name}: {e}"));
                        return;
                    }
                },
                Step::ServerPos => {
                    // Signed commands run through the server's async chat
                    // chain and may land a few movement packets later:
                    // only ask while standing still.
                    if p != self.prev_pos && self.still_wait < 200 {
                        self.still_wait += 1;
                        self.at -= 1;
                        self.prev_pos = p;
                        return;
                    }
                    self.still_wait = 0;
                    let name = bot.username().to_owned();
                    let _ = bot.command(&format!("data get entity {name} Pos"));
                    self.awaiting_pos = Some(0);
                    self.asked_pos = p;
                    return;
                }
            }
        }
        self.done = true;
        bot.disconnect();
    }
}

impl Handler for Checker {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        match ev {
            Event::Teleported { .. } if self.started => {
                if self.expect_tp {
                    self.expect_tp = false;
                } else {
                    self.teleports += 1;
                    self.fail(format!(
                        "server corrected our position at step {} to {:?}",
                        self.at,
                        bot.position()
                    ));
                }
            }
            Event::SystemChat { text, .. } => {
                if std::env::var_os("PC_VERBOSE").is_some() {
                    println!("PC1 chat: {text}");
                }
                if self.awaiting_pos.is_some()
                    && (text.contains("entity data") || text.contains("data.entity.query"))
                {
                    self.awaiting_pos = None;
                    let nums: Vec<f64> = text
                        .split(['[', ']', ',', ' '])
                        .filter_map(|t| t.trim_end_matches('d').parse().ok())
                        .collect();
                    let p = self.asked_pos;
                    if nums.len() < 3 || (0..3).any(|i| nums[nums.len() - 3 + i] != p[i]) {
                        self.fail(format!("server has us at {nums:?}, we are at {p:?}"));
                    }
                }
            }
            Event::Died => self.fail("died".into()),
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        if self.failure.is_some() || self.done {
            bot.disconnect();
            return;
        }
        if !bot.is_spawned() {
            return;
        }
        if !self.started {
            // Let the spawn chunks arrive and the player settle.
            if bot.ticks() < 60 {
                return;
            }
            let p = bot.position();
            self.rec.base = [p[0].floor(), p[1].floor(), p[2].floor()];
            self.started = true;
        }
        self.step(bot);
        if std::env::var_os("PC_TRACE").is_some() {
            let ph = bot.physics();
            println!(
                "PC1 tick {} step {} pos {:?} vel {:?} ground {} keys {:?} pose {:?} crouch {}",
                bot.ticks(),
                self.at,
                ph.pos,
                ph.velocity,
                ph.on_ground,
                ph.input,
                ph.pose,
                ph.crouching
            );
        }
    }
}

fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:25565".into());
    let (host, port) = addr
        .rsplit_once(':')
        .map(|(h, p)| (h.to_owned(), p.parse().unwrap()))
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut c = Checker {
        steps: courses(),
        at: 0,
        left: 0,
        started: false,
        expect_tp: false,
        tp_wait: 0,
        awaiting_pos: None,
        prev_pos: [0.0; 3],
        still_wait: 0,
        asked_pos: [0.0; 3],
        rec: Rec::default(),
        log: Vec::new(),
        failure: None,
        done: false,
        teleports: 0,
    };
    let cfg = BotConfig::new(host, port, "PC1");
    let res = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(170), mc_client::run(cfg, &mut c, None)).await
    });
    match res {
        Err(_) => c.fail("timed out".into()),
        Ok(Err(e)) if !c.done => c.fail(format!("connection ended: {e}")),
        _ => {}
    }
    for l in &c.log {
        println!("{l}");
    }
    let ok = match &c.failure {
        Some(f) => {
            println!("PHYSICS CHECK FAIL: {f}");
            false
        }
        None if c.done => {
            println!("PHYSICS CHECK PASS ({} checks)", c.log.len());
            true
        }
        None => {
            println!("PHYSICS CHECK FAIL: did not finish");
            false
        }
    };
    std::process::exit(if ok { 0 } else { 1 });
}
