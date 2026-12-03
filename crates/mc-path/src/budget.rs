//! Per-thread search budget: caps the nodes all bots on one thread expand
//! per 50 ms window, so many bots asking for paths at once spread their
//! searches over several ticks instead of stalling the thread.

use std::cell::Cell;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_millis(50);

thread_local! {
    static LIMIT: Cell<u32> = const { Cell::new(30_000) };
    static USED: Cell<(Option<Instant>, u32)> = const { Cell::new((None, 0)) };
}

/// Nodes the bots on the calling thread may expand per tick (50 ms) in
/// total. Default 30 000 (a few milliseconds of CPU).
pub fn set_thread_node_budget(nodes: u32) {
    LIMIT.with(|l| l.set(nodes.max(1)));
}

/// May a search of up to `want` nodes run now? One always may when
/// nothing ran in the current window.
pub(crate) fn try_reserve(want: u32) -> bool {
    USED.with(|u| {
        let now = Instant::now();
        let (start, used) = u.get();
        let used = match start {
            Some(s) if now.duration_since(s) < WINDOW => used,
            _ => {
                u.set((Some(now), 0));
                0
            }
        };
        used == 0 || used.saturating_add(want) <= LIMIT.with(Cell::get)
    })
}

pub(crate) fn spend(nodes: u32) {
    USED.with(|u| {
        let (s, used) = u.get();
        u.set((
            s.or(Some(Instant::now())),
            used.saturating_add(nodes.max(1)),
        ));
    })
}
