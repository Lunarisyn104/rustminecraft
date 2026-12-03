# rustminecraft — Master Plan

A headless Minecraft: Java Edition client in Rust that can do everything a
vanilla player can, driven entirely by code and plugins, speaking the protocol
1:1 with the vanilla client, for **1.21 → 26.3** (protocol 767 → 777), with a
**per-bot RAM budget well under 10 MB** and world data shared between bots.

---

## 1. Principles

1. **Vanilla is the spec.** Packet ids come from Mojang's own data generator;
   packet layouts are checked against decompiled Mojang source (26.x jars ship
   unobfuscated; 1.21.x via Mojang mappings). Behaviour (what is sent when, in
   which order, at which cadence) copies the vanilla client, not other bot
   frameworks. Every feature is tested against real vanilla servers.
2. **One code path, version gates at the edges.** Packets are dispatched by
   *name* (`minecraft:keep_alive`), never by raw id. Layout differences are
   `if v >= V1_21_3 { … }` inside the packet codec, nowhere else.
3. **Memory is a feature.** No per-packet allocation on the hot path, packed
   storage, shared immutable data, buffers that shrink after spikes. Measure
   every feature against the budget (section 4).
4. **Sans-IO core.** `mc-protocol` has no async or IO. The client is a single
   tokio task per bot, so there are no locks. Any number of bots can run on one
   OS thread.
5. **Plugins are first-class.** Every capability is an API on `Bot` that a
   plugin can call. The built-in behaviour is itself written against the same hooks.

## 2. Architecture

```
crates/
  mc-protocol   sans-IO: codec, framing, compression, (encryption), NBT, text,
                generated per-version packet tables, typed packet layouts
  mc-data       (F3) generated per-version registries: block states, shapes,
                items, entities, … compact tables in .rodata, shared by all bots
  mc-world      (F3) shared world store: packed chunk sections, refcounted,
                deduplicated across bots on the same server/dimension
  mc-entity     (F4) shared entity store: one copy per server/dimension,
                per-bot tracked-id sets, leader-applied updates
  mc-client     connection lifecycle, Bot state + control API, Handler hooks
  mc-physics    (F5) vanilla player physics port
  mc-path       (F6) pathfinding
  mc-auth       Microsoft → Xbox → Minecraft auth, token cache, session join,
                profile keys, tiny rustls HTTP client, auth_stub test server
  mc-plugins    (F10) plugin host: event bus, tick scheduler, async tasks
  mc-swarm      (F11) multi-bot orchestration, shared stores, reconnects
  mcbot         CLI (deliberately bare-bones for now)
tools/
  fetch_reports.sh      Mojang server jar -> data generator reports
  gen_packets.py        reports -> crates/mc-protocol/src/generated.rs
  test_server.sh        boot a vanilla offline test server for any version
  test_all_versions.sh  integration test across all supported versions
data/versions/<v>/      vendored generator output (packet ids today, more later)
```

### Version support strategy

| Release(s)      | Protocol | Notes |
|-----------------|----------|-------|
| 1.21, 1.21.1    | 767 | `game_profile`, byte relative flags, no sea level |
| 1.21.2, 1.21.3  | 768 | `login_finished`, int relative flags + velocity, particle status, `client_tick_end` |
| 1.21.4          | 769 | `player_loaded`, pick-item split |
| 1.21.5          | 770 | hashed item stacks in container clicks |
| 1.21.6          | 771 | dialogs, waypoints |
| 1.21.7, 1.21.8  | 772 | |
| 1.21.9, 1.21.10 | 773 | code of conduct, debug subscriptions |
| 1.21.11         | 774 | mount screen |
| 26.1 – 26.1.2   | 775 | game rules sync, `attack` packet |
| 26.2            | 776 | login session id, `online_mode` in join, spectator action |
| 26.3            | 777 | teleport accept carries position, `punch`/swing split, post effects |

Adding a version: `tools/fetch_reports.sh <ver>`, add a line in
`tools/gen_packets.py`, re-generate, then diff decompiled `network/protocol`
trees against the previous version (the 26.x jars decompile cleanly with
Vineflower) and gate the changed layouts. Every protocol change listed above
was found this way.

## 3. Feature roadmap

Each feature ends with: unit tests, a run of `tools/test_all_versions.sh`
(real servers, all 11 protocols), and a memory measurement.

### F1 — Protocol core & connection lifecycle ✅ (done)
- VarInt/strings/positions/UUIDs, zero-copy reader, network NBT (read + skip),
  text component flattening.
- Framing + zlib compression with reused, self-shrinking buffers.
- Generated packet id tables for all 11 protocols (from Mojang reports).
- Full state machine: handshake → login → configuration ⇄ play, including
  reconfiguration (`start_configuration`).
- Login: compression, plugin queries, cookies, offline UUID.
- Configuration: client information + brand, known packs (vanilla behaviour,
  so the server skips registry bodies), registry names + dimension types,
  keep-alive/ping, resource packs (pretend or decline), code of conduct,
  transfer detection.
- Play: join/respawn parsing, teleports with the vanilla 26.3 vs pre-26.3
  difference, `player_loaded`, chunk-batch acks, keep-alive/ping, health,
  death + auto-respawn, system chat, position reminder every 20 ticks,
  `client_tick_end` every tick.
- Server list ping + automatic version detection.
- `Handler` hooks (`on_event`, `on_packet`, `on_tick`) and the `Bot` control API.
- **Measured:** 300 bots in one process = 30.6 MiB RSS (~96 KiB/bot).

### F2 — Authentication & encryption ✅ (done)
- `mc-auth`: Microsoft device-code OAuth (`login.live.com` with the launcher
  client id by default, or your own Azure app) → Xbox Live user token → XSTS →
  `login_with_xbox` → profile; refresh tokens, game tokens and profile keys
  cached in `~/.config/rustminecraft/accounts.json` (0600) and refreshed on
  demand. Every URL is configurable (`Endpoints`), HTTPS_PROXY is supported.
- Encryption: RSA (PKCS#1 v1.5) key exchange, AES-128-CFB8 below framing and
  compression (in place, no extra buffers), session-server `join` with the
  signed SHA-1 server hash. `should_authenticate = false` servers get
  encryption without a join, like vanilla.
- Profile keys (`/player/certificates`), sent as `chat_session_update` after
  the play `login`; `ProfileKeys::sign` (SHA256withRSA) is ready for F9.
- `mcbot login <account>`, `mcbot accounts`, `mcbot logout`, `run --account a,b`.
- **Tested:** all 11 protocols in online mode with `enforce-secure-profile`,
  against real vanilla servers pointed at `auth_stub` (a local stand-in for
  Microsoft, Xbox, Minecraft services, the session server and the 26.2+
  authlib discovery). A negative test (bad key signature) gets the vanilla
  kick on 1.21.1 and 26.3, so the key is really validated.
- **Measured:** 100 online, encrypted bots = 13.4 MiB RSS (~93 KiB per bot,
  same as offline).
- **Not tested here:** the real Microsoft/Xbox/Mojang hosts (not reachable
  from the build container). That needs a manual run with a real account:
  `mcbot login main`, then `mcbot run <online server> --account main`.

### F3 — World: shared chunk store (the big RAM feature) ✅ (done)
- `mc-data`: per-version block-state registry (state id ↔ block +
  properties), per-state collision and outline shapes, air/replaceable/
  needs-tool flags, fluids (water/lava, amount, source), per-block hardness,
  explosion resistance, friction, speed/jump factors and block-entity type.
  Generated from Mojang's server jar: the data generator's block report plus
  `tools/extract/BlockExtract.java`, which asks the server's own classes via
  reflection (1.21.x jars resolved with Mojang's published mappings). Block
  definitions identical across versions are stored once; lookups are binary
  searches over `static` tables (no runtime tables, nothing per bot).
- `mc-world`: paletted containers kept **packed as sent** (vanilla
  `Strategy` rules: single / indirect / global palette, decoded on access,
  palette growth on writes). Light is opt-in and interned per 2 KiB layer.
- Packets: `level_chunk_with_light`, `forget_level_chunk`, `block_update`,
  `section_blocks_update`, `block_entity_data` (lazy NBT), `chunks_biomes`,
  `light_update`, `set_chunk_cache_center/radius`, `block_destruction`
  (event). Block entities are created client-side when such a block appears,
  like the vanilla client level.
- **Shared store:** `WorldHub` → `World` per (server, dimension, hashed
  seed, height). Bots hold a `WorldView` (their set of loaded chunks); a chunk
  is freed when the last bot forgets it. Sections are interned by content, so
  terrain sent to N bots, and identical sections within one world (air,
  flat-world layers), are stored once. Updates are copy-on-write (one copy per
  `section_blocks_update` batch).
- Synced registries (entry names) are interned too: identical sets are shared
  by every bot on the server.
- Layout facts found against real servers: 26.1 added a per-section fluid
  count after the block count; 1.21.5 dropped the long-array length prefix and
  sends the chunk buffer padded with zeros (sized as if the prefix were still
  there); heightmaps are NBT up to 1.21.4, a typed long-array map since.
- **Tested:** `tools/test_world.sh` on all 11 protocols: a bot builds a test
  site (300 distinct states in one section → global palette, filled and
  edited sections → `section_blocks_update`, water/waterlogged fluid counts,
  `/fillbiome`, a sign), checks every live update, then a second bot with a
  private store decodes the same area from fresh chunk data and the two
  worlds are compared block by block, biome by biome, plus non-air/fluid
  counts and block entities; then a Nether round trip (other height).
- **Measured:** see section 4.

### F4 — Entities & players ✅ (done)
- `mc-data`: per-version entity types (registry order, class chain,
  hitbox, eye height, category, tracking range), synced-data field layout
  per class (`DATA_HEALTH_ID` → index + serializer), data serializer ids,
  poses, equipment slots and item names. Extracted from the server's own
  classes (`tools/extract/EntityExtract.java` + `tools/gen_entities.py`).
- `mc-protocol`: `add_entity`, `add_experience_orb` (<1.21.5),
  `remove_entities`, `move_entity_*` (26.3 stepped deltas), `teleport_entity`
  (1.21.1 absolute form, 1.21.2+ `PositionMoveRotation` + relatives),
  `entity_position_sync`, `set_entity_motion` (shorts → `LpVec3` in 1.21.9),
  `move_minecart_along_track`, `rotate_head`, `set_entity_data` (every
  serializer of every version), `set_equipment`, `set_passengers`,
  `set_entity_link`, `take_item_entity`, `entity_event`, `animate`,
  `swing_animation` (26.3), `hurt_animation`, `damage_event`;
  `player_info_update/remove`, `set_player_team` (26.2 layout),
  `set_objective`, `set_score`, `reset_score`, `set_display_objective`.
- **Shared store** (`mc-entity`): `EntityHub` → `Entities` per (server,
  dimension, hashed seed, version); bots hold an `EntityView` (the ids they
  track); an entity is freed when its last tracker drops it. Every tracker
  gets the same packets, so each entity's updates are applied by one bot,
  its *leader*; when the leader stops tracking, the next bot to receive an
  update takes over. A hand-over can drop at most the in-flight relative
  moves; the next `entity_position_sync`/teleport corrects it.
- Per bot: the bot's own velocity (`PlayerState.velocity`) and synced data,
  the tab list (profiles and chat-session keys interned process-wide), the
  scoreboard (teams, objectives, scores, display slots), since servers
  personalise both.
- **Known limit:** item stacks whose component patch *adds* components, and
  particle / resolvable-profile values, cannot be sized without the data
  component codecs (F7). Such a value is kept as `Undecoded` and the rest of
  that `set_entity_data` / `set_equipment` packet is skipped.
- **Tested:** `tools/test_entities.sh` on all 11 protocols: summoned husk
  (health, glow flag, sword), invisible named armor stand with a helmet,
  dropped item stack, pig with a chicken passenger, killed cow; the pig is
  moved with small steps, turns and >8-block jumps; team (color, collision
  rule), objective, sidebar, scores and a reset; tab-list join/leave. Two
  bots share the store, one leaves mid-test (leader hand-over), then a
  fresh bot with a private store must decode exactly the same entities.
- **Measured:** see section 4.

### F5 — Physics & movement (1:1 with vanilla) ✅ (done)
- `mc-physics` (pure, no I/O): a port of `LocalPlayer` / `Player` /
  `LivingEntity` / `Entity` movement for every supported version, gated per
  version where vanilla changed: `Mth.sin/cos` (float until 1.21.10, double
  from 1.21.11), input handling (per-axis 0.003 deadzone and 0.98 impulse
  scaling until 1.21.4; normalized move vector, `modifyInput` and sneak
  attribute from 1.21.5), jump (`y = power` in 1.21.1, `max(power, y)`
  later), gravity order in `travelInAir`, inside-block effects (inside `move`
  in 1.21.1, `applyEffectsFromBlocks` after travel later), float vs double
  fall distance, 1.21.x vs 26.x fluid interaction, sprint rules (three
  generations), 26.2 friction / air-drag attributes and collision
  restitution (slime, beds, 26.3 shelf mushroom, `suppresses_bounce`).
  Covered: gravity, drag, block collisions with vanilla's iteration order
  and epsilons (scaffolding and powder snow context shapes), step-up,
  jumping, sprinting, sneaking with edge back-off, crouch/swim poses and
  `moveTowardsClosestSpace`, swimming, water/lava currents and buoyancy,
  ladders/vines/scaffolding, ice, soul sand, honey, slime, beds, cobwebs,
  berry bushes, powder snow, bubble columns, creative/spectator flight
  (double-tap jump), attributes (speed, jump strength, gravity, step
  height, scale, sneaking speed, movement efficiency, …) and effects (jump
  boost, slow falling, levitation, dolphin's grace, blindness, weaving).
- `mc-data`: attribute and mob-effect registries and the movement block
  tags (climbable, fences, walls, ice, beds, …) per version
  (`tools/gen_physics.py` from the server jar's registries + tags).
- `mc-protocol` / `mc-client`: `player_abilities`, `update_attributes`,
  `update_mob_effect` / `remove_mob_effect`, explosion knockback, game-mode
  changes, own `set_entity_motion`, teleport velocity (1.21.2+ relative
  deltas). Serverbound in vanilla's order and cadence: `player_abilities`
  on flight toggle, sneak `player_command` (until 1.21.5; 1.21.1 inside
  `sendPosition`), `player_input` (1.21.2+) when keys change, sprint
  `player_command`, then `move_player_pos_rot / pos / rot / status_only`
  (2e-4 threshold, 20-tick reminder, horizontal-collision flag 1.21.2+).
  1.21.1 skips the tick while the player's chunk is missing; 1.21.4+ tick
  only after the client is loaded.
- `Bot` API: `set_controls(Input)`, `controls_mut()`, `stop_moving()`,
  `look` / `look_at`, `physics()`; `cfg.physics = false` falls back to
  position reminders. `mcbot --wander` / `--no-physics`.
- **Not yet:** entity collisions (pushing, boats, shulkers), world border,
  elytra, riptide, vehicles, item-use slowdown, auto-jump. Enchantments
  that move you (depth strider, soul speed, swift sneak) arrive as
  attribute modifiers and are applied. Approximations are listed in
  `crates/mc-physics/src/lib.rs`.
- **Tested:** unit tests replay vanilla's numbers on all 11 versions (walk
  4.317 m/s, sprint 5.612, sneak 1.295, jump apex 1.2522 in 12 ticks,
  terminal fall 3.92 b/t, wall/edge stops, ice, soul sand, ladders, water,
  creative flight). `tools/test_physics.sh` runs 17 courses on real servers
  for all 11 protocols — walk, sprint-jump, sneak edge, slabs + wall, ice,
  soul sand, water pool, ladder, slime, 10-block fall (exactly 7 damage,
  computed by the server from our packets), jump boost, speed, creative
  flight — and after each one the server's `/data get entity … Pos` must
  equal the bot's position exactly, with no correction teleport and no
  "moved wrongly / too quickly" in the server log.
- **Measured:** see section 4.

### F6 — Pathfinding & navigation ✅ (done)
Lightweight and safety-first: the bot walks slowly but never risks its
life, and a search costs about a millisecond. Ideas from Baritone
(block-grid A*, tick costs, partial paths) cut down for big swarms.
- `mc-path` (pure, no I/O): a per-state block table (2 bytes per state,
  built once per version, shared by the process) with collision tops in
  1/16 block, so slabs, carpets, soul sand and paths are exact.
- **Moves:** walk (step-ups up to 0.5625), level diagonals (both corners
  clear), jump up one block (3 blocks of head room), drops of at most
  `max_fall` blocks (default 3: no fall damage), ladders/vines up and down,
  still 1-deep water. **No** sprinting, sprint-jumping or parkour.
- **Safety:** lava, fire, cactus (also as any of the 8 neighbours, at feet
  and floor level), magma, campfires, cobwebs, berry bushes, wither roses,
  powder snow, portals, flowing water, bubble columns, sculk sensors,
  shriekers, tripwire, dripleaf, turtle eggs, slime and beds are avoided;
  unloaded chunks are walls; any collision above the floor blocks the
  body. The next two nodes are re-checked every tick, the rest of the path
  every second.
- **Cheap:** one search runs inside a tick with a node cap (8 000; then a
  partial path towards the goal, and the next stretch is planned near its
  end). Open set, node table and map live in one thread-local scratch area
  shared by every bot on the thread, so idle bots hold no search memory
  (a navigating bot: 128 bytes + 24 bytes per path node). A per-thread
  budget (30 000 nodes per 50 ms) spreads searches of many bots over
  ticks. Block goals inside walls fail without searching.
- **Follower:** steers with plain keys toward each node's predicted
  stopping point (friction-aware: ground, ice, air, water), so it does not
  overshoot drops; follows straight runs without stopping; turns the head
  at most 45° per tick; jumps only when the next node is higher. Re-plans
  on teleports, world changes, getting pushed off the path or no progress
  (60 ticks); gives up after 6 fruitless re-plans.
- Goals: `Block`, `Near`, `Xz`, `YLevel`, `Any`; following an entity.
- `Bot` API: `goto(goal)`, `follow(entity_id, range)`, `stop_navigation()`,
  `navigation()`, `is_navigating()`; events `NavigationArrived` /
  `NavigationFailed { reason }`; `BotConfig::path` for the limits.
  `mcbot --goto x,y,z` / `--follow <player>`. `bot.goto(..).await` comes
  with the F10 task system.
- **Not yet:** doors/gates (needs F8 interaction), breaking/placing blocks
  (F8), swimming in deep water, parkour, boats.
- **Tested:** unit tests (moves, slabs, drop limits, lava moats, hazards,
  ladders, water, goals, unloaded chunks, node caps) and end-to-end runs
  where the navigator drives the real `mc-physics` on all 11 versions.
  `tools/test_path.sh` runs a course on real servers for all 11 protocols:
  wall with a gap, step + 3-block drop, lava beside the route, ladder up
  and down a 4-high wall, an unreachable goal (clean failure) and following
  a teleported armor stand; no damage, server position must match, no
  "moved wrongly".
- **Measured:** see section 4 and STATS.md.

### F7 — Inventory, containers, items ✅ (done)
- **Item data** (`mc-data`, extracted by reflection from each server jar):
  max stack, durability, equipment slot, fuel ticks (`FuelValues` with
  bound item tags on 1.21.2+, the `COOKING_FUEL` component on 26.x),
  crafting remainder, fits-in-containers, brewing ingredient/fuel/bottle
  and beacon-payment flags.
- **Stacks** keep their data components (schema-driven codecs from F4);
  `mc-protocol::hash` ports vanilla `HashOps` (CRC32C) for 1.21.5+ hashed
  stacks: numbers, strings, text, lore, custom data, enchantments, rarity,
  unit components. Unknown components hash to 0 and the server resends
  the slot.
- **`mc-inventory`** (pure, no I/O): the player inventory (46 slots), the
  open menu (every vanilla menu type: generic 9xN/3x3, crafter, anvil,
  beacon, furnaces, brewing, crafting, enchanting, grindstone, hopper,
  lectern, loom, merchant, shulker box, smithing, cartography,
  stonecutter, mounts) and a port of `AbstractContainerMenu.doClick`:
  pickup, split, quick-move with each menu's `quickMoveStack` routing,
  number-key/offhand swap, creative clone, throw, drag (`QUICK_CRAFT`)
  and double-click collect, slot rules (armor, shulker-in-shulker, fuel,
  potions, payment), result slots that consume inputs with remainders.
  A click returns the exact `container_click` packet (byte container id on
  1.21.1, hashed stacks on 1.21.5+) with the predicted changed slots.
- **Client:** tracks `open_screen` / `horse_screen_open` (`mount_screen_open`),
  `container_set_content` / `_set_slot` / `_set_data`, cursor,
  `set_player_inventory`, held slot, `merchant_offers`, state ids, and the
  recipe property sets from `update_recipes` (interned: one copy per
  server). `Bot` API: `inventory()`, `held_item()`, `select_hotbar`,
  `click`, `left_click`, `right_click`, `quick_move`, `swap_with_hotbar`,
  `move_slot`, `drag`, `drop_slot`, `drop_held`, `swap_hands`,
  `close_window`, `creative_set_slot`, `container_button` (enchanting,
  stonecutter, loom, lectern), `place_recipe`, `use_block` (open
  containers), `rename_item` (anvil), `select_trade`. Events:
  `WindowOpened`, `WindowClosed`, `InventoryLoaded`, `SlotChanged`,
  `HeldSlotChanged`, `WindowDataChanged`, `MerchantOffers`.
- **Not yet / approximate:** 1.21.1 sends no property sets, so furnace
  input routing there is a guess (the server corrects it); stonecutter
  inputs given as tags are not resolved; anvil and merchant result costs
  are approximate; bundles are not predicted; mount menus use generic
  quick-move.
- **Tested:** unit tests (pickup/split/merge, shift-click routing for the
  inventory, chests, shulkers, furnaces and enchanting, swap, drag,
  double-click, throw, crafting with remainders, exact click bytes for
  1.21.1 and 26.3, server updates) and golden tests: our hashes equal the
  server's for vanilla components on 1.21.5+. `tools/test_inventory.sh`
  runs 18 checks / 42 clicks on real servers for all 11 protocols
  (inventory, armor, shield, chest, 2x2 and table crafting, furnace) with
  zero server corrections.
- **Measured:** see section 4 and STATS.md.

### F8 — Interaction
- Digging with exact break-time calculation (tool tier, enchantments, effects,
  on-ground/underwater), block-change sequence acks.
- Placing / using items on blocks (`use_item_on` with face/cursor/sequence),
  using items (eat, drink, bow charge), attacking (`attack`/`interact`,
  26.3 `punch`/swing), cooldowns, shields.
- Signs, books, beds, buckets, fishing, riding.

### F9 — Chat & commands
- `player_chat` / `disguised_chat` decoding, chat types from registries.
- Signed chat (with F2 keys), message acknowledgements and last-seen tracking.
- Command tree (`commands` packet) for argument signing and suggestions.

### F10 — Plugin system
- Static Rust plugins (traits, the current `Handler` grown up): an event bus
  with typed events, priorities and cancellation.
- Tick-driven async tasks: `bot.goto(..).await`, `bot.dig(pos).await`,
  `bot.wait_ticks(n).await`, without a thread per bot.
- Dynamic plugins: WASM (tiny runtime with fuel limits) or Lua (mlua).
  Pick by RAM cost per instance. A shared engine with a per-bot instance is
  the goal.
- Plugin config, commands (chat/CLI), persistence.

### F11 — Swarm / orchestration
- Bot manager: join throttling, reconnect with backoff, proxy support
  (SOCKS5), per-bot identity/config, TOML config files.
- Shared stores (world, entities, registries) across all bots on a server.
- Swarm plugins that coordinate many bots (task distribution, shared goals).
- Metrics: RSS, packets/s, latency, per-bot memory accounting.

### F12 — Interface
- Now: `mcbot` CLI (ping, run N bots, run a command on spawn, stats).
- Next: interactive REPL, then an HTTP/WebSocket control API and a small web
  dashboard.

### F13 — 1:1 verification harness
- **Golden packets:** a small Java harness that loads the real server jar,
  encodes sample packets with Mojang's own `StreamCodec`s for every version,
  and checks that `mc-protocol` decodes them to the same values and
  re-encodes the same bytes. This proves layouts are byte-exact for every
  packet we model.
- Fuzzing decoders (cargo-fuzz) against hostile input.
- Behaviour diffing: record the packet stream of the real client vs the bot for
  the same scripted actions.

## 4. Memory budget

Target: < 10 MB per bot is the hard ceiling. The aim is < 1 MB per bot
excluding shared world data.

| Component | Strategy | Budget |
|---|---|---|
| Tokio task + socket + buffers | 1 task, reused read/write buffers, shrink after spikes | ~20–60 KiB |
| Decompression | one inflate state per bot (~40 KiB); deflate state built on demand | ~40 KiB |
| Registries | names only, interned across bots on the same server (F3 ✅) | shared |
| World | packed sections, shared + deduplicated across bots (F3 ✅) | per-bot: set of loaded chunk keys |
| Entities | shared store, typed synced data (F4 ✅) | per-bot: tracked id set |
| Static data (blocks, items, shapes) | generated `static` tables in `.rodata` | shared by the process |
| Pathfinding (F6 ✅) | one search scratch per thread, node cap + per-thread budget | 0 idle; 128 B + 24 B/node navigating |
| Inventory (F7 ✅) | 46 slots of 24 B + component patches; item tables static; recipe sets interned per server | ~1–2 KiB |
| Plugins | trait objects / shared WASM engine | plugin-defined |

Measured so far (26.3 server):
300 bots, flat world, view distance 2 ≈ 25.0 MiB process RSS (~73 KiB per bot,
down from ~96 KiB before registries were shared).
100 bots on a generated world at view distance 8 ≈ 19.5 MiB in total: the
shared store holds the 368 visible chunks once (7.5 MiB), where private
copies would need ~723 MiB.
With F4, the same 100 bots track 174 entities in one shared store of ~83 KiB
(private copies: ~7.9 MiB); process RSS 19.4 MiB, unchanged within noise.
With F5–F7 (physics, inventory tracking) the same 100 bots use 21.2 MiB
(~175 KiB per bot including the share of the world).
100 online-mode (encrypted) bots ≈ 13.4 MiB (~93 KiB per bot, measured
before F3): encryption costs two AES key schedules per bot.
Detailed, reproducible numbers are in [STATS.md](STATS.md).

Further knobs: small view distance by default, `--profile small` build,
optional mimalloc/jemalloc with tuned arenas, and optional light/biome storage.

## 5. Testing strategy

- Unit tests in every crate (codecs, framing, NBT, version-gated layouts).
- `tools/test_all_versions.sh`: boots real vanilla servers (all 11 protocols),
  joins a bot, requires spawn + command feedback + a clean disconnect, and
  reports server-side warnings (`moved too quickly`, kicks). With
  `AUTH_BASE`/`ACCOUNT` it runs the same matrix in online mode against
  `auth_stub` (the servers get `-Dminecraft.api.*.host` overrides).
- Load test: `mcbot run … --count 300 --quiet` with RSS stats.
- F13 golden-packet harness for byte-exact layouts.

## 6. Data sources

- Mojang version manifest / server + client jars (`piston-meta`,
  `piston-data.mojang.com`): data generator reports (packet ids, registries,
  blocks), decompiled protocol sources (Vineflower), mappings for 1.21.x.
- PrismarineJS `minecraft-data` as a cross-check for 1.21.x layouts.
- Decompiled Mojang code is used for reference only and is never committed.
