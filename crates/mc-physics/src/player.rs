//! The local player's tick: `LocalPlayer.aiStep` → `Player` →
//! `LivingEntity` → `Entity.move`, with every version difference from
//! 1.21.1 to 26.3 gated on the protocol version.

use crate::level::*;
use crate::math::{self, clamp, clampf, equal, floor, horizontal_sqr, len_sqr, signum, Aabb};
use mc_data::FluidKind;
use mc_protocol::ProtocolVersion;
use ProtocolVersion as V;

/// Movement keys held this tick (vanilla `Input` record).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Input {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub shift: bool,
    pub sprint: bool,
}

impl Input {
    /// Wire flags of `player_input` (1.21.2+).
    pub fn flags(self) -> u8 {
        self.forward as u8
            | (self.backward as u8) << 1
            | (self.left as u8) << 2
            | (self.right as u8) << 3
            | (self.jump as u8) << 4
            | (self.shift as u8) << 5
            | (self.sprint as u8) << 6
    }
}

/// `Abilities` as the server sent them (`player_abilities`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Abilities {
    pub invulnerable: bool,
    pub flying: bool,
    pub may_fly: bool,
    pub instabuild: bool,
    pub fly_speed: f32,
    pub walk_speed: f32,
}

impl Default for Abilities {
    fn default() -> Self {
        Self {
            invulnerable: false,
            flying: false,
            may_fly: false,
            instabuild: false,
            fly_speed: 0.05,
            walk_speed: 0.1,
        }
    }
}

impl Abilities {
    /// Flags byte of `player_abilities` (both directions).
    pub fn flags(&self) -> u8 {
        self.invulnerable as u8
            | (self.flying as u8) << 1
            | (self.may_fly as u8) << 2
            | (self.instabuild as u8) << 3
    }
}

/// Entity pose (only the ones the player physics produces).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pose {
    Standing,
    Crouching,
    Swimming,
    FallFlying,
    Sleeping,
}

impl Pose {
    /// (width, height, eye height) of the player in this pose.
    pub fn dimensions(self) -> (f32, f32, f32) {
        match self {
            Pose::Standing => (0.6, 1.8, 1.62),
            Pose::Crouching => (0.6, 1.5, 1.27),
            Pose::Swimming | Pose::FallFlying => (0.6, 0.6, 0.4),
            Pose::Sleeping => (0.2, 0.2, 0.2),
        }
    }

    /// Network id of the pose (`entity_data` pose serializer).
    pub fn id(self) -> i32 {
        match self {
            Pose::Standing => 0,
            Pose::FallFlying => 1,
            Pose::Sleeping => 2,
            Pose::Swimming => 3,
            Pose::Crouching => 5,
        }
    }
}

/// One attribute modifier (`AttributeModifier`).
#[derive(Debug, Clone, PartialEq)]
pub struct Modifier {
    pub id: String,
    pub amount: f64,
    /// 0 add value, 1 add multiplied base, 2 add multiplied total.
    pub operation: u8,
}

/// An attribute's base value and modifiers (`AttributeInstance`).
#[derive(Debug, Clone, PartialEq)]
pub struct Attribute {
    pub base: f64,
    pub modifiers: Vec<Modifier>,
    min: f64,
    max: f64,
}

impl Attribute {
    fn new(base: f64, min: f64, max: f64) -> Self {
        Self {
            base,
            modifiers: Vec::new(),
            min,
            max,
        }
    }

    /// `AttributeInstance.calculateValue`.
    pub fn value(&self) -> f64 {
        let mut base = self.base;
        for m in self.modifiers.iter().filter(|m| m.operation == 0) {
            base += m.amount;
        }
        let mut r = base;
        for m in self.modifiers.iter().filter(|m| m.operation == 1) {
            r += base * m.amount;
        }
        for m in self.modifiers.iter().filter(|m| m.operation == 2) {
            r *= 1.0 + m.amount;
        }
        if r.is_nan() {
            self.min
        } else {
            clamp(r, self.min, self.max)
        }
    }
}

const SPRINT_MODIFIER: &str = "minecraft:sprinting";
const SPRINT_MODIFIER_OLD: &str = "662a6b8d-da3e-4c1c-8813-96ea6097278d";

/// The attributes player movement reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Attributes {
    pub movement_speed: Attribute,
    pub jump_strength: Attribute,
    pub gravity: Attribute,
    pub step_height: Attribute,
    pub sneaking_speed: Attribute,
    pub scale: Attribute,
    pub movement_efficiency: Attribute,
    pub water_movement_efficiency: Attribute,
    pub friction_modifier: Attribute,
    pub air_drag_modifier: Attribute,
    pub bounciness: Attribute,
}

impl Default for Attributes {
    fn default() -> Self {
        Self {
            movement_speed: Attribute::new(0.1_f32 as f64, 0.0, 1024.0),
            jump_strength: Attribute::new(0.42_f32 as f64, 0.0, 32.0),
            gravity: Attribute::new(0.08, -1.0, 1.0),
            step_height: Attribute::new(0.6, 0.0, 10.0),
            sneaking_speed: Attribute::new(0.3, 0.0, 1.0),
            scale: Attribute::new(1.0, 0.0625, 16.0),
            movement_efficiency: Attribute::new(0.0, 0.0, 1.0),
            water_movement_efficiency: Attribute::new(0.0, 0.0, 1.0),
            friction_modifier: Attribute::new(1.0, 0.0, 1024.0),
            air_drag_modifier: Attribute::new(1.0, 0.0, 1024.0),
            bounciness: Attribute::new(0.0, 0.0, 1.0),
        }
    }
}

impl Attributes {
    /// The attribute of a (unprefixed) registry name, if movement uses it.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Attribute> {
        Some(match name {
            "movement_speed" => &mut self.movement_speed,
            "jump_strength" => &mut self.jump_strength,
            "gravity" => &mut self.gravity,
            "step_height" => &mut self.step_height,
            "sneaking_speed" => &mut self.sneaking_speed,
            "scale" => &mut self.scale,
            "movement_efficiency" => &mut self.movement_efficiency,
            "water_movement_efficiency" => &mut self.water_movement_efficiency,
            "friction_modifier" => &mut self.friction_modifier,
            "air_drag_modifier" => &mut self.air_drag_modifier,
            "bounciness" => &mut self.bounciness,
            _ => return None,
        })
    }
}

/// Status effects that change movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveEffect {
    JumpBoost,
    SlowFalling,
    Levitation,
    DolphinsGrace,
    Blindness,
    Weaving,
}

impl MoveEffect {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name.strip_prefix("minecraft:").unwrap_or(name) {
            "jump_boost" => Self::JumpBoost,
            "slow_falling" => Self::SlowFalling,
            "levitation" => Self::Levitation,
            "dolphins_grace" => Self::DolphinsGrace,
            "blindness" => Self::Blindness,
            "weaving" => Self::Weaving,
            _ => return None,
        })
    }
}

/// Active movement effects: amplifier per effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Effects([Option<i32>; 6]);

impl Effects {
    pub fn set(&mut self, e: MoveEffect, amplifier: Option<i32>) {
        self.0[e as usize] = amplifier;
    }
    pub fn get(&self, e: MoveEffect) -> Option<i32> {
        self.0[e as usize]
    }
    pub fn has(&self, e: MoveEffect) -> bool {
        self.0[e as usize].is_some()
    }
}

/// What a tick asks the connection to tell the server, besides the
/// position packets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickOutput {
    /// Creative flight was toggled: send `player_abilities`.
    pub abilities_changed: bool,
}

/// The local player's movement state.
#[derive(Debug, Clone)]
pub struct PlayerPhysics {
    pub version: ProtocolVersion,
    pub pos: [f64; 3],
    pub velocity: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub horizontal_collision: bool,
    pub vertical_collision: bool,
    pub vertical_collision_below: bool,
    pub minor_horizontal_collision: bool,
    pub fall_distance: f64,
    pub pose: Pose,
    pub crouching: bool,
    pub sprinting: bool,
    pub swimming: bool,
    pub abilities: Abilities,
    pub spectator: bool,
    pub food: i32,
    pub attributes: Attributes,
    pub effects: Effects,
    /// Lava flows faster in this dimension (vanilla `ultrawarm` / `FAST_LAVA`).
    pub fast_lava: bool,
    /// Lowest block y of the dimension.
    pub min_y: i32,
    /// Keys held, as set by the bot for the next tick.
    pub input: Input,
    /// Keys of the last tick (`input.keyPresses` after `Input.tick`).
    pub key_presses: Input,
    // Input impulses: (left, forward). `moveVector` on 1.21.5+.
    impulse: (f32, f32),
    pub xxa: f32,
    pub zza: f32,
    pub jumping: bool,
    speed: f32,
    jump_trigger_time: i32,
    sprint_trigger_time: i32,
    no_jump_delay: i32,
    pub in_water: bool,
    eye_in_water: bool,
    was_eye_in_water: bool,
    water_height: f64,
    lava_height: f64,
    first_tick: bool,
    stuck: [f64; 3],
    supporting_block: Option<[i32; 3]>,
    on_ground_no_blocks: bool,
    in_powder_snow: bool,
    was_in_powder_snow: bool,
    old_pos: [f64; 3],
    scratch: Shapes,
    scratch2: Shapes,
}

const fn ge(v: ProtocolVersion, min: ProtocolVersion) -> bool {
    v as u8 >= min as u8
}

impl PlayerPhysics {
    pub fn new(version: ProtocolVersion) -> Self {
        Self {
            version,
            pos: [0.0; 3],
            velocity: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
            horizontal_collision: false,
            vertical_collision: false,
            vertical_collision_below: false,
            minor_horizontal_collision: false,
            fall_distance: 0.0,
            pose: Pose::Standing,
            crouching: false,
            sprinting: false,
            swimming: false,
            abilities: Abilities::default(),
            spectator: false,
            food: 20,
            attributes: Attributes::default(),
            effects: Effects::default(),
            fast_lava: false,
            min_y: -64,
            input: Input::default(),
            key_presses: Input::default(),
            impulse: (0.0, 0.0),
            xxa: 0.0,
            zza: 0.0,
            jumping: false,
            speed: 0.0,
            jump_trigger_time: 0,
            sprint_trigger_time: 0,
            no_jump_delay: 0,
            in_water: false,
            eye_in_water: false,
            was_eye_in_water: false,
            water_height: 0.0,
            lava_height: 0.0,
            first_tick: true,
            stuck: [0.0; 3],
            supporting_block: None,
            on_ground_no_blocks: false,
            in_powder_snow: false,
            was_in_powder_snow: false,
            old_pos: [0.0; 3],
            scratch: Shapes::default(),
            scratch2: Shapes::default(),
        }
    }

    // ------------------------------------------------------------ queries

    fn v(&self, min: ProtocolVersion) -> bool {
        ge(self.version, min)
    }

    fn scale(&self) -> f32 {
        self.attributes.scale.value() as f32
    }

    /// (width, height, eye height) of the current pose, scaled.
    pub fn dimensions(&self) -> (f32, f32, f32) {
        self.dims_of(self.pose)
    }

    fn dims_of(&self, pose: Pose) -> (f32, f32, f32) {
        let (w, h, e) = pose.dimensions();
        let s = self.scale();
        if s == 1.0 {
            (w, h, e)
        } else {
            (w * s, h * s, e * s)
        }
    }

    fn box_of(&self, pose: Pose, p: [f64; 3]) -> Aabb {
        let (w, h, _) = self.dims_of(pose);
        let f = (w / 2.0) as f64;
        Aabb::new(
            p[0] - f,
            p[1],
            p[2] - f,
            p[0] + f,
            p[1] + h as f64,
            p[2] + f,
        )
    }

    /// The player's bounding box.
    pub fn bounding_box(&self) -> Aabb {
        self.box_of(self.pose, self.pos)
    }

    pub fn eye_y(&self) -> f64 {
        self.pos[1] + self.dimensions().2 as f64
    }

    fn block_pos(&self) -> [i32; 3] {
        [floor(self.pos[0]), floor(self.pos[1]), floor(self.pos[2])]
    }

    pub fn is_in_lava(&self) -> bool {
        !self.first_tick && self.lava_height > 0.0
    }

    pub fn is_under_water(&self) -> bool {
        self.was_eye_in_water && self.in_water
    }

    fn is_in_shallow_water(&self) -> bool {
        self.in_water && !self.is_under_water()
    }

    fn shift(&self) -> bool {
        self.key_presses.shift
    }

    fn is_affected_by_fluids(&self) -> bool {
        !self.abilities.flying
    }

    fn fluid_jump_threshold(&self) -> f64 {
        if (self.dimensions().2 as f64) < 0.4 {
            0.0
        } else {
            0.4
        }
    }

    fn max_up_step(&self) -> f32 {
        self.attributes.step_height.value() as f32
    }

    fn gravity(&self) -> f64 {
        self.attributes.gravity.value()
    }

    /// `LivingEntity.getEffectiveGravity`.
    fn effective_gravity(&self) -> f64 {
        let falling = self.velocity[1] <= 0.0;
        if falling && self.effects.has(MoveEffect::SlowFalling) {
            self.gravity().min(0.01)
        } else {
            self.gravity()
        }
    }

    fn is_moving_slowly(&self) -> bool {
        // isCrouching() || isVisuallyCrawling()
        self.crouching || (self.pose == Pose::Swimming && !self.in_water)
    }

    fn has_forward_impulse(&self) -> bool {
        self.impulse.1 > 1.0e-5
    }

    fn ctx(&self) -> CollisionCtx {
        CollisionCtx {
            entity_bottom: self.pos[1],
            descending: self.shift(),
            fall_distance: self.fall_distance,
        }
    }

    fn reset_fall_distance(&mut self) {
        self.fall_distance = 0.0;
    }

    /// Fall distance is a float until 1.21.4.
    fn add_fall(&mut self, d: f64) {
        if self.v(V::V1_21_5) {
            self.fall_distance += d;
        } else {
            self.fall_distance = (self.fall_distance as f32 + d as f32) as f64;
        }
    }

    // ------------------------------------------------------------ setters

    /// `LivingEntity.setSprinting`: also toggles the sprint speed modifier.
    pub fn set_sprinting(&mut self, sprinting: bool) {
        self.sprinting = sprinting;
        let ms = &mut self.attributes.movement_speed;
        ms.modifiers
            .retain(|m| m.id != SPRINT_MODIFIER && m.id != SPRINT_MODIFIER_OLD);
        if sprinting {
            ms.modifiers.push(Modifier {
                id: SPRINT_MODIFIER.into(),
                amount: 0.3_f32 as f64,
                operation: 2,
            });
        }
    }

    /// A teleport or respawn: new position, no velocity.
    pub fn set_position(&mut self, pos: [f64; 3]) {
        self.pos = pos;
        self.old_pos = pos;
    }

    // ------------------------------------------------------------ tick

    /// One client tick of the local player (`LocalPlayer.tick`).
    pub fn tick<G: BlockGetter + ?Sized>(&mut self, world: &G) -> TickOutput {
        let lvl = Level::new(world, self.version);
        let mut out = TickOutput::default();
        self.old_pos = self.pos;
        // Player.tick
        let no_physics = self.spectator;
        if self.spectator {
            self.on_ground = false;
        }
        // LivingEntity.tick -> Entity.tick -> baseTick
        self.base_tick(&lvl);
        // LivingEntity.tick -> aiStep
        self.local_ai_step(&lvl, no_physics, &mut out);
        // Player.tick, after super.tick()
        let nx = clamp(self.pos[0], -2.9999999e7, 2.9999999e7);
        let nz = clamp(self.pos[2], -2.9999999e7, 2.9999999e7);
        if nx != self.pos[0] || nz != self.pos[2] {
            self.pos[0] = nx;
            self.pos[2] = nz;
        }
        self.update_pose(&lvl);
        self.first_tick = false;
        out
    }

    fn base_tick<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>) {
        self.was_in_powder_snow = self.in_powder_snow;
        self.in_powder_snow = false;
        self.was_eye_in_water = self.eye_in_water;
        self.update_fluids(lvl, false);
        // Player.updateSwimming / Entity.updateSwimming
        if self.abilities.flying {
            self.swimming = false;
        } else if self.swimming {
            self.swimming = self.sprinting && self.in_water;
        } else {
            let water_here = lvl
                .fluid(self.block_pos())
                .is_some_and(|(k, ..)| k == FluidKind::Water);
            self.swimming = self.sprinting && self.is_under_water() && water_here;
        }
        if self.is_in_lava() {
            if self.v(V::V1_21_5) {
                self.fall_distance *= 0.5;
            } else {
                self.fall_distance = (self.fall_distance as f32 * 0.5) as f64;
            }
        }
    }

    /// Fluid heights, eye fluid and current pushing
    /// (`updateInWaterStateAndDoFluidPushing` + `updateFluidOnEyes` until
    /// 1.21.11, `EntityFluidInteraction` from 26.1). `water_only` is the
    /// re-check `LivingEntity.checkFallDamage` runs on 1.21.x.
    fn update_fluids<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, water_only: bool) {
        let new = self.v(V::V26_1);
        let pushed = !self.abilities.flying;
        let bb = self.bounding_box();
        let b = bb.deflate(0.001);
        let (x0, x1) = (floor(b.min[0]), b.max[0].ceil() as i32 - 1);
        let (y0, y1) = (floor(b.min[1]), b.max[1].ceil() as i32 - 1);
        let (z0, z1) = (floor(b.min[2]), b.max[2].ceil() as i32 - 1);
        let loaded = if new {
            (((x0 - 1) >> 4)..=((x1 + 1) >> 4)).all(|cx| {
                (((z0 - 1) >> 4)..=((z1 + 1) >> 4)).all(|cz| lvl.loaded(cx << 4, cz << 4))
            })
        } else {
            // touchingUnloadedChunk: the box inflated by 1.
            let i = b.inflate(1.0, 1.0, 1.0);
            (floor(i.min[0]) >> 4..=floor(i.max[0]) >> 4).all(|cx| {
                (floor(i.min[2]) >> 4..=floor(i.max[2]) >> 4).all(|cz| lvl.loaded(cx << 4, cz << 4))
            })
        };
        let ref_y = if new { bb.min[1] } else { b.min[1] };
        let eye_y = self.eye_y();
        let (ebx, ebz) = (floor(self.pos[0]), floor(self.pos[2]));
        // Per fluid kind: height, found, eye, flow sum, flow count.
        let mut h = [0.0f64; 2];
        let mut found = [false; 2];
        let mut eyes = [false; 2];
        let mut flow = [[0.0f64; 3]; 2];
        let mut count = [0u32; 2];
        if loaded {
            for x in x0..=x1 {
                for y in y0..=y1 {
                    for z in z0..=z1 {
                        let p = [x, y, z];
                        let Some((kind, f, s)) = lvl.fluid(p) else {
                            continue;
                        };
                        let k = (kind == FluidKind::Lava) as usize;
                        if water_only && k == 1 {
                            continue;
                        }
                        let bottom = y as f64;
                        let top = bottom + fluid_height(lvl, p, kind, &f) as f64;
                        if top < b.min[1] {
                            continue;
                        }
                        found[k] = true;
                        if new && x == ebx && z == ebz && eye_y >= bottom {
                            let cam = if f.source && lvl.state_or_air([x, y + 1, z]).is_full_cube()
                            {
                                1.0
                            } else {
                                fluid_height(lvl, p, kind, &f) as f64
                            };
                            if eye_y <= bottom + cam {
                                eyes[k] = true;
                            }
                        }
                        h[k] = h[k].max(top - ref_y);
                        if pushed {
                            let mut fl = fluid_flow(lvl, p, kind, &f, s);
                            if h[k] < 0.4 {
                                fl = [fl[0] * h[k], fl[1] * h[k], fl[2] * h[k]];
                            }
                            for a in 0..3 {
                                flow[k][a] += fl[a];
                            }
                            count[k] += 1;
                        }
                    }
                }
            }
        }
        if !new && !water_only {
            // updateFluidOnEyes: the fluid of the block at eye height.
            eyes = [false; 2];
            let p = [ebx, floor(eye_y), ebz];
            if let Some((kind, f, _)) = lvl.fluid(p) {
                if p[1] as f64 + fluid_height(lvl, p, kind, &f) as f64 > eye_y {
                    eyes[(kind == FluidKind::Lava) as usize] = true;
                }
            }
        }
        let in_water = if new { h[0] > 0.0 } else { found[0] };
        if in_water {
            self.reset_fall_distance();
        }
        self.in_water = in_water;
        self.water_height = h[0];
        if !water_only {
            self.lava_height = h[1];
            self.eye_in_water = eyes[0];
        }
        if !pushed {
            return;
        }
        let lava_scale = if self.fast_lava {
            0.007
        } else {
            0.0023333333333333335
        };
        for (k, scale) in [(0usize, 0.014), (1, lava_scale)] {
            if (k == 1 && (water_only || h[1] <= 0.0 && new)) || (k == 0 && new && !in_water) {
                continue;
            }
            let acc = flow[k];
            let apply = if new {
                count[k] != 0 && len_sqr(acc) >= 1.0e-5_f32 as f64
            } else {
                len_sqr(acc).sqrt() > 0.0
            };
            if !apply {
                continue;
            }
            let n = count[k].max(1) as f64;
            let mut imp = [acc[0] / n, acc[1] / n, acc[2] / n];
            imp = [imp[0] * scale, imp[1] * scale, imp[2] * scale];
            let v = self.velocity;
            if v[0].abs() < 0.003
                && v[2].abs() < 0.003
                && len_sqr(imp).sqrt() < 0.0045000000000000005
            {
                let n = normalize(imp);
                imp = [
                    n[0] * 0.0045000000000000005,
                    n[1] * 0.0045000000000000005,
                    n[2] * 0.0045000000000000005,
                ];
            }
            for a in 0..3 {
                self.velocity[a] += imp[a];
            }
        }
    }

    /// `LocalPlayer.aiStep` (+ `Player.aiStep` + `LivingEntity.aiStep`).
    fn local_ai_step<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        no_physics: bool,
        out: &mut TickOutput,
    ) {
        let v = self.version;
        if self.sprint_trigger_time > 0 {
            self.sprint_trigger_time -= 1;
        }
        let was_jumping = self.key_presses.jump;
        let was_shift = self.key_presses.shift;
        // 1.21.1-1.21.4: hasEnoughImpulseToStartSprinting with last tick's
        // impulse; 1.21.5+: hasForwardImpulse.
        let had_impulse = if ge(v, V::V1_21_5) || self.is_under_water() {
            self.has_forward_impulse()
        } else {
            self.impulse.1 as f64 >= 0.8
        };
        // isShiftKeyDown() still reads last tick's keys here.
        self.crouching = !self.abilities.flying
            && !self.swimming
            && self.fits(lvl, Pose::Crouching)
            && (self.key_presses.shift
                || self.pose != Pose::Sleeping && !self.fits(lvl, Pose::Standing));
        // input.tick()
        self.key_presses = self.input;
        let imp = |a: bool, b: bool| {
            if a == b {
                0.0f32
            } else if a {
                1.0
            } else {
                -1.0
            }
        };
        let forward = imp(self.input.forward, self.input.backward);
        let left = imp(self.input.left, self.input.right);
        if ge(v, V::V1_21_5) {
            // new Vec2(left, forward).normalized()
            let l = (left * left + forward * forward).sqrt();
            self.impulse = if l < 1.0e-4 {
                (0.0, 0.0)
            } else {
                (left / l, forward / l)
            };
        } else {
            self.impulse = (left, forward);
            if self.is_moving_slowly() {
                let s = self.attributes.sneaking_speed.value() as f32;
                self.impulse = (self.impulse.0 * s, self.impulse.1 * s);
            }
        }
        if v == V::V1_21_4 && self.should_stop_sprinting_1_21_4() {
            self.set_sprinting(false);
        }
        if !no_physics {
            let w = self.dimensions().0 as f64 * 0.35;
            let (x, z) = (self.pos[0], self.pos[2]);
            for (dx, dz) in [(-w, w), (-w, -w), (w, -w), (w, w)] {
                self.move_towards_closest_space(lvl, x + dx, z + dz);
            }
        }
        self.sprint_logic(was_shift, had_impulse);
        // Creative flight.
        if self.abilities.may_fly {
            if self.spectator {
                if !self.abilities.flying {
                    self.abilities.flying = true;
                    out.abilities_changed = true;
                }
            } else if !was_jumping && self.key_presses.jump {
                if self.jump_trigger_time == 0 {
                    self.jump_trigger_time = 7;
                } else if !self.swimming {
                    self.abilities.flying = !self.abilities.flying;
                    if self.abilities.flying && self.on_ground {
                        self.jump_from_ground(lvl);
                    }
                    out.abilities_changed = true;
                    self.jump_trigger_time = 0;
                }
            }
        }
        if self.in_water && self.key_presses.shift && self.is_affected_by_fluids() {
            self.velocity[1] += -0.04_f32 as f64; // goDownInWater
        }
        if self.abilities.flying {
            let ya = self.key_presses.jump as i32 - self.key_presses.shift as i32;
            if ya != 0 {
                self.velocity[1] += (ya as f32 * self.abilities.fly_speed * 3.0) as f64;
            }
        }
        // Player.aiStep
        if self.jump_trigger_time > 0 {
            self.jump_trigger_time -= 1;
        }
        if ge(v, V::V1_21_3) && self.abilities.flying {
            self.reset_fall_distance();
        }
        self.living_ai_step(lvl);
        self.speed = self.attributes.movement_speed.value() as f32;
        // Back in LocalPlayer.aiStep.
        if self.on_ground && self.abilities.flying && !self.spectator {
            self.abilities.flying = false;
            out.abilities_changed = true;
        }
    }

    fn should_stop_sprinting_1_21_4(&self) -> bool {
        self.effects.has(MoveEffect::Blindness) || self.is_moving_slowly()
    }

    fn has_food(&self) -> bool {
        self.food > 6 || self.abilities.may_fly
    }

    fn sprinting_possible(&self, allow_shallow: bool) -> bool {
        !self.effects.has(MoveEffect::Blindness)
            && self.has_food()
            && (allow_shallow || !self.is_in_shallow_water())
    }

    fn sprint_logic(&mut self, was_shift: bool, had_impulse: bool) {
        let v = self.version;
        let under = self.is_under_water();
        let blind = self.effects.has(MoveEffect::Blindness);
        if !ge(v, V::V1_21_5) {
            if was_shift {
                self.sprint_trigger_time = 0;
            }
            let enough_impulse = if under {
                self.has_forward_impulse()
            } else {
                self.impulse.1 as f64 >= 0.8
            };
            let can_start = !self.sprinting
                && enough_impulse
                && self.has_food()
                && !blind
                && (v != V::V1_21_4 || !self.is_moving_slowly() || under);
            let no_prev = !was_shift && !had_impulse;
            if (self.on_ground || under) && no_prev && can_start {
                if self.sprint_trigger_time <= 0 && !self.key_presses.sprint {
                    self.sprint_trigger_time = 7;
                } else {
                    self.set_sprinting(true);
                }
            }
            if (!self.in_water || under) && can_start && self.key_presses.sprint {
                self.set_sprinting(true);
            }
            if self.sprinting {
                let stop = !self.has_forward_impulse() || !self.has_food();
                let full = stop
                    || self.horizontal_collision && !self.minor_horizontal_collision
                    || self.in_water && !under;
                if self.swimming {
                    if !self.on_ground && !self.key_presses.shift && stop || !self.in_water {
                        self.set_sprinting(false);
                    }
                } else if full {
                    self.set_sprinting(false);
                }
            }
            return;
        }
        if was_shift || self.key_presses.backward {
            self.sprint_trigger_time = 0;
        }
        let fwd = self.has_forward_impulse();
        let can_start = if ge(v, V::V1_21_10) {
            !self.sprinting
                && fwd
                && self.sprinting_possible(self.abilities.flying)
                && (!self.is_moving_slowly() || under)
        } else {
            !self.sprinting
                && fwd
                && self.has_food()
                && !blind
                && (!self.is_moving_slowly() || under)
                && (!self.in_water || under)
        };
        if can_start {
            if !had_impulse {
                if self.sprint_trigger_time > 0 {
                    self.set_sprinting(true);
                } else {
                    self.sprint_trigger_time = 7;
                }
            }
            if self.key_presses.sprint {
                self.set_sprinting(true);
            }
        }
        if self.sprinting {
            let stop = if self.swimming {
                if ge(v, V::V1_21_10) {
                    !self.sprinting_possible(true)
                        || !self.in_water
                        || !fwd && !self.on_ground && !self.key_presses.shift
                } else {
                    blind
                        || !self.in_water
                        || !fwd && !self.on_ground && !self.key_presses.shift
                        || !self.has_food()
                }
            } else if ge(v, V::V1_21_10) {
                !self.sprinting_possible(self.abilities.flying)
                    || !fwd
                    || self.horizontal_collision && !self.minor_horizontal_collision
            } else {
                blind
                    || !fwd
                    || !self.has_food()
                    || self.horizontal_collision && !self.minor_horizontal_collision
                    || self.in_water && !under
            };
            if stop {
                self.set_sprinting(false);
            }
        }
    }

    /// `LivingEntity.aiStep`.
    fn living_ai_step<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>) {
        let v = self.version;
        if self.no_jump_delay > 0 {
            self.no_jump_delay -= 1;
        }
        let m = self.velocity;
        let (mut dx, mut dy, mut dz) = (m[0], m[1], m[2]);
        if ge(v, V::V1_21_5) {
            if horizontal_sqr(m) < 9.0e-6 {
                dx = 0.0;
                dz = 0.0;
            }
        } else {
            if m[0].abs() < 0.003 {
                dx = 0.0;
            }
            if m[2].abs() < 0.003 {
                dz = 0.0;
            }
        }
        if m[1].abs() < 0.003 {
            dy = 0.0;
        }
        self.velocity = [dx, dy, dz];
        // applyInput (1.21.5+) / serverAiStep (older).
        if ge(v, V::V1_21_5) {
            let (x, z) = self.modify_input(self.impulse);
            self.xxa = x;
            self.zza = z;
        } else {
            self.xxa = self.impulse.0;
            self.zza = self.impulse.1;
        }
        self.jumping = self.key_presses.jump;
        // Jumping.
        if self.jumping && self.is_affected_by_fluids() {
            let in_lava = self.is_in_lava();
            let fh = if in_lava {
                self.lava_height
            } else {
                self.water_height
            };
            let in_water_h = self.in_water && fh > 0.0;
            let thr = self.fluid_jump_threshold();
            if !in_water_h || self.on_ground && !(fh > thr) {
                if !in_lava || self.on_ground && !(fh > thr) {
                    if (self.on_ground || in_water_h && fh <= thr) && self.no_jump_delay == 0 {
                        self.jump_from_ground(lvl);
                        self.no_jump_delay = 10;
                    }
                } else {
                    self.velocity[1] += 0.04_f32 as f64;
                }
            } else {
                self.velocity[1] += 0.04_f32 as f64;
            }
        } else {
            self.no_jump_delay = 0;
        }
        if !ge(v, V::V1_21_5) {
            self.xxa *= 0.98;
            self.zza *= 0.98;
        }
        if self.effects.has(MoveEffect::SlowFalling) || self.effects.has(MoveEffect::Levitation) {
            self.reset_fall_distance();
        }
        let input = [self.xxa as f64, 0.0, self.zza as f64];
        let start = self.pos;
        self.player_travel(lvl, input);
        if ge(v, V::V1_21_3) {
            self.apply_effects_from_blocks(lvl, start);
        }
    }

    /// `LocalPlayer.modifyInput` (1.21.5+).
    fn modify_input(&self, (x, y): (f32, f32)) -> (f32, f32) {
        if x * x + y * y == 0.0 {
            return (x, y);
        }
        let (mut x, mut y) = (x * 0.98, y * 0.98);
        if self.is_moving_slowly() {
            let s = self.attributes.sneaking_speed.value() as f32;
            x *= s;
            y *= s;
        }
        // modifyInputSpeedForSquareMovement
        let len = (x * x + y * y).sqrt();
        if len <= 0.0 {
            return (x, y);
        }
        let (dx, dy) = (x * (1.0 / len), y * (1.0 / len));
        let (ax, ay) = (dx.abs(), dy.abs());
        let tan = if ay > ax { ax / ay } else { ay / ax };
        let dist = (1.0 + tan * tan).sqrt();
        let l = (len * dist).min(1.0);
        (dx * l, dy * l)
    }

    /// `Player.travel`.
    fn player_travel<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, input: [f64; 3]) {
        if self.swimming {
            let look_y = -math::sin(
                self.version,
                self.pitch * (std::f64::consts::PI / 180.0) as f32,
            ) as f64;
            let mult = if look_y < -0.2 { 0.085 } else { 0.06 };
            let above = [
                floor(self.pos[0]),
                floor(self.pos[1] + 1.0 - 0.1),
                floor(self.pos[2]),
            ];
            if look_y <= 0.0 || self.jumping || lvl.fluid(above).is_some() {
                self.velocity[1] += (look_y - self.velocity[1]) * mult;
            }
        }
        if self.abilities.flying {
            let y = self.velocity[1];
            self.living_travel(lvl, input);
            self.velocity[1] = y * 0.6;
            if !self.v(V::V1_21_3) {
                self.reset_fall_distance();
            }
        } else {
            self.living_travel(lvl, input);
        }
    }

    /// `LivingEntity.travel`.
    fn living_travel<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, input: [f64; 3]) {
        let in_liquid = self.in_water || self.is_in_lava();
        if in_liquid && self.is_affected_by_fluids() {
            self.travel_in_fluid(lvl, input);
        } else {
            self.travel_in_air(lvl, input);
        }
    }

    fn travel_in_fluid<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, input: [f64; 3]) {
        let falling = self.velocity[1] <= 0.0;
        let old_y = self.pos[1];
        let gravity = self.effective_gravity();
        if self.in_water {
            let mut slow = if self.sprinting { 0.9_f32 } else { 0.8_f32 };
            let mut speed = 0.02_f32;
            let mut eff = self.attributes.water_movement_efficiency.value() as f32;
            if !self.on_ground {
                eff *= 0.5;
            }
            if eff > 0.0 {
                slow += (0.546_000_06_f32 - slow) * eff;
                speed += (self.speed - speed) * eff;
            }
            if self.effects.has(MoveEffect::DolphinsGrace) {
                slow = 0.96;
            }
            self.move_relative(speed, input);
            self.do_move(lvl, self.velocity);
            let mut m = self.velocity;
            if self.horizontal_collision && self.on_climbable(lvl) {
                m[1] = 0.2;
            }
            m = [
                m[0] * slow as f64,
                m[1] * 0.8_f32 as f64,
                m[2] * slow as f64,
            ];
            self.velocity = self.fluid_falling_adjusted(gravity, falling, m);
        } else {
            self.move_relative(0.02, input);
            self.do_move(lvl, self.velocity);
            if self.lava_height <= self.fluid_jump_threshold() {
                let m = self.velocity;
                self.velocity = [m[0] * 0.5, m[1] * 0.8_f32 as f64, m[2] * 0.5];
                self.velocity = self.fluid_falling_adjusted(gravity, falling, self.velocity);
            } else {
                self.velocity = [
                    self.velocity[0] * 0.5,
                    self.velocity[1] * 0.5,
                    self.velocity[2] * 0.5,
                ];
            }
            if gravity != 0.0 {
                self.velocity[1] += -gravity / 4.0;
            }
        }
        // jumpOutOfFluid
        let m = self.velocity;
        if self.horizontal_collision
            && self.is_free(
                lvl,
                [m[0], m[1] + 0.6_f32 as f64 - self.pos[1] + old_y, m[2]],
            )
        {
            self.velocity[1] = 0.3_f32 as f64;
        }
    }

    fn fluid_falling_adjusted(&self, gravity: f64, falling: bool, m: [f64; 3]) -> [f64; 3] {
        if gravity != 0.0 && !self.sprinting {
            let y = if falling
                && (m[1] - 0.005).abs() >= 0.003
                && (m[1] - gravity / 16.0).abs() < 0.003
            {
                -0.003
            } else {
                m[1] - gravity / 16.0
            };
            [m[0], y, m[2]]
        } else {
            m
        }
    }

    /// `Entity.isFree(dx, dy, dz)`: the box moved there collides with
    /// nothing and is not in a liquid.
    fn is_free<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, d: [f64; 3]) -> bool {
        let b = self.bounding_box().offset(d);
        let ctx = self.ctx();
        if !lvl.no_collision(&b, &ctx, &mut self.scratch) {
            return false;
        }
        // !level.containsAnyLiquid(box)
        let (x0, x1) = (floor(b.min[0]), b.max[0].ceil() as i32);
        let (y0, y1) = (floor(b.min[1]), b.max[1].ceil() as i32);
        let (z0, z1) = (floor(b.min[2]), b.max[2].ceil() as i32);
        for x in x0..x1 {
            for y in y0..y1 {
                for z in z0..z1 {
                    if lvl.fluid([x, y, z]).is_some() {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn travel_in_air<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, input: [f64; 3]) {
        let v = self.version;
        let below = self.on_pos(lvl, 0.500_001);
        let mut block_friction = if self.on_ground {
            lvl.state_or_air(below).block().friction()
        } else {
            1.0
        };
        if ge(v, V::V26_2) && self.on_ground {
            block_friction = modified_friction(
                block_friction,
                self.attributes.friction_modifier.value() as f32,
            );
        }
        // 1.21.1 computes gravity before moving.
        let early_gravity = self.effective_gravity();
        let m = self.relative_friction_and_move(lvl, input, block_friction);
        let mut y = m[1];
        if let Some(amp) = self.effects.get(MoveEffect::Levitation) {
            y += (0.05 * (amp + 1) as f64 - m[1]) * 0.2;
        } else if lvl.loaded(below[0], below[2]) {
            y -= if ge(v, V::V1_21_3) {
                self.effective_gravity()
            } else {
                early_gravity
            };
        } else if self.pos[1] > self.min_y as f64 {
            y = -0.1;
        } else {
            y = 0.0;
        }
        if ge(v, V::V26_2) {
            let drag_mod = self.attributes.air_drag_modifier.value() as f32;
            let air = modified_friction(0.91, drag_mod);
            let f = block_friction * air;
            let vf = modified_friction(0.98, drag_mod);
            self.velocity = [m[0] * f as f64, y * vf as f64, m[2] * f as f64];
        } else {
            let f = block_friction * 0.91;
            self.velocity = [m[0] * f as f64, y * 0.98_f32 as f64, m[2] * f as f64];
        }
    }

    fn relative_friction_and_move<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        input: [f64; 3],
        friction: f32,
    ) -> [f64; 3] {
        let speed = self.friction_influenced_speed(friction);
        self.move_relative(speed, input);
        self.velocity = self.handle_on_climbable(lvl, self.velocity);
        self.do_move(lvl, self.velocity);
        let mut m = self.velocity;
        if (self.horizontal_collision || self.jumping) && self.on_climbable(lvl) {
            m[1] = 0.2;
        }
        m
    }

    fn friction_influenced_speed(&self, f: f32) -> f32 {
        if self.on_ground {
            if !ge(self.version, V::V26_2) || f as f64 > 0.6 {
                self.speed * (0.216_000_02_f32 / (f * f * f))
            } else {
                self.speed
            }
        } else if self.abilities.flying {
            if self.sprinting {
                self.abilities.fly_speed * 2.0
            } else {
                self.abilities.fly_speed
            }
        } else if self.sprinting {
            0.025_999_999
        } else {
            0.02
        }
    }

    fn handle_on_climbable<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        d: [f64; 3],
    ) -> [f64; 3] {
        if !self.on_climbable(lvl) {
            return d;
        }
        self.reset_fall_distance();
        let m = 0.15_f32 as f64;
        let x = clamp(d[0], -m, m);
        let z = clamp(d[2], -m, m);
        let mut y = d[1].max(-m);
        let in_scaffolding = lvl.has(self.block_pos(), SCAFFOLDING);
        // isSuppressingSlidingDownLadder: shift, and not flying.
        if y < 0.0 && !in_scaffolding && self.shift() && !self.abilities.flying {
            y = 0.0;
        }
        [x, y, z]
    }

    /// `LivingEntity.onClimbable`.
    pub(crate) fn on_climbable<G: BlockGetter + ?Sized>(&self, lvl: &Level<G>) -> bool {
        if self.spectator {
            return false;
        }
        let p = self.block_pos();
        let Some(s) = lvl.state(p) else {
            return false;
        };
        let f = lvl.flags(s);
        if f & CLIMBABLE != 0 {
            return true;
        }
        if f & TRAPDOOR != 0 && s.get("open") == Some("true") {
            if let Some(b) = lvl.state([p[0], p[1] - 1, p[2]]) {
                return lvl.flags(b) & LADDER != 0 && b.get("facing") == s.get("facing");
            }
        }
        false
    }

    /// `Entity.moveRelative`.
    fn move_relative(&mut self, speed: f32, input: [f64; 3]) {
        let l = len_sqr(input);
        if l < 1.0e-7 {
            return;
        }
        let mut m = if l > 1.0 {
            let n = l.sqrt();
            [input[0] / n, input[1] / n, input[2] / n]
        } else {
            input
        };
        m = [
            m[0] * speed as f64,
            m[1] * speed as f64,
            m[2] * speed as f64,
        ];
        let r = self.yaw * (std::f64::consts::PI / 180.0) as f32;
        let s = math::sin(self.version, r) as f64;
        let c = math::cos(self.version, r) as f64;
        self.velocity[0] += m[0] * c - m[2] * s;
        self.velocity[1] += m[1];
        self.velocity[2] += m[2] * c + m[0] * s;
    }

    /// `LivingEntity.jumpFromGround`.
    fn jump_from_ground<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>) {
        let boost = self
            .effects
            .get(MoveEffect::JumpBoost)
            .map_or(0.0, |a| 0.1_f32 * (a as f32 + 1.0));
        let power =
            self.attributes.jump_strength.value() as f32 * self.block_jump_factor(lvl) + boost;
        if power <= 1.0e-5 {
            return;
        }
        if self.v(V::V1_21_3) {
            self.velocity[1] = (power as f64).max(self.velocity[1]);
        } else {
            self.velocity[1] = power as f64;
        }
        if self.sprinting {
            let a = self.yaw * (std::f64::consts::PI / 180.0) as f32;
            self.velocity[0] += -math::sin(self.version, a) as f64 * 0.2;
            self.velocity[2] += math::cos(self.version, a) as f64 * 0.2;
        }
    }

    fn block_jump_factor<G: BlockGetter + ?Sized>(&self, lvl: &Level<G>) -> f32 {
        let here = lvl
            .state_or_air(self.block_pos())
            .block()
            .physics()
            .jump_factor;
        let below = lvl
            .state_or_air(self.on_pos(lvl, 0.500_001))
            .block()
            .physics()
            .jump_factor;
        if here == 1.0 {
            below
        } else {
            here
        }
    }

    fn block_speed_factor<G: BlockGetter + ?Sized>(&self, lvl: &Level<G>) -> f32 {
        if self.abilities.flying {
            return 1.0;
        }
        let here_state = lvl.state_or_air(self.block_pos());
        let here = here_state.block().physics().speed_factor;
        let f = if lvl.flags(here_state) & (WATER_BLOCK | BUBBLE_COLUMN) != 0 {
            here
        } else if here == 1.0 {
            lvl.state_or_air(self.on_pos(lvl, 0.500_001))
                .block()
                .physics()
                .speed_factor
        } else {
            here
        };
        // LivingEntity: lerp(movement efficiency, factor, 1)
        let e = self.attributes.movement_efficiency.value() as f32;
        f + e * (1.0 - f)
    }

    /// `Entity.getOnPos(offset)`.
    fn on_pos<G: BlockGetter + ?Sized>(&self, lvl: &Level<G>, offset: f32) -> [i32; 3] {
        if let Some(p) = self.supporting_block {
            if !(offset > 1.0e-5) {
                return p;
            }
            let s = lvl.state_or_air(p);
            let f = lvl.flags(s);
            if !(offset as f64 <= 0.5 && f & FENCE != 0) && f & WALL == 0 && f & FENCE_GATE == 0 {
                [p[0], floor(self.pos[1] - offset as f64), p[2]]
            } else {
                p
            }
        } else {
            [
                floor(self.pos[0]),
                floor(self.pos[1] - offset as f64),
                floor(self.pos[2]),
            ]
        }
    }

    /// `Player.canPlayerFitWithinBlocksAndEntitiesWhen`.
    fn fits<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, pose: Pose) -> bool {
        let b = self.box_of(pose, self.pos).deflate(1.0e-7);
        let ctx = self.ctx();
        lvl.no_collision(&b, &ctx, &mut self.scratch)
    }

    fn update_pose<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>) {
        if !self.fits(lvl, Pose::Swimming) {
            return;
        }
        let desired = if self.swimming && !self.abilities.flying && !self.spectator {
            Pose::Swimming
        } else if self.shift() && !self.abilities.flying {
            Pose::Crouching
        } else {
            Pose::Standing
        };
        self.pose = if self.spectator || self.fits(lvl, desired) {
            desired
        } else if self.fits(lvl, Pose::Crouching) {
            Pose::Crouching
        } else {
            Pose::Swimming
        };
    }

    fn suffocates_at<G: BlockGetter + ?Sized>(&self, lvl: &Level<G>, p: [i32; 3]) -> bool {
        let bb = self.bounding_box();
        let test = Aabb::new(
            p[0] as f64,
            bb.min[1],
            p[2] as f64,
            p[0] as f64 + 1.0,
            bb.max[1],
            p[2] as f64 + 1.0,
        )
        .deflate(1.0e-7);
        // collidesWithSuffocatingBlock
        let (y0, y1) = (floor(test.min[1]), floor(test.max[1]));
        for y in y0..=y1 {
            let q = [p[0], y, p[2]];
            if let Some(s) = lvl.state(q) {
                if lvl.flags(s) & SUFFOCATING != 0 {
                    let o = [q[0] as f64, q[1] as f64, q[2] as f64];
                    if s.collision().iter().any(|b| {
                        Aabb {
                            min: b.min,
                            max: b.max,
                        }
                        .offset(o)
                        .intersects(&test)
                    }) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// `LocalPlayer.moveTowardsClosestSpace`.
    fn move_towards_closest_space<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        x: f64,
        z: f64,
    ) {
        let p = [floor(x), floor(self.pos[1]), floor(z)];
        if !self.suffocates_at(lvl, p) {
            return;
        }
        let xd = x - p[0] as f64;
        let zd = z - p[2] as f64;
        let mut best: Option<(i32, i32)> = None;
        let mut closest = f64::MAX;
        // WEST, EAST, NORTH, SOUTH
        for (sx, sz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let axis = if sx != 0 { xd } else { zd };
            let dist = if sx + sz > 0 { 1.0 - axis } else { axis };
            if dist < closest && !self.suffocates_at(lvl, [p[0] + sx, p[1], p[2] + sz]) {
                closest = dist;
                best = Some((sx, sz));
            }
        }
        if let Some((sx, sz)) = best {
            if sx != 0 {
                self.velocity[0] = 0.1 * sx as f64;
            } else {
                self.velocity[2] = 0.1 * sz as f64;
            }
        }
    }

    // ------------------------------------------------------------ move

    /// `Entity.move(MoverType.SELF, delta)`.
    fn do_move<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, delta: [f64; 3]) {
        let v = self.version;
        if self.spectator {
            for a in 0..3 {
                self.pos[a] += delta[a];
            }
            if ge(v, V::V1_21_10) {
                self.horizontal_collision = false;
                self.vertical_collision = false;
                self.vertical_collision_below = false;
                self.minor_horizontal_collision = false;
            }
            return;
        }
        let mut delta = delta;
        if len_sqr(self.stuck) > 1.0e-7 {
            delta = [
                delta[0] * self.stuck[0],
                delta[1] * self.stuck[1],
                delta[2] * self.stuck[2],
            ];
            self.stuck = [0.0; 3];
            self.velocity = [0.0; 3];
        }
        delta = self.back_off_from_edge(lvl, delta);
        let movement = self.collide(lvl, delta);
        let moved = len_sqr(movement);
        if moved > 1.0e-7 || (ge(v, V::V1_21_3) && len_sqr(delta) - moved < 1.0e-7) {
            for a in 0..3 {
                self.pos[a] += movement[a];
            }
        }
        let xc = !equal(delta[0], movement[0]);
        let zc = !equal(delta[2], movement[2]);
        self.horizontal_collision = xc || zc;
        // 1.21.4+: only `if |delta.y| > 0 || isLocalInstanceAuthoritative()`,
        // always true for the local player.
        self.vertical_collision = delta[1] != movement[1];
        self.vertical_collision_below = self.vertical_collision && delta[1] < 0.0;
        self.minor_horizontal_collision =
            self.horizontal_collision && self.horizontal_collision_minor(movement);
        self.on_ground = self.vertical_collision_below;
        self.check_supporting_block(lvl, movement);
        let effect_pos = self.on_pos(lvl, 0.2);
        let effect_state = lvl.state_or_air(effect_pos);
        // checkFallDamage: not run on the 1.21.4 client.
        if v != V::V1_21_4 {
            self.check_fall_damage(lvl, movement[1]);
        }
        if ge(v, V::V26_2) {
            if delta[1].abs() > 0.0 && self.vertical_collision || self.horizontal_collision {
                self.restitute(lvl, effect_state, xc, zc, movement);
            }
        } else {
            if self.horizontal_collision {
                if xc {
                    self.velocity[0] = 0.0;
                }
                if zc {
                    self.velocity[2] = 0.0;
                }
            }
            if delta[1] != movement[1] {
                let f = lvl.flags(effect_state);
                if f & (SLIME | BED) != 0 && !self.shift() && self.velocity[1] < 0.0 {
                    let k = if f & SLIME != 0 { 1.0 } else { 0.66_f32 as f64 };
                    self.velocity[1] = -self.velocity[1] * k;
                } else if f & (SLIME | BED) == 0 || self.shift() {
                    self.velocity[1] = 0.0;
                }
            }
        }
        if !ge(v, V::V1_21_3) {
            if self.on_ground {
                self.step_on(lvl, effect_state);
            }
            self.check_inside_blocks(lvl, None);
        }
        let f = self.block_speed_factor(lvl) as f64;
        self.velocity[0] *= f;
        self.velocity[2] *= f;
    }

    /// `Entity.restituteMovementAfterCollisions` (26.2+).
    fn restitute<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        state: mc_data::BlockState,
        xc: bool,
        zc: bool,
        movement: [f64; 3],
    ) {
        let mut r = if self.shift() {
            0.0
        } else {
            self.attributes.bounciness.value()
        };
        let cur = self.velocity;
        let mut out = cur;
        if xc {
            out[0] = -cur[0] * r;
        }
        if zc {
            out[2] = -cur[2] * r;
        }
        if self.vertical_collision {
            if self.vertical_collision_below {
                let f = lvl.flags(state);
                let block = if f & SLIME != 0 {
                    1.0_f32
                } else if f & BED != 0 || f & SHELF_MUSHROOM != 0 {
                    0.75
                } else {
                    0.0
                };
                r = if !(-cur[1] <= self.effective_gravity())
                    && !self.shift()
                    && f & SUPPRESSES_BOUNCE == 0
                {
                    r.max(block as f64)
                } else {
                    0.0
                };
            }
            let (comp, drag) = if r > 0.0 {
                let portion = movement[1] / cur[1];
                let air = modified_friction(0.98, self.attributes.air_drag_modifier.value() as f32);
                (
                    portion * self.effective_gravity(),
                    1.0 + portion * (air as f64 - 1.0),
                )
            } else {
                (0.0, 1.0)
            };
            out[1] = (comp - cur[1]) * drag * r;
        }
        self.velocity = out;
    }

    fn horizontal_collision_minor(&self, m: [f64; 3]) -> bool {
        let r = self.yaw * (std::f64::consts::PI / 180.0) as f32;
        let s = math::sin(self.version, r) as f64;
        let c = math::cos(self.version, r) as f64;
        let gx = self.xxa as f64 * c - self.zza as f64 * s;
        let gz = self.zza as f64 * c + self.xxa as f64 * s;
        let a = gx * gx + gz * gz;
        let ml = m[0] * m[0] + m[2] * m[2];
        if a < 1.0e-5_f32 as f64 || ml < 1.0e-5_f32 as f64 {
            return false;
        }
        let dot = gx * m[0] + gz * m[2];
        (dot / (a * ml).sqrt()).acos() < 0.139_626_34_f32 as f64
    }

    fn check_fall_damage<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, ya: f64) {
        // LivingEntity.checkFallDamage re-checks water first.
        if !self.in_water {
            self.update_fluids(lvl, !self.v(V::V26_1));
        }
        if self.v(V::V1_21_5) {
            if !self.in_water && ya < 0.0 {
                self.fall_distance -= ya as f32 as f64;
            }
            if self.on_ground {
                self.reset_fall_distance();
            }
        } else if self.on_ground {
            self.reset_fall_distance();
        } else if ya < 0.0 {
            self.add_fall(-ya);
        }
    }

    /// `Entity.checkSupportingBlock`.
    fn check_supporting_block<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        movement: [f64; 3],
    ) {
        if !self.on_ground {
            self.on_ground_no_blocks = false;
            self.supporting_block = None;
            return;
        }
        let bb = self.bounding_box();
        let test = Aabb::new(
            bb.min[0],
            bb.min[1] - 1.0e-6,
            bb.min[2],
            bb.max[0],
            bb.min[1],
            bb.max[2],
        );
        let mut found = self.find_supporting_block(lvl, &test);
        if found.is_some() || self.on_ground_no_blocks {
            self.supporting_block = found;
        } else {
            found =
                self.find_supporting_block(lvl, &test.offset([-movement[0], 0.0, -movement[2]]));
            self.supporting_block = found;
        }
        self.on_ground_no_blocks = found.is_none();
    }

    fn find_supporting_block<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        b: &Aabb,
    ) -> Option<[i32; 3]> {
        let ctx = self.ctx();
        let mut shapes = std::mem::take(&mut self.scratch2);
        lvl.collisions(b, &ctx, &mut shapes, false);
        let mut best: Option<[i32; 3]> = None;
        let mut best_d = f64::MAX;
        for s in &shapes.shapes {
            let p = s.pos;
            let d = (p[0] as f64 + 0.5 - self.pos[0]).powi(2)
                + (p[1] as f64 + 0.5 - self.pos[1]).powi(2)
                + (p[2] as f64 + 0.5 - self.pos[2]).powi(2);
            if d < best_d || d == best_d && best.is_none_or(|q| cmp_pos(q, p) < 0) {
                best = Some(p);
                best_d = d;
            }
        }
        self.scratch2 = shapes;
        best
    }

    /// `Player.maybeBackOffFromEdge`.
    fn back_off_from_edge<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        delta: [f64; 3],
    ) -> [f64; 3] {
        let max_down = self.max_up_step();
        if self.abilities.flying
            || delta[1] > 0.0
            || !self.shift()
            || !self.is_above_ground(lvl, max_down)
        {
            return delta;
        }
        let (mut dx, mut dz) = (delta[0], delta[2]);
        let step = 0.05;
        let sx = signum(dx) * step;
        let sz = signum(dz) * step;
        while dx != 0.0 && self.can_fall_at_least(lvl, dx, 0.0, max_down) {
            if dx.abs() <= step {
                dx = 0.0;
                break;
            }
            dx -= sx;
        }
        while dz != 0.0 && self.can_fall_at_least(lvl, 0.0, dz, max_down) {
            if dz.abs() <= step {
                dz = 0.0;
                break;
            }
            dz -= sz;
        }
        while dx != 0.0 && dz != 0.0 && self.can_fall_at_least(lvl, dx, dz, max_down) {
            if dx.abs() <= step {
                dx = 0.0;
            } else {
                dx -= sx;
            }
            if dz.abs() <= step {
                dz = 0.0;
            } else {
                dz -= sz;
            }
        }
        [dx, delta[1], dz]
    }

    fn is_above_ground<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, max_down: f32) -> bool {
        self.on_ground
            || (self.fall_distance < max_down as f64
                && !self.can_fall_at_least(lvl, 0.0, 0.0, max_down as f64 - self.fall_distance))
    }

    fn can_fall_at_least<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        dx: f64,
        dz: f64,
        h: impl Into<f64>,
    ) -> bool {
        let h = h.into();
        let bb = self.bounding_box();
        let b = if self.v(V::V1_21_5) {
            Aabb::new(
                bb.min[0] + 1.0e-7 + dx,
                bb.min[1] - h - 1.0e-7,
                bb.min[2] + 1.0e-7 + dz,
                bb.max[0] - 1.0e-7 + dx,
                bb.min[1],
                bb.max[2] - 1.0e-7 + dz,
            )
        } else {
            // 1.21.1-1.21.4: float height, epsilon 1e-5F, no deflation.
            let h = h as f32 as f64;
            Aabb::new(
                bb.min[0] + dx,
                bb.min[1] - h - 1.0e-5_f32 as f64,
                bb.min[2] + dz,
                bb.max[0] + dx,
                bb.min[1],
                bb.max[2] + dz,
            )
        };
        let ctx = self.ctx();
        lvl.no_collision(&b, &ctx, &mut self.scratch)
    }

    /// `Entity.collide`, without entity colliders and the world border.
    fn collide<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, m: [f64; 3]) -> [f64; 3] {
        let bb = self.bounding_box();
        let ctx = self.ctx();
        let mut shapes = std::mem::take(&mut self.scratch);
        let step = if len_sqr(m) == 0.0 {
            m
        } else {
            lvl.collisions(&bb.expand_towards(m), &ctx, &mut shapes, false);
            collide_with_shapes(m, &bb, &shapes)
        };
        let (xc, yc, zc) = (m[0] != step[0], m[1] != step[1], m[2] != step[2]);
        let on_ground_after = yc && m[1] < 0.0;
        let max_step = self.max_up_step();
        let mut result = step;
        if max_step > 0.0 && (on_ground_after || self.on_ground) && (xc || zc) {
            let grounded = if on_ground_after {
                bb.offset([0.0, step[1], 0.0])
            } else {
                bb
            };
            let mut up = grounded.expand_towards([m[0], max_step as f64, m[2]]);
            if !on_ground_after {
                up = up.expand_towards([0.0, -1.0e-5_f32 as f64, 0.0]);
            }
            lvl.collisions(&up, &ctx, &mut shapes, false);
            let skip = step[1] as f32;
            for h in step_heights(&grounded, &shapes, max_step, skip) {
                let s = collide_with_shapes([m[0], h as f64, m[2]], &grounded, &shapes);
                if horizontal_sqr(s) > horizontal_sqr(step) {
                    let d = bb.min[1] - grounded.min[1];
                    result = [s[0], s[1] - d, s[2]];
                    break;
                }
            }
        }
        self.scratch = shapes;
        result
    }

    // ------------------------------------------------------------ blocks

    /// `Entity.applyEffectsFromBlocks` (1.21.2+): `stepOn`, then the blocks
    /// the box passed through this tick.
    fn apply_effects_from_blocks<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        start: [f64; 3],
    ) {
        if self.spectator {
            return;
        }
        if self.on_ground {
            let s = lvl.state_or_air(self.on_pos(lvl, 0.2));
            self.step_on(lvl, s);
        }
        self.check_inside_blocks(lvl, Some(start));
    }

    fn step_on<G: BlockGetter + ?Sized>(&mut self, lvl: &Level<G>, s: mc_data::BlockState) {
        if lvl.flags(s) & SLIME != 0 {
            let y = self.velocity[1].abs();
            if y < 0.1 && !self.shift() {
                let d = 0.4 + y * 0.2;
                self.velocity[0] *= d;
                self.velocity[2] *= d;
            }
        }
    }

    fn check_inside_blocks<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        from: Option<[f64; 3]>,
    ) {
        let mut b = self.bounding_box();
        if let Some(f) = from {
            let fb = self.box_of(self.pose, f);
            b = Aabb::new(
                b.min[0].min(fb.min[0]),
                b.min[1].min(fb.min[1]),
                b.min[2].min(fb.min[2]),
                b.max[0].max(fb.max[0]),
                b.max[1].max(fb.max[1]),
                b.max[2].max(fb.max[2]),
            );
        }
        let lo = [
            floor(b.min[0] + 1.0e-7),
            floor(b.min[1] + 1.0e-7),
            floor(b.min[2] + 1.0e-7),
        ];
        let hi = [
            floor(b.max[0] - 1.0e-7),
            floor(b.max[1] - 1.0e-7),
            floor(b.max[2] - 1.0e-7),
        ];
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    let p = [x, y, z];
                    let Some(s) = lvl.state(p) else {
                        continue;
                    };
                    let f = lvl.flags(s);
                    if f & (COBWEB | BERRY_BUSH | POWDER_SNOW | BUBBLE_COLUMN | HONEY) == 0 {
                        continue;
                    }
                    self.entity_inside(lvl, p, s, f);
                }
            }
        }
    }

    fn entity_inside<G: BlockGetter + ?Sized>(
        &mut self,
        lvl: &Level<G>,
        p: [i32; 3],
        s: mc_data::BlockState,
        f: u32,
    ) {
        if f & COBWEB != 0 {
            let m = if self.effects.has(MoveEffect::Weaving) {
                [0.5, 0.25, 0.5]
            } else {
                [0.25, 0.05_f32 as f64, 0.25]
            };
            self.make_stuck(m);
        } else if f & BERRY_BUSH != 0 {
            self.make_stuck([0.8_f32 as f64, 0.75, 0.8_f32 as f64]);
        } else if f & POWDER_SNOW != 0 {
            if lvl.has(self.block_pos(), POWDER_SNOW) {
                self.make_stuck([0.9_f32 as f64, 1.5, 0.9_f32 as f64]);
            }
            self.in_powder_snow = true;
        } else if f & BUBBLE_COLUMN != 0 {
            if self.abilities.flying {
                return;
            }
            let drag = s.get("drag") == Some("true");
            let above = lvl.state_or_air([p[0], p[1] + 1, p[2]]);
            let y = self.velocity[1];
            if above.collision().is_empty() && above.fluid().is_none() {
                self.velocity[1] = if drag {
                    (-0.9_f64).max(y - 0.03)
                } else {
                    (1.8_f64).min(y + 0.1)
                };
            } else {
                self.velocity[1] = if drag {
                    (-0.3_f64).max(y - 0.03)
                } else {
                    (0.7_f64).min(y + 0.06)
                };
                self.reset_fall_distance();
            }
        } else if f & HONEY != 0 && self.honey_sliding(p) {
            let old_y = |y: f64| y / 0.98_f32 as f64 + 0.08;
            let new_y = |y: f64| (y - 0.08) * 0.98_f32 as f64;
            let m = self.velocity;
            if old_y(m[1]) < -0.13 {
                let k = -0.05 / old_y(m[1]);
                self.velocity = [m[0] * k, new_y(-0.05), m[2] * k];
            } else {
                self.velocity = [m[0], new_y(-0.05), m[2]];
            }
            self.reset_fall_distance();
        }
    }

    fn honey_sliding(&self, p: [i32; 3]) -> bool {
        if self.on_ground || self.pos[1] > p[1] as f64 + 0.9375 - 1.0e-7 {
            return false;
        }
        if self.velocity[1] / 0.98_f32 as f64 + 0.08 >= -0.08 {
            return false;
        }
        let dx = (p[0] as f64 + 0.5 - self.pos[0]).abs();
        let dz = (p[2] as f64 + 0.5 - self.pos[2]).abs();
        let w = 0.4375 + (self.dimensions().0 / 2.0) as f64;
        dx + 1.0e-7 > w || dz + 1.0e-7 > w
    }

    fn make_stuck(&mut self, m: [f64; 3]) {
        self.reset_fall_distance();
        self.stuck = m;
    }
}

/// `Vec3i.compareTo`: y, then z, then x.
fn cmp_pos(a: [i32; 3], b: [i32; 3]) -> i32 {
    if a[1] != b[1] {
        a[1] - b[1]
    } else if a[2] != b[2] {
        a[2] - b[2]
    } else {
        a[0] - b[0]
    }
}

/// `LivingEntity.computeModifiedFriction` (26.2+).
fn modified_friction(friction: f32, modifier: f32) -> f32 {
    clampf(1.0 - (1.0 - friction) * modifier, 0.0, 1.0)
}

/// `FluidState.getHeight`: a full block under the same fluid, else
/// `amount / 9`.
fn fluid_height<G: BlockGetter + ?Sized>(
    lvl: &Level<G>,
    p: [i32; 3],
    kind: FluidKind,
    f: &mc_data::Fluid,
) -> f32 {
    if lvl
        .fluid([p[0], p[1] + 1, p[2]])
        .is_some_and(|(k, ..)| k == kind)
    {
        1.0
    } else {
        f.amount as f32 / 9.0
    }
}

fn own_height(
    f: Option<(FluidKind, mc_data::Fluid, mc_data::BlockState)>,
    kind: FluidKind,
) -> Option<f32> {
    match f {
        None => Some(0.0),
        Some((k, f, _)) if k == kind => Some(f.amount as f32 / 9.0),
        _ => None,
    }
}

/// `FlowingFluid.getFlow`.
fn fluid_flow<G: BlockGetter + ?Sized>(
    lvl: &Level<G>,
    p: [i32; 3],
    kind: FluidKind,
    f: &mc_data::Fluid,
    s: mc_data::BlockState,
) -> [f64; 3] {
    let own = f.amount as f32 / 9.0;
    let (mut fx, mut fz) = (0.0f64, 0.0f64);
    // Direction.Plane.HORIZONTAL: north, east, south, west
    const DIRS: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    for (dx, dz) in DIRS {
        let n = [p[0] + dx, p[1], p[2] + dz];
        let Some(nh) = own_height(lvl.fluid(n), kind) else {
            continue;
        };
        let mut dist = 0.0f32;
        if nh == 0.0 {
            // !blocksMotion / !BLOCKS_FLUID_FLOW: approximated by an empty
            // collision shape.
            if lvl.state_or_air(n).collision().is_empty() {
                let b = [n[0], n[1] - 1, n[2]];
                if let Some(bh) = own_height(lvl.fluid(b), kind) {
                    if bh > 0.0 {
                        dist = own - (bh - 0.888_888_9);
                    }
                }
            }
        } else if nh > 0.0 {
            dist = own - nh;
        }
        if dist != 0.0 {
            fx += dx as f64 * dist as f64;
            fz += dz as f64 * dist as f64;
        }
    }
    let mut flow = [fx, 0.0, fz];
    let falling = s
        .get("level")
        .and_then(|l| l.parse::<u8>().ok())
        .is_some_and(|l| l >= 8);
    if falling {
        for (dx, dz) in DIRS {
            let n = [p[0] + dx, p[1], p[2] + dz];
            let up = [n[0], n[1] + 1, n[2]];
            if solid_face(lvl, n, kind) || solid_face(lvl, up, kind) {
                flow = normalize(flow);
                flow[1] += -6.0;
                break;
            }
        }
    }
    normalize(flow)
}

fn solid_face<G: BlockGetter + ?Sized>(lvl: &Level<G>, p: [i32; 3], kind: FluidKind) -> bool {
    let s = lvl.state_or_air(p);
    if s.fluid().is_some_and(|f| f.kind == kind) {
        return false;
    }
    if lvl.flags(s) & ICE != 0 {
        return false;
    }
    s.is_full_cube()
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let l = len_sqr(v).sqrt();
    if l < 1.0e-5 {
        [0.0; 3]
    } else {
        [v[0] / l, v[1] / l, v[2] / l]
    }
}
