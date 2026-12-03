//! Real-server check of inventories and containers (F7). Needs an
//! offline-mode server where `IV1` is an operator (tools/test_inventory.sh
//! sets that up):
//!
//!   cargo run --release -p mc-client --example inventory_check -- 127.0.0.1:25565
//!
//! The bot gets items with commands (including a damaged pickaxe and an
//! enchanted, renamed sword, whose component hashes 1.21.5+ servers check)
//! and places a chest, a furnace and a crafting table. It then clicks like
//! a player: splits, places, merges, shift-clicks armor and the shield,
//! swaps with number keys, drags, double-clicks, throws, crafts in the 2x2
//! grid and at the table, moves stacks into and out of the chest, and
//! smelts in the furnace. After every click the server must not correct
//! any slot the bot predicted (vanilla resends a slot only when the
//! client's idea of it is wrong), and reopening the chest at the end must
//! show exactly the inventory the bot believes it has.
//!
//! Prints `INVENTORY CHECK PASS` or `INVENTORY CHECK FAIL: ...` (exit 1).

use mc_client::protocol::item::ItemStack;
use mc_client::protocol::{BlockPos, ProtocolVersion};
use mc_client::{Bot, BotConfig, ClickType, Event, Handler, MenuKind};
use std::time::Duration;

/// Menu slots + cursor, as the bot believes them.
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    id: i32,
    slots: Vec<ItemStack>,
    carried: ItemStack,
}

fn snapshot(bot: &Bot) -> Snapshot {
    let inv = bot.inventory();
    Snapshot {
        id: inv.active_id(),
        slots: (0..inv.menu_len())
            .map(|i| inv.menu_slot(i).clone())
            .collect(),
        carried: inv.carried.clone(),
    }
}

/// Ok(Some(n)): done, wait n ticks before the next step; Ok(None): not
/// ready yet, run again next tick.
type Step = (
    &'static str,
    fn(&mut Checker, &mut Bot) -> Result<Option<u32>, String>,
);

struct Pending {
    step: &'static str,
    expect: Snapshot,
    /// Slots the server may legitimately update (crafting results, ...).
    allowed: Vec<i32>,
    check_at: u64,
    corrections: Vec<i32>,
}

struct Checker {
    at: usize,
    wait: u32,
    polls: u32,
    base: BlockPos,
    pending: Option<Pending>,
    /// Allowed server updates for the next verification.
    allow: Vec<i32>,
    clicks: u32,
    /// A slot remembered between steps.
    log_slot: i32,
    chest_before: Option<Snapshot>,
    player_before: Vec<ItemStack>,
    log: Vec<String>,
    failure: Option<String>,
    done: bool,
}

const SETTLE: u64 = 8;

impl Checker {
    fn fail(&mut self, msg: String) {
        if self.failure.is_none() {
            self.failure = Some(msg);
        }
    }

    fn chest(&self) -> BlockPos {
        BlockPos {
            x: self.base.x + 2,
            ..self.base
        }
    }
    fn furnace(&self) -> BlockPos {
        BlockPos {
            x: self.base.x - 2,
            ..self.base
        }
    }
    fn table(&self) -> BlockPos {
        BlockPos {
            z: self.base.z + 2,
            ..self.base
        }
    }

    /// Clicks, then expects the server to agree with the prediction.
    fn click(
        &mut self,
        bot: &mut Bot,
        slot: i32,
        button: i32,
        ty: ClickType,
    ) -> Result<(), String> {
        bot.click(slot, button, ty).map_err(|e| e.to_string())?;
        self.clicks += 1;
        Ok(())
    }

    fn verify_later(&mut self, bot: &Bot, step: &'static str) {
        self.pending = Some(Pending {
            step,
            expect: snapshot(bot),
            allowed: std::mem::take(&mut self.allow),
            check_at: bot.ticks() + SETTLE,
            corrections: Vec::new(),
        });
    }
}

fn id(bot: &Bot, name: &str) -> u32 {
    bot.items().id(name).unwrap_or(u32::MAX)
}

/// Active-menu slot holding `name` in `range`.
fn find(bot: &Bot, name: &str, range: std::ops::Range<usize>) -> Result<usize, String> {
    bot.inventory()
        .find_in(id(bot, name), range.clone())
        .ok_or_else(|| {
            let inv = bot.inventory();
            let have: Vec<String> = (0..inv.menu_len())
                .filter(|&i| !inv.menu_slot(i).is_empty())
                .map(|i| {
                    let s = inv.menu_slot(i);
                    format!("{i}:{}x{}", bot.item_name(s.item).unwrap_or("?"), s.count)
                })
                .collect();
            format!(
                "no {name} in slots {range:?} of menu {} ({:?}): {}",
                inv.active_id(),
                inv.active_kind(),
                have.join(" ")
            )
        })
}

fn count(bot: &Bot, name: &str) -> i32 {
    bot.inventory().count(id(bot, name))
}

fn expect(cond: bool, msg: impl FnOnce() -> String) -> Result<(), String> {
    if cond {
        Ok(())
    } else {
        Err(msg())
    }
}

fn first_empty(bot: &Bot, range: std::ops::Range<usize>) -> Result<usize, String> {
    range
        .clone()
        .find(|&i| bot.inventory().menu_slot(i).is_empty())
        .ok_or_else(|| format!("no empty slot in {range:?}"))
}

fn steps() -> Vec<Step> {
    vec![
        ("setup", |c, bot| {
            if bot.ticks() < 40 {
                return Ok(None);
            }
            let p = bot.position();
            c.base = BlockPos {
                x: p[0].floor() as i32,
                y: p[1].floor() as i32,
                z: p[2].floor() as i32,
            };
            let v = bot.version();
            let sword = if v >= ProtocolVersion::V1_21_5 {
                "diamond_sword[enchantments={\"minecraft:sharpness\":3},custom_name=\"Blade\",damage=7]"
            } else {
                "diamond_sword[enchantments={levels:{\"minecraft:sharpness\":3}},custom_name='\"Blade\"',damage=7]"
            };
            let (b, ch, fu, ta) = (c.base, c.chest(), c.furnace(), c.table());
            let cmds = [
                "gamemode survival".to_string(),
                "clear @s".into(),
                format!(
                    "fill {} {} {} {} {} {} air",
                    b.x - 3,
                    b.y,
                    b.z - 3,
                    b.x + 3,
                    b.y + 2,
                    b.z + 3
                ),
                format!("setblock {} {} {} chest", ch.x, ch.y, ch.z),
                format!("setblock {} {} {} furnace", fu.x, fu.y, fu.z),
                format!("setblock {} {} {} crafting_table", ta.x, ta.y, ta.z),
                "give @s stone 40".into(),
                "give @s oak_log 3".into(),
                "give @s diamond_helmet".into(),
                "give @s shield".into(),
                "give @s iron_pickaxe[damage=10]".into(),
                format!("give @s {sword}"),
                "give @s coal 8".into(),
                "give @s raw_iron 1".into(),
                "give @s dirt 20".into(),
            ];
            for cmd in cmds {
                bot.command(&cmd).map_err(|e| e.to_string())?;
            }
            Ok(Some(30))
        }),
        ("items arrived", |_c, bot| {
            for (n, k) in [("stone", 40), ("oak_log", 3), ("coal", 8), ("dirt", 20)] {
                if count(bot, n) != k {
                    return Ok(None);
                }
            }
            Ok(Some(5))
        }),
        ("split, place, merge", |c, bot| {
            let s = find(bot, "stone", 9..45)? as i32;
            let e = first_empty(bot, 9..36)? as i32;
            c.click(bot, s, 1, ClickType::Pickup)?; // half: 20
            c.click(bot, e, 1, ClickType::Pickup)?; // one down
            c.click(bot, e, 0, ClickType::Pickup)?; // rest onto it: 20
            c.click(bot, s, 1, ClickType::Pickup)?; // empty cursor: take 10 of 20
            c.click(bot, e, 0, ClickType::Pickup)?; // merge back: 30
            let inv = bot.inventory();
            expect(
                inv.menu_slot(e as usize).count == 30
                    && inv.menu_slot(s as usize).count == 10
                    && inv.carried.is_empty(),
                || format!("split/merge prediction: {:?}", snapshot(bot)),
            )?;
            c.verify_later(bot, "split, place, merge");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("shift-click armor and shield", |c, bot| {
            let h = find(bot, "diamond_helmet", 9..45)? as i32;
            c.click(bot, h, 0, ClickType::QuickMove)?;
            let sh = find(bot, "shield", 9..45)? as i32;
            c.click(bot, sh, 0, ClickType::QuickMove)?;
            let inv = bot.inventory();
            expect(
                inv.menu_slot(5).item == id(bot, "diamond_helmet")
                    && inv.offhand().item == id(bot, "shield"),
                || "helmet/shield not equipped".into(),
            )?;
            c.verify_later(bot, "shift-click armor and shield");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("number-key swap, throw", |c, bot| {
            let l = find(bot, "oak_log", 9..45)? as i32;
            c.click(bot, l, 4, ClickType::Swap)?; // with hotbar 5
            let d = find(bot, "dirt", 9..45)? as i32;
            c.click(bot, d, 0, ClickType::Throw)?; // drop one (killed next step)
            expect(count(bot, "dirt") == 19, || "throw".into())?;
            expect(bot.inventory().hotbar(4).item == id(bot, "oak_log"), || {
                "log not on hotbar 5".into()
            })?;
            c.verify_later(bot, "number-key swap, throw");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("drag and double click", |c, bot| {
            // the thrown dirt must not be picked up again
            bot.command("kill @e[type=item]")
                .map_err(|e| e.to_string())?;
            let d = find(bot, "dirt", 9..45)? as i32;
            c.click(bot, d, 0, ClickType::Pickup)?;
            let targets: Vec<i32> = (9..36)
                .filter(|&i| bot.inventory().menu_slot(i).is_empty())
                .take(3)
                .map(|i| i as i32)
                .collect();
            c.click(bot, -999, 0, ClickType::QuickCraft)?;
            for &t in &targets {
                c.click(bot, t, 1, ClickType::QuickCraft)?;
            }
            c.click(bot, -999, 2, ClickType::QuickCraft)?;
            expect(
                targets
                    .iter()
                    .all(|&t| bot.inventory().menu_slot(t as usize).count == 6)
                    && bot.inventory().carried.count == 1,
                || format!("drag: {:?}", snapshot(bot)),
            )?;
            // put the leftover down, then gather everything back
            c.click(bot, d, 0, ClickType::Pickup)?;
            c.click(bot, d, 0, ClickType::Pickup)?;
            c.click(bot, d, 0, ClickType::PickupAll)?;
            expect(bot.inventory().carried.count == 19, || {
                format!("double click gathered {}", bot.inventory().carried.count)
            })?;
            c.click(bot, d, 0, ClickType::Pickup)?;
            c.verify_later(bot, "drag and double click");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("move components (hashes)", |c, bot| {
            let sw = find(bot, "diamond_sword", 9..45)? as i32;
            let e = first_empty(bot, 9..36)? as i32;
            c.click(bot, sw, 0, ClickType::Pickup)?;
            c.click(bot, e, 0, ClickType::Pickup)?;
            let pk = find(bot, "iron_pickaxe", 9..45)? as i32;
            c.click(bot, pk, 0, ClickType::QuickMove)?;
            let sword = bot.inventory().menu_slot(e as usize).clone();
            expect(!sword.has_default_components(), || {
                "sword lost its components".into()
            })?;
            c.verify_later(bot, "move components (hashes)");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("2x2 crafting", |c, bot| {
            let l = find(bot, "oak_log", 9..45)? as i32;
            c.log_slot = l;
            c.click(bot, l, 1, ClickType::Pickup)?; // right click takes half (2 of 3)
            c.click(bot, 1, 1, ClickType::Pickup)?; // one into the grid
                                                    // The server answers with the crafting result (and a new state
                                                    // id): the next click waits for it, like a player would.
            c.allow = vec![0];
            c.verify_later(bot, "2x2 crafting: place");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("2x2 crafting: rest back", |c, bot| {
            let l = c.log_slot;
            c.click(bot, l, 0, ClickType::Pickup)?;
            c.verify_later(bot, "2x2 crafting: rest back");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("2x2 crafting: take", |c, bot| {
            if bot.inventory().menu_slot(0).item != id(bot, "oak_planks") {
                return Err(format!(
                    "no planks result: {:?}",
                    bot.inventory().menu_slot(0)
                ));
            }
            c.click(bot, 0, 0, ClickType::QuickMove)?;
            expect(count(bot, "oak_planks") == 4, || {
                format!("planks {}", count(bot, "oak_planks"))
            })?;
            c.allow = vec![0];
            c.verify_later(bot, "2x2 crafting: take");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("hotbar select and drop", |c, bot| {
            let d = find(bot, "dirt", 36..45)?;
            bot.select_hotbar((d - 36) as u8)
                .map_err(|e| e.to_string())?;
            bot.drop_held(false).map_err(|e| e.to_string())?;
            expect(count(bot, "dirt") == 18, || "drop_held".into())?;
            c.verify_later(bot, "hotbar select and drop");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("open chest", |c, bot| {
            bot.command("kill @e[type=item]")
                .map_err(|e| e.to_string())?;
            let p = c.chest();
            bot.use_block(p, 1).map_err(|e| e.to_string())?;
            Ok(Some(1))
        }),
        ("chest opened", |_c, bot| {
            match bot.inventory().window.as_ref() {
                Some(w) if w.kind == MenuKind::Generic { rows: 3 } && w.state_id != 0 => {
                    Ok(Some(3))
                }
                _ => Ok(None),
            }
        }),
        ("into and out of the chest", |c, bot| {
            let s = find(bot, "stone", 27..63)? as i32;
            c.click(bot, s, 0, ClickType::QuickMove)?;
            let d = find(bot, "dirt", 27..63)? as i32;
            c.click(bot, d, 0, ClickType::QuickMove)?;
            let co = find(bot, "coal", 27..63)? as i32;
            c.click(bot, co, 1, ClickType::Pickup)?; // half the coal
            c.click(bot, 13, 0, ClickType::Pickup)?; // into the chest middle
            let inv = bot.inventory();
            expect(
                inv.menu_slot(0).item == id(bot, "stone") && inv.menu_slot(13).count == 4,
                || format!("chest: {:?}", snapshot(bot)),
            )?;
            // dirt back out
            let back = find(bot, "dirt", 0..27)? as i32;
            c.click(bot, back, 0, ClickType::QuickMove)?;
            c.verify_later(bot, "into and out of the chest");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("close chest", |c, bot| {
            c.chest_before = Some(snapshot(bot));
            bot.close_window().map_err(|e| e.to_string())?;
            Ok(Some(5))
        }),
        ("open furnace", |c, bot| {
            bot.use_block(c.furnace(), 1).map_err(|e| e.to_string())?;
            Ok(Some(1))
        }),
        ("furnace opened", |_c, bot| {
            match bot.inventory().window.as_ref() {
                Some(w) if w.kind == MenuKind::Furnace && w.state_id != 0 => Ok(Some(3)),
                _ => Ok(None),
            }
        }),
        ("fuel and ore", |c, bot| {
            let co = find(bot, "coal", 3..39)? as i32;
            c.click(bot, co, 0, ClickType::QuickMove)?;
            let ore = find(bot, "raw_iron", 3..39)? as i32;
            c.click(bot, ore, 0, ClickType::Pickup)?;
            c.click(bot, 0, 0, ClickType::Pickup)?;
            let inv = bot.inventory();
            expect(
                inv.menu_slot(1).item == id(bot, "coal")
                    && inv.menu_slot(0).item == id(bot, "raw_iron"),
                || format!("furnace: {:?}", snapshot(bot)),
            )?;
            // the furnace burns: fuel and input change on the server
            c.allow = vec![0, 1, 2];
            c.verify_later(bot, "fuel and ore");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("smelted", |c, bot| {
            c.polls += 1;
            if c.polls > 400 {
                return Err("no iron ingot after 20 s".into());
            }
            if bot.inventory().menu_slot(2).item != id(bot, "iron_ingot") {
                return Ok(None);
            }
            c.click(bot, 2, 0, ClickType::QuickMove)?;
            expect(count(bot, "iron_ingot") == 1, || "ingot not taken".into())?;
            // the coal back out
            c.click(bot, 1, 0, ClickType::QuickMove)?;
            c.allow = vec![0, 1, 2];
            c.verify_later(bot, "smelted");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("open crafting table", |c, bot| {
            bot.close_window().map_err(|e| e.to_string())?;
            bot.use_block(c.table(), 1).map_err(|e| e.to_string())?;
            Ok(Some(1))
        }),
        ("table opened", |_c, bot| {
            match bot.inventory().window.as_ref() {
                Some(w) if w.kind == MenuKind::Crafting && w.state_id != 0 => Ok(Some(3)),
                _ => Ok(None),
            }
        }),
        ("sticks", |c, bot| {
            let p = find(bot, "oak_planks", 10..46)? as i32;
            c.click(bot, p, 0, ClickType::Pickup)?;
            c.log_slot = p;
            // One plank is already a recipe (a button): each grid change
            // gets a result update before the next click.
            c.click(bot, 2, 1, ClickType::Pickup)?;
            c.allow = vec![0];
            c.verify_later(bot, "sticks: first plank");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("sticks: second plank", |c, bot| {
            c.click(bot, 5, 1, ClickType::Pickup)?;
            c.allow = vec![0];
            c.verify_later(bot, "sticks: second plank");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("sticks: rest back", |c, bot| {
            let p = c.log_slot;
            c.click(bot, p, 0, ClickType::Pickup)?;
            c.verify_later(bot, "sticks: rest back");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("sticks: take", |c, bot| {
            if bot.inventory().menu_slot(0).item != id(bot, "stick") {
                return Err(format!(
                    "no stick result: {:?}",
                    bot.inventory().menu_slot(0)
                ));
            }
            c.click(bot, 0, 0, ClickType::Pickup)?;
            expect(bot.inventory().carried.count == 4, || {
                "sticks not on the cursor".into()
            })?;
            c.allow = vec![0];
            c.verify_later(bot, "sticks: take");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("sticks: put down", |c, bot| {
            let e = first_empty(bot, 10..37)? as i32;
            c.click(bot, e, 0, ClickType::Pickup)?;
            expect(
                count(bot, "stick") == 4 && count(bot, "oak_planks") == 2,
                || {
                    format!(
                        "sticks {} planks {}",
                        count(bot, "stick"),
                        count(bot, "oak_planks")
                    )
                },
            )?;
            c.verify_later(bot, "sticks: put down");
            Ok(Some(SETTLE as u32 + 2))
        }),
        ("reopen chest", |c, bot| {
            bot.close_window().map_err(|e| e.to_string())?;
            c.player_before = bot.inventory().slots.clone();
            bot.use_block(c.chest(), 1).map_err(|e| e.to_string())?;
            Ok(Some(1))
        }),
        ("chest content is what we think", |c, bot| {
            match bot.inventory().window.as_ref() {
                Some(w) if w.kind == MenuKind::Generic { rows: 3 } && w.state_id != 0 => {}
                _ => return Ok(None),
            }
            let before = c.chest_before.clone().ok_or("no chest snapshot")?;
            let now = snapshot(bot);
            // chest part must be as we left it
            for i in 0..27 {
                if before.slots[i] != now.slots[i] {
                    return Err(format!(
                        "chest slot {i}: {:?} now {:?}",
                        before.slots[i], now.slots[i]
                    ));
                }
            }
            Ok(Some(2))
        }),
        ("player inventory as the server sees it", |c, bot| {
            // The chest's container_set_content carries the server's view
            // of the main inventory and hotbar.
            let inv = bot.inventory();
            for i in 9..45 {
                if inv.slots[i] != c.player_before[i] {
                    return Err(format!(
                        "inventory slot {i}: we had {:?}, server has {:?}",
                        c.player_before[i], inv.slots[i]
                    ));
                }
            }
            let (stone, sticks) = (count(bot, "stone"), count(bot, "stick"));
            expect(stone == 10 && sticks == 4, || {
                format!("stone {stone} sticks {sticks}")
            })?;
            let sword = inv
                .find_in(id(bot, "diamond_sword"), 27..63)
                .ok_or("sword gone")?;
            expect(!inv.menu_slot(sword).has_default_components(), || {
                "sword components".into()
            })?;
            bot.close_window().map_err(|e| e.to_string())?;
            c.log.push(format!("{} clicks, no corrections", c.clicks));
            c.done = true;
            bot.disconnect();
            Ok(Some(1))
        }),
    ]
}

impl Handler for Checker {
    fn on_event(&mut self, bot: &mut Bot, ev: &Event) {
        if let Event::SlotChanged { container_id, slot } = ev {
            if let Some(p) = self.pending.as_mut() {
                if *container_id == p.expect.id && !p.allowed.contains(slot) {
                    p.corrections.push(*slot);
                }
            }
        }
        if let Event::InventoryLoaded { container_id } = ev {
            if let Some(p) = self.pending.as_mut() {
                if *container_id == p.expect.id {
                    p.corrections.push(-100);
                }
            }
        }
        let _ = bot;
    }

    fn on_tick(&mut self, bot: &mut Bot) {
        if self.failure.is_some() || self.done || !bot.is_spawned() {
            return;
        }
        if let Some(p) = &self.pending {
            if bot.ticks() >= p.check_at {
                let p = self.pending.take().unwrap();
                let now = snapshot(bot);
                if !p.corrections.is_empty() {
                    return self.fail(format!(
                        "{}: server corrected slots {:?}; predicted {:?} now {:?}",
                        p.step, p.corrections, p.expect, now
                    ));
                }
                let differs: Vec<usize> = (0..now.slots.len())
                    .filter(|&i| {
                        !p.allowed.contains(&(i as i32))
                            && p.expect.slots.get(i) != now.slots.get(i)
                    })
                    .collect();
                if p.expect.id != now.id || !differs.is_empty() || p.expect.carried != now.carried {
                    return self.fail(format!("{}: state changed at {differs:?}", p.step));
                }
                self.log.push(format!("{}: ok", p.step));
            } else {
                return;
            }
        }
        if self.wait > 0 {
            self.wait -= 1;
            return;
        }
        let steps = steps();
        let Some(&(name, f)) = steps.get(self.at) else {
            return;
        };
        match f(self, bot) {
            Ok(Some(n)) => {
                self.at += 1;
                self.wait = n;
                self.polls = 0;
            }
            Ok(None) => {
                self.polls += 1;
                if self.polls > 600 {
                    self.fail(format!("{name}: timed out"));
                }
            }
            Err(e) => self.fail(format!("{name}: {e}")),
        }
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
    let mut c = Checker {
        at: 0,
        wait: 0,
        polls: 0,
        base: BlockPos { x: 0, y: 0, z: 0 },
        pending: None,
        allow: Vec::new(),
        clicks: 0,
        log_slot: 0,
        chest_before: None,
        player_before: Vec::new(),
        log: Vec::new(),
        failure: None,
        done: false,
    };
    let mut cfg = BotConfig::new(host, port, "IV1");
    cfg.client_info.view_distance = 4;
    let res = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(120), mc_client::run(cfg, &mut c, None)).await
    });
    match res {
        Err(_) => c.fail("timed out".into()),
        Ok(Err(e)) if !c.done => c.fail(format!("connection ended: {e}")),
        _ => {}
    }
    for l in &c.log {
        println!("{l}");
    }
    let ok = match &c.failure {
        Some(f) => {
            println!("INVENTORY CHECK FAIL: {f}");
            false
        }
        None if c.done => {
            println!("INVENTORY CHECK PASS ({} checks)", c.log.len());
            true
        }
        None => {
            println!("INVENTORY CHECK FAIL: did not finish");
            false
        }
    };
    std::process::exit(if ok { 0 } else { 1 });
}
