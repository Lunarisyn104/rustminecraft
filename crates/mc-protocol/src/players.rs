//! Player list (tab list), teams and scoreboard packets.
//!
//! Version differences (from Mojang's decompiled source):
//! * `player_info_update` actions: 1.21.2 adds `update_list_order`, 1.21.4
//!   `update_hat`. The action set is a fixed bit set over the enum.
//! * `set_player_team`: 1.21.5 sends name-tag visibility and collision rule
//!   as VarInt ids instead of strings; 26.2 reorders the parameters (display
//!   name, prefix, suffix, visibility, collision, optional color, options).

use crate::codec::{Reader, Result};
use crate::generated::ProtocolVersion::{self, *};
use crate::{nbt, text};

fn component(r: &mut Reader) -> Result<String> {
    Ok(nbt::read(r)?
        .as_ref()
        .map(text::nbt_to_plain)
        .unwrap_or_default())
}

/// A profile property (`textures` with its signature, usually).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

/// Chat session announced by another player (`RemoteChatSession.Data`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSession {
    pub session_id: u128,
    pub expires_at: i64,
    pub public_key: Vec<u8>,
    pub key_signature: Vec<u8>,
}

/// Fields of one `player_info_update` entry; `None` = not in this packet.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerInfoEntry {
    pub uuid: u128,
    /// `add_player`: name and properties.
    pub add: Option<(String, Vec<Property>)>,
    /// `initialize_chat`: `Some(None)` clears the session.
    pub chat: Option<Option<ChatSession>>,
    pub game_mode: Option<i32>,
    pub listed: Option<bool>,
    pub latency: Option<i32>,
    /// `update_display_name`: `Some(None)` clears it.
    pub display_name: Option<Option<String>>,
    pub list_order: Option<i32>,
    pub show_hat: Option<bool>,
}

/// `minecraft:player_info_update`: calls `f` for every entry.
pub fn decode_player_info_update(
    r: &mut Reader,
    v: ProtocolVersion,
    mut f: impl FnMut(PlayerInfoEntry),
) -> Result<()> {
    let actions = r.u8()?; // fixed bit set, at most 8 actions
    let n_actions = if v >= V1_21_4 {
        8
    } else if v >= V1_21_3 {
        7
    } else {
        6
    };
    let has = |i: u32| i < n_actions && actions & (1 << i) != 0;
    let n = r.len_prefix(16)?;
    for _ in 0..n {
        let mut e = PlayerInfoEntry {
            uuid: r.uuid()?,
            ..Default::default()
        };
        if has(0) {
            let name = r.string()?;
            let np = r.len_prefix(3)?;
            let mut props = Vec::with_capacity(np);
            for _ in 0..np {
                props.push(Property {
                    name: r.string()?,
                    value: r.string()?,
                    signature: r.option(|r| r.string())?,
                });
            }
            e.add = Some((name, props));
        }
        if has(1) {
            e.chat = Some(r.option(|r| {
                Ok(ChatSession {
                    session_id: r.uuid()?,
                    expires_at: r.i64()?,
                    public_key: r.byte_array()?.to_vec(),
                    key_signature: r.byte_array()?.to_vec(),
                })
            })?);
        }
        if has(2) {
            e.game_mode = Some(r.var_i32()?);
        }
        if has(3) {
            e.listed = Some(r.bool()?);
        }
        if has(4) {
            e.latency = Some(r.var_i32()?);
        }
        if has(5) {
            e.display_name = Some(r.option(component)?);
        }
        if has(6) {
            e.list_order = Some(r.var_i32()?);
        }
        if has(7) {
            e.show_hat = Some(r.bool()?);
        }
        f(e);
    }
    Ok(())
}

/// `minecraft:player_info_remove`.
pub fn decode_player_info_remove(r: &mut Reader) -> Result<Vec<u128>> {
    let n = r.len_prefix(16)?;
    (0..n).map(|_| r.uuid()).collect()
}

/// Name tag visibility / collision rule: `always`, `never`, then the two
/// team-relative values (ids as in vanilla `Team.Visibility` /
/// `Team.CollisionRule`).
fn team_rule(r: &mut Reader, v: ProtocolVersion, names: [&str; 4]) -> Result<u8> {
    if v >= V1_21_5 {
        return Ok(r.var_i32()?.clamp(0, 3) as u8);
    }
    let s = r.str()?;
    Ok(names.iter().position(|n| *n == s).unwrap_or(0) as u8)
}

/// Team display settings (`ClientboundSetPlayerTeamPacket.Parameters`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TeamParameters {
    pub display_name: String,
    pub prefix: String,
    pub suffix: String,
    /// Bit 0: friendly fire, bit 1: see invisible teammates.
    pub options: u8,
    /// 0 always, 1 never, 2 hide for other teams, 3 hide for own team.
    pub name_tag_visibility: u8,
    /// 0 always, 1 never, 2 push other teams, 3 push own team.
    pub collision_rule: u8,
    /// Team color 0..=15 (`black` .. `white`), `None` = no color.
    pub color: Option<u8>,
}

impl TeamParameters {
    fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        const VIS: [&str; 4] = ["always", "never", "hideForOtherTeams", "hideForOwnTeam"];
        const COL: [&str; 4] = ["always", "never", "pushOtherTeams", "pushOwnTeam"];
        if v >= V26_2 {
            return Ok(Self {
                display_name: component(r)?,
                prefix: component(r)?,
                suffix: component(r)?,
                name_tag_visibility: team_rule(r, v, VIS)?,
                collision_rule: team_rule(r, v, COL)?,
                color: r.option(|r| Ok(r.var_i32()? as u8))?,
                options: r.u8()?,
            });
        }
        let display_name = component(r)?;
        let options = r.u8()?;
        let name_tag_visibility = team_rule(r, v, VIS)?;
        let collision_rule = team_rule(r, v, COL)?;
        // ChatFormatting ordinal: 0..=15 are colors; formats and RESET mean none.
        let color = Some(r.var_i32()?)
            .filter(|c| (0..16).contains(c))
            .map(|c| c as u8);
        Ok(Self {
            display_name,
            prefix: component(r)?,
            suffix: component(r)?,
            options,
            name_tag_visibility,
            collision_rule,
            color,
        })
    }
}

/// `minecraft:set_player_team`.
#[derive(Debug, Clone, PartialEq)]
pub enum TeamUpdate {
    Create(TeamParameters, Vec<String>),
    Remove,
    Change(TeamParameters),
    AddPlayers(Vec<String>),
    RemovePlayers(Vec<String>),
}

pub fn decode_set_player_team(r: &mut Reader, v: ProtocolVersion) -> Result<(String, TeamUpdate)> {
    let name = r.string()?;
    let method = r.i8()?;
    let players = |r: &mut Reader| -> Result<Vec<String>> {
        let n = r.len_prefix(1)?;
        (0..n).map(|_| r.string()).collect()
    };
    let u = match method {
        0 => {
            let p = TeamParameters::decode(r, v)?;
            TeamUpdate::Create(p, players(r)?)
        }
        1 => TeamUpdate::Remove,
        2 => TeamUpdate::Change(TeamParameters::decode(r, v)?),
        3 => TeamUpdate::AddPlayers(players(r)?),
        4 => TeamUpdate::RemovePlayers(players(r)?),
        _ => return Err(crate::Error::Invalid("team method")),
    };
    Ok((name, u))
}

/// How a score is displayed (`NumberFormat`).
#[derive(Debug, Clone, PartialEq)]
pub enum NumberFormat {
    Blank,
    /// Styled number (style kept as raw NBT).
    Styled(Box<[u8]>),
    /// Fixed text instead of the number.
    Fixed(String),
}

fn number_format(r: &mut Reader) -> Result<Option<NumberFormat>> {
    r.option(|r| {
        Ok(match r.var_i32()? {
            0 => NumberFormat::Blank,
            1 => {
                let start = r.rest();
                nbt::skip(r)?;
                NumberFormat::Styled(start[..start.len() - r.remaining()].into())
            }
            2 => NumberFormat::Fixed(component(r)?),
            _ => return Err(crate::Error::Invalid("number format type")),
        })
    })
}

/// `minecraft:set_objective`.
#[derive(Debug, Clone, PartialEq)]
pub enum ObjectiveUpdate {
    /// Create (method 0) or change (2).
    Set {
        display_name: String,
        /// 0 integer, 1 hearts.
        render_type: i32,
        number_format: Option<NumberFormat>,
    },
    Remove,
}

pub fn decode_set_objective(r: &mut Reader) -> Result<(String, ObjectiveUpdate)> {
    let name = r.string()?;
    let u = match r.i8()? {
        0 | 2 => ObjectiveUpdate::Set {
            display_name: component(r)?,
            render_type: r.var_i32()?,
            number_format: number_format(r)?,
        },
        _ => ObjectiveUpdate::Remove,
    };
    Ok((name, u))
}

/// `minecraft:set_score`.
#[derive(Debug, Clone, PartialEq)]
pub struct SetScore {
    pub owner: String,
    pub objective: String,
    pub value: i32,
    pub display: Option<String>,
    pub number_format: Option<NumberFormat>,
}

impl SetScore {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            owner: r.string()?,
            objective: r.string()?,
            value: r.var_i32()?,
            display: r.option(component)?,
            number_format: number_format(r)?,
        })
    }
}

/// `minecraft:reset_score`: owner and objective (`None` = all objectives).
pub fn decode_reset_score(r: &mut Reader) -> Result<(String, Option<String>)> {
    Ok((r.string()?, r.option(|r| r.string())?))
}

/// `minecraft:set_display_objective`: display slot id and objective name
/// (empty = clear the slot). Slots: 0 list, 1 sidebar, 2 below name,
/// 3..=18 team-colored sidebars.
pub fn decode_set_display_objective(r: &mut Reader) -> Result<(i32, String)> {
    Ok((r.var_i32()?, r.string()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Writer;

    fn empty_text(w: &mut Writer) {
        // Network NBT string tag "".
        w.u8(nbt::STRING).u16(0);
    }

    #[test]
    fn team_versions() {
        // 1.21.4: string rules, ChatFormatting color.
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.str("red").i8(0);
        empty_text(&mut w);
        w.u8(3).str("hideForOwnTeam").str("never").var_i32(12);
        empty_text(&mut w);
        empty_text(&mut w);
        w.var_i32(2).str("A").str("B");
        let (n, u) = decode_set_player_team(&mut Reader::new(&b), V1_21_4).unwrap();
        assert_eq!(n, "red");
        let TeamUpdate::Create(p, players) = u else {
            panic!()
        };
        assert_eq!(
            (p.options, p.name_tag_visibility, p.collision_rule, p.color),
            (3, 3, 1, Some(12))
        );
        assert_eq!(players, ["A", "B"]);

        // 26.2: reordered, optional color.
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.str("t").i8(2);
        empty_text(&mut w);
        empty_text(&mut w);
        empty_text(&mut w);
        w.var_i32(1).var_i32(2).bool(false).u8(1);
        let (_, u) = decode_set_player_team(&mut Reader::new(&b), V26_2).unwrap();
        let TeamUpdate::Change(p) = u else { panic!() };
        assert_eq!(
            (p.name_tag_visibility, p.collision_rule, p.color, p.options),
            (1, 2, None, 1)
        );
    }

    #[test]
    fn player_info() {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.u8(0b1001_0001)
            .var_i32(1)
            .uuid(5)
            .str("Bob")
            .var_i32(1)
            .str("textures")
            .str("abc")
            .bool(false);
        w.var_i32(42); // latency (bit 4)
        w.bool(true); // hat (bit 7)
        let mut got = Vec::new();
        decode_player_info_update(&mut Reader::new(&b), V26_3, |e| got.push(e)).unwrap();
        assert_eq!(got[0].add.as_ref().unwrap().0, "Bob");
        assert_eq!((got[0].latency, got[0].show_hat), (Some(42), Some(true)));
    }
}
