//! Player inventory and container menus for Minecraft 1.21 – 26.3
//! (protocol 767–777).
//!
//! * [`Inventory`]: the player's 46 inventory-menu slots, the cursor
//!   (carried) stack, the selected hotbar slot and the open container
//!   ([`Window`]), kept in step with the server's `container_set_content`,
//!   `container_set_slot`, `set_cursor_item`, `set_player_inventory` and
//!   `container_set_data` packets.
//! * [`Inventory::click`]: vanilla click semantics (pickup, quick move,
//!   swap, clone, throw, drag, pickup-all) for every menu type, predicted
//!   locally like the vanilla client and returned as the
//!   `container_click` packet to send ([`Click`]).
//!
//! Item data (stack sizes, equipment slots, fuels, brewing items) comes
//! from [`mc_data::Items`]; recipe-dependent slot rules (what a furnace
//! smelts, smithing inputs, stonecutter inputs, 26.3 brewing) come from the
//! server's recipe property sets through [`Recipes`].

pub mod click;
pub mod menu;
#[cfg(test)]
mod tests;

pub use click::{ClickType, DragState};
pub use menu::{Loc, MenuKind};

use mc_data::{EquipSlot, Items};
use mc_protocol::hash::{write_hashed_stack, RegistryNames};
use mc_protocol::item::ItemStack;
use mc_protocol::nbt::Tag;
use mc_protocol::schema::Schema;
use mc_protocol::{ProtocolVersion, Reader, Result, Writer};

/// Recipe property sets (`update_recipes`, 1.21.2+), plus the stonecutter's
/// input list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PropertySet {
    FurnaceInput,
    BlastFurnaceInput,
    SmokerInput,
    SmithingTemplate,
    SmithingBase,
    SmithingAddition,
    /// 26.3 brewing bottles.
    BrewingInput,
    /// 26.3 brewing ingredients.
    BrewingReagent,
    StonecutterInput,
}

impl PropertySet {
    /// By `recipe_property_set` registry name.
    pub fn from_name(name: &str) -> Option<PropertySet> {
        Some(match name.strip_prefix("minecraft:").unwrap_or(name) {
            "furnace_input" => PropertySet::FurnaceInput,
            "blast_furnace_input" => PropertySet::BlastFurnaceInput,
            "smoker_input" => PropertySet::SmokerInput,
            "smithing_template" => PropertySet::SmithingTemplate,
            "smithing_base" => PropertySet::SmithingBase,
            "smithing_addition" => PropertySet::SmithingAddition,
            "brewing_input" => PropertySet::BrewingInput,
            "brewing_reagent" => PropertySet::BrewingReagent,
            _ => return None,
        })
    }
}

/// What the server told about recipes.
pub trait Recipes {
    /// Whether `item` is in the set; `None` if the set is not known (1.21.1
    /// sends whole recipes instead of property sets).
    fn accepts(&self, set: PropertySet, item: u32) -> Option<bool>;
}

/// No recipe knowledge.
pub struct NoRecipes;

impl Recipes for NoRecipes {
    fn accepts(&self, _: PropertySet, _: u32) -> Option<bool> {
        None
    }
}

/// Everything a click needs to know besides the slots.
pub struct Ctx<'a> {
    pub schema: Schema,
    pub items: Items,
    pub recipes: &'a dyn Recipes,
    /// Creative mode (clone clicks, creative drags).
    pub creative: bool,
    /// Selected hotbar slot (0..9).
    pub selected: u8,
}

impl<'a> Ctx<'a> {
    pub fn new(version: ProtocolVersion, recipes: &'a dyn Recipes) -> Self {
        Ctx {
            schema: Schema::of(version),
            items: Items::of(version),
            recipes,
            creative: false,
            selected: 0,
        }
    }

    fn patched_int(&self, s: &ItemStack, name: &str) -> Option<i64> {
        if s.has_default_components() {
            return None;
        }
        s.component(self.schema, name)??.as_i64()
    }

    /// Max stack size: a `max_stack_size` component, else the item's.
    pub fn max_stack(&self, s: &ItemStack) -> i32 {
        self.patched_int(s, "max_stack_size")
            .map_or_else(|| self.items.max_stack(s.item), |v| v as i32)
    }

    /// Damageable and damaged (such stacks do not stack).
    pub fn is_damaged(&self, s: &ItemStack) -> bool {
        let max = self
            .patched_int(s, "max_damage")
            .unwrap_or_else(|| self.items.max_damage(s.item) as i64);
        max > 0 && self.patched_int(s, "damage").unwrap_or(0) > 0
    }

    pub fn equip_slot(&self, s: &ItemStack) -> EquipSlot {
        self.items.equip_slot(s.item)
    }

    /// The patch sets this component.
    pub fn has_component(&self, s: &ItemStack, name: &str) -> bool {
        matches!(s.component(self.schema, name), Some(Some(_)))
    }

    pub fn accepts(&self, set: PropertySet, item: u32) -> Option<bool> {
        self.recipes.accepts(set, item)
    }
}

/// Inventory-menu slot (0..46) of a player `Inventory` index: 0..9
/// hotbar, 9..36 main, 36..40 armor (feet first), 40 offhand.
pub fn inventory_to_menu(inv: usize) -> Option<usize> {
    Some(match inv {
        0..=8 => 36 + inv,
        9..=35 => inv,
        36..=39 => 8 - (inv - 36),
        40 => 45,
        _ => return None,
    })
}

/// An open container screen.
#[derive(Clone, Debug)]
pub struct Window {
    pub id: i32,
    pub kind: MenuKind,
    /// `minecraft:menu` registry id (`None` for mount screens).
    pub menu_type: Option<u32>,
    pub title: Option<Tag>,
    /// The container's own slots (see [`MenuKind::loc`]).
    pub slots: Vec<ItemStack>,
    pub state_id: i32,
    /// `container_set_data` properties (furnace progress, enchantment
    /// costs, crafter disabled slots, ...).
    pub data: Vec<i32>,
}

/// The player's inventory, cursor and open container.
#[derive(Clone, Debug)]
pub struct Inventory {
    /// Inventory-menu layout: 0 crafting result, 1..5 crafting grid, 5..9
    /// armor (head..feet), 9..36 main, 36..45 hotbar, 45 offhand.
    pub slots: Vec<ItemStack>,
    /// State id of the inventory menu.
    pub state_id: i32,
    /// Selected hotbar slot, 0..9.
    pub selected: u8,
    /// The stack on the cursor.
    pub carried: ItemStack,
    pub window: Option<Window>,
    drag: DragState,
}

impl Default for Inventory {
    fn default() -> Self {
        Self::new()
    }
}

/// A click to send (`container_click`).
#[derive(Clone, Debug, PartialEq)]
pub struct Click {
    pub container_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub button: i8,
    pub ty: ClickType,
    /// Menu slots whose stack changed, with their new stacks.
    pub changed: Vec<(i16, ItemStack)>,
    pub carried: ItemStack,
}

impl Click {
    /// Payload of `container_click` (after the packet id).
    pub fn encode(&self, w: &mut Writer, v: ProtocolVersion, names: &dyn RegistryNames) {
        let s = Schema::of(v);
        write_container_id(w, v, self.container_id);
        w.var_i32(self.state_id);
        w.i16(self.slot);
        w.i8(self.button);
        w.var_i32(self.ty as i32);
        w.var_i32(self.changed.len() as i32);
        let hashed = v >= ProtocolVersion::V1_21_5;
        let stack = |w: &mut Writer, st: &ItemStack| {
            if hashed {
                write_hashed_stack(w, st, s, names)
            } else {
                st.encode(w)
            }
        };
        for (slot, st) in &self.changed {
            w.i16(*slot);
            stack(w, st);
        }
        stack(w, &self.carried);
    }
}

/// Container ids are a byte in 1.21.1 and a VarInt from 1.21.2.
pub fn read_container_id(r: &mut Reader, v: ProtocolVersion) -> Result<i32> {
    if v <= ProtocolVersion::V1_21_1 {
        Ok(r.i8()? as i32)
    } else {
        r.var_i32()
    }
}

pub fn write_container_id(w: &mut Writer, v: ProtocolVersion, id: i32) {
    if v <= ProtocolVersion::V1_21_1 {
        w.i8(id as i8);
    } else {
        w.var_i32(id);
    }
}

impl Inventory {
    pub fn new() -> Self {
        Self {
            slots: vec![ItemStack::EMPTY; 46],
            state_id: 0,
            selected: 0,
            carried: ItemStack::EMPTY,
            window: None,
            drag: DragState::default(),
        }
    }

    // ------------------------------------------------------------ queries

    /// Hotbar slot `i` (0..9).
    pub fn hotbar(&self, i: usize) -> &ItemStack {
        &self.slots[36 + i.min(8)]
    }

    /// The stack in the main hand.
    pub fn held(&self) -> &ItemStack {
        self.hotbar(self.selected as usize)
    }

    pub fn offhand(&self) -> &ItemStack {
        &self.slots[45]
    }

    /// Worn armor (`Head`, `Chest`, `Legs`, `Feet`).
    pub fn armor(&self, slot: EquipSlot) -> &ItemStack {
        match slot {
            EquipSlot::Head => &self.slots[5],
            EquipSlot::Chest => &self.slots[6],
            EquipSlot::Legs => &self.slots[7],
            EquipSlot::Feet => &self.slots[8],
            EquipSlot::OffHand => &self.slots[45],
            _ => self.held(),
        }
    }

    /// By player `Inventory` index (0..9 hotbar, 9..36 main, 36..40 armor,
    /// 40 offhand).
    pub fn inventory_slot(&self, inv: usize) -> &ItemStack {
        inventory_to_menu(inv).map_or(&ItemStack::EMPTY, |m| &self.slots[m])
    }

    /// Id of the menu clicks go to: the open window, else 0.
    pub fn active_id(&self) -> i32 {
        self.window.as_ref().map_or(0, |w| w.id)
    }

    pub fn active_kind(&self) -> MenuKind {
        self.window.as_ref().map_or(MenuKind::Inventory, |w| w.kind)
    }

    /// Slot `i` of the active menu.
    pub fn menu_slot(&self, i: usize) -> &ItemStack {
        let kind = self.active_kind();
        match kind.loc(i) {
            Some(Loc::Player(p)) => &self.slots[p],
            Some(Loc::Container(c)) => self
                .window
                .as_ref()
                .and_then(|w| w.slots.get(c))
                .unwrap_or(&ItemStack::EMPTY),
            None => &ItemStack::EMPTY,
        }
    }

    /// Slots of the active menu.
    pub fn menu_len(&self) -> usize {
        self.active_kind().slot_count()
    }

    /// First active-menu slot in `range` holding `item`.
    pub fn find_in(&self, item: u32, range: std::ops::Range<usize>) -> Option<usize> {
        range.take_while(|&i| i < self.menu_len()).find(|&i| {
            let s = self.menu_slot(i);
            !s.is_empty() && s.item == item
        })
    }

    /// Total count of `item` in the main inventory and hotbar.
    pub fn count(&self, item: u32) -> i32 {
        self.slots[9..45]
            .iter()
            .chain(std::iter::once(&self.slots[45]))
            .filter(|s| !s.is_empty() && s.item == item)
            .map(|s| s.count)
            .sum()
    }

    /// Bytes owned on the heap (stack patches, slot vectors).
    pub fn heap_size(&self) -> usize {
        let stacks = |v: &[ItemStack]| -> usize {
            std::mem::size_of_val(v) + v.iter().map(ItemStack::heap_size).sum::<usize>()
        };
        stacks(&self.slots)
            + self.carried.heap_size()
            + self.window.as_ref().map_or(0, |w| {
                std::mem::size_of::<Window>() + stacks(&w.slots) + w.data.len() * 4
            })
    }

    // ------------------------------------------------------------ server updates

    /// `open_screen`.
    pub fn open(&mut self, id: i32, kind: MenuKind, menu_type: Option<u32>, title: Option<Tag>) {
        self.window = Some(Window {
            id,
            kind,
            menu_type,
            title,
            slots: vec![ItemStack::EMPTY; kind.container_slots()],
            state_id: 0,
            data: Vec::new(),
        });
        self.drag = DragState::default();
    }

    /// `container_close` from the server, or closing it ourselves. The
    /// crafting grid and cursor are given back by the server.
    pub fn close(&mut self) {
        self.window = None;
        self.drag = DragState::default();
    }

    fn set_menu_slot(&mut self, id: i32, i: usize, s: ItemStack) {
        if id == 0 {
            if let Some(x) = self.slots.get_mut(i) {
                *x = s;
            }
            return;
        }
        let Some(w) = self.window.as_mut().filter(|w| w.id == id) else {
            return;
        };
        match w.kind.loc(i) {
            Some(Loc::Player(p)) => self.slots[p] = s,
            Some(Loc::Container(c)) => w.slots[c] = s,
            None => {}
        }
    }

    fn set_state_id(&mut self, id: i32, state: i32) {
        if id == 0 {
            self.state_id = state;
        } else if let Some(w) = self.window.as_mut().filter(|w| w.id == id) {
            w.state_id = state;
        }
    }

    /// `container_set_content`.
    pub fn set_content(&mut self, id: i32, state: i32, items: Vec<ItemStack>, carried: ItemStack) {
        if id != 0 && self.window.as_ref().is_none_or(|w| w.id != id) {
            return;
        }
        for (i, s) in items.into_iter().enumerate() {
            self.set_menu_slot(id, i, s);
        }
        self.set_state_id(id, state);
        self.carried = carried;
    }

    /// `container_set_slot`: id -1 sets the cursor (1.21.1), -2 a player
    /// `Inventory` index.
    pub fn set_slot(&mut self, id: i32, state: i32, slot: i32, s: ItemStack) {
        match id {
            -1 => self.carried = s,
            -2 => self.set_player_inventory(slot, s),
            _ => {
                if slot >= 0 {
                    self.set_menu_slot(id, slot as usize, s);
                    self.set_state_id(id, state);
                }
            }
        }
    }

    /// `set_player_inventory` (1.21.2+): by `Inventory` index.
    pub fn set_player_inventory(&mut self, inv: i32, s: ItemStack) {
        if let Some(m) = inventory_to_menu(inv as usize) {
            self.slots[m] = s;
        }
    }

    /// `container_set_data`.
    pub fn set_data(&mut self, id: i32, prop: usize, value: i32) {
        if let Some(w) = self.window.as_mut().filter(|w| w.id == id) {
            if prop < 64 {
                if w.data.len() <= prop {
                    w.data.resize(prop + 1, 0);
                }
                w.data[prop] = value;
            }
        }
    }

    // ------------------------------------------------------------ clicks

    /// Click in the active menu: applies vanilla's logic locally and
    /// returns the packet that tells the server.
    pub fn click(&mut self, ctx: &Ctx, slot: i32, button: i32, ty: ClickType) -> Click {
        let kind = self.active_kind();
        let id = self.active_id();
        let before: Vec<ItemStack> = (0..kind.slot_count())
            .map(|i| self.menu_slot(i).clone())
            .collect();
        let state_id = match &self.window {
            Some(w) => w.state_id,
            None => self.state_id,
        };
        let mut ctx2 = Ctx {
            schema: ctx.schema,
            items: ctx.items,
            recipes: ctx.recipes,
            creative: ctx.creative,
            selected: self.selected,
        };
        ctx2.selected = self.selected;
        let mut container = self
            .window
            .as_mut()
            .map(|w| std::mem::take(&mut w.slots))
            .unwrap_or_default();
        let data = self
            .window
            .as_ref()
            .map(|w| w.data.clone())
            .unwrap_or_default();
        let mut sim = click::Sim {
            kind,
            container: &mut container,
            player: &mut self.slots,
            carried: &mut self.carried,
            data: &data,
            drag: &mut self.drag,
            ctx: &ctx2,
        };
        sim.click(slot, button, ty);
        if let Some(w) = self.window.as_mut() {
            w.slots = container;
        }
        let changed = before
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                let now = self.menu_slot(i);
                (!stack_matches(b, now, ctx.schema)).then(|| (i as i16, now.clone()))
            })
            .collect();
        Click {
            container_id: id,
            state_id,
            slot: slot as i16,
            button: button as i8,
            ty,
            changed,
            carried: self.carried.clone(),
        }
    }
}

/// `ItemStack.matches`: same count, item and components.
fn stack_matches(a: &ItemStack, b: &ItemStack, s: Schema) -> bool {
    if a.is_empty() || b.is_empty() {
        return a.is_empty() && b.is_empty();
    }
    a.count == b.count && a.same_item_same_components(b, s)
}
