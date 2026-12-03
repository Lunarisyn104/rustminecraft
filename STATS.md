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

## Online mode: authentication + encryption (F2)

The same matrix with `online-mode=true` and `enforce-secure-profile=true`.
The servers' authlib is pointed at `auth_stub` (mc-auth example), which plays
Microsoft OAuth, Xbox Live, Minecraft services, the session server and the
26.2+ discovery service. To pass, the bot must also finish the RSA/AES key
exchange with a session-server join (`EncryptionEnabled { authenticated: true }`),
and its `chat_session_update` must be accepted (no kick).

| Minecraft | Protocol | authlib | Encrypted join | Chat key accepted | Result |
|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | 6.0.54 | ✅ | ✅ | PASS |
| 1.21.2 / 1.21.3 | 768 | 6.0.55 | ✅ | ✅ | PASS |
| 1.21.4 | 769 | 6.0.57 | ✅ | ✅ | PASS |
| 1.21.5 | 770 | 6.0.58 | ✅ | ✅ | PASS |
| 1.21.6 | 771 | 6.0.58 | ✅ | ✅ | PASS |
| 1.21.7 / 1.21.8 | 772 | 6.0.58 | ✅ | ✅ | PASS |
| 1.21.9 / 1.21.10 | 773 | 7.0.61 | ✅ | ✅ | PASS |
| 1.21.11 | 774 | 7.0.61 | ✅ | ✅ | PASS |
| 26.1 – 26.1.2 | 775 | 7.0.63 | ✅ | ✅ | PASS |
| 26.2 | 776 | 9.0.75 (discovery) | ✅ | ✅ | PASS |
| 26.3 | 777 | 10.0.77 (discovery) | ✅ | ✅ | PASS |

**11 / 11 protocols pass** (~1.6 min). Negative check: with
`auth_stub --corrupt-key-signatures`, 1.21.1 and 26.3 kick the bot with
"Invalid signature for profile public key", so the key really is validated.

```sh
cargo build --release --all-targets
./target/release/examples/auth_stub --port 8650 --name Stubby &
export RUSTMINECRAFT_AUTH_BASE=http://127.0.0.1:8650 RUSTMINECRAFT_ACCOUNTS=$PWD/target/accounts.json
./target/release/mcbot login main
AUTH_BASE=http://127.0.0.1:8650 ACCOUNT=main tools/test_all_versions.sh
```

Not covered: the real Microsoft, Xbox and Mojang hosts, which the test
container cannot reach. Run `mcbot login` with a real account to check them.

## World store (F3)

`tools/test_world.sh` boots each server on a fresh flat world and runs
`world_check` (crates/mc-client/examples/world_check.rs):

1. `WC1` builds a test site with commands: one section with 300 distinct
   block states (more than 256 → global palette), a section filled with
   stone and then edited (`section_blocks_update` + `block_update`), enclosed
   water and a waterlogged slab (fluid counts), `/fillbiome` (desert), and a
   sign (block entity). Every live update must show up in its world.
2. `WC2` joins with a private store, so it decodes the area from fresh chunk
   data. Every chunk both bots have is compared: all 4096 blocks and 64
   biomes per section, non-air and fluid counts, block entities.
3. `WC1` goes to the Nether (height 256, min_y 0, bedrock at y=0) and
   back, and the site must be intact in the resent chunks.

| Minecraft | Protocol | Live updates | Fresh == live | Chunks compared | Nether trip | Result |
|---|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | ✅ 310 blocks | ✅ | 34 chunks (3.3 M blocks) | ✅ | PASS |
| 1.21.2 / 1.21.3 | 768 | ✅ 310 blocks | ✅ | 38 chunks (3.7 M blocks) | ✅ | PASS |
| 1.21.4 | 769 | ✅ 310 blocks | ✅ | 36 chunks (3.5 M blocks) | ✅ | PASS |
| 1.21.5 | 770 | ✅ 310 blocks | ✅ | 36 chunks (3.5 M blocks) | ✅ | PASS |
| 1.21.6 | 771 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.7 / 1.21.8 | 772 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.9 / 1.21.10 | 773 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 1.21.11 | 774 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 26.1 – 26.1.2 | 775 | ✅ 310 blocks | ✅ | 36 chunks (3.5 M blocks) | ✅ | PASS |
| 26.2 | 776 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 26.3 | 777 | ✅ 310 blocks | ✅ | 36 chunks (3.5 M blocks) | ✅ | PASS |

**11 / 11 protocols pass** (~2 min, 4 servers in parallel).

```sh
cargo build --release --examples -p mc-client && tools/test_world.sh
```

Block data (`mc-data`, generated by `tools/fetch_reports.sh` + `tools/gen_blocks.py`):

| Minecraft | Blocks | States | Global palette bits | Blocks with a block entity |
|---|---|---|---|---|
| 1.21 / 1.21.1 | 1060 | 26684 | 15 | 166 |
| 1.21.2 / 1.21.3 | 1084 | 27318 | 15 | 171 |
| 1.21.4 | 1095 | 27866 | 15 | 171 |
| 1.21.5 | 1104 | 27914 | 15 | 173 |
| 1.21.6 | 1105 | 27946 | 15 | 173 |
| 1.21.7 / 1.21.8 | 1105 | 27946 | 15 | 173 |
| 1.21.9 / 1.21.10 | 1166 | 29671 | 15 | 201 |
| 1.21.11 | 1166 | 29671 | 15 | 201 |
| 26.1 – 26.1.2 | 1168 | 29873 | 15 | 201 |
| 26.2 | 1196 | 32366 | 15 | 186 |
| 26.3 | 1286 | 35723 | 16 | 191 |

All versions together: 1,513 distinct block definitions, 928 distinct
shapes, 1,648 distinct state records, 9 distinct version tables (1.21.6 and
1.21.8, and 1.21.10 and 1.21.11, have identical block lists).

## Memory (RSS of the whole bot process)

All bots run on one OS thread (tokio current-thread runtime) and connect to a
26.3 server.

| Bots | Process RSS | Per bot (above 2.5 MiB baseline) | Notes |
|---|---|---|---|
| 1 | 2.7 MiB | ~200 KiB | idle in world, 15 s |
| 200 | 21.3 MiB | ~93 KiB | 30 s, all spawned |
| 300 | 30.6 MiB | ~96 KiB | 30 s, all 300 joined, zero server warnings |

Online mode (F2): encryption on, one Microsoft account per bot (stub accounts).

| Bots | Process RSS | Per bot | Notes |
|---|---|---|---|
| 1 offline (for comparison) | 3.3 MiB | ~200 KiB | same binary, 26.3 |
| 1 online | 4.4 MiB | ~170 KiB | baseline includes the parsed 100-account cache |
| 100 online | 13.4 MiB | ~93 KiB | 30 s, all 100 joined with encryption + session join |

Encryption costs two AES-128 key schedules per bot and decrypts in place in
the existing read buffer, so per-bot memory is unchanged. The process baseline
grew by ~0.6 MiB (rustls, ring, RSA code in the binary).

With F3 (shared world store, shared registries), same binary, sampled after
50 s with all bots spawned:

| Setup | Bots | Process RSS | Per bot | Shared world store | If every bot kept its own copy |
|---|---|---|---|---|---|
| flat, view distance 2, world off | 300 | 24.8 MiB | ~73 KiB | — | — |
| flat, view distance 2 | 300 | 25.0 MiB | ~73 KiB | 64 chunks, 6 unique sections, < 0.1 MiB | 72.7 MiB |
| generated world, view distance 8, world off | 100 | 10.2 MiB | ~68 KiB | — | — |
| generated world, view distance 8 | 1 | 11.0 MiB | — | 329 chunks, 3,062 unique sections, 6.8 MiB | 7.3 MiB |
| generated world, view distance 8 | 100 | 19.5 MiB | ~160 KiB incl. world | 368 chunks (32,900 bot views), 3,396 unique sections, 7.5 MiB | 723 MiB |
| generated world, view distance 8, `--private-worlds` (before registry sharing) | 10 | 74.3 MiB | ~7.1 MiB | 10 stores, 67.3 MiB | 72.3 MiB |

- 100 bots that each see 329 chunks keep one copy of the area: 7.5 MiB
  instead of ~723 MiB. The last row measures private stores for real and
  shows that the accounting matches RSS.
- Per-bot overhead without the world dropped from ~93–96 KiB to ~68–73 KiB:
  the synced registries (entry names) are now shared by all bots on a server.
- Per-bot cost of the world itself is the set of loaded chunk keys (~1–3 KiB).
- 300 bots: zero server warnings.

**Target: < 10 MB per bot. Current: ~0.07 MB per bot plus a share of one world copy.**
Entities and inventory are not stored yet (F4/F7). See
[MASTER_PLAN.md §4](MASTER_PLAN.md#4-memory-budget).

```sh
tools/test_server.sh 26.3 25565 &
./target/release/mcbot run 127.0.0.1:25565 --name L --count 300 \
    --join-delay-ms 30 --stay-secs 30 --quiet --stats-secs 5
# generated world, view distance 8 (delete run/26.3/world first)
LEVEL_TYPE=minecraft:normal VIEW_DISTANCE=8 tools/test_server.sh 26.3 25565 &
./target/release/mcbot run 127.0.0.1:25565 --name N --count 100 --view-distance 8 \
    --join-delay-ms 50 --stay-secs 60 --quiet --stats-secs 10   # add --private-worlds / --no-world
```

## Build & code

| Metric | Value |
|---|---|
| `mcbot` release binary | 3.6 MB (3.0 MB before F3: block tables; 1.0 MB before F2: TLS + RSA) |
| Hand-written Rust | ~8,100 lines (+ ~500-line auth stub, ~560-line world check) |
| Generated tables | packets ~1,400 lines; blocks ~4,400 lines (11 versions) |
| Vendored data | `data/versions/*/blocks.json`, 4.0 MB for 11 versions |
| Unit tests | 29 (+ the 11-version real-server matrices: join offline/online, world) |
| Crates in the dependency tree | 72 + mc-data, mc-world (no new external dependencies) |
| Runtime dependencies (direct) | tokio, flate2 (pure-Rust backend), md-5, serde_json, aes, sha1, sha2, rsa, rand_core, base64, rustls + tokio-rustls (ring), webpki-roots |

## Protocol details verified against Mojang source

Chunk format facts (F3), found against real servers of every version:

- 26.1 (775): each chunk section gains a second short after the non-air
  block count: the number of blocks whose fluid state is not empty (water,
  lava, flowing or source, waterlogged blocks).
- 1.21.5 (770): heightmaps change from an NBT compound to a list of
  (type id, long array); paletted containers drop the long-array length
  prefix (implied by the bits per entry). 1.21.5 alone still sizes the chunk
  buffer with the old prefixes and pads it with zero bytes (49 bytes for a
  24-section chunk); 1.21.6+ send it exactly.
- Block entities of blocks placed after the chunk was sent are created by
  the client (vanilla `LevelChunk.setBlockState`); the server sends
  `block_entity_data` only for some types. Beds stop being block entities
  in 26.2.
- Block-state property order: the data generator report lists properties
  alphabetically, but state ids enumerate them in the block's own order
  (e.g. `piston_head`): mc-data derives the order from the ids.

Earlier (F1/F2):

Found by decompiling the 26.x jars and diffing them between versions:

- 26.2: `login_finished` gains a session UUID; play `login` gains `online_mode`.
- 26.3: `accept_teleportation` carries the resulting position and rotation,
  and the client no longer sends a separate `move_player_pos_rot`.
- Encryption response (`minecraft:key`): two byte arrays, RSA-encrypted
  shared secret and challenge (`ServerboundKeyPacket`).
- `chat_session_update` = session UUID + `ProfilePublicKey.Data` (expiry as
  epoch-ms long, X.509 key bytes, signature ≤ 4096 bytes). Mojang signs
  `uuid || expiry || key` (SHA1withRSA, `playerCertificateKeys`).
- authlib moved from fixed hosts (`minecraft.api.session.host` etc., ≤ 26.1.2)
  to a discovery document (`minecraft.api.discovery.host`, 26.2+) that maps
  `session/join`, `session/verify` (hasJoined) and
  `authentication/getPublicKeys`.
- 26.3 server race: if a teleport is accepted before the connection's first
  server tick, the server warns "moved too quickly". The bot waits for the first
  chunk batch after a spawn, which removes it (0 warnings with 300 bots).
