//! Real-server check of the world store (F3). Needs an offline-mode server
//! where the bots `WC1` and `WC2` are operators (tools/test_world.sh sets
//! that up):
//!
//!   cargo run --release -p mc-client --example world_check -- 127.0.0.1:25565
//!
//! 1. `WC1` builds a test site with commands: one section holding 300
//!    distinct block states (direct palette), one section filled with stone
//!    and then edited (section updates), a biome change, a sign (block
//!    entity). It checks that every live update landed in its world.
//! 2. `WC2` joins with its own private store, so it decodes everything from
//!    fresh chunk data. Every chunk both bots have is compared block by
//!    block and biome by biome, plus block entities.
//! 3. `WC1` travels to the Nether and back (dimension change, other
//!    min_y/height) and checks the site again from the resent chunks.
//!
//! Prints `WORLD CHECK PASS` or `WORLD CHECK FAIL: ...` (exit code 1).

use mc_client::data::Blocks;
use mc_client::protocol::BlockPos;
use mc_client::world::{World, WorldHub};
use mc_client::{Bot, BotConfig, Event, Handler, WorldConfig};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct Shared {
    /// Expected block states after the build.
    expect: Vec<(BlockPos, u32)>,
    sign: Option<BlockPos>,
    biome_at: Option<BlockPos>,
    placed: bool,
    compared: bool,
    failure: Option<String>,
    done: bool,
    log: Vec<String>,
}

type S = Rc<RefCell<Shared>>;

fn fail(s: &S, msg: String) {
    let mut s = s.borrow_mut();
    if s.failure.is_none() {
        s.failure = Some(msg);
    }
}

/// States that stay exactly as placed by `/setblock` with air around them:
/// full cubes without gravity, fluids, scheduled/random-tick state changes
/// or neighbour-driven shapes.
fn stable_states(b: Blocks, n: usize) -> Vec<u32> {
    const DENY: &[&str] = &[
        "sand",
        "gravel",
        "powder",
        "command_block",
        "structure_block",
        "jigsaw",
        "observer",
        "tnt",
        "test_",
        "spawner",
        "vault",
        "creaking",
        "redstone_lamp",
        "redstone_ore",
        "sculk",
        "furnace",
        "smoker",
        "copper",
        "leaves",
        "frosted",
        "suspicious",
        "budding",
        "infested",
        "lit",
        "piston",
        "bee",
        "note_block",
        "pale_",
        "resin",
    ];
    b.iter()
        .filter(|blk| !DENY.iter().any(|d| blk.name().contains(d)))
        .flat_map(|blk| blk.states())
        // Snowy grass/podzol/mycelium: older servers recompute `snowy` on placement.
        .filter(|s| s.is_full_cube() && s.fluid().is_none() && s.get("snowy").is_none())
        .map(|s| s.id())
        .take(n)
        .collect()
}

struct Builder {
    s: S,
    phase: u32,
    queue: Vec<String>,
    deadline: u64,
    base: BlockPos,
    nether_chunks: u32,
}

impl Builder {
    fn check_site(&self, bot: &Bot) -> Vec<String> {
        let s = self.s.borrow();
        let blocks = bot.blocks();
        let mut bad = Vec::new();
        for &(pos, want) in &s.expect {
            let got = bot.block_state(pos);
            if got != Some(want) {
                bad.push(format!(
                    "{pos:?}: want {:?} got {:?}",
                    blocks.state(want),
                    got.and_then(|g| blocks.state(g))
                ));
            }
        }
        if let Some(p) = s.biome_at {
            if bot.biome(p) != Some("minecraft:desert") {
                bad.push(format!("biome at {p:?}: {:?}", bot.biome(p)));
            }
        }
        if let Some(p) = s.sign {
            let has = bot
                .world()
                .is_some_and(|w| w.read().block_entity(p).is_some());
            if !has {
                bad.push(format!("no sign block entity at {p:?}"));
            }
        }
        bad
    }

    fn plan(&mut self, bot: &Bot) {
        let p = bot.position();
        let (bx, by, bz) = (
            p[0].floor() as i32,
            p[1].floor() as i32,
            p[2].floor() as i32,
        );
        self.base = BlockPos::new(bx, by, bz);
        let (cx, cz) = (bx >> 4, bz >> 4);
        let mut s = self.s.borrow_mut();
        let q = &mut self.queue;
        // A section high above the ground in chunk (cx+1, cz): 300 distinct
        // states on a spaced grid -> more than 256 entries -> direct palette.
        let sy = (by >> 4) + 2;
        let states = stable_states(bot.blocks(), 300);
        assert!(states.len() == 300, "not enough stable states");
        let blocks = bot.blocks();
        let mut i = 0;
        'grid: for y in (0..16).step_by(2) {
            for z in (0..16).step_by(2) {
                for x in (0..16).step_by(2) {
                    let Some(&id) = states.get(i) else {
                        break 'grid;
                    };
                    let pos = BlockPos::new((cx + 1) * 16 + x, sy * 16 + y, cz * 16 + z);
                    q.push(format!(
                        "setblock {} {} {} {}",
                        pos.x,
                        pos.y,
                        pos.z,
                        blocks.state(id).unwrap()
                    ));
                    s.expect.push((pos, id));
                    i += 1;
                }
            }
        }
        // Chunk (cx-1, cz): fill a whole section with stone, then carve a
        // few blocks (section_blocks_update + single block updates).
        let (x0, y0, z0) = ((cx - 1) * 16, sy * 16, cz * 16);
        q.push(format!(
            "fill {x0} {y0} {z0} {} {} {} minecraft:stone",
            x0 + 15,
            y0 + 15,
            z0 + 15
        ));
        let stone = blocks.parse("stone").unwrap().id();
        let glass = blocks.parse("glass").unwrap().id();
        for (dx, dy, dz) in [(0, 0, 0), (15, 15, 15), (3, 7, 9), (8, 8, 8)] {
            s.expect
                .push((BlockPos::new(x0 + dx, y0 + dy, z0 + dz), glass));
        }
        for (dx, dy, dz) in [(1, 0, 0), (14, 15, 15), (5, 5, 5)] {
            s.expect
                .push((BlockPos::new(x0 + dx, y0 + dy, z0 + dz), stone));
        }
        q.push(format!(
            "fill {x0} {y0} {z0} {x0} {y0} {z0} minecraft:glass"
        ));
        q.push(format!(
            "setblock {} {} {} minecraft:glass",
            x0 + 15,
            y0 + 15,
            z0 + 15
        ));
        q.push(format!(
            "setblock {} {} {} minecraft:glass",
            x0 + 3,
            y0 + 7,
            z0 + 9
        ));
        q.push(format!(
            "setblock {} {} {} minecraft:glass",
            x0 + 8,
            y0 + 8,
            z0 + 8
        ));
        // Enclosed water and a waterlogged slab: fluid counts (26.1+).
        q.push(format!(
            "setblock {} {} {} minecraft:water",
            x0 + 7,
            y0 + 7,
            z0 + 7
        ));
        q.push(format!(
            "setblock {} {} {} minecraft:oak_slab[waterlogged=true]",
            x0 + 2,
            y0 + 2,
            z0 + 2
        ));
        s.expect.push((
            BlockPos::new(x0 + 7, y0 + 7, z0 + 7),
            blocks.parse("water").unwrap().id(),
        ));
        let slab = blocks.parse("oak_slab[waterlogged=true]").unwrap().id();
        s.expect.push((BlockPos::new(x0 + 2, y0 + 2, z0 + 2), slab));
        // Chunk (cx, cz+1): desert biome in the bottom sections.
        let (x0, z0) = (cx * 16, (cz + 1) * 16);
        q.push(format!(
            "fillbiome {x0} {} {z0} {} {} {} minecraft:desert",
            by,
            x0 + 15,
            by + 8,
            z0 + 15
        ));
        s.biome_at = Some(BlockPos::new(x0 + 5, by, z0 + 5));
        // A sign on the ground next to the bot.
        let sign = BlockPos::new(bx + 2, by, bz + 2);
        q.push(format!(
            "setblock {} {} {} minecraft:oak_sign",
            sign.x, sign.y, sign.z
        ));
        s.expect
            .push((sign, blocks.parse("oak_sign").unwrap().id()));
        s.sign = Some(sign);
        q.reverse();
    }
}

impl Handler for Builder {
    fn on_event(&mut self, _bot: &mut Bot, ev: &Event) {
        match ev {
            Event::Spawned if self.phase == 0 => self.phase = 1,
            Event::Respawned { dimension } => {
                self.s
                    .borrow_mut()
                    .log
                    .push(format!("WC1 respawned in {dimension}"));
                self.nether_chunks = 0;
            }
            Event::ChunkLoaded { .. } => self.nether_chunks += 1,
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        let t = bot.ticks();
        if self.s.borrow().failure.is_some() {
            bot.disconnect();
            return;
        }
        match self.phase {
            1 if t >= 40 && bot.world().is_some_and(|w| w.loaded_count() >= 9) => {
                self.plan(bot);
                self.phase = 2;
            }
            2 => {
                for _ in 0..25 {
                    match self.queue.pop() {
                        Some(c) => {
                            let _ = bot.command(&c);
                        }
                        None => {
                            self.phase = 3;
                            self.deadline = t + 400;
                            break;
                        }
                    }
                }
            }
            3 => {
                let bad = self.check_site(bot);
                if bad.is_empty() {
                    let n = self.s.borrow().expect.len();
                    let mut s = self.s.borrow_mut();
                    s.log
                        .push(format!("WC1 live updates: {n} blocks + biome + sign OK"));
                    s.placed = true;
                    self.phase = 4;
                } else if t > self.deadline {
                    fail(
                        &self.s,
                        format!("live updates missing ({}), e.g. {}", bad.len(), bad[0]),
                    );
                }
            }
            4 if self.s.borrow().compared => {
                let _ = bot.command("execute in minecraft:the_nether run tp @s 0.5 70 0.5");
                self.phase = 5;
                self.deadline = t + 600;
            }
            5 if bot.player().dimension == "minecraft:the_nether" && self.nether_chunks >= 9 => {
                let w = bot.world().unwrap();
                let (min_y, h) = (w.read().min_y(), w.read().height());
                let below = bot.block(BlockPos::new(0, 0, 0)).map(|b| b.name());
                if (min_y, h) != (0, 256) || below != Some("minecraft:bedrock") {
                    fail(
                        &self.s,
                        format!("nether world: min_y {min_y} height {h}, y=0 is {below:?}"),
                    );
                }
                self.s.borrow_mut().log.push(format!(
                    "WC1 nether: {} chunks, min_y {min_y}, height {h}, y=0 {below:?}",
                    w.loaded_count()
                ));
                let b = self.base;
                let _ = bot.command(&format!(
                    "execute in minecraft:overworld run tp @s {} {} {}",
                    b.x, b.y, b.z
                ));
                self.phase = 6;
            }
            6 if bot.player().dimension == "minecraft:overworld" && self.nether_chunks >= 9 => {
                let bad = self.check_site(bot);
                if bad.is_empty() {
                    let mut s = self.s.borrow_mut();
                    s.log
                        .push("WC1 back in the overworld: site intact from resent chunks".into());
                    s.done = true;
                    bot.disconnect();
                } else if t > self.deadline {
                    fail(
                        &self.s,
                        format!("after returning: {} wrong, e.g. {}", bad.len(), bad[0]),
                    );
                }
            }
            p @ (5 | 6) if t > self.deadline => {
                fail(&self.s, format!("dimension change stuck in phase {p}"));
            }
            _ => {}
        }
    }
}

struct Checker {
    s: S,
    hub_a: Arc<WorldHub>,
    last_chunk: u64,
    spawned: bool,
}

fn overworld(hub: &WorldHub) -> Option<Arc<std::sync::RwLock<World>>> {
    hub.worlds()
        .into_iter()
        .find(|w| w.read().unwrap().key().dimension == "minecraft:overworld")
}

/// Compare every block, biome and block entity of the chunks both worlds have.
fn compare(a: &World, b: &World) -> Result<(usize, usize), String> {
    let mut chunks = 0;
    let mut blocks = 0;
    for (x, z) in b.chunk_positions().collect::<Vec<_>>() {
        let (Some(ca), Some(cb)) = (a.chunk(x, z), b.chunk(x, z)) else {
            continue;
        };
        chunks += 1;
        for (si, (sa, sb)) in ca.sections().iter().zip(cb.sections()).enumerate() {
            for i in 0..4096 {
                let (va, vb) = (sa.blocks().get(i), sb.blocks().get(i));
                if va != vb {
                    return Err(format!(
                        "chunk {x},{z} section {si} index {i}: live {va} vs fresh {vb}"
                    ));
                }
            }
            for i in 0..64 {
                if sa.biomes().get(i) != sb.biomes().get(i) {
                    return Err(format!(
                        "chunk {x},{z} section {si}: biome index {i} differs"
                    ));
                }
            }
            let counts = |s: &mc_client::world::Section| (s.non_air_blocks(), s.fluid_blocks());
            if counts(sa) != counts(sb) {
                return Err(format!(
                    "chunk {x},{z} section {si}: (non-air, fluid) counts live {:?} vs fresh {:?}",
                    counts(sa),
                    counts(sb)
                ));
            }
            blocks += 4096;
        }
        let pos = |c: &mc_client::world::Chunk| {
            let mut v: Vec<_> = c
                .block_entities()
                .iter()
                .map(|e| (e.xz, e.y, e.kind))
                .collect();
            v.sort();
            v
        };
        if pos(ca) != pos(cb) {
            return Err(format!(
                "chunk {x},{z}: block entities differ: {:?} vs {:?}",
                pos(ca),
                pos(cb)
            ));
        }
    }
    Ok((chunks, blocks))
}

impl Handler for Checker {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        match ev {
            Event::Spawned => self.spawned = true,
            Event::ChunkLoaded { .. } => self.last_chunk = bot.ticks(),
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        if !self.spawned || bot.ticks() < self.last_chunk + 60 || bot.ticks() < 80 {
            return;
        }
        let a = overworld(&self.hub_a).expect("WC1 world");
        let b = bot.world().unwrap().world().clone();
        let r = compare(&a.read().unwrap(), &b.read().unwrap());
        match r {
            Ok((chunks, blocks)) if chunks >= 9 => {
                let st = bot.world().unwrap().read().stats();
                self.s.borrow_mut().log.push(format!(
                    "WC2 fresh chunks == WC1 live world: {chunks} chunks, {blocks} blocks; \
                     {} sections stored as {} unique",
                    st.section_refs, st.unique_sections
                ));
            }
            Ok((chunks, _)) => fail(&self.s, format!("only {chunks} common chunks")),
            Err(e) => fail(&self.s, e),
        }
        // The fresh decode must also show the site directly.
        let s = self.s.borrow();
        let bad = s
            .expect
            .iter()
            .filter(|(p, id)| bot.block_state(*p) != Some(*id))
            .count();
        let biome_ok = s
            .biome_at
            .is_some_and(|p| bot.biome(p) == Some("minecraft:desert"));
        drop(s);
        if bad > 0 || !biome_ok {
            fail(
                &self.s,
                format!("WC2 sees {bad} wrong site blocks, biome ok: {biome_ok}"),
            );
        }
        self.s.borrow_mut().compared = true;
        bot.disconnect();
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
    let local = tokio::task::LocalSet::new();
    let s: S = Rc::default();
    let ok = local.block_on(&rt, async {
        let hub_a = Arc::new(WorldHub::new());
        let mut cfg = BotConfig::new(host.clone(), port, "WC1");
        cfg.world = WorldConfig {
            hub: Some(hub_a.clone()),
            ..Default::default()
        };
        let mut builder = Builder {
            s: s.clone(),
            phase: 0,
            queue: Vec::new(),
            deadline: 0,
            base: BlockPos::default(),
            nether_chunks: 0,
        };
        let s1 = s.clone();
        let t1 = tokio::task::spawn_local(async move {
            if let Err(e) = mc_client::run(cfg, &mut builder, None).await {
                fail(&s1, format!("WC1 ended: {e}"));
            }
        });
        // Second bot once the site is built.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        while !s.borrow().placed
            && s.borrow().failure.is_none()
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if s.borrow().placed {
            let mut cfg = BotConfig::new(host.clone(), port, "WC2");
            cfg.world = WorldConfig {
                hub: Some(Arc::new(WorldHub::new())),
                ..Default::default()
            };
            let mut checker = Checker {
                s: s.clone(),
                hub_a: hub_a.clone(),
                last_chunk: 0,
                spawned: false,
            };
            if let Err(e) = mc_client::run(cfg, &mut checker, None).await {
                fail(&s, format!("WC2 ended: {e}"));
            }
            if !s.borrow().compared {
                fail(&s, "WC2 never compared".into());
            }
        } else {
            fail(&s, "site was not built in time".into());
        }
        let _ = tokio::time::timeout(Duration::from_secs(60), t1).await;
        let s = s.borrow();
        for l in &s.log {
            println!("{l}");
        }
        match &s.failure {
            Some(f) => {
                println!("WORLD CHECK FAIL: {f}");
                false
            }
            None if s.done => {
                println!("WORLD CHECK PASS");
                true
            }
            None => {
                println!("WORLD CHECK FAIL: did not finish");
                false
            }
        }
    });
    std::process::exit(if ok { 0 } else { 1 });
}
