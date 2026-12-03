//! Typed, version-aware packet layouts.
//!
//! Every layout here was checked against Mojang's decompiled source (26.x
//! jars ship unobfuscated) and minecraft-data for 1.21.x. Version gates use
//! `ProtocolVersion` ordering, e.g. `v >= V1_21_3`.
//!
//! Clientbound packets implement `decode`, serverbound ones `encode`. Packets
//! without fields or with a single primitive are handled inline by the client.

use crate::codec::{BlockPos, Reader, Result, Writer};
use crate::generated::ProtocolVersion::{self, *};
use crate::nbt::{self, Tag};

// ---------------------------------------------------------------- handshake

pub const INTENT_STATUS: i32 = 1;
pub const INTENT_LOGIN: i32 = 2;
pub const INTENT_TRANSFER: i32 = 3;

pub struct Intention<'a> {
    pub protocol: i32,
    pub host: &'a str,
    pub port: u16,
    pub intent: i32,
}

impl Intention<'_> {
    pub fn encode(&self, w: &mut Writer) {
        w.var_i32(self.protocol)
            .str(self.host)
            .u16(self.port)
            .var_i32(self.intent);
    }
}

// -------------------------------------------------------------------- login

/// `minecraft:hello` (serverbound) — Login Start.
pub struct LoginHello<'a> {
    pub name: &'a str,
    pub uuid: u128,
}

impl LoginHello<'_> {
    pub fn encode(&self, w: &mut Writer) {
        w.str(self.name).uuid(self.uuid);
    }
}

/// `minecraft:hello` (clientbound) — Encryption Request.
#[derive(Debug)]
pub struct EncryptionRequest<'a> {
    pub server_id: &'a str,
    pub public_key: &'a [u8],
    pub challenge: &'a [u8],
    pub should_authenticate: bool,
}

impl<'a> EncryptionRequest<'a> {
    pub fn decode(r: &mut Reader<'a>, _v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            server_id: r.str()?,
            public_key: r.byte_array()?,
            challenge: r.byte_array()?,
            should_authenticate: r.bool()?,
        })
    }
}

/// `minecraft:key` (serverbound) — Encryption Response. Both fields are
/// RSA-encrypted (PKCS#1 v1.5) with the server's public key.
pub struct EncryptionResponse<'a> {
    pub shared_secret: &'a [u8],
    pub challenge: &'a [u8],
}

impl EncryptionResponse<'_> {
    pub fn encode(&self, w: &mut Writer) {
        w.byte_array(self.shared_secret).byte_array(self.challenge);
    }
}

#[derive(Debug, Clone)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GameProfile {
    pub uuid: u128,
    pub name: String,
    pub properties: Vec<ProfileProperty>,
}

impl GameProfile {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        let uuid = r.uuid()?;
        let name = r.string()?;
        let n = r.len_prefix(3)?;
        let mut properties = Vec::with_capacity(n);
        for _ in 0..n {
            properties.push(ProfileProperty {
                name: r.string()?,
                value: r.string()?,
                signature: r.option(|r| r.string())?,
            });
        }
        Ok(Self {
            uuid,
            name,
            properties,
        })
    }
}

/// `minecraft:game_profile` (1.21.1) / `minecraft:login_finished` (1.21.2+).
#[derive(Debug, Clone)]
pub struct LoginFinished {
    pub profile: GameProfile,
    /// 26.2+: per-login session id.
    pub session_id: Option<u128>,
}

impl LoginFinished {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        let profile = GameProfile::decode(r)?;
        if v == V1_21_1 {
            r.bool()?; // strictErrorHandling, removed in 1.21.2
        }
        let session_id = if v >= V26_2 { Some(r.uuid()?) } else { None };
        Ok(Self {
            profile,
            session_id,
        })
    }
}

/// `minecraft:custom_query` — Login Plugin Request.
pub struct CustomQuery<'a> {
    pub transaction_id: i32,
    pub channel: &'a str,
    pub data: &'a [u8],
}

impl<'a> CustomQuery<'a> {
    pub fn decode(r: &mut Reader<'a>, _v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            transaction_id: r.var_i32()?,
            channel: r.str()?,
            data: r.rest(),
        })
    }
}

// ------------------------------------------------------------ configuration

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ChatVisibility {
    Full = 0,
    System = 1,
    Hidden = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ParticleStatus {
    All = 0,
    Decreased = 1,
    Minimal = 2,
}

/// `minecraft:client_information` (configuration + play).
#[derive(Debug, Clone)]
pub struct ClientInformation {
    pub locale: String,
    pub view_distance: i8,
    pub chat_visibility: ChatVisibility,
    pub chat_colors: bool,
    /// Displayed skin parts bit mask (0x7F = everything).
    pub skin_parts: u8,
    /// 0 = left, 1 = right.
    pub main_hand: i32,
    pub text_filtering: bool,
    pub allows_listing: bool,
    /// 1.21.2+.
    pub particle_status: ParticleStatus,
}

impl Default for ClientInformation {
    fn default() -> Self {
        Self {
            locale: "en_us".into(),
            view_distance: 2,
            chat_visibility: ChatVisibility::Full,
            chat_colors: true,
            skin_parts: 0x7F,
            main_hand: 1,
            text_filtering: false,
            allows_listing: true,
            particle_status: ParticleStatus::Minimal,
        }
    }
}

impl ClientInformation {
    pub fn encode(&self, w: &mut Writer, v: ProtocolVersion) {
        w.str(&self.locale)
            .i8(self.view_distance)
            .var_i32(self.chat_visibility as i32)
            .bool(self.chat_colors)
            .u8(self.skin_parts)
            .var_i32(self.main_hand)
            .bool(self.text_filtering)
            .bool(self.allows_listing);
        if v >= V1_21_3 {
            w.var_i32(self.particle_status as i32);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

pub fn decode_known_packs(r: &mut Reader) -> Result<Vec<KnownPack>> {
    let n = r.len_prefix(3)?;
    (0..n)
        .map(|_| {
            Ok(KnownPack {
                namespace: r.string()?,
                id: r.string()?,
                version: r.string()?,
            })
        })
        .collect()
}

pub fn encode_known_packs(w: &mut Writer, packs: &[KnownPack]) {
    w.var_i32(packs.len() as i32);
    for p in packs {
        w.str(&p.namespace).str(&p.id).str(&p.version);
    }
}

/// `minecraft:registry_data`. Entries are visited lazily so callers can skip
/// the (large) NBT bodies they do not need.
pub struct RegistryData<'a> {
    pub registry: &'a str,
    pub count: usize,
    r: Reader<'a>,
}

impl<'a> RegistryData<'a> {
    pub fn decode(r: &mut Reader<'a>, _v: ProtocolVersion) -> Result<Self> {
        let registry = r.str()?;
        let count = r.len_prefix(2)?;
        Ok(Self {
            registry,
            count,
            r: r.clone(),
        })
    }

    /// Call `f(entry_id, data)` for each entry. `data` is `None` when the
    /// server relies on a known pack (or for empty entries).
    pub fn for_each(mut self, mut f: impl FnMut(&'a str, Option<Tag>)) -> Result<()> {
        for _ in 0..self.count {
            let id = self.r.str()?;
            let data = if self.r.bool()? {
                nbt::read(&mut self.r)?
            } else {
                None
            };
            f(id, data);
        }
        Ok(())
    }

    /// Only the entry ids, skipping NBT bodies without allocation.
    pub fn for_each_id(mut self, mut f: impl FnMut(&'a str)) -> Result<()> {
        for _ in 0..self.count {
            f(self.r.str()?);
            if self.r.bool()? {
                nbt::skip(&mut self.r)?;
            }
        }
        Ok(())
    }
}

/// `minecraft:resource_pack_push`.
#[derive(Debug)]
pub struct ResourcePackPush<'a> {
    pub uuid: u128,
    pub url: &'a str,
    pub hash: &'a str,
    pub required: bool,
}

impl<'a> ResourcePackPush<'a> {
    pub fn decode(r: &mut Reader<'a>, _v: ProtocolVersion) -> Result<Self> {
        // The optional prompt component follows; not needed.
        Ok(Self {
            uuid: r.uuid()?,
            url: r.str()?,
            hash: r.str()?,
            required: r.bool()?,
        })
    }
}

/// Serverbound `minecraft:resource_pack` statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ResourcePackStatus {
    SuccessfullyLoaded = 0,
    Declined = 1,
    FailedDownload = 2,
    Accepted = 3,
    Downloaded = 4,
    InvalidUrl = 5,
    FailedReload = 6,
    Discarded = 7,
}

// --------------------------------------------------------------------- play

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameMode {
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl GameMode {
    pub fn from_id(id: i8) -> Option<Self> {
        Some(match id {
            0 => Self::Survival,
            1 => Self::Creative,
            2 => Self::Adventure,
            3 => Self::Spectator,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct GlobalPos {
    pub dimension: String,
    pub pos: BlockPos,
}

/// `CommonPlayerSpawnInfo`, shared by Login and Respawn.
#[derive(Debug, Clone)]
pub struct SpawnInfo {
    /// Index into the `minecraft:dimension_type` registry.
    pub dimension_type: i32,
    pub dimension: String,
    pub hashed_seed: i64,
    pub game_mode: GameMode,
    pub previous_game_mode: Option<GameMode>,
    pub is_debug: bool,
    pub is_flat: bool,
    pub last_death: Option<GlobalPos>,
    pub portal_cooldown: i32,
    /// 1.21.2+ (63 before).
    pub sea_level: i32,
}

impl SpawnInfo {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            dimension_type: r.var_i32()?,
            dimension: r.string()?,
            hashed_seed: r.i64()?,
            game_mode: GameMode::from_id(r.i8()?).unwrap_or(GameMode::Survival),
            previous_game_mode: GameMode::from_id(r.i8()?),
            is_debug: r.bool()?,
            is_flat: r.bool()?,
            last_death: r.option(|r| {
                Ok(GlobalPos {
                    dimension: r.string()?,
                    pos: r.position()?,
                })
            })?,
            portal_cooldown: r.var_i32()?,
            sea_level: if v >= V1_21_3 { r.var_i32()? } else { 63 },
        })
    }
}

/// Play `minecraft:login`.
#[derive(Debug, Clone)]
pub struct JoinGame {
    pub entity_id: i32,
    pub hardcore: bool,
    pub dimensions: Vec<String>,
    pub max_players: i32,
    pub view_distance: i32,
    pub simulation_distance: i32,
    pub reduced_debug_info: bool,
    pub show_death_screen: bool,
    pub do_limited_crafting: bool,
    pub spawn: SpawnInfo,
    /// 26.2+.
    pub online_mode: Option<bool>,
    pub enforces_secure_chat: bool,
}

impl JoinGame {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        let entity_id = r.i32()?;
        let hardcore = r.bool()?;
        let n = r.len_prefix(1)?;
        let dimensions = (0..n).map(|_| r.string()).collect::<Result<_>>()?;
        Ok(Self {
            entity_id,
            hardcore,
            dimensions,
            max_players: r.var_i32()?,
            view_distance: r.var_i32()?,
            simulation_distance: r.var_i32()?,
            reduced_debug_info: r.bool()?,
            show_death_screen: r.bool()?,
            do_limited_crafting: r.bool()?,
            spawn: SpawnInfo::decode(r, v)?,
            online_mode: if v >= V26_2 { Some(r.bool()?) } else { None },
            enforces_secure_chat: r.bool()?,
        })
    }
}

/// Play `minecraft:respawn`.
#[derive(Debug, Clone)]
pub struct Respawn {
    pub spawn: SpawnInfo,
    /// Bit 0: keep attributes, bit 1: keep entity data.
    pub data_to_keep: u8,
}

impl Respawn {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            spawn: SpawnInfo::decode(r, v)?,
            data_to_keep: r.u8()?,
        })
    }
}

/// Bits of the `Relative` set in player position packets.
pub mod relative {
    pub const X: u32 = 1 << 0;
    pub const Y: u32 = 1 << 1;
    pub const Z: u32 = 1 << 2;
    pub const Y_ROT: u32 = 1 << 3;
    pub const X_ROT: u32 = 1 << 4;
    pub const DELTA_X: u32 = 1 << 5;
    pub const DELTA_Y: u32 = 1 << 6;
    pub const DELTA_Z: u32 = 1 << 7;
    pub const ROTATE_DELTA: u32 = 1 << 8;
}

/// Play `minecraft:player_position` (Synchronize Player Position).
#[derive(Debug, Clone, Copy)]
pub struct PlayerPosition {
    pub teleport_id: i32,
    pub pos: [f64; 3],
    /// 1.21.2+; zero before.
    pub delta: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    /// [`relative`] flags.
    pub relatives: u32,
}

impl PlayerPosition {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        if v == V1_21_1 {
            let pos = [r.f64()?, r.f64()?, r.f64()?];
            let (yaw, pitch) = (r.f32()?, r.f32()?);
            let relatives = r.u8()? as u32;
            let teleport_id = r.var_i32()?;
            return Ok(Self {
                teleport_id,
                pos,
                delta: [0.0; 3],
                yaw,
                pitch,
                relatives,
            });
        }
        Ok(Self {
            teleport_id: r.var_i32()?,
            pos: [r.f64()?, r.f64()?, r.f64()?],
            delta: [r.f64()?, r.f64()?, r.f64()?],
            yaw: r.f32()?,
            pitch: r.f32()?,
            relatives: r.i32()? as u32,
        })
    }

    /// Apply to a current position/rotation, honouring relative flags.
    pub fn apply(&self, pos: &mut [f64; 3], yaw: &mut f32, pitch: &mut f32) {
        use relative::*;
        for (i, bit) in [X, Y, Z].into_iter().enumerate() {
            pos[i] = if self.relatives & bit != 0 {
                pos[i] + self.pos[i]
            } else {
                self.pos[i]
            };
        }
        *yaw = if self.relatives & Y_ROT != 0 {
            *yaw + self.yaw
        } else {
            self.yaw
        };
        *pitch = if self.relatives & X_ROT != 0 {
            *pitch + self.pitch
        } else {
            self.pitch
        };
        *pitch = pitch.clamp(-90.0, 90.0);
    }

    /// The velocity after the teleport. `old_rot` is (yaw, pitch) before
    /// [`apply`](Self::apply), `new_rot` after it. 1.21.1 keeps the
    /// velocity of relative position axes and zeroes the others; 1.21.2+
    /// carries a delta with its own relative flags (and may rotate the
    /// current velocity along with the view).
    pub fn apply_velocity(
        &self,
        v: ProtocolVersion,
        vel: &mut [f64; 3],
        old_rot: (f32, f32),
        new_rot: (f32, f32),
    ) {
        use relative::*;
        if v == V1_21_1 {
            for (i, bit) in [X, Y, Z].into_iter().enumerate() {
                if self.relatives & bit == 0 {
                    vel[i] = 0.0;
                }
            }
            return;
        }
        let mut cur = *vel;
        if self.relatives & ROTATE_DELTA != 0 {
            let (dy, dx) = (old_rot.0 - new_rot.0, old_rot.1 - new_rot.1);
            let a = (dx as f64).to_radians() as f32;
            let (c, s) = (a.cos() as f64, a.sin() as f64);
            cur = [cur[0], cur[1] * c + cur[2] * s, cur[2] * c - cur[1] * s];
            let a = (dy as f64).to_radians() as f32;
            let (c, s) = (a.cos() as f64, a.sin() as f64);
            cur = [cur[0] * c + cur[2] * s, cur[1], cur[2] * c - cur[0] * s];
        }
        for (i, bit) in [DELTA_X, DELTA_Y, DELTA_Z].into_iter().enumerate() {
            vel[i] = if self.relatives & bit != 0 {
                cur[i] + self.delta[i]
            } else {
                self.delta[i]
            };
        }
    }
}

/// Serverbound `minecraft:accept_teleportation`.
pub struct AcceptTeleportation {
    pub teleport_id: i32,
    /// 26.3+: the resulting position and rotation.
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl AcceptTeleportation {
    pub fn encode(&self, w: &mut Writer, v: ProtocolVersion) {
        w.var_i32(self.teleport_id);
        if v >= V26_3 {
            w.f64(self.pos[0])
                .f64(self.pos[1])
                .f64(self.pos[2])
                .f32(self.yaw)
                .f32(self.pitch);
        }
    }
}

/// Movement flags for serverbound move packets (1.21.2+ use a bit field,
/// 1.21.1 only a boolean on-ground).
pub fn encode_move_flags(
    w: &mut Writer,
    v: ProtocolVersion,
    on_ground: bool,
    horizontal_collision: bool,
) {
    if v >= V1_21_3 {
        w.u8(on_ground as u8 | (horizontal_collision as u8) << 1);
    } else {
        w.bool(on_ground);
    }
}

/// Play `minecraft:set_health`.
#[derive(Debug, Clone, Copy)]
pub struct SetHealth {
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
}

impl SetHealth {
    pub fn decode(r: &mut Reader, _v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            health: r.f32()?,
            food: r.var_i32()?,
            saturation: r.f32()?,
        })
    }
}

/// Play `minecraft:system_chat`.
#[derive(Debug, Clone)]
pub struct SystemChat {
    pub content: Option<Tag>,
    pub overlay: bool,
}

impl SystemChat {
    pub fn decode(r: &mut Reader, _v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            content: nbt::read(r)?,
            overlay: r.bool()?,
        })
    }
}

/// Serverbound `minecraft:client_command` actions.
pub const CLIENT_COMMAND_PERFORM_RESPAWN: i32 = 0;
pub const CLIENT_COMMAND_REQUEST_STATS: i32 = 1;

/// `minecraft:chat_session_update` (play, serverbound): the bot's chat session
/// (`RemoteChatSession.Data`): session id + Mojang-signed profile public key.
pub struct ChatSessionUpdate<'a> {
    pub session_id: u128,
    /// Key expiry, epoch milliseconds (`ByteBufCodecs.INSTANT`).
    pub expires_at: i64,
    /// X.509 `SubjectPublicKeyInfo` DER (`PublicKey.getEncoded()`).
    pub public_key: &'a [u8],
    /// Mojang's signature over `uuid || expires_at || public_key`.
    pub key_signature: &'a [u8],
}

impl ChatSessionUpdate<'_> {
    pub fn encode(&self, w: &mut Writer) {
        w.uuid(self.session_id)
            .i64(self.expires_at)
            .byte_array(self.public_key)
            .byte_array(self.key_signature);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_decode_versions() {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.var_i32(7)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0)
            .f64(0.0)
            .f64(0.0)
            .f64(0.0)
            .f32(90.0)
            .f32(10.0)
            .i32(relative::Y as i32);
        let p = PlayerPosition::decode(&mut Reader::new(&b), V26_3).unwrap();
        assert_eq!(p.teleport_id, 7);
        let (mut pos, mut yaw, mut pitch) = ([0.0, 10.0, 0.0], 0.0, 0.0);
        p.apply(&mut pos, &mut yaw, &mut pitch);
        assert_eq!(pos, [1.0, 12.0, 3.0]);

        let mut b = Vec::new();
        Writer::new(&mut b)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0)
            .f32(0.0)
            .f32(0.0)
            .u8(0)
            .var_i32(9);
        let p = PlayerPosition::decode(&mut Reader::new(&b), V1_21_1).unwrap();
        assert_eq!((p.teleport_id, p.pos), (9, [1.0, 2.0, 3.0]));
    }
}
