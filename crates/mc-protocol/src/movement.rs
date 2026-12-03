//! Packets the local player's movement reads and writes: abilities,
//! attributes, mob effects, explosion knockback, game events, and the
//! serverbound `player_command` / `player_input` / `player_abilities`.

use crate::codec::{Reader, Result, Writer};
use crate::ProtocolVersion::{self, *};

/// Clientbound `player_abilities`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerAbilities {
    /// 1 invulnerable, 2 flying, 4 may fly, 8 instabuild.
    pub flags: u8,
    pub fly_speed: f32,
    pub walk_speed: f32,
}

impl PlayerAbilities {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            flags: r.u8()?,
            fly_speed: r.f32()?,
            walk_speed: r.f32()?,
        })
    }
}

/// Serverbound `player_abilities`: only the flying bit (2) is read.
pub fn encode_abilities(w: &mut Writer, flying: bool) {
    w.u8(if flying { 2 } else { 0 });
}

/// One attribute modifier of `update_attributes`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeModifier {
    pub id: String,
    pub amount: f64,
    /// 0 add value, 1 add multiplied base, 2 add multiplied total.
    pub operation: u8,
}

/// One attribute of `update_attributes`.
#[derive(Debug, Clone, PartialEq)]
pub struct AttributeSnapshot {
    /// `minecraft:attribute` registry id.
    pub attribute: i32,
    pub base: f64,
    pub modifiers: Vec<AttributeModifier>,
}

/// Clientbound `update_attributes`.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateAttributes {
    pub entity_id: i32,
    pub attributes: Vec<AttributeSnapshot>,
}

impl UpdateAttributes {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        let entity_id = r.var_i32()?;
        let n = r.var_i32()?.clamp(0, 1024) as usize;
        let mut attributes = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let attribute = r.var_i32()?;
            let base = r.f64()?;
            let m = r.var_i32()?.clamp(0, 1024) as usize;
            let mut modifiers = Vec::with_capacity(m.min(16));
            for _ in 0..m {
                modifiers.push(AttributeModifier {
                    id: r.string()?,
                    amount: r.f64()?,
                    operation: r.var_i32()? as u8,
                });
            }
            attributes.push(AttributeSnapshot {
                attribute,
                base,
                modifiers,
            });
        }
        Ok(Self {
            entity_id,
            attributes,
        })
    }
}

/// Clientbound `update_mob_effect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateMobEffect {
    pub entity_id: i32,
    /// `minecraft:mob_effect` registry id.
    pub effect: i32,
    pub amplifier: i32,
    /// Ticks; -1 for infinite.
    pub duration: i32,
    pub flags: u8,
}

impl UpdateMobEffect {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            entity_id: r.var_i32()?,
            effect: r.var_i32()?,
            amplifier: r.var_i32()?,
            duration: r.var_i32()?,
            flags: r.u8()?,
        })
    }
}

/// Clientbound `remove_mob_effect`: (entity id, effect id).
pub fn decode_remove_mob_effect(r: &mut Reader) -> Result<(i32, i32)> {
    Ok((r.var_i32()?, r.var_i32()?))
}

/// Knockback the local player takes from clientbound `explode`, if any.
pub fn decode_explode_knockback(r: &mut Reader, v: ProtocolVersion) -> Result<Option<[f64; 3]>> {
    if v == V1_21_1 {
        r.f64()?;
        r.f64()?;
        r.f64()?;
        r.f32()?;
        let n = r.var_i32()?.max(0) as usize;
        r.skip(n * 3)?;
        let k = [r.f32()? as f64, r.f32()? as f64, r.f32()? as f64];
        return Ok(Some(k));
    }
    r.f64()?;
    r.f64()?;
    r.f64()?;
    if v >= V1_21_10 {
        r.f32()?; // radius
        r.i32()?; // block count
    }
    if r.bool()? {
        Ok(Some([r.f64()?, r.f64()?, r.f64()?]))
    } else {
        Ok(None)
    }
}

/// `game_event` id: change game mode (param = mode id).
pub const GAME_EVENT_CHANGE_GAME_MODE: u8 = 3;

/// Clientbound `game_event`: (event id, parameter).
pub fn decode_game_event(r: &mut Reader) -> Result<(u8, f32)> {
    Ok((r.u8()?, r.f32()?))
}

/// `player_command` actions the movement code sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerAction {
    /// Until 1.21.5 (1.21.6 derives sneaking from `player_input`).
    PressShiftKey,
    ReleaseShiftKey,
    StartSprinting,
    StopSprinting,
}

impl PlayerAction {
    /// Wire id; `None` where the action no longer exists.
    pub fn id(self, v: ProtocolVersion) -> Option<i32> {
        let shift = v < V1_21_6;
        Some(match self {
            Self::PressShiftKey if shift => 0,
            Self::ReleaseShiftKey if shift => 1,
            Self::PressShiftKey | Self::ReleaseShiftKey => return None,
            Self::StartSprinting => 1 + 2 * shift as i32,
            Self::StopSprinting => 2 + 2 * shift as i32,
        })
    }
}

/// Serverbound `player_command`.
pub fn encode_player_command(w: &mut Writer, entity_id: i32, action_id: i32) {
    w.var_i32(entity_id).var_i32(action_id).var_i32(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_ids() {
        assert_eq!(PlayerAction::PressShiftKey.id(V1_21_1), Some(0));
        assert_eq!(PlayerAction::StartSprinting.id(V1_21_5), Some(3));
        assert_eq!(PlayerAction::StopSprinting.id(V1_21_5), Some(4));
        assert_eq!(PlayerAction::PressShiftKey.id(V1_21_6), None);
        assert_eq!(PlayerAction::StartSprinting.id(V26_3), Some(1));
        assert_eq!(PlayerAction::StopSprinting.id(V26_3), Some(2));
    }

    #[test]
    fn attributes_round_trip() {
        let mut b = Vec::new();
        Writer::new(&mut b)
            .var_i32(5)
            .var_i32(1)
            .var_i32(17)
            .f64(0.1)
            .var_i32(1)
            .str("minecraft:sprinting")
            .f64(0.3)
            .var_i32(2);
        let u = UpdateAttributes::decode(&mut Reader::new(&b)).unwrap();
        assert_eq!(u.entity_id, 5);
        assert_eq!(u.attributes[0].attribute, 17);
        assert_eq!(u.attributes[0].modifiers[0].operation, 2);
    }

    #[test]
    fn explode_knockback() {
        let mut b = Vec::new();
        Writer::new(&mut b)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0)
            .f32(4.0)
            .i32(0)
            .bool(true)
            .f64(0.5)
            .f64(0.25)
            .f64(-1.0);
        let k = decode_explode_knockback(&mut Reader::new(&b), V26_3).unwrap();
        assert_eq!(k, Some([0.5, 0.25, -1.0]));
    }
}
