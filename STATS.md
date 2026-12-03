# Stats & Benchmarks

Measured on 2026-12-03 in a 4-core / 15 GB Linux container, release build,
against real vanilla servers (offline mode, flat world, peaceful, server view
distance 4, bot view distance 2). Reproduce with the commands under each table.

## Version compatibility (F1)

Every supported protocol is tested by booting the real Mojang server jar and
joining with a bot. To pass, the bot must spawn, get command feedback, stay
connected for 10 s and disconnect cleanly, with no server-side movement
warnings or kicks.

| Minecraft | Protocol | Join + spawn | Commands | Clean leave | Server warnings |
|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | ✅ | ✅ | ✅ | none |
| 1.21.2 / 1.21.3 | 768 | ✅ | ✅ | ✅ | none |
| 1.21.4 | 769 | ✅ | ✅ | ✅ | none |
| 1.21.5 | 770 | ✅ | ✅ | ✅ | none |
| 1.21.6 | 771 | ✅ | ✅ | ✅ | none |
| 1.21.7 / 1.21.8 | 772 | ✅ | ✅ | ✅ | none |
| 1.21.9 / 1.21.10 | 773 | ✅ | ✅ | ✅ | none |
| 1.21.11 | 774 | ✅ | ✅ | ✅ | none |
| 26.1 – 26.1.2 | 775 | ✅ | ✅ | ✅ | none |
| 26.2 | 776 | ✅ | ✅ | ✅ | none |
| 26.3 | 777 | ✅ | ✅ | ✅ | none |

**11 / 11 protocols pass.** The full matrix runs in ~1.5 min (4 servers in parallel).

```sh
cargo build --release && tools/test_all_versions.sh
```

## Memory (RSS of the whole bot process)

All bots run on one OS thread (tokio current-thread runtime) and connect to a
26.3 server.

| Bots | Process RSS | Per bot (above 2.5 MiB baseline) | Notes |
|---|---|---|---|
| 1 | 2.7 MiB | ~200 KiB | idle in world, 15 s |
| 200 | 21.3 MiB | ~93 KiB | 30 s, all spawned |
| 300 | 30.6 MiB | ~96 KiB | 30 s, all 300 joined, zero server warnings |

**Target: < 10 MB per bot. Current: ~0.1 MB per bot (~100× under budget).**
The world, entities and inventory are not stored yet (F3/F4/F7). The plan is to
keep those shared between bots so per-bot cost stays small. See
[MASTER_PLAN.md §4](MASTER_PLAN.md#4-memory-budget).

```sh
tools/test_server.sh 26.3 25565 &
./target/release/mcbot run 127.0.0.1:25565 --name L --count 300 \
    --join-delay-ms 30 --stay-secs 30 --quiet --stats-secs 5
```

## Build & code

| Metric | Value |
|---|---|
| `mcbot` release binary | 1.0 MB |
| Hand-written Rust | ~3,300 lines |
| Generated packet tables | ~1,400 lines (11 versions, 9 state/direction tables) |
| Unit tests | 10 (+ the 11-version real-server matrix) |
| Crates in the dependency tree | 35 |
| Runtime dependencies (direct) | tokio, flate2 (pure-Rust backend), md-5, serde_json |

## Protocol details verified against Mojang source

Found by decompiling the 26.x jars and diffing them between versions:

- 26.2: `login_finished` gains a session UUID; play `login` gains `online_mode`.
- 26.3: `accept_teleportation` carries the resulting position and rotation,
  and the client no longer sends a separate `move_player_pos_rot`.
- 26.3 server race: if a teleport is accepted before the connection's first
  server tick, the server warns "moved too quickly". The bot waits for the first
  chunk batch after a spawn, which removes it (0 warnings with 300 bots).
