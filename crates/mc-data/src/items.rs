//! Items and menu types per version (`tools/gen_items.py`).

use crate::generated_items as gen;
use mc_protocol::ProtocolVersion;

pub(crate) struct VersionItems {
    pub(crate) names: &'static [u16],
    pub(crate) max_stack: &'static [u8],
    pub(crate) max_damage: &'static [u16],
    /// Low 4 bits: [`EquipSlot`]; bit 4: cannot go inside container items.
    pub(crate) flags: &'static [u8],
    /// 1 brewing ingredient, 2 brewing fuel, 4 beacon payment, 8 brewing
    /// bottle input.
    pub(crate) menu_flags: &'static [u8],
    /// Sorted (item, burn ticks) pairs.
    pub(crate) fuel: &'static [u16],
    /// Sorted (item, crafting remainder item) pairs.
    pub(crate) remainder: &'static [u16],
    pub(crate) menus: &'static [u16],
}

/// Where an item is worn (the slot it goes to when used or shift-clicked
/// into the inventory menu's armor slots).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EquipSlot {
    MainHand,
    OffHand,
    Feet,
    Legs,
    Chest,
    Head,
    /// Animal armor (wolf, horse).
    Body,
    Saddle,
}

impl EquipSlot {
    const ALL: [EquipSlot; 8] = [
        EquipSlot::MainHand,
        EquipSlot::OffHand,
        EquipSlot::Feet,
        EquipSlot::Legs,
        EquipSlot::Chest,
        EquipSlot::Head,
        EquipSlot::Body,
        EquipSlot::Saddle,
    ];

    /// Whether this is one of the four player armor slots.
    pub fn is_armor(self) -> bool {
        matches!(
            self,
            EquipSlot::Feet | EquipSlot::Legs | EquipSlot::Chest | EquipSlot::Head
        )
    }
}

fn pairs(t: &'static [u16], id: u32) -> Option<u16> {
    let n = t.len() / 2;
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        match (t[mid * 2] as u32).cmp(&id) {
            std::cmp::Ordering::Equal => return Some(t[mid * 2 + 1]),
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
        }
    }
    None
}

/// The item and menu registries of one version.
///
/// ```
/// use mc_data::Items;
/// use mc_protocol::ProtocolVersion;
///
/// let items = Items::of(ProtocolVersion::V26_3);
/// let sword = items.id("diamond_sword").unwrap();
/// assert_eq!(items.max_stack(sword), 1);
/// assert_eq!(items.max_damage(sword), 1561);
/// assert_eq!(items.max_stack(items.id("minecraft:stone").unwrap()), 64);
/// assert_eq!(items.menu_name(items.menu_id("generic_9x3").unwrap()), Some("generic_9x3"));
/// ```
#[derive(Clone, Copy)]
pub struct Items {
    t: &'static VersionItems,
}

fn strip(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

impl Items {
    pub fn of(version: ProtocolVersion) -> Self {
        Self {
            t: gen::ALL[version as usize],
        }
    }

    /// Number of items (`minecraft:item`).
    pub fn len(self) -> usize {
        self.t.names.len()
    }

    pub fn is_empty(self) -> bool {
        self.t.names.is_empty()
    }

    /// Item name without `minecraft:` (`air` is id 0).
    pub fn name(self, id: u32) -> Option<&'static str> {
        self.t
            .names
            .get(id as usize)
            .map(|&n| gen::NAMES[n as usize])
    }

    /// Item id by name (`minecraft:` optional).
    pub fn id(self, name: &str) -> Option<u32> {
        let name = strip(name);
        self.t
            .names
            .iter()
            .position(|&n| gen::NAMES[n as usize] == name)
            .map(|i| i as u32)
    }

    /// Default `max_stack_size` (64 for unknown ids).
    pub fn max_stack(self, id: u32) -> i32 {
        self.t.max_stack.get(id as usize).map_or(64, |&s| s as i32)
    }

    /// Default `max_damage` (0: the item cannot be damaged).
    pub fn max_damage(self, id: u32) -> i32 {
        self.t.max_damage.get(id as usize).map_or(0, |&d| d as i32)
    }

    /// The item's default equipment slot.
    pub fn equip_slot(self, id: u32) -> EquipSlot {
        let f = self.t.flags.get(id as usize).copied().unwrap_or(0);
        EquipSlot::ALL[(f & 15) as usize % 8]
    }

    /// Whether the item may go inside container items (false for shulker
    /// boxes).
    pub fn fits_inside_containers(self, id: u32) -> bool {
        self.t.flags.get(id as usize).is_none_or(|&f| f & 16 == 0)
    }

    fn menu_flag(self, id: u32, bit: u8) -> bool {
        self.t
            .menu_flags
            .get(id as usize)
            .is_some_and(|&f| f & bit != 0)
    }

    /// Accepted by the brewing stand's ingredient slot (up to 26.2; from
    /// 26.3 brewing reagents come from the server's recipe property sets).
    pub fn brewing_ingredient(self, id: u32) -> bool {
        self.menu_flag(id, 1)
    }

    /// Accepted by the brewing stand's fuel slot.
    pub fn brewing_fuel(self, id: u32) -> bool {
        self.menu_flag(id, 2)
    }

    /// Accepted by the beacon's payment slot.
    pub fn beacon_payment(self, id: u32) -> bool {
        self.menu_flag(id, 4)
    }

    /// Accepted by the brewing stand's bottle slots (26.3 adds the
    /// `brewing_input` recipe property set).
    pub fn brewing_bottle(self, id: u32) -> bool {
        self.menu_flag(id, 8)
    }

    /// Furnace burn time in ticks, 0 if the item is not a fuel. From 26.1
    /// fuel is a data component and this is only 0 or 1.
    pub fn fuel(self, id: u32) -> u32 {
        pairs(self.t.fuel, id).map_or(0, |t| t as u32)
    }

    /// What stays in the crafting grid when the item is used (bucket for
    /// milk bucket, glass bottle for honey bottle, ...).
    pub fn crafting_remainder(self, id: u32) -> Option<u32> {
        pairs(self.t.remainder, id).map(|r| r as u32)
    }

    /// Menu type name (`generic_9x3`, `crafting`, `furnace`, ...) by
    /// `open_screen` id.
    pub fn menu_name(self, id: u32) -> Option<&'static str> {
        self.t
            .menus
            .get(id as usize)
            .map(|&n| gen::NAMES[n as usize])
    }

    pub fn menu_id(self, name: &str) -> Option<u32> {
        let name = strip(name);
        self.t
            .menus
            .iter()
            .position(|&n| gen::NAMES[n as usize] == name)
            .map(|i| i as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_version_has_items_and_menus() {
        for &v in ProtocolVersion::ALL {
            let it = Items::of(v);
            assert!(it.len() > 1300, "{v:?}");
            assert_eq!(it.name(0), Some("air"));
            assert_eq!(it.max_stack(it.id("ender_pearl").unwrap()), 16);
            assert_eq!(it.max_stack(it.id("bucket").unwrap()), 16);
            assert_eq!(it.max_damage(it.id("bow").unwrap()), 384);
            assert_eq!(it.menu_name(0), Some("generic_9x1"));
            assert!(it.menu_id("crafting").is_some());
            let id = |n| it.id(n).unwrap();
            assert_eq!(it.equip_slot(id("shield")), EquipSlot::OffHand);
            assert_eq!(it.equip_slot(id("diamond_helmet")), EquipSlot::Head);
            assert_eq!(it.equip_slot(id("carved_pumpkin")), EquipSlot::Head);
            assert_eq!(it.equip_slot(id("elytra")), EquipSlot::Chest);
            assert_eq!(it.equip_slot(id("stone")), EquipSlot::MainHand);
            assert!(!it.fits_inside_containers(id("shulker_box")));
            assert!(it.fits_inside_containers(id("chest")));
            assert!(it.fuel(id("coal")) > 0);
            assert!(it.fuel(id("oak_planks")) > 0);
            assert_eq!(it.fuel(id("crimson_planks")), 0);
            assert_eq!(it.fuel(id("stone")), 0);
            assert_eq!(it.crafting_remainder(id("milk_bucket")), Some(id("bucket")));
            assert_eq!(it.crafting_remainder(id("stone")), None);
            assert!(it.brewing_fuel(id("blaze_powder")));
            assert!(it.beacon_payment(id("iron_ingot")));
            assert!(it.brewing_bottle(id("glass_bottle")));
            assert_eq!(
                it.brewing_ingredient(id("nether_wart")),
                v < ProtocolVersion::V26_3
            );
        }
    }
}
