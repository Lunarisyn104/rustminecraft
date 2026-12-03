//! Menu types and their slot layouts.

use mc_data::EquipSlot;

/// A container menu type (`minecraft:menu` registry), plus the player's own
/// inventory menu (container id 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MenuKind {
    /// The player inventory (id 0): result, 2x2 grid, armor, main,
    /// hotbar, offhand.
    Inventory,
    /// Chests, barrels, ender chests, minecarts: `rows` rows of 9.
    Generic {
        rows: u8,
    },
    /// Dispenser, dropper.
    Generic3x3,
    Crafter,
    Anvil,
    Beacon,
    BlastFurnace,
    BrewingStand,
    Crafting,
    Enchantment,
    Furnace,
    Grindstone,
    Hopper,
    Lectern,
    Loom,
    Merchant,
    ShulkerBox,
    Smithing,
    Smoker,
    Cartography,
    Stonecutter,
    /// Horse, llama, camel, ... (`mount_screen_open`): `slots` container
    /// slots (saddle and body armor slots first).
    Mount {
        slots: u8,
    },
}

impl MenuKind {
    /// By `minecraft:menu` name (`minecraft:` optional).
    pub fn from_name(name: &str) -> Option<MenuKind> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        Some(match name {
            "generic_9x1" => MenuKind::Generic { rows: 1 },
            "generic_9x2" => MenuKind::Generic { rows: 2 },
            "generic_9x3" => MenuKind::Generic { rows: 3 },
            "generic_9x4" => MenuKind::Generic { rows: 4 },
            "generic_9x5" => MenuKind::Generic { rows: 5 },
            "generic_9x6" => MenuKind::Generic { rows: 6 },
            "generic_3x3" => MenuKind::Generic3x3,
            "crafter_3x3" => MenuKind::Crafter,
            "anvil" => MenuKind::Anvil,
            "beacon" => MenuKind::Beacon,
            "blast_furnace" => MenuKind::BlastFurnace,
            "brewing_stand" => MenuKind::BrewingStand,
            "crafting" => MenuKind::Crafting,
            "enchantment" => MenuKind::Enchantment,
            "furnace" => MenuKind::Furnace,
            "grindstone" => MenuKind::Grindstone,
            "hopper" => MenuKind::Hopper,
            "lectern" => MenuKind::Lectern,
            "loom" => MenuKind::Loom,
            "merchant" => MenuKind::Merchant,
            "shulker_box" => MenuKind::ShulkerBox,
            "smithing" => MenuKind::Smithing,
            "smoker" => MenuKind::Smoker,
            "cartography_table" => MenuKind::Cartography,
            "stonecutter" => MenuKind::Stonecutter,
            _ => return None,
        })
    }

    /// Slots of the menu that are not the player's inventory (the
    /// crafter's result slot, which comes after the player slots, counts).
    pub fn container_slots(self) -> usize {
        match self {
            MenuKind::Inventory => 0,
            MenuKind::Generic { rows } => rows as usize * 9,
            MenuKind::Generic3x3 => 9,
            MenuKind::Crafter => 10,
            MenuKind::Anvil => 3,
            MenuKind::Beacon => 1,
            MenuKind::BlastFurnace | MenuKind::Furnace | MenuKind::Smoker => 3,
            MenuKind::BrewingStand => 5,
            MenuKind::Crafting => 10,
            MenuKind::Enchantment => 2,
            MenuKind::Grindstone => 3,
            MenuKind::Hopper => 5,
            MenuKind::Lectern => 1,
            MenuKind::Loom => 4,
            MenuKind::Merchant => 3,
            MenuKind::ShulkerBox => 27,
            MenuKind::Smithing => 4,
            MenuKind::Cartography => 3,
            MenuKind::Stonecutter => 2,
            MenuKind::Mount { slots } => slots as usize,
        }
    }

    /// Total slots of the menu (what `container_set_content` carries).
    pub fn slot_count(self) -> usize {
        match self {
            MenuKind::Inventory => 46,
            MenuKind::Lectern => 1,
            k => k.container_slots() + 36,
        }
    }

    /// Index of the first player-inventory slot (27 main, then 9 hotbar).
    pub fn player_start(self) -> Option<usize> {
        match self {
            MenuKind::Inventory => Some(9),
            MenuKind::Lectern => None,
            MenuKind::Crafter => Some(9),
            k => Some(k.container_slots()),
        }
    }

    /// The furnace family.
    pub fn is_furnace(self) -> bool {
        matches!(
            self,
            MenuKind::Furnace | MenuKind::BlastFurnace | MenuKind::Smoker
        )
    }
}

/// Where a menu slot's stack lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loc {
    /// Player inventory, by inventory-menu slot (0..46).
    Player(usize),
    /// The open container's own slots.
    Container(usize),
}

impl MenuKind {
    /// Where menu slot `i` is stored.
    pub fn loc(self, i: usize) -> Option<Loc> {
        if i >= self.slot_count() {
            return None;
        }
        Some(match self {
            MenuKind::Inventory => Loc::Player(i),
            MenuKind::Lectern => Loc::Container(i),
            // grid 0..9, player 9..45, result 45
            MenuKind::Crafter => match i {
                0..=8 => Loc::Container(i),
                45 => Loc::Container(9),
                _ => Loc::Player(i),
            },
            k => {
                let c = k.container_slots();
                if i < c {
                    Loc::Container(i)
                } else {
                    Loc::Player(9 + i - c)
                }
            }
        })
    }
}

/// What a slot accepts and how much.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    Any,
    /// Result slot: never accepts, taking runs the menu's `onTake`.
    Output,
    /// Crafter result: cannot be touched.
    Locked,
    Armor(EquipSlot),
    /// Crafter grid slot (disabled through container data).
    CrafterGrid,
    FurnaceInput,
    FurnaceFuel,
    BrewBottle,
    BrewIngredient,
    BrewFuel,
    /// Enchanting table item (one item).
    EnchantItem,
    Lapis,
    BeaconPayment,
    Banner,
    Dye,
    BannerPattern,
    MapFilled,
    MapAdditional,
    Grind,
    Shulker,
    SmithingTemplate,
    SmithingBase,
    SmithingAddition,
}

impl MenuKind {
    pub(crate) fn rule(self, i: usize) -> Rule {
        use MenuKind as K;
        match (self, i) {
            (K::Inventory, 0) => Rule::Output,
            (K::Inventory, 5) => Rule::Armor(EquipSlot::Head),
            (K::Inventory, 6) => Rule::Armor(EquipSlot::Chest),
            (K::Inventory, 7) => Rule::Armor(EquipSlot::Legs),
            (K::Inventory, 8) => Rule::Armor(EquipSlot::Feet),
            (K::Crafter, 0..=8) => Rule::CrafterGrid,
            (K::Crafter, 45) => Rule::Locked,
            (K::Crafting, 0) => Rule::Output,
            (k, 0) if k.is_furnace() => Rule::FurnaceInput,
            (k, 1) if k.is_furnace() => Rule::FurnaceFuel,
            (k, 2) if k.is_furnace() => Rule::Output,
            (K::BrewingStand, 0..=2) => Rule::BrewBottle,
            (K::BrewingStand, 3) => Rule::BrewIngredient,
            (K::BrewingStand, 4) => Rule::BrewFuel,
            (K::Enchantment, 0) => Rule::EnchantItem,
            (K::Enchantment, 1) => Rule::Lapis,
            (K::Beacon, 0) => Rule::BeaconPayment,
            (K::Anvil, 2) | (K::Grindstone, 2) | (K::Merchant, 2) => Rule::Output,
            (K::Grindstone, 0 | 1) => Rule::Grind,
            (K::Smithing, 0) => Rule::SmithingTemplate,
            (K::Smithing, 1) => Rule::SmithingBase,
            (K::Smithing, 2) => Rule::SmithingAddition,
            (K::Smithing, 3) => Rule::Output,
            (K::Loom, 0) => Rule::Banner,
            (K::Loom, 1) => Rule::Dye,
            (K::Loom, 2) => Rule::BannerPattern,
            (K::Loom, 3) => Rule::Output,
            (K::Cartography, 0) => Rule::MapFilled,
            (K::Cartography, 1) => Rule::MapAdditional,
            (K::Cartography, 2) => Rule::Output,
            (K::Stonecutter, 1) => Rule::Output,
            (K::ShulkerBox, 0..=26) => Rule::Shulker,
            _ => Rule::Any,
        }
    }
}
