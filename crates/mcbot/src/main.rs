//! `mcbot` — deliberately simple CLI around mc-client.
//!
//!   mcbot ping <host[:port]>
//!   mcbot run  <host[:port]> [--name Bot] [--count 1] [--version 26.3]
//!              [--view-distance 2] [--join-delay-ms 250] [--on-spawn "say hi"]
//!              [--stay-secs N] [--quiet] [--stats-secs 10]

use mc_client::protocol::ProtocolVersion;
use mc_client::{Bot, BotConfig, Event, Handler};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

fn usage() -> ! {
    eprintln!(
        "usage:\n  mcbot ping <host[:port]>\n  mcbot run <host[:port]> [--name Bot] [--count 1] [--version 26.3]\n             \
         [--view-distance 2] [--join-delay-ms 250] [--on-spawn \"say hi\"] [--stay-secs N]\n             \
         [--quiet] [--stats-secs 10]\n\nsupported versions: {}",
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
    version: Option<ProtocolVersion>,
    view_distance: i8,
    join_delay: Duration,
    on_spawn: Option<String>,
    stay: Option<Duration>,
    quiet: bool,
    stats: Duration,
}

/// Prints events; runs `--on-spawn` once.
struct Logger {
    on_spawn: Option<String>,
    quiet: bool,
    spawned: Rc<Cell<usize>>,
    stay_ticks: Option<u64>,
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
            Event::Health { .. } if self.quiet => {}
            ev if !self.quiet => println!("[{name}] {ev:?}"),
            _ => {}
        }
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        if self.stay_ticks.is_some_and(|t| bot.ticks() >= t) {
            bot.disconnect();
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
        _ => usage(),
    }
}

fn parse_opts(flags: &[String]) -> Opts {
    let mut o = Opts {
        name: "Bot".into(),
        count: 1,
        version: None,
        view_distance: 2,
        join_delay: Duration::from_millis(250),
        on_spawn: None,
        stay: None,
        quiet: false,
        stats: Duration::from_secs(10),
    };
    let mut it = flags.iter();
    while let Some(f) = it.next() {
        let mut val = || it.next().cloned().unwrap_or_else(|| usage());
        match f.as_str() {
            "--name" => o.name = val(),
            "--count" => o.count = val().parse().unwrap_or_else(|_| usage()),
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
    let baseline = rss_kib().unwrap_or(0);
    let spawned = Rc::new(Cell::new(0usize));
    let alive = Rc::new(Cell::new(0usize));

    let mut tasks = Vec::new();
    for i in 0..o.count {
        let name = if o.count == 1 {
            o.name.clone()
        } else {
            format!("{}{}", o.name, i + 1)
        };
        let mut cfg = BotConfig::new(host.clone(), port, name.clone());
        cfg.version = Some(version);
        cfg.client_info.view_distance = o.view_distance;
        let mut h = Logger {
            on_spawn: o.on_spawn.clone(),
            quiet: o.quiet,
            spawned: spawned.clone(),
            stay_ticks: o.stay.map(|d| d.as_millis() as u64 / 50),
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
            }
        })
    };
    for t in tasks {
        let _ = t.await;
    }
    stats.abort();
}
