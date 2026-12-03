//! Registries and block tags the movement code needs: attribute and mob
//! effect ids (wire ids of `update_attributes` / `update_mob_effect`) and the
//! vanilla block tags (`climbable`, `fences`, ...), per protocol version.
//!
//! Vanilla clients read block tags from the server's `update_tags`; these are
//! the tags of the vanilla data pack, which is what a vanilla server sends.

use crate::generated_physics as gen;
use mc_protocol::ProtocolVersion;

pub(crate) struct VersionPhysics {
    pub(crate) attributes: &'static [&'static str],
    pub(crate) effects: &'static [&'static str],
    pub(crate) block_tags: &'static [(&'static str, &'static [&'static str])],
}

/// Movement registries of one protocol version.
#[derive(Clone, Copy)]
pub struct PhysicsData {
    t: &'static VersionPhysics,
}

impl std::fmt::Debug for PhysicsData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhysicsData")
    }
}

fn strip(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Attribute names lost their `generic.` / `player.` prefix in 1.21.2;
/// [`PhysicsData::attribute_name`] always answers with the unprefixed name.
fn unprefix(name: &str) -> &str {
    name.strip_prefix("generic.")
        .or_else(|| name.strip_prefix("player."))
        .unwrap_or(name)
}

impl PhysicsData {
    pub fn of(version: ProtocolVersion) -> Self {
        Self {
            t: gen::ALL[version as usize],
        }
    }

    /// Unprefixed attribute name (`movement_speed`, `jump_strength`, ...) of
    /// a wire id.
    pub fn attribute_name(self, id: i32) -> Option<&'static str> {
        let n = *self.t.attributes.get(usize::try_from(id).ok()?)?;
        Some(unprefix(n))
    }

    /// Wire id of an attribute, by unprefixed name (`minecraft:` optional).
    pub fn attribute_id(self, name: &str) -> Option<i32> {
        let name = strip(name);
        self.t
            .attributes
            .iter()
            .position(|n| unprefix(n) == name)
            .map(|i| i as i32)
    }

    /// Mob effect name (`speed`, `jump_boost`, ...) of a wire id.
    pub fn effect_name(self, id: i32) -> Option<&'static str> {
        self.t.effects.get(usize::try_from(id).ok()?).copied()
    }

    pub fn effect_id(self, name: &str) -> Option<i32> {
        let name = strip(name);
        self.t
            .effects
            .iter()
            .position(|n| *n == name)
            .map(|i| i as i32)
    }

    /// Blocks of a vanilla block tag (`climbable`, `fences`, `walls`,
    /// `fence_gates`, `trapdoors`, `beds`, `suppresses_bounce`,
    /// `can_glide_through`, `fall_damage_resetting`, `ice`). Empty for a tag
    /// the version does not have.
    pub fn block_tag(self, tag: &str) -> &'static [&'static str] {
        let tag = strip(tag);
        self.t
            .block_tags
            .iter()
            .find(|(t, _)| *t == tag)
            .map_or(&[][..], |(_, b)| b)
    }

    /// Whether a block (`minecraft:` optional) is in a vanilla block tag.
    pub fn block_has_tag(self, block: &str, tag: &str) -> bool {
        let block = strip(block);
        self.block_tag(tag).binary_search(&block).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registries() {
        let old = PhysicsData::of(ProtocolVersion::V1_21_1);
        let new = PhysicsData::of(ProtocolVersion::V26_3);
        for d in [old, new] {
            let id = d.attribute_id("minecraft:movement_speed").unwrap();
            assert_eq!(d.attribute_name(id), Some("movement_speed"));
            assert!(d.attribute_id("jump_strength").is_some());
            let e = d.effect_id("slow_falling").unwrap();
            assert_eq!(d.effect_name(e), Some("slow_falling"));
            assert!(d.block_has_tag("minecraft:ladder", "climbable"));
            assert!(d.block_has_tag("oak_fence", "fences"));
            assert!(!d.block_has_tag("oak_fence_gate", "fences"));
        }
        assert_eq!(old.effect_id("speed"), Some(0));
        assert!(old.attribute_id("friction_modifier").is_none());
        assert!(new.attribute_id("friction_modifier").is_some());
        assert!(new.block_has_tag("honey_block", "suppresses_bounce"));
        assert!(old.block_tag("suppresses_bounce").is_empty());
    }
}
