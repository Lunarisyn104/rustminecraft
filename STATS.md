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
| 1.21.4 | 769 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.5 | 770 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.6 | 771 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 1.21.7 / 1.21.8 | 772 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.9 / 1.21.10 | 773 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
| 1.21.11 | 774 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 26.1 – 26.1.2 | 775 | ✅ 310 blocks | ✅ | 42 chunks (4.1 M blocks) | ✅ | PASS |
| 26.2 | 776 | ✅ 310 blocks | ✅ | 49 chunks (4.8 M blocks) | ✅ | PASS |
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

## Entities, tab list, scoreboard (F4)

`tools/test_entities.sh` boots each server on a fresh flat world and runs
`entity_check` (crates/mc-client/examples/entity_check.rs):

1. `EC1` (operator) and `EC2` join with **one shared entity store**. `EC1`
   summons a husk (`Health:12f`, `Glowing`, then an iron sword via
   `/item replace`), an invisible named armor stand with a diamond helmet,
   a stack of 3 diamonds, a pig with a chicken riding it and a cow, and
   checks health, flags, custom name, equipment, item stack and the
   passenger link. It moves the pig with small steps (`move_entity_*`),
   turns and a >8-block jump (`teleport_entity` / `entity_position_sync`)
   and must end within 1/4096 block of the commanded position; the killed
   cow must be removed.
2. `EC2` checks the tab list, team `ecteam` (color, collision rule,
   membership), sidebar objective, score 7 and a reset score, then leaves:
   `EC1` sees its player entity and tab entry go away, and the entities
   `EC2` led are handed over. The pig moves again and must still be exact.
3. `EC3` joins with a private store and decodes every entity from fresh
   spawn packets. The five test entities must equal the shared copy: type,
   position, rotation, every synced data value, equipment, passengers.
   After all bots quit the shared store must be empty.

| Minecraft | Protocol | Entity types | Data serializers | Items | Result |
|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | 130 | 31 | 1333 | PASS |
| 1.21.2 / 1.21.3 | 768 | 150 | 31 | 1375 | PASS |
| 1.21.4 | 769 | 149 | 31 | 1385 | PASS |
| 1.21.5 | 770 | 150 | 35 | 1396 | PASS |
| 1.21.6 | 771 | 151 | 35 | 1415 | PASS |
| 1.21.7 / 1.21.8 | 772 | 151 | 35 | 1416 | PASS |
| 1.21.9 / 1.21.10 | 773 | 153 | 37 | 1488 | PASS |
| 1.21.11 | 774 | 157 | 39 | 1505 | PASS |
| 26.1 – 26.1.2 | 775 | 157 | 43 | 1506 | PASS |
| 26.2 | 776 | 158 | 43 | 1537 | PASS |
| 26.3 | 777 | 161 | 44 | 1658 | PASS |

**11 / 11 protocols pass** (~3 min, 4 servers in parallel).

```sh
cargo build --release --examples -p mc-client && tools/test_entities.sh
```

Entity data (`mc-data`, generated by `tools/fetch_reports.sh` +
`tools/gen_entities.py`): 249 distinct entity kinds, 291 entity classes with
their synced fields, 1,659 distinct item names across the 11 versions.

Layout changes found in the decompiled sources (checked on real servers):
`add_entity`/`set_entity_motion` velocity became an `LpVec3` in 1.21.9
(before: three shorts / 8000); `teleport_entity` carries a full
`PositionMoveRotation` + relative flags since 1.21.2 and no longer resets
the client's packet position base; `entity_position_sync` is new in 1.21.2;
26.3 moves entities along multi-step paths (`move_entity_*` with a step
count, `entity_position_sync` with a position path); `add_experience_orb`
was removed in 1.21.5; `set_player_team` reordered its fields in 26.2 and
team visibility/collision became enums in 1.21.5; 26.3 adds
`swing_animation`.

## Physics & movement (F5)

`tools/test_physics.sh` boots each server on a fresh flat world and runs
`physics_check` (crates/mc-client/examples/physics_check.rs): one bot runs
17 courses with plain key presses and checks the outcome against vanilla
numbers; after each course the server's `/data get entity … Pos` must equal
the bot's position exactly, with no correction teleport and no "moved
wrongly / too quickly" in the server log.

| Course | Result (same on every version) |
|---|---|
| walk 40 ticks | 8.6306 blocks |
| sprint-jump 40 ticks | 14.7641 blocks, apex 1.2522 |
| sneak off a ledge | stops 0.003 before the edge |
| slabs + wall | steps up 0.5, stops at the wall face |
| ice / soul sand | 1.97-block glide / 5.01 blocks in 40 ticks |
| water, ladder | swims up, dives; climbs 0.1176 b/t (2.35 m/s), holds when sneaking |
| slime, 10-block fall | bounces 6.3–6.5 up, no damage / exactly 7 damage |
| jump boost II, speed II | apex 2.5168 / 12.08 blocks in 40 ticks |
| creative flight | double-tap jump, fly, land |

**11 / 11 protocols pass.** Physics state: 904 bytes per bot.

100 bots, 26.3, generated world, view distance 8, ~65 s each:

| Setup | Process RSS | Per bot | CPU (user + sys) |
|---|---|---|---|
| `--no-physics` | 19.9 MiB | ~166 KiB | 7.5 s |
| physics on, standing | 20.8 MiB | ~174 KiB | 9.6 s |
| physics on, `--wander` (all walking) | 25.4 MiB | ~221 KiB | 21.1 s |

100 walking bots use about a third of one core. The wander run's server log
had one warning line that was not kept (the log was overwritten before it
was read). The 300-bot flat-world run was not finished.

```sh
cargo build --release --examples -p mc-client && tools/test_physics.sh
```

## Pathfinding (F6)

`tools/test_path.sh`: one bot per version navigates a course built with
commands using `Bot::goto` / `Bot::follow` only. To pass, it must reach every
goal, take no damage, agree with the server's `/data get entity … Pos`, get
no position correction, and the server log must have no "moved wrongly /
too quickly".

| Minecraft | Protocol | Stairs + 3-block drop | Ladder up | Ladder down + back | Unreachable fails | Follow (moving target) | Result |
|---|---|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.2 / 1.21.3 | 768 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.4 | 769 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.5 | 770 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.6 | 771 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.7 / 1.21.8 | 772 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.9 / 1.21.10 | 773 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 1.21.11 | 774 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 26.1 – 26.1.2 | 775 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 26.2 | 776 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |
| 26.3 | 777 | ✅ | ✅ | ✅ | ✅ | ✅ | PASS |

**11 / 11 protocols pass**, 0 server movement warnings. Typical leg (26.3):
stairs + drop 222 ticks / 3 searches / 48 nodes, ladder up 72 ticks / 34
nodes, ladder down + back 283 ticks / 229 nodes, unreachable goal rejected in
1 tick with 0 nodes, follow reached within 2 blocks in ~50 ticks. The slower
legs include a stuck-detection re-plan (60 ticks) at a drop edge: the bot is
deliberately cautious.

```sh
cargo build --release --examples -p mc-client && tools/test_path.sh
```

Search cost (`path_bench`: 300 random searches on a generated 256x256 hilly
world with trees, ponds and lava pools, goals up to ~68 blocks away, one
core):

| max_nodes | Time per search (avg / worst) | Nodes per search | Throughput | Scratch kept per thread |
|---|---|---|---|---|
| 8 000 (default) | 1.23 ms / 11.2 ms | 2 131 | 1.5 M nodes/s | 1.4 MiB |
| 2 000 | 0.28 ms / 1.6 ms | 592 | 1.9 M nodes/s | 0.5 MiB |

Per bot: nothing while idle; 128 bytes plus 24 bytes per path node while
navigating. The search scratch is one per thread, shared by all bots on it.
The per-thread budget (default 30 000 nodes per 50 ms) caps pathfinding at
roughly 20 ms of CPU per tick per thread, however many bots ask at once.

```sh
cargo run --release -p mc-path --example path_bench -- 300 8000
```

## Inventory & containers (F7)

`tools/test_inventory.sh`: one operator bot per version works through its
inventory, a chest, a furnace and a crafting table with `Bot` inventory
calls only. Every click is predicted locally (vanilla click rules) and sent
with the predicted changes. To pass, the server must never correct a
predicted slot (8 ticks after each click there must be no `set_slot` /
`set_content` for a slot we did not expect), and the final chest and player
slots must match a fresh `set_content` from the server.

| Minecraft | Protocol | Pickup / split / merge | Shift-click (armor, shield, chest) | Swap, throw, drag, double-click | Crafting 2x2 + table | Furnace smelt + take | Click stacks | Result |
|---|---|---|---|---|---|---|---|---|
| 1.21 / 1.21.1 | 767 | ✅ | ✅ | ✅ | ✅ | ✅ | full stacks | PASS |
| 1.21.2 / 1.21.3 | 768 | ✅ | ✅ | ✅ | ✅ | ✅ | full stacks | PASS |
| 1.21.4 | 769 | ✅ | ✅ | ✅ | ✅ | ✅ | full stacks | PASS |
| 1.21.5 | 770 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 1.21.6 | 771 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 1.21.7 / 1.21.8 | 772 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 1.21.9 / 1.21.10 | 773 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 1.21.11 | 774 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 26.1 – 26.1.2 | 775 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 26.2 | 776 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |
| 26.3 | 777 | ✅ | ✅ | ✅ | ✅ | ✅ | hashed | PASS |

**11 / 11 protocols pass**: 18 checks and 42 clicks per version, 0 server
corrections. On 1.21.5+ the moved stacks carry enchantments, a custom name
and damage, so the component hashes (CRC32C over vanilla's `HashOps`
encoding) must match the server's exactly, or it would resend the slot.

```sh
cargo build --release --examples -p mc-client && tools/test_inventory.sh
```

Per bot: the 46 player slots (24 bytes each, ~1.1 KiB) plus component
patches of the items held and one open window. Item data (stack sizes,
durability, equipment slots, fuel times, crafting remainders, brewing and
beacon flags) is static per version. The recipe property sets from
`update_recipes` (what a furnace accepts, smithing and brewing inputs) are
interned: all bots on a server share one copy.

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

With F4 (shared entity store), 26.3, generated world, view distance 8,
sampled with all bots spawned:

| Setup | Bots | Process RSS | Per bot | Shared entity store | If every bot kept its own copy |
|---|---|---|---|---|---|
| entities on | 100 | 19.4 MiB | ~163 KiB incl. world | 174 entities (16,892 bot views), 83 KiB | 7.9 MiB |
| `--no-entities` | 100 | 19.7 MiB | ~166 KiB incl. world | — | — |
| `--private-worlds` (private world + entity stores) | 10 | 73.5 MiB | ~7.2 MiB | 10 stores, 819 entities, 370 KiB | 370 KiB |
| entities on | 1 | 11.8 MiB | — | 81 entities, 37 KiB | 37 KiB |

- Each bot tracks ~170 entities but the store keeps one copy (~480 bytes
  per entity); the per-bot cost is the tracked id set (~1–2 KiB), within
  RSS noise of `--no-entities`.
- Tab-list profiles (name + signed textures) and chat-session keys are
  interned process-wide: N bots seeing the same players keep one copy.

With F7 (inventory, containers, recipe property sets), same setup, 26.3,
generated world, view distance 8, physics on, 65 s:

| Setup | Bots | Process RSS | Per bot (above 4.0 MiB baseline) | Shared world store | Shared entity store |
|---|---|---|---|---|---|
| inventory tracked | 100 | 21.2 MiB | ~175 KiB incl. world | 368 chunks, 3,418 unique sections, 7.5 MiB | 198 entities, 94 KiB |

- Within noise of F5 (20.8 MiB, ~174 KiB): an inventory is ~1–2 KiB per bot.
- Only server warnings: "Failed to deliver packet" when all 100 bots leave
  at once at the end of the run.

**Target: < 10 MB per bot. Current: ~0.07 MB per bot plus a share of one world and entity copy.**
See [MASTER_PLAN.md §4](MASTER_PLAN.md#4-memory-budget).

```sh
tools/test_server.sh 26.3 25565 &
./target/release/mcbot run 127.0.0.1:25565 --name L --count 300 \
    --join-delay-ms 30 --stay-secs 30 --quiet --stats-secs 5
# generated world, view distance 8 (delete run/26.3/world first)
LEVEL_TYPE=minecraft:normal VIEW_DISTANCE=8 tools/test_server.sh 26.3 25565 &
./target/release/mcbot run 127.0.0.1:25565 --name N --count 100 --view-distance 8 \
    --join-delay-ms 50 --stay-secs 60 --quiet --stats-secs 10   # add --private-worlds / --no-world / --no-entities
```

## Build & code

| Metric | Value |
|---|---|
| `mcbot` release binary | 5.1 MB after F7 (item tables + component codecs; 3.8 MB after F4; 3.0 MB before F3; 1.0 MB before F2) |
| Hand-written Rust | ~22,000 lines in `crates/*/src` incl. unit tests (F7: mc-inventory ~1,900, client glue ~540, HashOps ~330), + examples (auth stub, world/entity/physics/path/inventory checks) |
| Generated tables | packets ~1,400 lines; blocks ~4,400; entities ~2,300; items ~4,000; component schemas ~3,600 (11 versions) |
| Vendored data | 6.6 MB in `data/versions/*` (blocks, entities, physics, items 1.4 MB, golden component samples), 11 versions |
| Unit + golden tests | 92 (+ the 11-version real-server matrices: join offline/online, world, entities, physics, pathfinding, inventory) |
| Crates in the dependency tree | 72 external + the workspace crates (F7 adds mc-inventory, no new external dependencies) |
| Runtime dependencies (direct) | tokio, flate2 (pure-Rust backend), md-5, serde_json, aes, sha1, sha2, rsa, rand_core, base64, rustls + tokio-rustls (ring), webpki-roots |

## Protocol details verified against Mojang source

Inventory facts (F7), checked against real servers of every version:

- Container ids are a byte in 1.21.1 (`container_set_content`, `_set_slot`,
  `_set_data`, `_close` both ways, `container_click`, `place_recipe`,
  `horse_screen_open`) and a VarInt from 1.21.2. `open_screen`,
  `container_button_click` and `merchant_offers` always use a VarInt.
- 1.21.2 adds `set_cursor_item`, `set_player_inventory` (player
  `Inventory` indices: 0–8 hotbar, 36–39 feet..head, 40 offhand) and
  `set_held_slot`; 1.21.1 uses `set_slot` with window -1 for the cursor
  and -2 for an inventory index.
- 1.21.5: `container_click` sends *hashed* stacks: item id, count, and per
  added component a CRC32C of the value encoded with vanilla `HashOps`
  (little-endian; maps sorted by key hash; text hashed from its NBT form),
  plus the removed component ids. A wrong hash is harmless (the server
  just resends that slot), but the test requires none.
- 26.3 inserts `CHANGE_DESTROY_DIRECTION` as `player_action` 1, shifting
  `DROP_ALL_ITEMS` / `DROP_ITEM` / `SWAP_ITEM_WITH_OFFHAND` up by one.
- A click whose state id is stale makes the server resend the whole menu
  (`set_content`); otherwise it only sends slots that differ from what the
  client claimed. Drops (`player_action` drop, Q in a menu) set the slot
  server-side without a reply, so a wrong prediction there only shows at
  the next full resync.
- Furnace input checks use the `furnace_input` / `smoker_input` /
  `blast_furnace_input` property sets from `update_recipes` (1.21.2+). 26.3
  brewing is recipe-driven too (`brewing_reagent` / `brewing_input`); up
  to 26.2 the brewing ingredients are a fixed list from `PotionBrewing`.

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
