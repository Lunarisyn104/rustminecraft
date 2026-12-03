//! `mcbot` — deliberately simple CLI around mc-client.
//!
//!   mcbot ping <host[:port]>
//!   mcbot run  <host[:port]> [--name Bot] [--count 1] [--account a[,b,..]] [--version 26.3]
//!              [--view-distance 2] [--join-delay-ms 250] [--on-spawn "say hi"]
//!              [--stay-secs N] [--quiet] [--stats-secs 10]
//!              [--no-world] [--no-entities] [--private-worlds] [--light]
//!              [--no-physics] [--wander] [--goto x,y,z] [--follow player]
//!   mcbot login <account> [--azure-client-id ID]
//!   mcbot accounts
//!   mcbot logout <account>
//!
//! Accounts are cached in ~/.config/rustminecraft/accounts.json (override with
//! RUSTMINECRAFT_ACCOUNTS). RUSTMINECRAFT_AUTH_BASE=http://host:port sends
//! every auth request to one test server (see mc-auth's auth_stub example).

use mc_auth::{AccountStore, Endpoints, MsaConfig, MsaFlow};
use mc_client::entity::EntityHub;
use mc_client::protocol::ProtocolVersion;
use mc_client::world::WorldHub;
use mc_client::{Bot, BotConfig, Event, Handler};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

fn usage() -> ! {
    eprintln!(
        "usage:\n  mcbot ping <host[:port]>\n  mcbot run <host[:port]> [--name Bot] [--count 1] [--account a[,b,..]] [--version 26.3]\n             \
         [--view-distance 2] [--join-delay-ms 250] [--on-spawn \"say hi\"] [--stay-secs N]\n             \
         [--quiet] [--stats-secs 10] [--no-world] [--no-entities] [--private-worlds] [--light]\n             [--no-physics] [--wander]\n             [--goto x,y,z] [--follow player]\n  mcbot login <account> [--azure-client-id ID]\n  mcbot accounts\n  mcbot logout <account>\n\n\
         supported versions: {}",
        ProtocolVersion::ALL.iter().map(|v| v.name()).collect::<Vec<_>>().join(", ")
    );
    std::process::exit(2)
}

fn split_addr(s: &str) -> (String, u16) {
    match s.rsplit_once(':') {
        Some((h, p)) => (h.to_owned(), p.parse().unwrap_or_else(|_| usage())),
        None => (s.to_owned(), 25565),
    }
}

/// Resident set size of this process in KiB (Linux).
fn rss_kib() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find(|l| l.starts_with("VmRSS:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

struct Opts {
    name: String,
    count: usize,
    /// Online accounts (labels in the account cache); one bot each.
    accounts: Vec<String>,
    version: Option<ProtocolVersion>,
    view_distance: i8,
    join_delay: Duration,
    on_spawn: Option<String>,
    stay: Option<Duration>,
    quiet: bool,
    stats: Duration,
    /// World storage: off, shared (default) or one private store per bot.
    world: bool,
    /// Also private entity stores.
    private_worlds: bool,
    light: bool,
    entities: bool,
    physics: bool,
    /// Walk around: a new direction every 2 s, jump when blocked.
    wander: bool,
    /// Walk to this block after spawning (F6 pathfinding).
    goto: Option<[i32; 3]>,
    /// Follow this player around.
    follow: Option<String>,
}

/// Prints events; runs `--on-spawn` once.
struct Logger {
    on_spawn: Option<String>,
    quiet: bool,
    spawned: Rc<Cell<usize>>,
    stay_ticks: Option<u64>,
    wander: bool,
    goto: Option<[i32; 3]>,
    follow: Option<String>,
}

impl Handler for Logger {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        let name = bot.username().to_owned();
        match ev {
            Event::Spawned => {
                self.spawned.set(self.spawned.get() + 1);
                if let Some(cmd) = self.on_spawn.take() {
                    if let Err(e) = bot.command(&cmd) {
                        eprintln!("[{name}] {e}");
                    }
                }
                if let Some(g) = self.goto.take() {
                    bot.goto(mc_client::Goal::Block(g));
                }
                if !self.quiet {
                    let p = bot.position();
                    println!(
                        "[{name}] spawned in {} at {:.1} {:.1} {:.1}",
                        bot.player().dimension,
                        p[0],
                        p[1],
                        p[2]
                    );
                }
            }
            Event::Teleported { .. } => {}
            Event::NavigationArrived | Event::NavigationFailed { .. } => {
                let p = bot.position();
                let st = bot.navigation().map(|n| n.stats()).unwrap_or_default();
                println!(
                    "[{name}] {ev:?} at {:.2} {:.2} {:.2} ({} searches, {} nodes)",
                    p[0], p[1], p[2], st.searches, st.expanded
                );
            }
            Event::Health { .. } if self.quiet => {}
            ev if !self.quiet => println!("[{name}] {ev:?}"),
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        if self.stay_ticks.is_some_and(|t| bot.ticks() >= t) {
            bot.disconnect();
        }
        if let (Some(who), true) = (&self.follow, bot.is_spawned()) {
            if !bot.is_navigating() && bot.ticks().is_multiple_of(20) {
                let id = bot
                    .players()
                    .by_name(who)
                    .map(|p| p.uuid())
                    .and_then(|u| bot.entities().and_then(|e| e.by_uuid(u).map(|e| e.id)));
                if let Some(id) = id {
                    bot.follow(id, 2.0);
                }
            }
        }
        if self.wander && bot.is_spawned() {
            let t = bot.ticks();
            if t.is_multiple_of(40) {
                // Cheap per-bot pseudo-random direction.
                let mut h = t.wrapping_mul(0x9e37_79b9_7f4a_7c15);
                for b in bot.username().bytes() {
                    h = (h ^ b as u64).wrapping_mul(0x100_0000_01b3);
                }
                let _ = bot.look((h % 360) as f32 - 180.0, 0.0);
                bot.controls_mut().forward = true;
                bot.controls_mut().sprint = h & 0x400 != 0;
            }
            let blocked = bot.physics().horizontal_collision;
            bot.controls_mut().jump = blocked || bot.physics().in_water;
        }
    }
}

// A current-thread runtime + LocalSet: one OS thread drives every bot,
// which is the cheapest setup memory-wise.
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = args.split_first().unwrap_or_else(|| usage());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    match cmd.as_str() {
        "ping" => {
            let (host, port) = split_addr(rest.first().unwrap_or_else(|| usage()));
            match rt.block_on(mc_client::status(&host, port, Duration::from_secs(5))) {
                Ok(s) => {
                    let supported =
                        ProtocolVersion::from_protocol(s.protocol).map_or("no", |_| "yes");
                    println!(
                        "{} (protocol {}, supported: {supported})\nplayers {}/{}\nmotd: {}\nlatency: {:?}",
                        s.version_name, s.protocol, s.players_online, s.players_max, s.description, s.latency
                    );
                }
                Err(e) => {
                    eprintln!("ping failed: {e}");
                    std::process::exit(1)
                }
            }
        }
        "run" => {
            let (addr, flags) = rest.split_first().unwrap_or_else(|| usage());
            let (host, port) = split_addr(addr);
            let opts = parse_opts(flags);
            let local = tokio::task::LocalSet::new();
            local.block_on(&rt, run_bots(host, port, opts));
        }
        "login" => {
            let label = rest.first().unwrap_or_else(|| usage());
            let mut msa = MsaConfig::default();
            match rest.get(1..).unwrap_or_default() {
                [] => {}
                [f, id] if f == "--azure-client-id" => {
                    msa = MsaConfig {
                        flow: MsaFlow::Azure,
                        client_id: id.clone(),
                    }
                }
                _ => usage(),
            }
            let mut store = open_store();
            let r = rt.block_on(store.login(label, msa, |code| {
                match &code.message {
                    Some(m) => println!("{m}"),
                    None => println!(
                        "To sign in, open {} and enter the code {}",
                        code.verification_uri, code.user_code
                    ),
                }
                println!("waiting for sign-in ...");
            }));
            match r {
                Ok(s) => println!(
                    "logged in as {} ({}), saved as account {label:?}{}",
                    s.name,
                    mc_client::protocol::codec::uuid_to_string(s.uuid),
                    if s.keys.is_some() {
                        ""
                    } else {
                        " (no chat signing keys)"
                    }
                ),
                Err(e) => {
                    eprintln!("login failed: {e}");
                    std::process::exit(1)
                }
            }
        }
        "accounts" => {
            let store = open_store();
            if let Some(p) = store.path() {
                println!("account cache: {}", p.display());
            }
            for (label, a) in store.accounts() {
                let left = a.mc_expires_at.saturating_sub(mc_auth::time::now_secs());
                println!(
                    "{label}: {} ({}), {} login, game token valid {}h{:02}m{}",
                    a.name,
                    mc_client::protocol::codec::uuid_to_string(a.uuid),
                    a.flow.name(),
                    left / 3600,
                    left % 3600 / 60,
                    if a.keys.is_some() { ", chat keys" } else { "" }
                );
            }
        }
        "logout" => {
            let label = rest.first().unwrap_or_else(|| usage());
            match open_store().remove(label) {
                Ok(true) => println!("removed {label}"),
                Ok(false) => println!("no account {label}"),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1)
                }
            }
        }
        _ => usage(),
    }
}

fn open_store() -> AccountStore {
    let endpoints = match std::env::var("RUSTMINECRAFT_AUTH_BASE") {
        Ok(base) if !base.is_empty() => Endpoints::with_base(&base),
        _ => Endpoints::production(),
    };
    let Some(path) = AccountStore::default_path() else {
        eprintln!("cannot find a config directory; set RUSTMINECRAFT_ACCOUNTS");
        std::process::exit(1)
    };
    AccountStore::open(path, endpoints).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1)
    })
}

fn parse_opts(flags: &[String]) -> Opts {
    let mut o = Opts {
        name: "Bot".into(),
        count: 1,
        accounts: Vec::new(),
        version: None,
        view_distance: 2,
        join_delay: Duration::from_millis(250),
        on_spawn: None,
        stay: None,
        quiet: false,
        stats: Duration::from_secs(10),
        world: true,
        private_worlds: false,
        light: false,
        entities: true,
        physics: true,
        wander: false,
        goto: None,
        follow: None,
    };
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        let mut val = || it.next().cloned().unwrap_or_else(|| usage());
        match f.as_str() {
            "--name" => o.name = val(),
            "--count" => o.count = val().parse().unwrap_or_else(|_| usage()),
            "--account" => {
                o.accounts = val().split(',').map(str::to_owned).collect();
                o.count = o.accounts.len();
            }
            "--version" => {
                let v = val();
                o.version = Some(ProtocolVersion::from_name(&v).unwrap_or_else(|| {
                    eprintln!("unknown version {v}");
                    usage()
                }))
            }
            "--view-distance" => o.view_distance = val().parse().unwrap_or_else(|_| usage()),
            "--join-delay-ms" => {
                o.join_delay = Duration::from_millis(val().parse().unwrap_or_else(|_| usage()))
            }
            "--on-spawn" => o.on_spawn = Some(val()),
            "--stay-secs" => {
                o.stay = Some(Duration::from_secs(
                    val().parse().unwrap_or_else(|_| usage()),
                ))
            }
            "--stats-secs" => {
                o.stats = Duration::from_secs(val().parse().unwrap_or_else(|_| usage()))
            }
            "--quiet" => o.quiet = true,
            "--no-world" => o.world = false,
            "--private-worlds" => o.private_worlds = true,
            "--light" => o.light = true,
            "--no-entities" => o.entities = false,
            "--no-physics" => o.physics = false,
            "--wander" => o.wander = true,
            "--goto" => {
                let v: Vec<i32> = val()
                    .split(',')
                    .map(|c| c.trim().parse().unwrap_or_else(|_| usage()))
                    .collect();
                o.goto = Some(v.try_into().unwrap_or_else(|_| usage()));
            }
            "--follow" => o.follow = Some(val()),
            _ => usage(),
        }
    }
    o
}

async fn run_bots(host: String, port: u16, o: Opts) {
    let version = match o.version {
        Some(v) => v,
        None => match mc_client::status(&host, port, Duration::from_secs(5)).await {
            Ok(s) => ProtocolVersion::from_protocol(s.protocol).unwrap_or_else(|| {
                eprintln!(
                    "server runs {} (protocol {}), not supported",
                    s.version_name, s.protocol
                );
                std::process::exit(1)
            }),
            Err(e) => {
                eprintln!("could not reach {host}:{port}: {e}");
                std::process::exit(1)
            }
        },
    };
    println!(
        "connecting {} bot(s) to {host}:{port} as {} (protocol {})",
        o.count,
        version.name(),
        version.protocol()
    );
    // Online accounts: get (refreshed) sessions before connecting anything.
    let mut sessions = Vec::new();
    if !o.accounts.is_empty() {
        let mut store = open_store();
        for label in &o.accounts {
            match store.session(label).await {
                Ok(s) => sessions.push(Arc::new(s)),
                Err(e) => {
                    eprintln!("account {label}: {e}");
                    std::process::exit(1)
                }
            }
        }
    }
    let baseline = rss_kib().unwrap_or(0);
    let spawned = Rc::new(Cell::new(0usize));
    let alive = Rc::new(Cell::new(0usize));

    let mut tasks = Vec::new();
    let mut hubs = vec![WorldHub::global().clone()];
    let mut entity_hubs = vec![EntityHub::global().clone()];
    for i in 0..o.count {
        let mut cfg = match sessions.get(i) {
            Some(s) => BotConfig::online(host.clone(), port, s.clone()),
            None if o.count == 1 => BotConfig::new(host.clone(), port, o.name.clone()),
            None => BotConfig::new(host.clone(), port, format!("{}{}", o.name, i + 1)),
        };
        let name = cfg.username.clone();
        cfg.version = Some(version);
        cfg.client_info.view_distance = o.view_distance;
        cfg.world.enabled = o.world;
        cfg.world.light = o.light;
        if o.private_worlds {
            let hub = Arc::new(WorldHub::new());
            hubs.push(hub.clone());
            cfg.world.hub = Some(hub);
            let ehub = Arc::new(EntityHub::new());
            entity_hubs.push(ehub.clone());
            cfg.entities.hub = Some(ehub);
        }
        cfg.entities.enabled = o.entities;
        cfg.physics = o.physics;
        let mut h = Logger {
            on_spawn: o.on_spawn.clone(),
            quiet: o.quiet,
            spawned: spawned.clone(),
            stay_ticks: o.stay.map(|d| d.as_millis() as u64 / 50),
            wander: o.wander,
            goto: o.goto,
            follow: o.follow.clone(),
        };
        let alive = alive.clone();
        alive.set(alive.get() + 1);
        tasks.push(tokio::task::spawn_local(async move {
            let r = mc_client::run(cfg, &mut h, None).await;
            alive.set(alive.get() - 1);
            match r {
                Ok(()) => println!("[{name}] disconnected"),
                Err(e) => println!("[{name}] ended: {e}"),
            }
        }));
        if i + 1 < o.count {
            tokio::time::sleep(o.join_delay).await;
        }
    }

    let stats = {
        let (spawned, alive) = (spawned.clone(), alive.clone());
        let (world, entities) = (o.world, o.entities);
        tokio::task::spawn_local(async move {
            let mut iv = tokio::time::interval(o.stats);
            iv.tick().await;
            loop {
                iv.tick().await;
                let rss = rss_kib().unwrap_or(0);
                let per = if spawned.get() > 0 {
                    (rss.saturating_sub(baseline)) as f64 / spawned.get() as f64
                } else {
                    0.0
                };
                println!(
                    "[stats] alive {} spawns {} | RSS {:.1} MiB (baseline {:.1} MiB, ~{:.0} KiB per bot)",
                    alive.get(),
                    spawned.get(),
                    rss as f64 / 1024.0,
                    baseline as f64 / 1024.0,
                    per
                );
                if world {
                    let mut w = mc_client::world::WorldStats::default();
                    for h in &hubs {
                        w += h.stats();
                    }
                    println!(
                        "[stats] world: {} store(s), {} chunks ({} bot views), {} section slots as {} unique sections | \
                         stored {:.1} MiB (unshared would be {:.1} MiB)",
                        w.worlds,
                        w.chunks,
                        w.chunk_views,
                        w.section_refs,
                        w.unique_sections,
                        w.stored_bytes as f64 / 1048576.0,
                        w.unshared_bytes as f64 / 1048576.0
                    );
                }
                if entities {
                    let mut e = mc_client::entity::EntityStats::default();
                    for h in &entity_hubs {
                        e += h.stats();
                    }
                    println!(
                        "[stats] entities: {} store(s), {} entities ({} bot views) | stored {:.1} KiB (unshared would be {:.1} KiB)",
                        e.stores,
                        e.entities,
                        e.views,
                        e.stored_bytes as f64 / 1024.0,
                        e.unshared_bytes as f64 / 1024.0
                    );
                }
            }
        })
    };
    for t in tasks {
        let _ = t.await;
    }
    stats.abort();
}
