use super::*;

const V: ProtocolVersion = ProtocolVersion::V26_3;

fn items() -> Items {
    Items::of(V)
}

fn id(name: &str) -> u32 {
    items().id(name).unwrap()
}

fn st(name: &str, n: i32) -> ItemStack {
    ItemStack::new(id(name), n)
}

fn ctx() -> Ctx<'static> {
    Ctx::new(V, &NoRecipes)
}

fn counts(inv: &Inventory, range: std::ops::Range<usize>) -> Vec<(usize, i32)> {
    range
        .filter(|&i| !inv.menu_slot(i).is_empty())
        .map(|i| (i, inv.menu_slot(i).count))
        .collect()
}

#[test]
fn pickup_place_split_and_merge() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[9] = st("stone", 40);
    // right click picks up half (rounded up)
    let k = inv.click(&c, 9, 1, ClickType::Pickup);
    assert_eq!(inv.carried.count, 20);
    assert_eq!(inv.slots[9].count, 20);
    assert_eq!(k.changed, vec![(9, st("stone", 20))]);
    assert_eq!(k.carried, st("stone", 20));
    // right click on empty slot places one
    inv.click(&c, 10, 1, ClickType::Pickup);
    assert_eq!((inv.slots[10].count, inv.carried.count), (1, 19));
    // left click on the stack merges up to 64
    inv.slots[11] = st("stone", 60);
    inv.click(&c, 11, 0, ClickType::Pickup);
    assert_eq!((inv.slots[11].count, inv.carried.count), (64, 15));
    // left click on a different item swaps
    inv.slots[12] = st("dirt", 3);
    inv.click(&c, 12, 0, ClickType::Pickup);
    assert_eq!(inv.slots[12], st("stone", 15));
    assert_eq!(inv.carried, st("dirt", 3));
    // outside the window drops
    inv.click(&c, -999, 1, ClickType::Pickup);
    assert_eq!(inv.carried, st("dirt", 2));
    inv.click(&c, -999, 0, ClickType::Pickup);
    assert!(inv.carried.is_empty());
}

#[test]
fn shift_click_in_player_inventory() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[9] = st("stone", 64);
    inv.slots[37] = st("stone", 60);
    let k = inv.click(&c, 9, 0, ClickType::QuickMove);
    // main -> hotbar: tops up 37, rest into the first empty hotbar slot
    assert_eq!(counts(&inv, 0..46), vec![(36, 60), (37, 64)]);
    assert_eq!(k.changed.len(), 3);
    // armor goes to its slot
    inv.slots[20] = st("diamond_helmet", 1);
    inv.click(&c, 20, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[5], st("diamond_helmet", 1));
    // shield to the offhand
    inv.slots[21] = st("shield", 1);
    inv.click(&c, 21, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[45], st("shield", 1));
    // armor slot taken: a second helmet goes to the hotbar
    inv.slots[22] = st("iron_helmet", 1);
    inv.click(&c, 22, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[38], st("iron_helmet", 1));
}

#[test]
fn chest_quick_move_both_ways() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.open(3, MenuKind::Generic { rows: 3 }, Some(2), None);
    inv.slots[36] = st("cobblestone", 64); // hotbar 0 = menu slot 54
    let k = inv.click(&c, 54, 0, ClickType::QuickMove);
    assert_eq!(k.container_id, 3);
    assert_eq!(inv.menu_slot(0), &st("cobblestone", 64));
    assert!(inv.slots[36].is_empty());
    // back out: fills the player inventory from the end (hotbar 8 first)
    inv.click(&c, 0, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[44], st("cobblestone", 64));
    assert_eq!(inv.menu_slot(62), &st("cobblestone", 64));
}

#[test]
fn shulker_box_rejects_shulker_boxes() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.open(1, MenuKind::ShulkerBox, None, None);
    inv.slots[9] = st("shulker_box", 1); // menu 27
    inv.click(&c, 27, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[9], st("shulker_box", 1));
    inv.click(&c, 27, 0, ClickType::Pickup);
    inv.click(&c, 0, 0, ClickType::Pickup);
    assert!(inv.menu_slot(0).is_empty());
    assert_eq!(inv.carried, st("shulker_box", 1));
}

#[test]
fn swap_with_hotbar_and_offhand() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[9] = st("stone", 5);
    inv.slots[36] = st("dirt", 7);
    inv.click(&c, 9, 0, ClickType::Swap);
    assert_eq!(
        (inv.slots[9].clone(), inv.slots[36].clone()),
        (st("dirt", 7), st("stone", 5))
    );
    inv.click(&c, 9, 40, ClickType::Swap);
    assert_eq!(inv.slots[45], st("dirt", 7));
    assert!(inv.slots[9].is_empty());
}

#[test]
fn drag_splits_evenly() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.carried = st("stone", 64);
    inv.click(&c, -999, 0, ClickType::QuickCraft); // start, left drag
    for s in [9, 10, 11] {
        inv.click(&c, s, 1, ClickType::QuickCraft);
    }
    let k = inv.click(&c, -999, 2, ClickType::QuickCraft);
    assert_eq!(counts(&inv, 9..12), vec![(9, 21), (10, 21), (11, 21)]);
    assert_eq!(inv.carried.count, 1);
    assert_eq!(k.changed.len(), 3);
    // right drag: one each
    inv.carried = st("dirt", 10);
    inv.click(&c, -999, 4, ClickType::QuickCraft);
    inv.click(&c, 20, 5, ClickType::QuickCraft);
    inv.click(&c, 21, 5, ClickType::QuickCraft);
    inv.click(&c, -999, 6, ClickType::QuickCraft);
    assert_eq!(counts(&inv, 20..22), vec![(20, 1), (21, 1)]);
    assert_eq!(inv.carried.count, 8);
}

#[test]
fn double_click_gathers() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[9] = st("stone", 10);
    inv.slots[15] = st("stone", 20);
    inv.slots[40] = st("stone", 64);
    inv.click(&c, 9, 0, ClickType::Pickup);
    inv.click(&c, 9, 0, ClickType::PickupAll);
    // full stacks are only taken in the second pass
    assert_eq!(inv.carried.count, 64);
    assert_eq!(inv.slots[40].count, 30);
    assert!(inv.slots[15].is_empty());
}

#[test]
fn throw_and_crafting_result() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[36] = st("stone", 3);
    inv.click(&c, 36, 0, ClickType::Throw);
    assert_eq!(inv.slots[36].count, 2);
    inv.click(&c, 36, 1, ClickType::Throw);
    assert!(inv.slots[36].is_empty());
    // 2x2 crafting: taking the result uses one of each ingredient
    inv.slots[1] = st("oak_log", 2);
    inv.slots[0] = st("oak_planks", 4);
    inv.click(&c, 0, 0, ClickType::Pickup);
    assert_eq!(inv.carried, st("oak_planks", 4));
    assert_eq!(inv.slots[1].count, 1);
    // the result slot does not accept items
    inv.click(&c, 0, 0, ClickType::Pickup);
    assert_eq!(inv.carried, st("oak_planks", 4));
    // milk bucket leaves its bucket in the grid
    inv.carried = ItemStack::EMPTY;
    inv.slots[2] = st("milk_bucket", 1);
    inv.slots[0] = st("cake", 1);
    inv.click(&c, 0, 0, ClickType::QuickMove);
    assert_eq!(inv.slots[2], st("bucket", 1));
}

#[test]
fn furnace_routing_uses_fuel_and_property_sets() {
    struct Smelts(u32);
    impl Recipes for Smelts {
        fn accepts(&self, set: PropertySet, item: u32) -> Option<bool> {
            Some(set == PropertySet::FurnaceInput && item == self.0)
        }
    }
    let r = Smelts(id("raw_iron"));
    let c = Ctx::new(V, &r);
    let mut inv = Inventory::new();
    inv.open(2, MenuKind::Furnace, None, None);
    inv.slots[9] = st("raw_iron", 8); // menu 3
    inv.slots[10] = st("coal", 8); // menu 4
    inv.slots[11] = st("stone", 8); // menu 5 -> hotbar
    inv.click(&c, 3, 0, ClickType::QuickMove);
    inv.click(&c, 4, 0, ClickType::QuickMove);
    inv.click(&c, 5, 0, ClickType::QuickMove);
    assert_eq!(inv.menu_slot(0), &st("raw_iron", 8));
    assert_eq!(inv.menu_slot(1), &st("coal", 8));
    assert_eq!(inv.slots[36], st("stone", 8));
    // the fuel slot refuses non-fuel
    inv.click(&c, 30, 0, ClickType::Pickup);
    inv.click(&c, 1, 0, ClickType::Pickup);
    assert_eq!(inv.carried, st("stone", 8));
}

#[test]
fn enchanting_table_takes_one_item() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.open(4, MenuKind::Enchantment, None, None);
    inv.slots[9] = st("book", 5); // menu 2
    inv.slots[10] = st("lapis_lazuli", 10); // menu 3
    inv.click(&c, 2, 0, ClickType::QuickMove);
    inv.click(&c, 3, 0, ClickType::QuickMove);
    assert_eq!(inv.menu_slot(0), &st("book", 1));
    assert_eq!(inv.slots[9].count, 4);
    assert_eq!(inv.menu_slot(1), &st("lapis_lazuli", 10));
}

#[test]
fn click_packet_encoding() {
    let c = ctx();
    let mut inv = Inventory::new();
    inv.slots[9] = st("stone", 2);
    inv.state_id = 7;
    let k = inv.click(&c, 9, 1, ClickType::Pickup);
    let stone = |v| Items::of(v).id("stone").unwrap() as u8;
    assert!(stone(ProtocolVersion::V1_21_1) < 128 && stone(V) < 128);
    // 1.21.1: byte container id, full stacks (count, item, empty patch)
    let v = ProtocolVersion::V1_21_1;
    let mut buf = Vec::new();
    k.encode(
        &mut Writer::new(&mut buf),
        v,
        &mc_protocol::hash::NoRegistries,
    );
    let s = stone(V); // the stack's id is the 26.3 one: only bytes matter
    assert_eq!(buf, [0, 7, 0, 9, 1, 0, 1, 0, 9, 1, s, 0, 0, 1, s, 0, 0]);
    // 1.21.5+: hashed stacks (present, item, count, no components)
    let mut buf = Vec::new();
    k.encode(
        &mut Writer::new(&mut buf),
        V,
        &mc_protocol::hash::NoRegistries,
    );
    assert_eq!(
        buf,
        [0, 7, 0, 9, 1, 0, 1, 0, 9, 1, s, 1, 0, 0, 1, s, 1, 0, 0]
    );
}

#[test]
fn server_updates() {
    let mut inv = Inventory::new();
    inv.set_player_inventory(0, st("stone", 1));
    inv.set_player_inventory(39, st("diamond_helmet", 1));
    inv.set_player_inventory(40, st("shield", 1));
    assert_eq!(inv.hotbar(0), &st("stone", 1));
    assert_eq!(inv.armor(EquipSlot::Head), &st("diamond_helmet", 1));
    assert_eq!(inv.offhand(), &st("shield", 1));
    inv.open(5, MenuKind::Generic { rows: 1 }, Some(0), None);
    inv.set_content(5, 3, vec![st("dirt", 2); 45], ItemStack::EMPTY);
    assert_eq!(inv.window.as_ref().unwrap().state_id, 3);
    // the player part of the window is the player's inventory
    assert_eq!(inv.slots[9], st("dirt", 2));
    inv.set_slot(5, 4, 0, st("stone", 9));
    assert_eq!(inv.menu_slot(0), &st("stone", 9));
    inv.set_slot(-1, 0, -1, st("dirt", 1));
    assert_eq!(inv.carried, st("dirt", 1));
    inv.set_slot(9, 0, 0, st("dirt", 1)); // not open: ignored
    assert_eq!(inv.menu_slot(0), &st("stone", 9));
    assert!(inv.heap_size() > 0);
}
