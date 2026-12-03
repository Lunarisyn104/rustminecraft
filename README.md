# rustminecraft

Headless Minecraft: Java Edition bots in Rust. The goal is a client that can do
anything a vanilla player can, controlled by code and plugins, speaking the
protocol 1:1 with the vanilla client, across **1.21 → 26.3**, at under 10 MB
of RAM per bot. See [MASTER_PLAN.md](MASTER_PLAN.md) for the full roadmap.

**Status:** F1 (protocol core + connection lifecycle) is done and tested
against real vanilla servers for all 11 protocol versions (767–777).
300 bots in one process use ~31 MiB RSS (~96 KiB per bot).
Full numbers: [STATS.md](STATS.md).

## Quick start

```sh
cargo build --release
./target/release/mcbot ping localhost:25565
./target/release/mcbot run localhost:25565 --name Rusty --on-spawn "help"
./target/release/mcbot run localhost:25565 --name Bot --count 100 --quiet --stats-secs 5
```

`mcbot run` flags: `--name`, `--count`, `--version 1.21.4` (default:
auto-detect), `--view-distance 2`, `--join-delay-ms 250`,
`--on-spawn "<command>"`, `--stay-secs N`, `--quiet`, `--stats-secs 10`.

Only offline-mode servers are supported until F2 (Microsoft auth).

## Library

```rust
use mc_client::{Bot, BotConfig, Event, Handler};

struct Greeter;

impl Handler for Greeter {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        match ev {
            Event::Spawned => { let _ = bot.command("say hi"); }
            Event::SystemChat { text, .. } => println!("{text}"),
            _ => {}
        }
    }
    fn on_tick(&mut self, bot: &mut Bot) {
        if bot.ticks() % 40 == 0 {
            let yaw = bot.player().yaw + 45.0;
            let _ = bot.look(yaw, 0.0);
        }
    }
}

async fn demo() {
    mc_client::run(BotConfig::new("localhost", 25565, "Rusty"), &mut Greeter, None).await.unwrap();
}
```

`Handler::on_packet` sees every raw packet (with its Mojang name), and
`Bot::send_play` can send any serverbound packet. Together they cover
anything without a typed API yet.

## Layout

| Path | What |
|---|---|
| `crates/mc-protocol` | sans-IO codecs, framing/compression, NBT, generated packet tables, typed packets |
| `crates/mc-client` | connection state machine, `Bot` API, `Handler` hooks, server ping |
| `crates/mcbot` | bare-bones CLI |
| `data/versions/*/packets.json` | packet ids from Mojang's data generator |
| `tools/` | data fetch/codegen scripts and the real-server test harness |

## Development

```sh
cargo test --workspace
python3 tools/gen_packets.py               # after changing data/versions
tools/fetch_reports.sh 26.3                # regenerate data for a version (needs Java)
tools/test_server.sh 26.3 25565            # run a vanilla offline test server
tools/test_all_versions.sh                 # join every supported version with a bot
```

The scripts need Java 21 for 1.21.x servers and Java 25 for 26.x servers
(`JAVA21=…`, `JAVA25=…`).
