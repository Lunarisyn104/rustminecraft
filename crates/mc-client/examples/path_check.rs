//! Real-server check of pathfinding (F6). Needs an offline-mode server on a
//! fresh superflat world where `PF1` is an operator (tools/test_path.sh
//! sets that up):
//!
//!   cargo run --release -p mc-client --example path_check -- 127.0.0.1:25565
//!
//! `PF1` builds a course next to its spawn point with commands: a wall with
//! one gap, a block to jump onto, a platform to drop 3 blocks off, a lava
//! pool beside the route, a 4-high wall with a ladder. It then navigates
//! with `Bot::goto` only: over the course, up the ladder, back down it (the
//! wall is too high to jump off), to an unreachable goal (must fail
//! cleanly), and after an armor stand that gets teleported around. After
//! each leg the bot must be where the goal says, unhurt, and the server
//! must agree on its position (`/data get entity`). A server position
//! correction, damage, death or kick fails the check.
//!
//! Prints `PATH CHECK PASS` or `PATH CHECK FAIL: ...` (exit code 1).

use mc_client::path::{Failure, Goal};
use mc_client::{Bot, BotConfig, Event, Handler};
use std::time::Duration;

enum Step {
    Cmd(String),
    Wait(u32),
    /// Navigate to a block relative to the base and expect to arrive.
    Goto([i32; 3], &'static str),
    /// Navigate and expect a clean failure.
    GotoFails([i32; 3], &'static str),
    /// Follow the armor stand.
    Follow,
    /// Wait until within `range` of the armor stand.
    Near(f64, &'static str),
    StopFollow,
    ServerPos,
}

struct Checker {
    steps: Vec<Step>,
    at: usize,
    left: u32,
    started: bool,
    base: [i32; 3],
    /// Navigating: (leg name, expect success, ticks so far).
    leg: Option<(&'static str, bool, u32)>,
    result: Option<(Result<(), Failure>, mc_client::path::NavStats)>,
    awaiting_pos: Option<u32>,
    asked_pos: [f64; 3],
    prev_pos: [f64; 3],
    still: u32,
    stand: Option<i32>,
    near_wait: u32,
    min_health: f32,
    log: Vec<String>,
    failure: Option<String>,
    done: bool,
}

fn course() -> Vec<Step> {
    use Step::*;
    let c = |s: &str| Cmd(s.to_owned());
    vec![
        c("gamemode survival"),
        c("difficulty peaceful"),
        c("effect clear @s"),
        c("fill {X-2} {Y} {Z-8} {X+26} {Y+6} {Z+10} air"),
        c("fill {X-2} {Y-1} {Z-8} {X+26} {Y-1} {Z+10} stone"),
        // Wall across the route with one gap.
        c("fill {X+4} {Y} {Z-8} {X+4} {Y+1} {Z+10} stone"),
        c("fill {X+4} {Y} {Z-1} {X+4} {Y+1} {Z-1} air"),
        // A step, a 2-high face, a 3-high platform, then a 3-block drop.
        c("setblock {X+7} {Y} {Z} stone"),
        c("fill {X+8} {Y} {Z-3} {X+8} {Y+1} {Z+3} stone"),
        c("fill {X+9} {Y} {Z-3} {X+11} {Y+2} {Z+3} stone"),
        // Lava beside the route.
        c("fill {X+9} {Y-1} {Z+6} {X+14} {Y-1} {Z+8} lava"),
        // A slab, then a 4-high wall with a ladder.
        c("setblock {X+16} {Y} {Z} smooth_stone_slab"),
        c("fill {X+20} {Y} {Z-8} {X+20} {Y+3} {Z+10} stone"),
        c("fill {X+19} {Y} {Z+2} {X+19} {Y+3} {Z+2} ladder[facing=west]"),
        Wait(10),
        Goto([13, 0, 0], "stairs and drop"),
        ServerPos,
        Goto([20, 4, 2], "ladder up"),
        ServerPos,
        Goto([0, 0, 0], "ladder down and back"),
        ServerPos,
        // Inside the wall: unreachable.
        GotoFails([20, 1, -5], "unreachable"),
        ServerPos,
        c("summon armor_stand {X+6} {Y} {Z+3}"),
        Wait(10),
        Follow,
        Near(3.0, "follow"),
        c("tp @e[type=armor_stand] {X+14} {Y} {Z-6}"),
        Wait(5),
        Near(3.0, "follow after it moved"),
        StopFollow,
        c("kill @e[type=armor_stand]"),
        Wait(10),
        ServerPos,
    ]
}

impl Checker {
    fn fail(&mut self, msg: String) {
        if self.failure.is_none() {
            self.failure = Some(msg);
        }
    }

    fn subst(&self, cmd: &str) -> String {
        let b = self.base;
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
            let v = match axis {
                "X" => b[0],
                "Y" => b[1],
                _ => b[2],
            };
            out.push_str(&(v + off).to_string());
            rest = &rest[j + 1..];
        }
        out.push_str(rest);
        out
    }

    fn abs(&self, r: [i32; 3]) -> [i32; 3] {
        [
            self.base[0] + r[0],
            self.base[1] + r[1],
            self.base[2] + r[2],
        ]
    }

    fn step(&mut self, bot: &mut Bot) {
        self.min_health = self.min_health.min(bot.player().health);
        if let Some((name, ok, ticks)) = self.leg.as_mut() {
            *ticks += 1;
            if *ticks > 1200 {
                let n = *name;
                self.fail(format!("{n}: no result after 60 s at {:?}", bot.position()));
                return;
            }
            let Some((res, st)) = self.result.take() else {
                return;
            };
            let (name, ok, ticks) = (*name, *ok, *ticks);
            self.leg = None;
            let p = bot.position();
            match (res, ok) {
                (Ok(()), true) | (Err(Failure::NoPath), false) => self.log.push(format!(
                    "{name}: {} in {ticks} ticks at {:.2} {:.2} {:.2} ({} searches, {} nodes)",
                    if ok { "arrived" } else { "failed as expected" },
                    p[0],
                    p[1],
                    p[2],
                    st.searches,
                    st.expanded
                )),
                (r, _) => {
                    self.fail(format!("{name}: {r:?} at {p:?}"));
                    return;
                }
            }
            if self.min_health < 20.0 {
                self.fail(format!("{name}: took damage (health {})", self.min_health));
            }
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
            return;
        }
        while self.at < self.steps.len() {
            let i = self.at;
            self.at += 1;
            match &self.steps[i] {
                Step::Cmd(c) => {
                    let c = self.subst(c);
                    let _ = bot.command(&c);
                    self.left = 3;
                    return;
                }
                Step::Wait(n) => {
                    self.left = *n;
                    return;
                }
                Step::Goto(r, name) | Step::GotoFails(r, name) => {
                    let ok = matches!(self.steps[i], Step::Goto(..));
                    let g = self.abs(*r);
                    bot.goto(Goal::Block(g));
                    self.leg = Some((name, ok, 0));
                    self.result = None;
                    return;
                }
                Step::Follow => match self.stand {
                    Some(id) => bot.follow(id, 2.0),
                    None => {
                        self.fail("armor stand not seen".into());
                        return;
                    }
                },
                Step::Near(range, name) => {
                    let (range, name) = (*range, *name);
                    let Some(e) = self.stand.and_then(|id| bot.entity(id)) else {
                        self.fail(format!("{name}: armor stand gone"));
                        return;
                    };
                    let p = bot.position();
                    let d = ((p[0] - e.pos[0]).powi(2) + (p[2] - e.pos[2]).powi(2)).sqrt();
                    let still =
                        bot.physics().velocity[0].abs() + bot.physics().velocity[2].abs() < 1e-3;
                    if d <= range && still {
                        self.log.push(format!(
                            "{name}: within {d:.2} blocks after {} ticks",
                            self.near_wait
                        ));
                        self.near_wait = 0;
                        continue;
                    }
                    self.near_wait += 1;
                    if self.near_wait > 1200 {
                        self.fail(format!("{name}: still {d:.2} blocks away at {p:?}"));
                    }
                    self.at -= 1;
                    return;
                }
                Step::StopFollow => bot.stop_navigation(),
                Step::ServerPos => {
                    let p = bot.position();
                    if p != self.prev_pos && self.still < 200 {
                        self.still += 1;
                        self.at -= 1;
                        self.prev_pos = p;
                        return;
                    }
                    self.still = 0;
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
            Event::Teleported { .. } if self.started => self.fail(format!(
                "server corrected our position at step {} to {:?}",
                self.at,
                bot.position()
            )),
            Event::NavigationArrived | Event::NavigationFailed { .. } => {
                let st = bot.navigation().map(|n| n.stats()).unwrap_or_default();
                let r = match ev {
                    Event::NavigationFailed { reason } => Err(*reason),
                    _ => Ok(()),
                };
                self.result = Some((r, st));
            }
            Event::EntitySpawned { id, kind } if kind.name().ends_with("armor_stand") => {
                self.stand = Some(*id)
            }
            Event::SystemChat { text, .. } => {
                if std::env::var_os("PF_VERBOSE").is_some() {
                    println!("PF1 chat: {text}");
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
            if bot.ticks() < 60 {
                return;
            }
            let p = bot.position();
            self.base = [
                p[0].floor() as i32,
                p[1].floor() as i32,
                p[2].floor() as i32,
            ];
            self.min_health = bot.player().health;
            self.started = true;
        }
        self.step(bot);
        if std::env::var_os("PF_TRACE").is_some() {
            let ph = bot.physics();
            let n = bot.navigation();
            println!(
                "PF1 tick {} step {} pos {:?} ground {} keys {:?} yaw {:.1} status {:?} next {:?}",
                bot.ticks(),
                self.at,
                ph.pos,
                ph.on_ground,
                ph.input,
                ph.yaw,
                n.map(|n| n.status()),
                n.and_then(|n| n.remaining().first().copied())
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
        steps: course(),
        at: 0,
        left: 0,
        started: false,
        base: [0; 3],
        leg: None,
        result: None,
        awaiting_pos: None,
        asked_pos: [0.0; 3],
        prev_pos: [0.0; 3],
        still: 0,
        stand: None,
        near_wait: 0,
        min_health: 20.0,
        log: Vec::new(),
        failure: None,
        done: false,
    };
    let mut cfg = BotConfig::new(host, port, "PF1");
    cfg.client_info.view_distance = 4;
    let res = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(230), mc_client::run(cfg, &mut c, None)).await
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
            println!("PATH CHECK FAIL: {f}");
            false
        }
        None if c.done => {
            println!("PATH CHECK PASS ({} checks)", c.log.len());
            true
        }
        None => {
            println!("PATH CHECK FAIL: did not finish");
            false
        }
    };
    std::process::exit(if ok { 0 } else { 1 });
}
