# rustminecraft

Headless Minecraft: Java Edition bots in Rust. The goal is a client that can do
anything a vanilla player can, controlled by code and plugins, speaking the
protocol 1:1 with the vanilla client, across **1.21 → 26.3**, at under 10 MB
of RAM per bot. See [MASTER_PLAN.md](MASTER_PLAN.md) for the full roadmap.

**Status:** F1 (protocol core + connection lifecycle), F2 (Microsoft
authentication + encryption), F3 (shared world store + block data), F4
(shared entity store, tab list, scoreboard), F5 (vanilla player physics
and movement packets), F6 (lightweight, safety-first pathfinding) and F7
(inventory, containers, vanilla click prediction) are done. All are tested against real vanilla servers for all 11 protocol
versions (767–777). Bots on the same server share one copy of the world:
100 bots at view distance 8 on a generated world use ~22 MiB RSS in total,
where private copies would need ~740 MiB; the ~170 entities they see are
stored once too (~83 KiB instead of ~8 MiB). Full numbers: [STATS.md](STATS.md).

## Quick start

```sh
cargo build --release
./target/release/mcbot ping localhost:25565
./target/release/mcbot run localhost:25565 --name Rusty --on-spawn "help"
./target/release/mcbot run localhost:25565 --name Bot --count 100 --quiet --stats-secs 5
```

`mcbot run` flags: `--name`, `--count`, `--account a[,b,...]`,
`--version 1.21.4` (default: auto-detect), `--view-distance 2`,
`--join-delay-ms 250`, `--on-spawn "<command>"`, `--stay-secs N`, `--quiet`,
`--stats-secs 10`, `--no-world` (drop chunks), `--no-entities`,
`--private-worlds` (one world and entity store per bot, for comparison),
`--light` (also keep light), `--no-physics` (stand still, F1-style position
reminders only), `--wander` (walk around: new direction every 2 s, jump
when blocked), `--goto x,y,z` (walk there with the pathfinder),
`--follow <player>` (stay within 2 blocks of a player).

### Online-mode servers (Microsoft accounts)

```sh
./target/release/mcbot login main          # device code: open the link, enter the code
./target/release/mcbot accounts            # cached accounts and token lifetimes
./target/release/mcbot run play.example.net --account main --on-spawn "help"
```

Sign-in is needed once. The refresh token, game token and chat signing keys
are cached in `~/.config/rustminecraft/accounts.json` (mode 0600, override
with `RUSTMINECRAFT_ACCOUNTS`) and refreshed when they expire. The default
login uses the Minecraft launcher's `login.live.com` client id;
`mcbot login main --azure-client-id <id>` uses your own Azure app instead
(Mojang must have approved it for the Minecraft API).

## Library

```rust
use mc_client::{Bot, BotConfig, Event, Handler};
use mc_client::protocol::BlockPos;
// Online accounts: BotConfig::online(host, port, Arc::new(session)) with a
// session from mc_auth::AccountStore::session("main").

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
            // Movement: hold keys, the physics does the rest each tick.
            bot.controls_mut().forward = true;
            bot.controls_mut().jump = bot.physics().horizontal_collision;
            // The world: shared with every other bot in this dimension.
            let p = bot.position();
            let below = BlockPos::new(p[0].floor() as i32, p[1].floor() as i32 - 1, p[2].floor() as i32);
            if let Some(b) = bot.block(below) {
                println!("standing on {b} (hardness {}, solid {})", b.hardness(), b.is_full_cube());
            }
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

World access: `bot.block(pos)` / `bot.block_state(pos)` / `bot.biome(pos)`,
or `bot.world().unwrap().read()` for many lookups under one lock (block
entities with lazy NBT, light when `cfg.world.light` is on, chunk lists,
memory stats). Events: `ChunkLoaded`, `ChunkUnloaded`, `BlockChanged`,
`BlockEntityChanged`, `BlockBreakProgress`. `bot.blocks()` is the static
block-state registry of the connected version (`mc_data`): names,
properties, collision/outline shapes, hardness, friction, fluids. Bots
share worlds through `WorldHub::global()` unless `cfg.world.hub` names
another hub.

Entities: `bot.entity(id)`, `bot.nearest_entity(|e| ...)`, or
`bot.entities()` for many lookups under one lock (`get`, `iter`, `by_uuid`,
`nearest`). An `Entity` has type (`mc_data::EntityType`: name, class
chain, hitbox), position, velocity, rotation, passengers/vehicle, synced
data by vanilla field name (`e.field("DATA_HEALTH_ID")`) with helpers
(`health`, `pose`, `flags`, `custom_name`, `item`), and equipment by slot
name. `bot.players()` is the tab list, `bot.scoreboard()` the teams,
objectives and scores. Events: `EntitySpawned`, `EntityRemoved`,
`EntityMoved`, `EntityVelocity`, `EntityDataChanged`,
`EntityEquipmentChanged`, `EntityStatus`, `EntityAnimation`, `EntityHurt`,
`EntityDamaged`, `ItemPickedUp`, `PassengersChanged`, `VelocityChanged`,
`PlayerAdded/Updated/Removed`, `TeamChanged`, `ObjectiveChanged`,
`ScoreChanged`. Entities are shared through `EntityHub::global()` unless
`cfg.entities.hub` names another hub.

Movement (`mc-physics`): the bot runs vanilla's `LocalPlayer` movement every
tick from held keys: `bot.set_controls(Input { forward, backward, left,
right, jump, shift, sprint })`, `bot.controls_mut()`, `bot.stop_moving()`,
`bot.look(yaw, pitch)` / `bot.look_at(pos)`. Gravity, drag, block
collisions, step-up, jumping, sprinting, sneaking (edge back-off),
swimming, lava, ladders/vines/scaffolding, ice/soul sand/honey/slime/beds,
cobwebs, powder snow, berry bushes, bubble columns, creative/spectator
flight (double-tap jump), attributes and movement effects all follow the
connected version's code. It sends exactly what vanilla sends:
`move_player_*` with the 2e-4 / 20-tick reminder rules, `player_command`
sprint/sneak, `player_input` (1.21.2+), `player_abilities`.
`bot.physics()` exposes velocity, collisions, pose, abilities, attributes
and effects. `cfg.physics = false` turns it off.

Inventory (`mc-inventory`): `bot.inventory()` is the player inventory and
the open window (`menu_slot(i)`, `held()`, `armor()`, `find_in`, `count`,
`state_id`); `bot.held_item()`, `bot.item_name(&stack)`. Clicks are
predicted with vanilla's rules and sent exactly like the vanilla client
(hashed stacks on 1.21.5+): `left_click(slot)`, `right_click(slot)`,
`quick_move(slot)`, `swap_with_hotbar(slot, n)`, `move_slot(from, to)`,
`drag(&slots, button)`, `drop_slot(slot, all)`, or `click(slot, button,
ClickType)` for anything else. Also `select_hotbar`, `drop_held`,
`swap_hands`, `close_window`, `creative_set_slot`, `use_block(pos, face)`
to open a container, `container_button` (enchant, stonecutter, loom),
`place_recipe`, `rename_item`, `select_trade`, `merchant_offers()`.
`mc_data::Items` has stack sizes, durability, equipment slots, fuel times
and crafting remainders per version. Events: `WindowOpened`,
`WindowClosed`, `InventoryLoaded`, `SlotChanged`, `HeldSlotChanged`,
`WindowDataChanged`, `MerchantOffers`.

## Layout

| Path | What |
|---|---|
| `crates/mc-protocol` | sans-IO codecs, framing/compression, NBT, generated packet tables, typed packets |
| `crates/mc-data` | static per-version block states, shapes, physics numbers, entity types and data layouts, item names (generated) |
| `crates/mc-world` | shared, deduplicated chunk store: packed paletted sections, copy-on-write updates |
| `crates/mc-entity` | shared entity store: one copy per server/dimension, per-bot tracked sets |
| `crates/mc-inventory` | player inventory, every vanilla menu type, vanilla click semantics, `container_click` encoding (pure, no I/O) |
| `crates/mc-physics` | vanilla player movement physics per version (pure, no I/O) |
| `crates/mc-auth` | Microsoft/Xbox/Minecraft auth, account cache, session join, profile keys; `examples/auth_stub.rs` fakes all of them for tests |
| `crates/mc-client` | connection state machine, `Bot` API, `Handler` hooks, server ping |
| `crates/mcbot` | bare-bones CLI |
| `data/versions/*/packets.json` | packet ids from Mojang's data generator |
| `data/versions/*/blocks.json` | block states + per-state shapes/physics from the server jar |
| `data/versions/*/entities.json` | entity types, synced-data layouts, serializers, item names from the server jar |
| `data/versions/*/items.json` | per-item stack size, durability, equipment, fuel, remainders, component schemas from the server jar |
| `data/versions/*/physics.json` | attribute and mob-effect registries, movement block tags from the server jar |
| `tools/` | data fetch/codegen scripts and the real-server test harness |

## Development

```sh
cargo test --workspace
python3 tools/gen_packets.py               # after changing data/versions
python3 tools/gen_blocks.py                # -> crates/mc-data/src/generated.rs
python3 tools/gen_entities.py              # -> crates/mc-data/src/generated_entities.rs
python3 tools/gen_physics.py               # -> crates/mc-data/src/generated_physics.rs
python3 tools/gen_items.py                 # -> crates/mc-data/src/generated_items.rs
tools/fetch_reports.sh 26.3                # regenerate data for a version (needs a JDK)
tools/test_server.sh 26.3 25565            # run a vanilla offline test server
tools/test_all_versions.sh                 # join every supported version with a bot
tools/test_world.sh                        # world store check on every version (see STATS.md)
tools/test_entities.sh                     # entity/tab list/scoreboard check on every version
tools/test_physics.sh                      # movement courses vs vanilla numbers + server on every version
tools/test_path.sh                         # pathfinding course on every version
tools/test_inventory.sh                    # inventory/chest/furnace/crafting clicks on every version
```

Online mode without touching Mojang (everything local):

```sh
cargo build --release --all-targets
./target/release/examples/auth_stub --port 8650 --name Stubby &
export RUSTMINECRAFT_AUTH_BASE=http://127.0.0.1:8650 RUSTMINECRAFT_ACCOUNTS=$PWD/target/accounts.json
./target/release/mcbot login main          # approved automatically by the stub
AUTH_BASE=http://127.0.0.1:8650 ACCOUNT=main tools/test_all_versions.sh
```

The scripts need Java 21 for 1.21.x servers and Java 25 for 26.x servers
(`JAVA21=…`, `JAVA25=…`).
