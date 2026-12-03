//! Navigation glue (F6): runs the bot's [`mc_path::Navigator`] every client
//! tick, before the physics, over a block reader that caches the last chunk
//! (path searches read the same few chunks thousands of times).

use crate::bot::Bot;
use crate::event::Event;
use crate::handler::Handler;
use mc_path::{Failure, Goal, Navigator, Status};
use mc_world::{Chunk, World, WorldView};
use std::cell::Cell;

/// What the bot is navigating to.
#[derive(Debug, Clone)]
pub(crate) struct Nav {
    pub nav: Navigator,
    /// Following an entity: its id, the distance to keep, and the block
    /// the current goal was made from.
    pub follow: Option<Follow>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Follow {
    pub id: i32,
    pub range: f32,
    pub at: [i32; 3],
    /// After a failed attempt: tick to try again at (unless it moves).
    pub retry_at: u64,
}

/// Block reader for the pathfinder: this bot's loaded chunks only, the
/// last chunk looked at is remembered.
pub(crate) struct PathWorld<'a> {
    view: &'a WorldView,
    world: &'a World,
    min_y: i32,
    last: Cell<Option<(i32, i32, Option<&'a Chunk>)>>,
}

impl<'a> PathWorld<'a> {
    pub fn new(view: &'a WorldView, world: &'a World) -> Self {
        Self {
            view,
            world,
            min_y: world.min_y(),
            last: Cell::new(None),
        }
    }
}

impl mc_physics::BlockGetter for PathWorld<'_> {
    #[inline]
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let (cx, cz) = (x >> 4, z >> 4);
        let chunk = match self.last.get() {
            Some((lx, lz, c)) if lx == cx && lz == cz => c,
            _ => {
                let c = if self.view.is_loaded(cx, cz) {
                    self.world.chunk(cx, cz)
                } else {
                    None
                };
                self.last.set(Some((cx, cz, c)));
                c
            }
        }?;
        let i = (y - self.min_y) >> 4;
        let s = chunk.sections();
        if i < 0 || i as usize >= s.len() {
            return Some(0);
        }
        Some(s[i as usize].block((x & 15) as usize, (y & 15) as usize, (z & 15) as usize))
    }
}

fn block_of(p: [f64; 3]) -> [i32; 3] {
    [
        p[0].floor() as i32,
        (p[1] + 1e-3).floor() as i32,
        p[2].floor() as i32,
    ]
}

/// End navigation (if any) with a failure event.
pub(crate) fn interrupt<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H) {
    if let Some(n) = bot.nav.take() {
        if !n.nav.is_done() {
            bot.stop_moving();
            h.on_event(
                bot,
                &Event::NavigationFailed {
                    reason: Failure::Interrupted,
                },
            );
        }
    }
}

/// One navigation tick: update a followed entity's goal, plan/steer, and
/// report arrival or failure.
pub(crate) fn tick<H: Handler + ?Sized>(bot: &mut Bot, h: &mut H) {
    let Some(mut n) = bot.nav.take() else {
        return;
    };
    if !bot.physics_active() || !bot.spawned || bot.dead {
        bot.nav = Some(n);
        interrupt(bot, h);
        return;
    }
    if let Some(f) = n.follow.as_mut() {
        let Some(pos) = bot.entities().and_then(|e| e.get(f.id).map(|e| e.pos)) else {
            // Out of sight: stop and report.
            bot.stop_moving();
            h.on_event(
                bot,
                &Event::NavigationFailed {
                    reason: Failure::NoPath,
                },
            );
            return;
        };
        let at = block_of(pos);
        let moved = (0..3).any(|i| (at[i] - f.at[i]).abs() >= 2);
        let wandered_off = n.nav.is_done()
            && !Goal::Near {
                pos: at,
                radius: f.range + 1.0,
            }
            .is_goal(block_of(bot.phys.pos));
        let retry = matches!(n.nav.status(), Status::Failed(_)) && bot.tick_count >= f.retry_at;
        if moved || wandered_off || retry {
            f.at = at;
            n.nav.set_goal(Goal::Near {
                pos: at,
                radius: f.range,
            });
        }
    }
    let was_done = n.nav.is_done();
    let control = {
        let view = bot.world.as_ref().expect("physics_active");
        let world = view.read();
        n.nav.tick(&PathWorld::new(view, &world), &bot.phys)
    };
    if !was_done {
        bot.phys.input = control.input;
        bot.phys.yaw = control.yaw;
        bot.phys.pitch = control.pitch;
        bot.player.yaw = control.yaw;
        bot.player.pitch = control.pitch;
    }
    let status = n.nav.status();
    if let (Status::Failed(_), Some(f), false) = (status, n.follow.as_mut(), was_done) {
        f.retry_at = bot.tick_count + 40;
    }
    let follow = n.follow.is_some();
    // Kept during the event so handlers can read its stats; a handler may
    // also start a new navigation from it.
    bot.nav = Some(n);
    if !was_done {
        match status {
            Status::Arrived => h.on_event(bot, &Event::NavigationArrived),
            Status::Failed(reason) if !follow => {
                h.on_event(bot, &Event::NavigationFailed { reason })
            }
            _ => {}
        }
    }
    // A followed entity keeps the navigator alive after arriving.
    if bot
        .nav
        .as_ref()
        .is_some_and(|n| n.nav.is_done() && n.follow.is_none())
    {
        bot.nav = None;
    }
}
