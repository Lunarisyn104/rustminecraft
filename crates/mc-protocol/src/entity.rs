//! Entity packets (clientbound play), checked against Mojang's decompiled
//! source of every supported version:
//!
//! * 1.21.2 (768): `teleport_entity` carries `PositionMoveRotation` +
//!   relative flags; `entity_position_sync` and `move_minecart_along_track`
//!   appear.
//! * 1.21.5 (770): `add_experience_orb` is gone (orbs use `add_entity`).
//! * 1.21.9 (773): velocities in `add_entity` / `set_entity_motion` use the
//!   packed low-precision `LpVec3` instead of three shorts (1/8000 block).
//! * 26.3 (777): `move_entity_*` pack on-ground and a step count into one
//!   VarInt and may carry several timed steps; `move_entity_rot` writes
//!   on-ground first; `entity_position_sync` carries a `PositionPath` and
//!   no velocity.

use crate::codec::{Reader, Result};
use crate::generated::ProtocolVersion::{self, *};
use crate::packets::relative;

/// A packed rotation byte (`Mth.unpackDegrees`).
#[inline]
pub fn unpack_degrees(b: i8) -> f32 {
    b as f32 * 360.0 / 256.0
}

/// Velocity of `add_entity` / `set_entity_motion` before 1.21.9.
fn short_velocity(r: &mut Reader) -> Result<[f64; 3]> {
    Ok([
        r.i16()? as f64 / 8000.0,
        r.i16()? as f64 / 8000.0,
        r.i16()? as f64 / 8000.0,
    ])
}

/// `LpVec3`: three 15-bit components scaled by a shared factor.
pub fn read_lp_vec3(r: &mut Reader) -> Result<[f64; 3]> {
    let lowest = r.u8()? as u64;
    if lowest == 0 {
        return Ok([0.0; 3]);
    }
    let middle = r.u8()? as u64;
    let highest = r.i32()? as u32 as u64;
    let buffer = highest << 16 | middle << 8 | lowest;
    let mut scale = lowest & 3;
    if lowest & 4 != 0 {
        scale |= (r.var_i32()? as u32 as u64) << 2;
    }
    let unpack = |v: u64| ((v & 32767) as f64).min(32766.0) * 2.0 / 32766.0 - 1.0;
    let s = scale as f64;
    Ok([
        unpack(buffer >> 3) * s,
        unpack(buffer >> 18) * s,
        unpack(buffer >> 33) * s,
    ])
}

fn velocity(r: &mut Reader, v: ProtocolVersion) -> Result<[f64; 3]> {
    if v >= V1_21_10 {
        read_lp_vec3(r)
    } else {
        short_velocity(r)
    }
}

fn vec3(r: &mut Reader) -> Result<[f64; 3]> {
    Ok([r.f64()?, r.f64()?, r.f64()?])
}

/// `minecraft:add_entity`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AddEntity {
    pub id: i32,
    pub uuid: u128,
    /// `minecraft:entity_type` network id.
    pub kind: u32,
    pub pos: [f64; 3],
    pub velocity: [f64; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    /// Type-specific data (falling block state, owner of projectiles, ...).
    pub data: i32,
}

impl AddEntity {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        let id = r.var_i32()?;
        let uuid = r.uuid()?;
        let kind = r.var_i32()? as u32;
        let pos = vec3(r)?;
        let lp = if v >= V1_21_10 {
            Some(read_lp_vec3(r)?)
        } else {
            None
        };
        let pitch = unpack_degrees(r.i8()?);
        let yaw = unpack_degrees(r.i8()?);
        let head_yaw = unpack_degrees(r.i8()?);
        let data = r.var_i32()?;
        let velocity = match lp {
            Some(l) => l,
            None => short_velocity(r)?,
        };
        Ok(Self {
            id,
            uuid,
            kind,
            pos,
            velocity,
            pitch,
            yaw,
            head_yaw,
            data,
        })
    }
}

/// `minecraft:add_experience_orb` (until 1.21.4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AddExperienceOrb {
    pub id: i32,
    pub pos: [f64; 3],
    pub value: i16,
}

impl AddExperienceOrb {
    pub fn decode(r: &mut Reader, _v: ProtocolVersion) -> Result<Self> {
        Ok(Self {
            id: r.var_i32()?,
            pos: vec3(r)?,
            value: r.i16()?,
        })
    }
}

/// `minecraft:remove_entities`: calls `f` for every id.
pub fn decode_remove_entities(r: &mut Reader, mut f: impl FnMut(i32)) -> Result<()> {
    let n = r.len_prefix(1)?;
    for _ in 0..n {
        f(r.var_i32()?);
    }
    Ok(())
}

/// Position delta of a `move_entity_*` packet, in 1/4096 block relative to
/// the entity's packet position base (`VecDeltaCodec`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveDelta {
    None,
    Linear([i16; 3]),
    /// 26.3+: several steps, each relative to the previous one, with the
    /// tick offset it happens at.
    Stepped(Vec<([i16; 3], i32)>),
}

/// `minecraft:move_entity_pos` / `_pos_rot` / `_rot`.
#[derive(Debug, Clone, PartialEq)]
pub struct MoveEntity {
    pub id: i32,
    pub delta: MoveDelta,
    /// `(yaw, pitch)` when the packet carries a rotation.
    pub rot: Option<(f32, f32)>,
    pub on_ground: bool,
}

fn delta3(r: &mut Reader) -> Result<[i16; 3]> {
    Ok([r.i16()?, r.i16()?, r.i16()?])
}

impl MoveEntity {
    /// `pos`/`rot`: which of the three packets this is.
    pub fn decode(r: &mut Reader, v: ProtocolVersion, pos: bool, rot: bool) -> Result<Self> {
        let id = r.var_i32()?;
        if v >= V26_3 {
            if !pos {
                let on_ground = r.bool()?;
                let yaw = unpack_degrees(r.i8()?);
                let pitch = unpack_degrees(r.i8()?);
                return Ok(Self {
                    id,
                    delta: MoveDelta::None,
                    rot: Some((yaw, pitch)),
                    on_ground,
                });
            }
            let props = r.var_i32()?;
            let steps = (props as u32 >> 1) as usize;
            let delta = if steps == 0 {
                MoveDelta::Linear(delta3(r)?)
            } else {
                if steps > r.remaining() / 7 {
                    return Err(crate::Error::Invalid("too many move steps"));
                }
                let mut v = Vec::with_capacity(steps);
                for _ in 0..steps {
                    let ticks = r.var_i32()?;
                    v.push((delta3(r)?, ticks));
                }
                MoveDelta::Stepped(v)
            };
            let rot = if rot {
                Some((unpack_degrees(r.i8()?), unpack_degrees(r.i8()?)))
            } else {
                None
            };
            return Ok(Self {
                id,
                delta,
                rot,
                on_ground: props & 1 != 0,
            });
        }
        let delta = if pos {
            MoveDelta::Linear(delta3(r)?)
        } else {
            MoveDelta::None
        };
        let rot = if rot {
            Some((unpack_degrees(r.i8()?), unpack_degrees(r.i8()?)))
        } else {
            None
        };
        Ok(Self {
            id,
            delta,
            rot,
            on_ground: r.bool()?,
        })
    }
}

/// Vanilla `VecDeltaCodec`: positions quantised to 1/4096 block.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VecDeltaCodec {
    pub base: [f64; 3],
}

impl VecDeltaCodec {
    #[inline]
    fn encode(x: f64) -> i64 {
        (x * 4096.0).round() as i64
    }

    /// `VecDeltaCodec.decode`: the position a delta points at.
    pub fn decode(&self, d: [i16; 3]) -> [f64; 3] {
        let mut p = self.base;
        for i in 0..3 {
            if d[i] != 0 {
                p[i] = (Self::encode(self.base[i]) + d[i] as i64) as f64 / 4096.0;
            }
        }
        p
    }

    /// Apply a move delta: returns the end position (vanilla then sets it as
    /// the new base).
    pub fn apply(&mut self, delta: &MoveDelta) -> Option<[f64; 3]> {
        let end = match delta {
            MoveDelta::None => return None,
            MoveDelta::Linear(d) => self.decode(*d),
            MoveDelta::Stepped(steps) => {
                let mut c = *self;
                for (d, _) in steps {
                    c.base = c.decode(*d);
                }
                c.base
            }
        };
        self.base = end;
        Some(end)
    }
}

/// `minecraft:rotate_head`.
pub fn decode_rotate_head(r: &mut Reader) -> Result<(i32, f32)> {
    Ok((r.var_i32()?, unpack_degrees(r.i8()?)))
}

/// `PositionMoveRotation`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PositionMoveRotation {
    pub pos: [f64; 3],
    pub delta: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
}

impl PositionMoveRotation {
    pub fn decode(r: &mut Reader) -> Result<Self> {
        Ok(Self {
            pos: vec3(r)?,
            delta: vec3(r)?,
            yaw: r.f32()?,
            pitch: r.f32()?,
        })
    }

    /// `PositionMoveRotation.calculateAbsolute` (without the `ROTATE_DELTA`
    /// rotation of the old velocity, which only matters for players).
    pub fn absolute(&self, current: &Self, relatives: u32) -> Self {
        use relative::*;
        let rel = |bit: u32| relatives & bit != 0;
        let mut out = *self;
        for (i, bit) in [X, Y, Z].into_iter().enumerate() {
            if rel(bit) {
                out.pos[i] += current.pos[i];
            }
        }
        for (i, bit) in [DELTA_X, DELTA_Y, DELTA_Z].into_iter().enumerate() {
            if rel(bit) {
                out.delta[i] += current.delta[i];
            }
        }
        if rel(Y_ROT) {
            out.yaw += current.yaw;
        }
        if rel(X_ROT) {
            out.pitch += current.pitch;
        }
        out.pitch = out.pitch.clamp(-90.0, 90.0);
        out
    }
}

/// `minecraft:teleport_entity`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeleportEntity {
    pub id: i32,
    pub change: PositionMoveRotation,
    /// [`relative`] flags (always 0 before 1.21.2: absolute, velocity kept).
    pub relatives: u32,
    pub on_ground: bool,
}

impl TeleportEntity {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        let id = r.var_i32()?;
        if v == V1_21_1 {
            let pos = vec3(r)?;
            let yaw = unpack_degrees(r.i8()?);
            let pitch = unpack_degrees(r.i8()?);
            return Ok(Self {
                id,
                change: PositionMoveRotation {
                    pos,
                    delta: [0.0; 3],
                    yaw,
                    pitch,
                },
                relatives: relative::DELTA_X | relative::DELTA_Y | relative::DELTA_Z,
                on_ground: r.bool()?,
            });
        }
        Ok(Self {
            id,
            change: PositionMoveRotation::decode(r)?,
            relatives: r.i32()? as u32,
            on_ground: r.bool()?,
        })
    }
}

/// `minecraft:entity_position_sync` (1.21.2+): absolute position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityPositionSync {
    pub id: i32,
    /// End position (26.3+: of the position path).
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

impl EntityPositionSync {
    pub fn decode(r: &mut Reader, v: ProtocolVersion) -> Result<Self> {
        let id = r.var_i32()?;
        if v < V26_3 {
            let p = PositionMoveRotation::decode(r)?;
            return Ok(Self {
                id,
                pos: p.pos,
                yaw: p.yaw,
                pitch: p.pitch,
                on_ground: r.bool()?,
            });
        }
        let pos = match r.var_i32()? {
            0 => vec3(r)?,
            1 => {
                let n = r.len_prefix(25)?;
                let mut last = None;
                for _ in 0..n {
                    last = Some(vec3(r)?);
                    r.var_i32()?;
                }
                last.ok_or(crate::Error::Invalid("empty position path"))?
            }
            _ => return Err(crate::Error::Invalid("position path type")),
        };
        Ok(Self {
            id,
            pos,
            yaw: r.f32()?,
            pitch: r.f32()?,
            on_ground: r.bool()?,
        })
    }
}

/// `minecraft:set_entity_motion`.
pub fn decode_set_entity_motion(r: &mut Reader, v: ProtocolVersion) -> Result<(i32, [f64; 3])> {
    Ok((r.var_i32()?, velocity(r, v)?))
}

/// One step of `move_minecart_along_track` (1.21.2+, experimental minecarts).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinecartStep {
    pub pos: [f64; 3],
    pub movement: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub weight: f32,
}

/// `minecraft:move_minecart_along_track`: entity id and its last step.
pub fn decode_move_minecart(r: &mut Reader) -> Result<(i32, Option<MinecartStep>)> {
    let id = r.var_i32()?;
    let n = r.len_prefix(54)?;
    let mut last = None;
    for _ in 0..n {
        last = Some(MinecartStep {
            pos: vec3(r)?,
            movement: vec3(r)?,
            yaw: unpack_degrees(r.i8()?),
            pitch: unpack_degrees(r.i8()?),
            weight: r.f32()?,
        });
    }
    Ok((id, last))
}

/// `minecraft:set_passengers`: vehicle and passenger ids.
pub fn decode_set_passengers(r: &mut Reader) -> Result<(i32, Vec<i32>)> {
    let vehicle = r.var_i32()?;
    let n = r.len_prefix(1)?;
    let p = (0..n).map(|_| r.var_i32()).collect::<Result<_>>()?;
    Ok((vehicle, p))
}

/// `minecraft:damage_event`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageEvent {
    pub id: i32,
    /// `minecraft:damage_type` registry id.
    pub damage_type: i32,
    pub cause: Option<i32>,
    pub direct: Option<i32>,
    pub source_pos: Option<[f64; 3]>,
}

impl DamageEvent {
    pub fn decode(r: &mut Reader, _v: ProtocolVersion) -> Result<Self> {
        let opt_id = |r: &mut Reader| -> Result<Option<i32>> {
            Ok(match r.var_i32()? {
                0 => None,
                n => Some(n - 1),
            })
        };
        Ok(Self {
            id: r.var_i32()?,
            damage_type: r.var_i32()?,
            cause: opt_id(r)?,
            direct: opt_id(r)?,
            source_pos: r.option(vec3)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::Writer;

    #[test]
    fn lp_vec3() {
        // Values produced by vanilla LpVec3.write.
        assert_eq!(read_lp_vec3(&mut Reader::new(&[0])).unwrap(), [0.0; 3]);
        // (0, -0.0784, 0): scale 1, x = y? Encode like vanilla and decode back.
        fn write(v: [f64; 3]) -> Vec<u8> {
            let m = v.iter().fold(0.0f64, |a, x| a.max(x.abs()));
            let scale = m.ceil() as u64;
            let partial = scale & 3 != scale;
            let markers = if partial { scale & 3 | 4 } else { scale };
            let pack = |x: f64| ((x * 0.5 + 0.5) * 32766.0).round() as u64;
            let buf = markers
                | pack(v[0] / scale as f64) << 3
                | pack(v[1] / scale as f64) << 18
                | pack(v[2] / scale as f64) << 33;
            let mut b = vec![buf as u8, (buf >> 8) as u8];
            b.extend_from_slice(&((buf >> 16) as u32).to_be_bytes());
            if partial {
                Writer::new(&mut b).var_i32((scale >> 2) as i32);
            }
            b
        }
        for v in [[0.1, -0.0784, 0.0], [3.5, 0.0, -2.0], [12.0, 0.5, 0.25]] {
            let got = read_lp_vec3(&mut Reader::new(&write(v))).unwrap();
            for i in 0..3 {
                assert!(
                    (got[i] - v[i]).abs() < 0.001 * v[i].abs().max(1.0),
                    "{v:?} {got:?}"
                );
            }
        }
    }

    #[test]
    fn move_entity_versions() {
        let mut b = Vec::new();
        Writer::new(&mut b)
            .var_i32(5)
            .i16(4096)
            .i16(0)
            .i16(-2048)
            .i8(64)
            .i8(0)
            .bool(true);
        let m = MoveEntity::decode(&mut Reader::new(&b), V26_2, true, true).unwrap();
        assert_eq!(m.delta, MoveDelta::Linear([4096, 0, -2048]));
        assert_eq!(m.rot, Some((90.0, 0.0)));
        assert!(m.on_ground);

        let mut b = Vec::new();
        Writer::new(&mut b)
            .var_i32(5)
            .var_i32(1 | 2 << 1)
            .var_i32(1)
            .i16(10)
            .i16(0)
            .i16(0)
            .var_i32(2)
            .i16(10)
            .i16(0)
            .i16(0);
        let m = MoveEntity::decode(&mut Reader::new(&b), V26_3, true, false).unwrap();
        let mut c = VecDeltaCodec {
            base: [1.0, 2.0, 3.0],
        };
        assert_eq!(c.apply(&m.delta), Some([1.0 + 20.0 / 4096.0, 2.0, 3.0]));
        assert!(m.on_ground);

        let mut b = Vec::new();
        Writer::new(&mut b).var_i32(5).bool(true).i8(-128).i8(0);
        let m = MoveEntity::decode(&mut Reader::new(&b), V26_3, false, true).unwrap();
        assert_eq!(m.rot, Some((-180.0, 0.0)));
    }

    #[test]
    fn add_entity_versions() {
        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.var_i32(7)
            .uuid(9)
            .var_i32(3)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0)
            .i8(0)
            .i8(64)
            .i8(64)
            .var_i32(0);
        w.i16(8000).i16(0).i16(-4000);
        let a = AddEntity::decode(&mut Reader::new(&b), V1_21_8).unwrap();
        assert_eq!((a.id, a.kind, a.yaw), (7, 3, 90.0));
        assert_eq!(a.velocity, [1.0, 0.0, -0.5]);

        let mut b = Vec::new();
        let mut w = Writer::new(&mut b);
        w.var_i32(7)
            .uuid(9)
            .var_i32(3)
            .f64(1.0)
            .f64(2.0)
            .f64(3.0)
            .u8(0)
            .i8(0)
            .i8(64)
            .i8(64)
            .var_i32(11);
        let a = AddEntity::decode(&mut Reader::new(&b), V26_3).unwrap();
        assert_eq!((a.velocity, a.data), ([0.0; 3], 11));
    }
}
