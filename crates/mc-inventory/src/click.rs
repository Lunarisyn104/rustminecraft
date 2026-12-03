//! Vanilla click semantics (`AbstractContainerMenu.doClick`), simulated on
//! the client like vanilla's `MultiPlayerGameMode.handleInventoryMouseClick`
//! does: the result tells which slots changed, which is what the
//! `container_click` packet carries. The server runs the same logic and
//! resends any slot where it disagrees, so a wrong prediction costs one
//! slot update, never a desync.

use crate::menu::{Loc, MenuKind, Rule};
use crate::{Ctx, PropertySet};
use mc_data::EquipSlot;
use mc_protocol::item::ItemStack;

/// Click types (`ClickType` / 26.3 `ContainerInput`), by wire id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClickType {
    /// Left (button 0) / right (button 1) click.
    Pickup = 0,
    /// Shift-click.
    QuickMove = 1,
    /// Number key (button 0..=8) or offhand key (button 40).
    Swap = 2,
    /// Middle click (creative).
    Clone = 3,
    /// Drop key: button 0 one item, 1 the stack.
    Throw = 4,
    /// Drag: start/add/end headers combined with the drag type.
    QuickCraft = 5,
    /// Double click: gather matching items onto the cursor.
    PickupAll = 6,
}

impl ClickType {
    pub fn from_id(id: i32) -> Option<ClickType> {
        Some(match id {
            0 => ClickType::Pickup,
            1 => ClickType::QuickMove,
            2 => ClickType::Swap,
            3 => ClickType::Clone,
            4 => ClickType::Throw,
            5 => ClickType::QuickCraft,
            6 => ClickType::PickupAll,
            _ => return None,
        })
    }
}

/// Drag state (`quickcraftStatus/Type/Slots`), kept between the packets
/// of one drag.
#[derive(Clone, Debug, Default)]
pub struct DragState {
    status: i32,
    kind: i32,
    slots: Vec<usize>,
}

/// One menu being clicked: the open container's own slots, the player's
/// inventory (inventory-menu layout) and the cursor.
pub(crate) struct Sim<'a, 'c> {
    pub kind: MenuKind,
    pub container: &'a mut [ItemStack],
    pub player: &'a mut [ItemStack],
    pub carried: &'a mut ItemStack,
    pub data: &'a [i32],
    pub drag: &'a mut DragState,
    pub ctx: &'a Ctx<'c>,
}

const QUICK_CRAFT_OUTSIDE: i32 = -999;

impl Sim<'_, '_> {
    fn len(&self) -> usize {
        self.kind.slot_count()
    }

    pub fn get(&self, i: usize) -> &ItemStack {
        match self.kind.loc(i) {
            Some(Loc::Player(p)) => &self.player[p],
            Some(Loc::Container(c)) => &self.container[c],
            None => &ItemStack::EMPTY,
        }
    }

    fn set(&mut self, i: usize, s: ItemStack) {
        let s = if s.is_empty() { ItemStack::EMPTY } else { s };
        match self.kind.loc(i) {
            Some(Loc::Player(p)) => self.player[p] = s,
            Some(Loc::Container(c)) => self.container[c] = s,
            None => {}
        }
    }

    // ------------------------------------------------------------ stacks

    fn max_stack(&self, s: &ItemStack) -> i32 {
        self.ctx.max_stack(s)
    }

    fn same(&self, a: &ItemStack, b: &ItemStack) -> bool {
        a.same_item_same_components(b, self.ctx.schema)
    }

    fn stackable(&self, s: &ItemStack) -> bool {
        self.max_stack(s) > 1 && !self.ctx.is_damaged(s)
    }

    // ------------------------------------------------------------ slots

    fn rule(&self, i: usize) -> Rule {
        self.kind.rule(i)
    }

    fn may_place(&self, i: usize, s: &ItemStack) -> bool {
        let it = self.ctx.items;
        let id = s.item;
        match self.rule(i) {
            Rule::Any | Rule::EnchantItem => true,
            Rule::Output | Rule::Locked => false,
            Rule::Armor(slot) => self.ctx.equip_slot(s) == slot,
            Rule::CrafterGrid => self.data.get(i).is_none_or(|&d| d != 1),
            Rule::FurnaceInput => true,
            Rule::FurnaceFuel => it.fuel(id) > 0 || it.name(id) == Some("bucket"),
            Rule::BrewBottle => {
                it.brewing_bottle(id)
                    || self.ctx.accepts(PropertySet::BrewingInput, id) == Some(true)
            }
            Rule::BrewIngredient => match self.ctx.accepts(PropertySet::BrewingReagent, id) {
                Some(b) => b,
                None => it.brewing_ingredient(id),
            },
            Rule::BrewFuel => it.brewing_fuel(id),
            Rule::Lapis => it.name(id) == Some("lapis_lazuli"),
            Rule::BeaconPayment => it.beacon_payment(id),
            Rule::Banner => it.name(id).is_some_and(|n| n.ends_with("_banner")),
            Rule::Dye => it.name(id).is_some_and(|n| n.ends_with("_dye")),
            Rule::BannerPattern => it.name(id).is_some_and(|n| n.ends_with("_banner_pattern")),
            Rule::MapFilled => self.ctx.has_component(s, "map_id"),
            Rule::MapAdditional => {
                matches!(it.name(id), Some("paper" | "map" | "glass_pane"))
            }
            Rule::Grind => {
                it.max_damage(id) > 0
                    || it.name(id) == Some("enchanted_book")
                    || self.ctx.has_component(s, "enchantments")
                    || self.ctx.has_component(s, "stored_enchantments")
            }
            Rule::Shulker => it.fits_inside_containers(id),
            Rule::SmithingTemplate => self.recipe(PropertySet::SmithingTemplate, id),
            Rule::SmithingBase => self.recipe(PropertySet::SmithingBase, id),
            Rule::SmithingAddition => self.recipe(PropertySet::SmithingAddition, id),
        }
    }

    fn recipe(&self, set: PropertySet, id: u32) -> bool {
        self.ctx.accepts(set, id).unwrap_or(true)
    }

    fn may_pickup(&self, i: usize) -> bool {
        !matches!(self.rule(i), Rule::Locked)
    }

    fn allow_modification(&self, i: usize) -> bool {
        self.may_pickup(i) && self.may_place(i, self.get(i))
    }

    /// `Slot.getMaxStackSize()` (the container's limit).
    fn slot_limit(&self, i: usize) -> i32 {
        match self.rule(i) {
            Rule::Armor(_) | Rule::BrewBottle | Rule::EnchantItem | Rule::BeaconPayment => 1,
            _ => 99,
        }
    }

    fn slot_max(&self, i: usize, s: &ItemStack) -> i32 {
        self.slot_limit(i).min(self.max_stack(s))
    }

    /// `Slot.tryRemove`.
    fn try_remove(&mut self, i: usize, amount: i32, max: i32) -> Option<ItemStack> {
        if !self.may_pickup(i) {
            return None;
        }
        let have = self.get(i).count;
        if !self.allow_modification(i) && max < have {
            return None;
        }
        let n = amount.min(max).min(have);
        if n <= 0 {
            return None;
        }
        let mut slot = self.get(i).clone();
        let taken = slot.with_count(n);
        slot.count -= n;
        self.set(i, slot);
        Some(taken)
    }

    /// `Slot.safeTake`.
    fn safe_take(&mut self, i: usize, amount: i32, max: i32) -> ItemStack {
        match self.try_remove(i, amount, max) {
            Some(t) => {
                self.on_take(i, &t);
                t
            }
            None => ItemStack::EMPTY,
        }
    }

    /// `Slot.safeInsert`: returns what is left of `input`.
    fn safe_insert(&mut self, i: usize, mut input: ItemStack, amount: i32) -> ItemStack {
        if input.is_empty() || !self.may_place(i, &input) {
            return input;
        }
        let slot = self.get(i).clone();
        let n = amount
            .min(input.count)
            .min(self.slot_max(i, &input) - slot.count);
        if n <= 0 {
            return input;
        }
        if slot.is_empty() {
            self.set(i, input.with_count(n));
            input.count -= n;
        } else if self.same(&slot, &input) {
            input.count -= n;
            self.set(i, slot.with_count(slot.count + n));
        }
        if input.count <= 0 {
            ItemStack::EMPTY
        } else {
            input
        }
    }

    /// Taking from a result slot uses up the inputs.
    fn on_take(&mut self, i: usize, _taken: &ItemStack) {
        if self.rule(i) != Rule::Output {
            return;
        }
        use MenuKind as K;
        match self.kind {
            K::Inventory => self.consume_grid(1..5),
            K::Crafting => self.consume_grid(1..10),
            K::Stonecutter => self.shrink(0, 1),
            K::Smithing => (0..3).for_each(|s| self.shrink(s, 1)),
            K::Loom => {
                self.shrink(0, 1);
                self.shrink(1, 1);
            }
            K::Cartography => {
                self.shrink(0, 1);
                self.shrink(1, 1);
            }
            K::Grindstone => {
                self.set(0, ItemStack::EMPTY);
                self.set(1, ItemStack::EMPTY);
            }
            K::Anvil => {
                // Repair material counts are the server's business; it
                // resends the second slot if this guess is off.
                self.set(0, ItemStack::EMPTY);
                self.shrink(1, 1);
            }
            // Furnace results take nothing; trades are settled by the
            // server.
            _ => {}
        }
    }

    fn shrink(&mut self, i: usize, n: i32) {
        let s = self.get(i).clone();
        if !s.is_empty() {
            self.set(i, s.with_count(s.count - n));
        }
    }

    /// One craft: every grid stack shrinks by one, crafting remainders
    /// (buckets, bottles) take their place.
    fn consume_grid(&mut self, range: std::ops::Range<usize>) {
        for g in range {
            let s = self.get(g).clone();
            if s.is_empty() {
                continue;
            }
            let rem = self.ctx.items.crafting_remainder(s.item);
            self.set(g, s.with_count(s.count - 1));
            if let Some(r) = rem {
                let r = ItemStack::new(r, 1);
                if self.get(g).is_empty() {
                    self.set(g, r);
                } else {
                    self.add_to_inventory(r);
                }
            }
        }
    }

    // ------------------------------------------------------------ player inventory

    /// Player inventory slot (`Inventory` index) as stored.
    fn inv_get(&self, inv: usize) -> ItemStack {
        match crate::inventory_to_menu(inv) {
            Some(p) => self.player[p].clone(),
            None => ItemStack::EMPTY,
        }
    }

    fn inv_set(&mut self, inv: usize, s: ItemStack) {
        if let Some(p) = crate::inventory_to_menu(inv) {
            self.player[p] = if s.is_empty() { ItemStack::EMPTY } else { s };
        }
    }

    /// `Inventory.add`: stack onto matching stacks (selected slot, offhand,
    /// then in order), then the first free slot. Returns false if
    /// something is left (vanilla drops it).
    fn add_to_inventory(&mut self, mut s: ItemStack) -> bool {
        let max = self.max_stack(&s);
        let sel = self.ctx.selected as usize;
        let mut order = vec![sel, 40];
        order.extend(0..36);
        for inv in order {
            if s.is_empty() {
                return true;
            }
            let cur = self.inv_get(inv);
            if !cur.is_empty() && self.same(&cur, &s) && cur.count < max.min(99) {
                let n = (max.min(99) - cur.count).min(s.count);
                self.inv_set(inv, cur.with_count(cur.count + n));
                s.count -= n;
            }
        }
        for inv in 0..36 {
            if s.is_empty() {
                return true;
            }
            if self.inv_get(inv).is_empty() {
                let n = s.count.min(max);
                self.inv_set(inv, s.with_count(n));
                s.count -= n;
            }
        }
        s.is_empty()
    }

    // ------------------------------------------------------------ doClick

    pub fn click(&mut self, slot: i32, button: i32, ty: ClickType) {
        if ty == ClickType::QuickCraft {
            return self.quick_craft(slot, button);
        }
        if self.drag.status != 0 {
            self.reset_drag();
            return;
        }
        match ty {
            ClickType::Pickup | ClickType::QuickMove if button == 0 || button == 1 => {
                let primary = button == 0;
                if slot == QUICK_CRAFT_OUTSIDE {
                    if !self.carried.is_empty() {
                        if primary {
                            *self.carried = ItemStack::EMPTY;
                        } else {
                            self.carried.count -= 1;
                            if self.carried.count <= 0 {
                                *self.carried = ItemStack::EMPTY;
                            }
                        }
                    }
                    return;
                }
                let Some(i) = self.index(slot) else { return };
                if ty == ClickType::QuickMove {
                    if !self.may_pickup(i) {
                        return;
                    }
                    let mut clicked = self.quick_move(i);
                    while !clicked.is_empty() && self.get(i).item == clicked.item {
                        clicked = self.quick_move(i);
                    }
                    return;
                }
                self.pickup(i, primary);
            }
            ClickType::Swap if (0..9).contains(&button) || button == 40 => {
                let Some(i) = self.index(slot) else { return };
                self.swap(i, button as usize);
            }
            ClickType::Clone if self.ctx.creative && self.carried.is_empty() => {
                let Some(i) = self.index(slot) else { return };
                let s = self.get(i).clone();
                if !s.is_empty() {
                    *self.carried = s.with_count(self.max_stack(&s));
                }
            }
            ClickType::Throw if self.carried.is_empty() => {
                let Some(i) = self.index(slot) else { return };
                let amount = if button == 0 { 1 } else { self.get(i).count };
                let mut taken = self.safe_take(i, amount, i32::MAX);
                if button == 1 {
                    while !taken.is_empty() && self.get(i).item == taken.item {
                        taken = self.safe_take(i, amount, i32::MAX);
                    }
                }
            }
            ClickType::PickupAll => {
                let Some(i) = self.index(slot) else { return };
                self.pickup_all(i, button);
            }
            _ => {}
        }
    }

    fn index(&self, slot: i32) -> Option<usize> {
        (slot >= 0 && (slot as usize) < self.len()).then_some(slot as usize)
    }

    fn pickup(&mut self, i: usize, primary: bool) {
        let clicked = self.get(i).clone();
        let carried = self.carried.clone();
        if clicked.is_empty() {
            if !carried.is_empty() {
                let n = if primary { carried.count } else { 1 };
                *self.carried = self.safe_insert(i, carried, n);
            }
        } else if self.may_pickup(i) {
            if carried.is_empty() {
                let n = if primary {
                    clicked.count
                } else {
                    (clicked.count + 1) / 2
                };
                if let Some(t) = self.try_remove(i, n, i32::MAX) {
                    *self.carried = t.clone();
                    self.on_take(i, &t);
                }
            } else if self.may_place(i, &carried) {
                if self.same(&clicked, &carried) {
                    let n = if primary { carried.count } else { 1 };
                    *self.carried = self.safe_insert(i, carried, n);
                } else if carried.count <= self.slot_max(i, &carried) {
                    *self.carried = clicked;
                    self.set(i, carried);
                }
            } else if self.same(&clicked, &carried) {
                let room = self.max_stack(&carried) - carried.count;
                if let Some(t) = self.try_remove(i, clicked.count, room) {
                    self.carried.count += t.count;
                    self.on_take(i, &t);
                }
            }
        }
    }

    fn swap(&mut self, i: usize, button: usize) {
        let source = self.inv_get(button);
        let target = self.get(i).clone();
        if source.is_empty() && target.is_empty() {
            return;
        }
        if source.is_empty() {
            if self.may_pickup(i) {
                self.inv_set(button, target.clone());
                self.set(i, ItemStack::EMPTY);
                self.on_take(i, &target);
            }
        } else if target.is_empty() {
            if self.may_place(i, &source) {
                let max = self.slot_max(i, &source);
                if source.count > max {
                    self.set(i, source.with_count(max));
                    self.inv_set(button, source.with_count(source.count - max));
                } else {
                    self.inv_set(button, ItemStack::EMPTY);
                    self.set(i, source);
                }
            }
        } else if self.may_pickup(i) && self.may_place(i, &source) {
            let max = self.slot_max(i, &source);
            if source.count > max {
                self.set(i, source.with_count(max));
                self.inv_set(button, source.with_count(source.count - max));
                self.on_take(i, &target);
                self.add_to_inventory(target);
            } else {
                self.inv_set(button, target.clone());
                self.set(i, source);
                self.on_take(i, &target);
            }
        }
    }

    fn pickup_all(&mut self, i: usize, button: i32) {
        let slot = self.get(i).clone();
        if self.carried.is_empty() || (!slot.is_empty() && self.may_pickup(i)) {
            return;
        }
        let n = self.len() as i32;
        let (start, step) = if button == 0 { (0, 1) } else { (n - 1, -1) };
        for pass in 0..2 {
            let mut j = start;
            while j >= 0 && j < n {
                let max = self.max_stack(self.carried);
                if self.carried.count >= max {
                    break;
                }
                let t = j as usize;
                let target = self.get(t).clone();
                if !target.is_empty()
                    && self.can_quick_replace(t, &self.carried.clone())
                    && self.may_pickup(t)
                    && self.rule(t) != Rule::Output
                    && (pass != 0 || target.count != self.max_stack(&target))
                {
                    let room = max - self.carried.count;
                    let got = self.safe_take(t, target.count, room);
                    self.carried.count += got.count;
                }
                j += step;
            }
        }
    }

    /// `canItemQuickReplace(slot, stack, true)`.
    fn can_quick_replace(&self, i: usize, s: &ItemStack) -> bool {
        let slot = self.get(i);
        if slot.is_empty() {
            return true;
        }
        self.same(s, slot) && slot.count <= self.max_stack(s)
    }

    fn reset_drag(&mut self) {
        self.drag.status = 0;
        self.drag.slots.clear();
    }

    fn quick_craft(&mut self, slot: i32, button: i32) {
        let expected = self.drag.status;
        self.drag.status = button & 3;
        let kind = (button >> 2) & 3;
        let bad_order = (expected != 1 || self.drag.status != 2) && expected != self.drag.status;
        if bad_order || self.carried.is_empty() {
            self.reset_drag();
        } else if self.drag.status == 0 {
            self.drag.kind = kind;
            if kind == 0 || kind == 1 || (kind == 2 && self.ctx.creative) {
                self.drag.status = 1;
                self.drag.slots.clear();
            } else {
                self.reset_drag();
            }
        } else if self.drag.status == 1 {
            let Some(i) = self.index(slot) else { return };
            let carried = self.carried.clone();
            if self.can_quick_replace(i, &carried)
                && self.may_place(i, &carried)
                && (self.drag.kind == 2 || carried.count > self.drag.slots.len() as i32)
                && self.can_drag_to(i)
                && !self.drag.slots.contains(&i)
            {
                self.drag.slots.push(i);
            }
        } else if self.drag.status == 2 {
            if !self.drag.slots.is_empty() {
                if self.drag.slots.len() == 1 {
                    let s = self.drag.slots[0];
                    let kind = self.drag.kind;
                    self.reset_drag();
                    self.click(s as i32, kind, ClickType::Pickup);
                    return;
                }
                let source = self.carried.clone();
                if source.is_empty() {
                    self.reset_drag();
                    return;
                }
                let mut remaining = source.count;
                let n = self.drag.slots.len() as i32;
                for s in self.drag.slots.clone() {
                    let carried = self.carried.clone();
                    if self.can_quick_replace(s, &carried)
                        && self.may_place(s, &carried)
                        && (self.drag.kind == 2 || carried.count >= n)
                        && self.can_drag_to(s)
                    {
                        let have = self.get(s).count;
                        let max = self.max_stack(&source).min(self.slot_max(s, &source));
                        let place = match self.drag.kind {
                            0 => source.count / n,
                            1 => 1,
                            2 => self.max_stack(&source),
                            _ => source.count,
                        };
                        let new = (place + have).min(max);
                        remaining -= new - have;
                        self.set(s, source.with_count(new));
                    }
                }
                *self.carried = source.with_count(remaining);
            }
            self.reset_drag();
        } else {
            self.reset_drag();
        }
    }

    fn can_drag_to(&self, i: usize) -> bool {
        self.rule(i) != Rule::Output
    }

    // ------------------------------------------------------------ quick move

    /// `moveItemStackTo(stack, start, end, backwards)`.
    fn move_to(&mut self, stack: &mut ItemStack, start: usize, end: usize, back: bool) -> bool {
        let mut changed = false;
        let order: Vec<usize> = if back {
            (start..end).rev().collect()
        } else {
            (start..end).collect()
        };
        if self.stackable(stack) {
            for &d in &order {
                if stack.is_empty() {
                    break;
                }
                let target = self.get(d).clone();
                if !target.is_empty() && self.same(stack, &target) {
                    let total = target.count + stack.count;
                    let max = self.slot_max(d, &target);
                    if total <= max {
                        stack.count = 0;
                        self.set(d, target.with_count(total));
                        changed = true;
                    } else if target.count < max {
                        stack.count -= max - target.count;
                        self.set(d, target.with_count(max));
                        changed = true;
                    }
                }
            }
        }
        if !stack.is_empty() {
            for &d in &order {
                if self.get(d).is_empty() && self.may_place(d, stack) {
                    let n = stack.count.min(self.slot_max(d, stack));
                    self.set(d, stack.with_count(n));
                    stack.count -= n;
                    changed = true;
                    break;
                }
            }
        }
        if stack.count <= 0 {
            *stack = ItemStack::EMPTY;
        }
        changed
    }

    /// Per-menu `quickMoveStack`: returns the stack as it was before the
    /// move, or empty when nothing moved.
    fn quick_move(&mut self, i: usize) -> ItemStack {
        let mut stack = self.get(i).clone();
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = stack.clone();
        let p = self.kind.player_start().unwrap_or(0);
        let (main, hot, end) = (p, p + 27, p + 36);
        let ok = self.route(i, &mut stack, main, hot, end);
        // `stack` is the slot's own stack in vanilla: what moved is gone
        // even on the paths that then return empty.
        self.set(i, stack.clone());
        if !ok {
            return ItemStack::EMPTY;
        }
        let unchecked = matches!(
            self.kind,
            MenuKind::Generic { .. } | MenuKind::Hopper | MenuKind::ShulkerBox
        );
        if !unchecked && stack.count == clicked.count {
            return ItemStack::EMPTY;
        }
        self.on_take(i, &stack);
        clicked
    }

    /// The menu's routing; false = nothing moved (`return ItemStack.EMPTY`).
    fn route(&mut self, i: usize, st: &mut ItemStack, main: usize, hot: usize, end: usize) -> bool {
        use MenuKind as K;
        // Most menus: inventory <-> hotbar when nothing else takes it.
        macro_rules! rows {
            () => {
                if (main..hot).contains(&i) {
                    self.move_to(st, hot, end, false)
                } else if (hot..end).contains(&i) {
                    self.move_to(st, main, hot, false)
                } else {
                    true
                }
            };
        }
        match self.kind {
            K::Inventory => {
                let eq = self.ctx.equip_slot(st);
                if i == 0 {
                    self.move_to(st, 9, 45, true)
                } else if (1..9).contains(&i) {
                    self.move_to(st, 9, 45, false)
                } else if eq.is_armor() && self.get(armor_slot(eq)).is_empty() {
                    let a = armor_slot(eq);
                    self.move_to(st, a, a + 1, false)
                } else if eq == EquipSlot::OffHand && self.get(45).is_empty() {
                    self.move_to(st, 45, 46, false)
                } else if (9..36).contains(&i) {
                    self.move_to(st, 36, 45, false)
                } else if (36..45).contains(&i) {
                    self.move_to(st, 9, 36, false)
                } else {
                    self.move_to(st, 9, 45, false)
                }
            }
            K::Generic { .. } | K::ShulkerBox | K::Hopper | K::Generic3x3 | K::Mount { .. } => {
                let c = self.kind.container_slots();
                if i < c {
                    self.move_to(st, c, c + 36, true)
                } else {
                    self.move_to(st, 0, c, false)
                }
            }
            K::Crafter => {
                if i < 9 {
                    self.move_to(st, 9, 45, true)
                } else {
                    self.move_to(st, 0, 9, false)
                }
            }
            K::Crafting => {
                if i == 0 {
                    self.move_to(st, 10, 46, true)
                } else if (10..46).contains(&i) {
                    if self.move_to(st, 1, 10, false) {
                        true
                    } else if i < 37 {
                        self.move_to(st, 37, 46, false)
                    } else {
                        self.move_to(st, 10, 37, false)
                    }
                } else {
                    self.move_to(st, 10, 46, false)
                }
            }
            k if k.is_furnace() => {
                if i == 2 {
                    self.move_to(st, 3, 39, true)
                } else if i != 0 && i != 1 {
                    let set = match k {
                        K::BlastFurnace => PropertySet::BlastFurnaceInput,
                        K::Smoker => PropertySet::SmokerInput,
                        _ => PropertySet::FurnaceInput,
                    };
                    if self.ctx.accepts(set, st.item) == Some(true) {
                        self.move_to(st, 0, 1, false)
                    } else if self.ctx.items.fuel(st.item) > 0 {
                        self.move_to(st, 1, 2, false)
                    } else {
                        rows!()
                    }
                } else {
                    self.move_to(st, 3, 39, false)
                }
            }
            K::BrewingStand => {
                if i > 4 {
                    if self.may_place(4, st) {
                        // Vanilla stops here even when the fuel slot took
                        // the stack.
                        !(self.move_to(st, 4, 5, false)
                            || (self.may_place(3, st) && !self.move_to(st, 3, 4, false)))
                    } else if self.may_place(3, st) {
                        self.move_to(st, 3, 4, false)
                    } else if self.may_place(0, st) {
                        self.move_to(st, 0, 3, false)
                    } else if (5..32).contains(&i) {
                        self.move_to(st, 32, 41, false)
                    } else if (32..41).contains(&i) {
                        self.move_to(st, 5, 32, false)
                    } else {
                        self.move_to(st, 5, 41, false)
                    }
                } else {
                    self.move_to(st, 5, 41, true)
                }
            }
            K::Enchantment => {
                if i == 0 || i == 1 {
                    self.move_to(st, 2, 38, true)
                } else if self.ctx.items.name(st.item) == Some("lapis_lazuli") {
                    self.move_to(st, 1, 2, true)
                } else if !self.get(0).is_empty() || !self.may_place(0, st) {
                    false
                } else {
                    self.set(0, st.with_count(1));
                    st.count -= 1;
                    if st.count <= 0 {
                        *st = ItemStack::EMPTY;
                    }
                    true
                }
            }
            K::Beacon => {
                if i == 0 {
                    self.move_to(st, 1, 37, true)
                } else if self.get(0).is_empty() && self.may_place(0, st) && st.count == 1 {
                    self.move_to(st, 0, 1, false)
                } else {
                    rows!()
                }
            }
            K::Anvil | K::Smithing => {
                let result = if self.kind == K::Anvil { 2 } else { 3 };
                if i == result {
                    self.move_to(st, main, end, true)
                } else if i < result {
                    self.move_to(st, main, end, false)
                } else if (0..result).any(|s| self.may_place(s, st)) {
                    self.move_to(st, 0, result, false)
                } else {
                    rows!()
                }
            }
            K::Grindstone => {
                if i == 2 {
                    self.move_to(st, 3, 39, true)
                } else if i != 0 && i != 1 {
                    if !self.get(0).is_empty() && !self.get(1).is_empty() {
                        rows!()
                    } else {
                        self.move_to(st, 0, 2, false)
                    }
                } else {
                    self.move_to(st, 3, 39, false)
                }
            }
            K::Stonecutter => {
                if i == 1 {
                    self.move_to(st, 2, 38, true)
                } else if i == 0 {
                    self.move_to(st, 2, 38, false)
                } else if self.ctx.accepts(PropertySet::StonecutterInput, st.item) == Some(true) {
                    self.move_to(st, 0, 1, false)
                } else {
                    rows!()
                }
            }
            K::Loom => {
                if i == 3 {
                    self.move_to(st, 4, 40, true)
                } else if i > 3 {
                    let target = (0..3).find(|&s| self.may_place(s, st));
                    match target {
                        Some(s) => self.move_to(st, s, s + 1, false),
                        None => rows!(),
                    }
                } else {
                    self.move_to(st, 4, 40, false)
                }
            }
            K::Cartography => {
                if i == 2 {
                    self.move_to(st, 3, 39, true)
                } else if i != 0 && i != 1 {
                    if self.may_place(0, st) {
                        self.move_to(st, 0, 1, false)
                    } else if self.may_place(1, st) {
                        self.move_to(st, 1, 2, false)
                    } else {
                        rows!()
                    }
                } else {
                    self.move_to(st, 3, 39, false)
                }
            }
            K::Merchant => {
                if i == 2 {
                    self.move_to(st, 3, 39, true)
                } else if i != 0 && i != 1 {
                    rows!()
                } else {
                    self.move_to(st, 3, 39, false)
                }
            }
            K::Lectern => false,
            _ => false,
        }
    }
}

/// Inventory-menu slot of a worn armor piece (head 5 .. feet 8).
fn armor_slot(e: EquipSlot) -> usize {
    match e {
        EquipSlot::Head => 5,
        EquipSlot::Chest => 6,
        EquipSlot::Legs => 7,
        _ => 8,
    }
}
