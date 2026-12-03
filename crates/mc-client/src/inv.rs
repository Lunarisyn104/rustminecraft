//! Inventory and container packets (F7), and the bot's inventory API.

use crate::bot::Bot;
use crate::error::ClientError;
use crate::event::Event;
use crate::handler::Handler;
use crate::registry::Registries;
use mc_inventory::{
    read_container_id, write_container_id, ClickType, Ctx, Inventory, MenuKind, PropertySet,
    Recipes,
};
use mc_protocol::hash::RegistryNames;
use mc_protocol::item::ItemStack;
use mc_protocol::packets::GameMode;
use mc_protocol::schema::{Schema, Value};
use mc_protocol::{nbt, PlayCb, PlaySb, ProtocolVersion, Reader, UnsupportedPacket};

use std::sync::{Arc, Mutex, OnceLock, Weak};

type Res<T> = Result<T, ClientError>;

/// Recipe property sets and stonecutter inputs from `update_recipes`
/// (1.21.2+): what furnaces smelt, smithing inputs, brewing (26.3).
/// Identical sets (every bot on a server) are shared.
#[derive(Debug, Default, Clone)]
pub(crate) struct RecipeSets(Option<Arc<RecipeData>>);

#[derive(Debug, Default, PartialEq, Eq, Hash)]
struct RecipeData {
    sets: Vec<(PropertySet, Box<[u32]>)>,
    stonecutter: Box<[u32]>,
}

impl Recipes for RecipeSets {
    fn accepts(&self, set: PropertySet, item: u32) -> Option<bool> {
        let d = self.0.as_ref()?;
        if set == PropertySet::StonecutterInput {
            return Some(d.stonecutter.binary_search(&item).is_ok());
        }
        let (_, items) = d.sets.iter().find(|(s, _)| *s == set)?;
        Some(items.binary_search(&item).is_ok())
    }
}

/// One copy of each distinct recipe data set in the process.
fn intern(d: RecipeData) -> Arc<RecipeData> {
    static POOL: OnceLock<Mutex<Vec<Weak<RecipeData>>>> = OnceLock::new();
    let mut pool = POOL
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    pool.retain(|w| w.strong_count() > 0);
    if let Some(a) = pool.iter().filter_map(Weak::upgrade).find(|a| **a == d) {
        return a;
    }
    let a = Arc::new(d);
    pool.push(Arc::downgrade(&a));
    a
}

impl RecipeSets {
    fn decode(r: &mut Reader, s: Schema) -> mc_protocol::Result<Self> {
        let mut out = RecipeData::default();
        for _ in 0..r.len_prefix(2)? {
            let key = r.str()?;
            let mut items = Vec::with_capacity(r.remaining().min(4096));
            for _ in 0..r.len_prefix(1)? {
                items.push(r.var_i32()? as u32);
            }
            items.sort_unstable();
            items.dedup();
            if let Some(set) = PropertySet::from_name(key) {
                out.sets.push((set, items.into()));
            }
        }
        // Stonecutter: (ingredient holder set, option display) entries.
        let display = s.codec("slot_display");
        let mut stone = Vec::new();
        for _ in 0..r.len_prefix(2)? {
            match r.var_i32()? {
                0 => {
                    r.str()?; // a tag: not resolved here
                }
                n => {
                    for _ in 0..n - 1 {
                        stone.push(r.var_i32()? as u32);
                    }
                }
            }
            match display {
                Some(d) => d.skip(r)?,
                None => break,
            }
        }
        stone.sort_unstable();
        stone.dedup();
        out.stonecutter = stone.into();
        out.sets.sort_by_key(|(k, _)| *k as u8);
        Ok(RecipeSets(Some(intern(out))))
    }
}

/// A villager's trades (`merchant_offers`).
#[derive(Debug, Clone)]
pub struct MerchantOffers {
    pub container_id: i32,
    /// One value per offer: `[cost A, result, optional cost B, out of
    /// stock, uses, max uses, xp, special price, price multiplier, demand]`
    /// (see `MerchantOffer.STREAM_CODEC`).
    pub offers: Vec<Value>,
    pub villager_level: i32,
    pub villager_xp: i32,
    pub show_progress: bool,
    pub can_restock: bool,
}

/// Registry names for component hashing (enchantments by name).
struct Names<'a>(&'a Registries);

impl RegistryNames for Names<'_> {
    fn entry_name(&self, registry: &str, id: u32) -> Option<String> {
        let n = self.0.name(&format!("minecraft:{registry}"), id as i32)?;
        Some(if n.contains(':') {
            n.to_owned()
        } else {
            format!("minecraft:{n}")
        })
    }
}

/// Per-bot inventory state.
#[derive(Debug, Default)]
pub(crate) struct InvState {
    pub inv: Inventory,
    pub recipes: RecipeSets,
    pub merchant: Option<Box<MerchantOffers>>,
    /// Block-interaction sequence number.
    pub sequence: i32,
}

fn read_item(r: &mut Reader, s: Schema) -> mc_protocol::Result<ItemStack> {
    ItemStack::decode(r, s)
}

/// Inventory packets; returns whether `k` was one.
pub(crate) fn inventory_packet<H: Handler + ?Sized>(
    bot: &mut Bot,
    h: &mut H,
    k: PlayCb,
    r: &mut Reader,
) -> Res<bool> {
    let v = bot.version;
    let s = Schema::of(v);
    match k {
        PlayCb::OpenScreen => {
            let id = r.var_i32()?;
            let ty = r.var_i32()?;
            let title = nbt::read(r).ok().flatten();
            let kind = mc_data::Items::of(v)
                .menu_name(ty as u32)
                .and_then(MenuKind::from_name);
            match kind {
                Some(kind) => bot.invs.inv.open(id, kind, Some(ty as u32), title),
                None => bot.invs.inv.close(),
            }
            bot.invs.merchant = None;
            h.on_event(bot, &Event::WindowOpened { id, kind });
        }
        PlayCb::HorseScreenOpen | PlayCb::MountScreenOpen => {
            let id = read_container_id(r, v)?;
            let columns = r.var_i32()?.clamp(0, 30);
            let _entity = r.i32()?;
            let kind = MenuKind::Mount {
                slots: 2 + columns as u8 * 3,
            };
            bot.invs.inv.open(id, kind, None, None);
            h.on_event(
                bot,
                &Event::WindowOpened {
                    id,
                    kind: Some(kind),
                },
            );
        }
        PlayCb::ContainerClose => {
            let id = read_container_id(r, v)?;
            if bot.invs.inv.active_id() == id {
                bot.invs.inv.close();
            }
            h.on_event(bot, &Event::WindowClosed { id });
        }
        PlayCb::ContainerSetContent => {
            let id = read_container_id(r, v)?;
            let state = r.var_i32()?;
            let n = r.len_prefix(1)?;
            let mut items = Vec::with_capacity(n.min(256));
            for _ in 0..n {
                items.push(read_item(r, s)?);
            }
            let carried = read_item(r, s)?;
            bot.invs.inv.set_content(id, state, items, carried);
            h.on_event(bot, &Event::InventoryLoaded { container_id: id });
        }
        PlayCb::ContainerSetSlot => {
            let id = read_container_id(r, v)?;
            let state = r.var_i32()?;
            let slot = r.i16()? as i32;
            let item = read_item(r, s)?;
            bot.invs.inv.set_slot(id, state, slot, item);
            h.on_event(
                bot,
                &Event::SlotChanged {
                    container_id: id,
                    slot,
                },
            );
        }
        PlayCb::SetCursorItem => {
            bot.invs.inv.carried = read_item(r, s)?;
            h.on_event(
                bot,
                &Event::SlotChanged {
                    container_id: bot.invs.inv.active_id(),
                    slot: -1,
                },
            );
        }
        PlayCb::SetPlayerInventory => {
            let slot = r.var_i32()?;
            let item = read_item(r, s)?;
            bot.invs.inv.set_player_inventory(slot, item);
            if let Some(m) = mc_inventory::inventory_to_menu(slot.max(0) as usize) {
                h.on_event(
                    bot,
                    &Event::SlotChanged {
                        container_id: 0,
                        slot: m as i32,
                    },
                );
            }
        }
        // 1.21.1 calls the clientbound held-slot packet set_carried_item.
        PlayCb::SetHeldSlot | PlayCb::SetCarriedItem => {
            let slot = if v <= ProtocolVersion::V1_21_1 {
                r.i8()? as i32
            } else {
                r.var_i32()?
            };
            if (0..9).contains(&slot) {
                bot.invs.inv.selected = slot as u8;
                h.on_event(bot, &Event::HeldSlotChanged { slot: slot as u8 });
            }
        }
        PlayCb::ContainerSetData => {
            let id = read_container_id(r, v)?;
            let property = r.i16()? as usize;
            let value = r.i16()? as i32;
            bot.invs.inv.set_data(id, property, value);
            h.on_event(
                bot,
                &Event::WindowDataChanged {
                    id,
                    property,
                    value,
                },
            );
        }
        PlayCb::MerchantOffers => {
            let id = r.var_i32()?;
            let offers = match s.codec("merchant_offers") {
                Some(c) => match c.read(r)? {
                    Value::List(l) => l,
                    _ => Vec::new(),
                },
                None => return Ok(true),
            };
            bot.invs.merchant = Some(Box::new(MerchantOffers {
                container_id: id,
                offers,
                villager_level: r.var_i32()?,
                villager_xp: r.var_i32()?,
                show_progress: r.bool()?,
                can_restock: r.bool()?,
            }));
            h.on_event(bot, &Event::MerchantOffers { id });
        }
        PlayCb::UpdateRecipes if v > ProtocolVersion::V1_21_1 => {
            bot.invs.recipes = RecipeSets::decode(r, s)?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

// Player-action ids (`ServerboundPlayerActionPacket.Action`) up to 26.2;
// 26.3 inserts CHANGE_DESTROY_DIRECTION at 1.
const DROP_ALL_ITEMS: i32 = 3;
const DROP_ITEM: i32 = 4;
const SWAP_ITEM_WITH_OFFHAND: i32 = 6;

fn action_id(v: ProtocolVersion, action: i32) -> i32 {
    if v >= ProtocolVersion::V26_3 && action >= 1 {
        action + 1
    } else {
        action
    }
}

impl Bot {
    /// The player's inventory, cursor stack and open container.
    pub fn inventory(&self) -> &Inventory {
        &self.invs.inv
    }

    /// The stack in the main hand.
    pub fn held_item(&self) -> &ItemStack {
        self.invs.inv.held()
    }

    /// The item registry of the connected version (names, stack sizes,
    /// equipment slots, fuels).
    pub fn items(&self) -> mc_data::Items {
        mc_data::Items::of(self.version)
    }

    /// Name of an item id (`diamond_sword`).
    pub fn item_name(&self, id: u32) -> Option<&'static str> {
        self.items().name(id)
    }

    /// The trades of the open villager screen.
    pub fn merchant_offers(&self) -> Option<&MerchantOffers> {
        self.invs.merchant.as_deref()
    }

    /// Select a hotbar slot (0..9).
    pub fn select_hotbar(&mut self, slot: u8) -> Result<(), UnsupportedPacket> {
        let slot = slot.min(8);
        self.invs.inv.selected = slot;
        self.send_play(PlaySb::SetCarriedItem, |w| {
            w.i16(slot as i16);
        })
    }

    fn click_ctx<R>(&mut self, f: impl FnOnce(&mut Inventory, &Ctx) -> R) -> R {
        let mut ctx = Ctx::new(self.version, &self.invs.recipes);
        ctx.creative = self.player.game_mode == GameMode::Creative;
        ctx.selected = self.invs.inv.selected;
        f(&mut self.invs.inv, &ctx)
    }

    /// Click a slot of the open menu (the player inventory when none is
    /// open), exactly like the vanilla client: the result is predicted
    /// locally and the changed slots go to the server, which corrects
    /// anything it disagrees with. `slot` -999 is outside the window.
    pub fn click(
        &mut self,
        slot: i32,
        button: i32,
        ty: ClickType,
    ) -> Result<(), UnsupportedPacket> {
        // Vanilla's state ids only reach the server once it knows the menu.
        let click = self.click_ctx(|inv, ctx| inv.click(ctx, slot, button, ty));
        let v = self.version;
        let regs = self.registries.clone();
        self.out.send(v, PlaySb::ContainerClick, |w| {
            click.encode(w, v, &Names(&regs))
        })
    }

    /// Left click.
    pub fn left_click(&mut self, slot: i32) -> Result<(), UnsupportedPacket> {
        self.click(slot, 0, ClickType::Pickup)
    }

    /// Right click.
    pub fn right_click(&mut self, slot: i32) -> Result<(), UnsupportedPacket> {
        self.click(slot, 1, ClickType::Pickup)
    }

    /// Shift-click.
    pub fn quick_move(&mut self, slot: i32) -> Result<(), UnsupportedPacket> {
        self.click(slot, 0, ClickType::QuickMove)
    }

    /// Swap a menu slot with a hotbar slot (0..9) or the offhand (40).
    pub fn swap_with_hotbar(&mut self, slot: i32, hotbar: i32) -> Result<(), UnsupportedPacket> {
        self.click(slot, hotbar, ClickType::Swap)
    }

    /// Drop one item (or the whole stack) from a menu slot.
    pub fn drop_slot(&mut self, slot: i32, all: bool) -> Result<(), UnsupportedPacket> {
        self.click(slot, all as i32, ClickType::Throw)
    }

    /// Move a whole stack between two menu slots with clicks (pick up,
    /// put down, put back whatever was there).
    pub fn move_slot(&mut self, from: i32, to: i32) -> Result<(), UnsupportedPacket> {
        if !self.invs.inv.carried.is_empty() {
            self.click(-999, 0, ClickType::Pickup)?;
        }
        self.left_click(from)?;
        self.left_click(to)?;
        if !self.invs.inv.carried.is_empty() {
            self.left_click(from)?;
        }
        Ok(())
    }

    /// Drag the cursor stack over `slots`: `kind` 0 splits evenly, 1 one
    /// each, 2 full stacks (creative).
    pub fn drag(&mut self, kind: i32, slots: &[i32]) -> Result<(), UnsupportedPacket> {
        self.click(-999, kind << 2, ClickType::QuickCraft)?;
        for &s in slots {
            self.click(s, (kind << 2) | 1, ClickType::QuickCraft)?;
        }
        self.click(-999, (kind << 2) | 2, ClickType::QuickCraft)
    }

    /// Close the open container (or the inventory screen).
    pub fn close_window(&mut self) -> Result<(), UnsupportedPacket> {
        let id = self.invs.inv.active_id();
        self.invs.inv.close();
        self.invs.merchant = None;
        let v = self.version;
        self.out
            .send(v, PlaySb::ContainerClose, |w| write_container_id(w, v, id))
    }

    /// Drop one item (or the stack) from the main hand (`Q`).
    pub fn drop_held(&mut self, all: bool) -> Result<(), UnsupportedPacket> {
        let sel = 36 + self.invs.inv.selected as usize;
        let held = &mut self.invs.inv.slots[sel];
        if !held.is_empty() {
            *held = if all {
                ItemStack::EMPTY
            } else {
                held.with_count(held.count - 1)
            };
        }
        self.player_action(if all { DROP_ALL_ITEMS } else { DROP_ITEM })
    }

    /// Swap the main hand and offhand stacks (`F`).
    pub fn swap_hands(&mut self) -> Result<(), UnsupportedPacket> {
        self.player_action(SWAP_ITEM_WITH_OFFHAND)
    }

    fn player_action(&mut self, action: i32) -> Result<(), UnsupportedPacket> {
        let id = action_id(self.version, action);
        self.send_play(PlaySb::PlayerAction, |w| {
            w.var_i32(id).i64(0).u8(0).var_i32(0);
        })
    }

    /// Creative mode: put a stack in an inventory-menu slot (-1 drops it).
    pub fn creative_set_slot(
        &mut self,
        slot: i16,
        stack: ItemStack,
    ) -> Result<(), UnsupportedPacket> {
        let v = self.version;
        let s = Schema::of(v);
        if (0..46).contains(&slot) {
            self.invs.inv.slots[slot as usize] = stack.clone();
        }
        self.out.send(v, PlaySb::SetCreativeModeSlot, |w| {
            w.i16(slot);
            if v >= ProtocolVersion::V1_21_5 {
                // Cannot fail for stacks whose patch decoded.
                let _ = stack.encode_delimited(w, s);
            } else {
                stack.encode(w);
            }
        })
    }

    /// Press a menu button: enchantment option (0..3), stonecutter or loom
    /// recipe index, lectern page turn (1, 2) / take book (3).
    pub fn container_button(&mut self, button: i32) -> Result<(), UnsupportedPacket> {
        let id = self.invs.inv.active_id();
        self.send_play(PlaySb::ContainerButtonClick, |w| {
            w.var_i32(id).var_i32(button);
        })
    }

    /// Fill the crafting grid from the recipe book: 1.21.2+ take a
    /// recipe display id (`recipe_book_add`), 1.21.1 a recipe name.
    pub fn place_recipe(
        &mut self,
        recipe: RecipeRef<'_>,
        all: bool,
    ) -> Result<(), UnsupportedPacket> {
        let v = self.version;
        let id = self.invs.inv.active_id();
        self.out.send(v, PlaySb::PlaceRecipe, |w| {
            write_container_id(w, v, id);
            match recipe {
                RecipeRef::Display(d) => {
                    w.var_i32(d);
                }
                RecipeRef::Name(n) => {
                    w.str(n);
                }
            }
            w.bool(all);
        })
    }

    /// Anvil: set the new name.
    pub fn rename_item(&mut self, name: &str) -> Result<(), UnsupportedPacket> {
        self.send_play(PlaySb::RenameItem, |w| {
            w.str(name);
        })
    }

    /// Right-click a block face with the main hand (`use_item_on`): opens
    /// containers, crafting tables, furnaces, ... The server checks reach.
    /// `face`: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
    pub fn use_block(
        &mut self,
        pos: mc_protocol::BlockPos,
        face: u8,
    ) -> Result<(), UnsupportedPacket> {
        let v = self.version;
        self.invs.sequence += 1;
        let seq = self.invs.sequence;
        let c = match face {
            0 => [0.5, 0.0, 0.5],
            1 => [0.5, 1.0, 0.5],
            2 => [0.5, 0.5, 0.0],
            3 => [0.5, 0.5, 1.0],
            4 => [0.0, 0.5, 0.5],
            _ => [1.0, 0.5, 0.5],
        };
        self.out.send(v, PlaySb::UseItemOn, |w| {
            w.var_i32(0).position(pos).var_i32(face as i32);
            w.f32(c[0]).f32(c[1]).f32(c[2]).bool(false);
            if v > ProtocolVersion::V1_21_1 {
                w.bool(false); // world border hit
            }
            w.var_i32(seq);
        })
    }

    /// Villager screen: pick a trade (fills the payment slots).
    pub fn select_trade(&mut self, index: i32) -> Result<(), UnsupportedPacket> {
        self.send_play(PlaySb::SelectTrade, |w| {
            w.var_i32(index);
        })
    }
}

/// A recipe for [`Bot::place_recipe`].
#[derive(Clone, Copy, Debug)]
pub enum RecipeRef<'a> {
    /// 1.21.2+: recipe display id.
    Display(i32),
    /// 1.21.1: recipe name (`minecraft:oak_planks`).
    Name(&'a str),
}
