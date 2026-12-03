//! Block access and collision (vanilla `BlockCollisions`, `Shapes.collide`,
//! `Entity.collide`).

use crate::math::{floor, Aabb};
use mc_data::{BlockState, Blocks, FluidKind, PhysicsData};
use mc_protocol::ProtocolVersion;
use std::sync::OnceLock;

/// The world as the physics sees it.
pub trait BlockGetter {
    /// Block state id at a position; `None` when its chunk is not loaded.
    /// Positions above or below the world in a loaded chunk are air (`0`).
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32>;

    /// Whether the chunk column holding block `(x, z)` is loaded.
    fn is_loaded(&self, x: i32, z: i32) -> bool {
        self.block_state(x, 0, z).is_some()
    }
}

// Per-block movement flags, from the vanilla block tags and block classes.
pub(crate) const CLIMBABLE: u32 = 1;
pub(crate) const FENCE: u32 = 1 << 1;
pub(crate) const WALL: u32 = 1 << 2;
pub(crate) const FENCE_GATE: u32 = 1 << 3;
pub(crate) const TRAPDOOR: u32 = 1 << 4;
pub(crate) const BED: u32 = 1 << 5;
pub(crate) const SUPPRESSES_BOUNCE: u32 = 1 << 6;
pub(crate) const ICE: u32 = 1 << 7;
pub(crate) const SLIME: u32 = 1 << 8;
pub(crate) const HONEY: u32 = 1 << 9;
pub(crate) const COBWEB: u32 = 1 << 10;
pub(crate) const BERRY_BUSH: u32 = 1 << 11;
pub(crate) const POWDER_SNOW: u32 = 1 << 12;
pub(crate) const SCAFFOLDING: u32 = 1 << 13;
pub(crate) const BUBBLE_COLUMN: u32 = 1 << 14;
pub(crate) const LADDER: u32 = 1 << 15;
pub(crate) const WATER_BLOCK: u32 = 1 << 16;
pub(crate) const MOVING_PISTON: u32 = 1 << 17;
/// `isSuffocating`: full collision cube, minus glass, leaves, ... plus the
/// few non-full blocks vanilla marks as always suffocating.
pub(crate) const SUFFOCATING: u32 = 1 << 18;
pub(crate) const SHELF_MUSHROOM: u32 = 1 << 19;

fn block_flags(v: ProtocolVersion) -> &'static [u32] {
    static T: [OnceLock<Box<[u32]>>; ProtocolVersion::ALL.len()] =
        [const { OnceLock::new() }; ProtocolVersion::ALL.len()];
    T[v as usize].get_or_init(|| {
        let blocks = Blocks::of(v);
        let data = PhysicsData::of(v);
        let mut out = vec![0u32; blocks.len()].into_boxed_slice();
        for (tag, flag) in [
            ("climbable", CLIMBABLE),
            ("fences", FENCE),
            ("walls", WALL),
            ("fence_gates", FENCE_GATE),
            ("trapdoors", TRAPDOOR),
            ("beds", BED),
            ("suppresses_bounce", SUPPRESSES_BOUNCE),
            ("ice", ICE),
        ] {
            for name in data.block_tag(tag) {
                if let Some(b) = blocks.block(name) {
                    out[b.index()] |= flag;
                }
            }
        }
        for b in blocks.iter() {
            let name = b.name().strip_prefix("minecraft:").unwrap_or(b.name());
            let f = &mut out[b.index()];
            *f |= match name {
                "slime_block" => SLIME,
                "honey_block" => HONEY,
                "cobweb" => COBWEB,
                "sweet_berry_bush" => BERRY_BUSH,
                "powder_snow" => POWDER_SNOW,
                "scaffolding" => SCAFFOLDING,
                "bubble_column" => BUBBLE_COLUMN,
                "ladder" => LADDER,
                "water" => WATER_BLOCK,
                "moving_piston" => MOVING_PISTON,
                "shelf_mushroom" => SHELF_MUSHROOM,
                _ => 0,
            };
            let never = name.contains("glass")
                || name.ends_with("leaves")
                || name.ends_with("copper_grate")
                || name == "mangrove_roots"
                || name == "moving_piston";
            let always = matches!(name, "farmland" | "soul_sand" | "dirt_path" | "mud");
            if always || (!never && b.default_state().is_full_cube()) {
                *f |= SUFFOCATING;
            }
        }
        out
    })
}

/// What decides the context-dependent collision shapes (scaffolding,
/// powder snow) for the moving player.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CollisionCtx {
    pub entity_bottom: f64,
    pub descending: bool,
    pub fall_distance: f64,
}

/// One block's collision shape, moved to world coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shape {
    pub pos: [i32; 3],
    pub start: u32,
    pub end: u32,
}

/// Collected collision shapes; buffers are reused between calls.
#[derive(Default, Debug, Clone)]
pub(crate) struct Shapes {
    pub shapes: Vec<Shape>,
    pub boxes: Vec<Aabb>,
}

impl Shapes {
    fn clear(&mut self) {
        self.shapes.clear();
        self.boxes.clear();
    }

    pub fn boxes(&self, s: &Shape) -> &[Aabb] {
        &self.boxes[s.start as usize..s.end as usize]
    }
}

type Local = mc_data::Aabb;

/// A block-local box moved to the block's world position.
fn world_box(b: &Local, o: [f64; 3]) -> Aabb {
    Aabb {
        min: b.min,
        max: b.max,
    }
    .offset(o)
}

const FULL: Local = Local {
    min: [0.0; 3],
    max: [1.0; 3],
};

const fn bx(x0: f64, y0: f64, z0: f64, x1: f64, y1: f64, z1: f64) -> Local {
    Local {
        min: [x0 / 16.0, y0 / 16.0, z0 / 16.0],
        max: [x1 / 16.0, y1 / 16.0, z1 / 16.0],
    }
}

static SCAFFOLD_STABLE: [Local; 5] = [
    bx(0.0, 14.0, 0.0, 16.0, 16.0, 16.0),
    bx(0.0, 0.0, 0.0, 2.0, 16.0, 2.0),
    bx(14.0, 0.0, 0.0, 16.0, 16.0, 2.0),
    bx(0.0, 0.0, 14.0, 2.0, 16.0, 16.0),
    bx(14.0, 0.0, 14.0, 16.0, 16.0, 16.0),
];
static SCAFFOLD_UNSTABLE_BOTTOM: [Local; 1] = [bx(0.0, 0.0, 0.0, 16.0, 2.0, 16.0)];

/// Block access for one physics step.
pub(crate) struct Level<'a, G: ?Sized> {
    pub g: &'a G,
    pub blocks: Blocks,
    flags: &'static [u32],
}

impl<'a, G: BlockGetter + ?Sized> Level<'a, G> {
    pub fn new(g: &'a G, v: ProtocolVersion) -> Self {
        Self {
            g,
            blocks: Blocks::of(v),
            flags: block_flags(v),
        }
    }

    pub fn state(&self, p: [i32; 3]) -> Option<BlockState> {
        self.blocks.state(self.g.block_state(p[0], p[1], p[2])?)
    }

    /// Block state, air for unloaded chunks (vanilla's client `getBlockState`).
    pub fn state_or_air(&self, p: [i32; 3]) -> BlockState {
        self.state(p)
            .unwrap_or_else(|| self.blocks.state(0).expect("air"))
    }

    pub fn flags(&self, s: BlockState) -> u32 {
        self.flags[s.block().index()]
    }

    pub fn has(&self, p: [i32; 3], flag: u32) -> bool {
        self.state(p).is_some_and(|s| self.flags(s) & flag != 0)
    }

    pub fn loaded(&self, x: i32, z: i32) -> bool {
        self.g.is_loaded(x, z)
    }

    /// Collision shape of a block for the player (`EntityCollisionContext`).
    fn shape(&self, s: BlockState, p: [i32; 3], ctx: &CollisionCtx) -> &'static [Local] {
        let f = self.flags(s);
        if f & SCAFFOLDING != 0 {
            // ScaffoldingBlock.getCollisionShape
            let y = p[1] as f64;
            if ctx.entity_bottom > y + 1.0 - 1.0e-5_f32 as f64 && !ctx.descending {
                return &SCAFFOLD_STABLE;
            }
            let bottom = s.get("bottom") == Some("true");
            let distance = s.get("distance").unwrap_or("0");
            if distance != "0" && bottom && ctx.entity_bottom > y - 1.0e-5_f32 as f64 {
                return &SCAFFOLD_UNSTABLE_BOTTOM;
            }
            return &[];
        }
        if f & POWDER_SNOW != 0 {
            static FALLING: [Local; 1] = [Local {
                min: [0.0; 3],
                max: [1.0, 0.9_f32 as f64, 1.0],
            }];
            return if ctx.fall_distance > 2.5_f32 as f64 {
                &FALLING
            } else {
                &[]
            };
        }
        s.collision()
    }

    fn large(s: BlockState) -> bool {
        s.collision()
            .iter()
            .any(|b| (0..3).any(|a| b.min[a] < 0.0 || b.max[a] > 1.0))
    }

    /// `BlockCollisions` over `query`: every block whose collision shape
    /// overlaps it, in vanilla's iteration order. Stops early (returning
    /// `true`) once one is found when `first_only` is set.
    pub fn collisions(
        &self,
        query: &Aabb,
        ctx: &CollisionCtx,
        out: &mut Shapes,
        first_only: bool,
    ) -> bool {
        out.clear();
        let x0 = floor(query.min[0] - 1.0e-7) - 1;
        let x1 = floor(query.max[0] + 1.0e-7) + 1;
        let y0 = floor(query.min[1] - 1.0e-7) - 1;
        let y1 = floor(query.max[1] + 1.0e-7) + 1;
        let z0 = floor(query.min[2] - 1.0e-7) - 1;
        let z1 = floor(query.max[2] + 1.0e-7) + 1;
        for z in z0..=z1 {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let edges = (x == x0 || x == x1) as u8
                        + (y == y0 || y == y1) as u8
                        + (z == z0 || z == z1) as u8;
                    if edges == 3 {
                        continue;
                    }
                    let Some(id) = self.g.block_state(x, y, z) else {
                        continue;
                    };
                    if id == 0 {
                        continue;
                    }
                    let Some(s) = self.blocks.state(id) else {
                        continue;
                    };
                    if edges == 1 && !Self::large(s) {
                        continue;
                    }
                    if edges == 2 && self.flags(s) & MOVING_PISTON == 0 {
                        continue;
                    }
                    let p = [x, y, z];
                    let shape = self.shape(s, p, ctx);
                    if shape.is_empty() {
                        continue;
                    }
                    let o = [x as f64, y as f64, z as f64];
                    let hit = if shape == [FULL] {
                        world_box(&FULL, o).intersects(query)
                    } else {
                        shape.iter().any(|b| world_box(b, o).intersects(query))
                    };
                    if !hit {
                        continue;
                    }
                    if first_only {
                        return true;
                    }
                    let start = out.boxes.len() as u32;
                    out.boxes.extend(shape.iter().map(|b| world_box(b, o)));
                    out.shapes.push(Shape {
                        pos: p,
                        start,
                        end: out.boxes.len() as u32,
                    });
                }
            }
        }
        !out.shapes.is_empty()
    }

    /// `Level.noCollision` (blocks only).
    pub fn no_collision(&self, query: &Aabb, ctx: &CollisionCtx, scratch: &mut Shapes) -> bool {
        !self.collisions(query, ctx, scratch, true)
    }

    /// Fluid at a position (water or lava, incl. waterlogged blocks).
    pub fn fluid(&self, p: [i32; 3]) -> Option<(FluidKind, mc_data::Fluid, BlockState)> {
        let s = self.state(p)?;
        let f = s.fluid()?;
        Some((f.kind, f, s))
    }
}

/// `Shapes.collide` along one axis.
pub(crate) fn collide_axis(axis: usize, b: &Aabb, shapes: &Shapes, mut d: f64) -> f64 {
    let (o1, o2) = ((axis + 1) % 3, (axis + 2) % 3);
    for s in &shapes.shapes {
        if d.abs() < 1.0e-7 {
            return 0.0;
        }
        for c in shapes.boxes(s) {
            let overlap = |o: usize| c.max[o] > b.min[o] + 1.0e-7 && c.min[o] <= b.max[o] - 1.0e-7;
            if !overlap(o1) || !overlap(o2) {
                continue;
            }
            if d > 0.0 {
                if c.min[axis] > b.max[axis] - 1.0e-7 {
                    d = d.min(c.min[axis] - b.max[axis]);
                }
            } else if d < 0.0 && c.max[axis] <= b.min[axis] + 1.0e-7 {
                d = d.max(c.max[axis] - b.min[axis]);
            }
        }
    }
    d
}

/// `Entity.collideWithShapes`: Y first, then the larger horizontal axis
/// last (`Direction.axisStepOrder`).
pub(crate) fn collide_with_shapes(m: [f64; 3], b: &Aabb, shapes: &Shapes) -> [f64; 3] {
    if shapes.shapes.is_empty() {
        return m;
    }
    let order = if m[0].abs() < m[2].abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    };
    let mut out = [0.0; 3];
    let mut bb = *b;
    for a in order {
        if m[a] != 0.0 {
            let d = collide_axis(a, &bb, shapes, m[a]);
            out[a] = d;
            bb = bb.move_axis(a, d);
        }
    }
    out
}

/// `Entity.collectCandidateStepUpHeights`.
pub(crate) fn step_heights(grounded: &Aabb, shapes: &Shapes, max_step: f32, skip: f32) -> Vec<f32> {
    let mut set: Vec<f32> = Vec::with_capacity(4);
    let mut coords: Vec<f64> = Vec::with_capacity(8);
    for s in &shapes.shapes {
        coords.clear();
        for b in shapes.boxes(s) {
            coords.push(b.min[1]);
            coords.push(b.max[1]);
        }
        coords.sort_by(f64::total_cmp);
        coords.dedup();
        for &c in &coords {
            let h = (c - grounded.min[1]) as f32;
            if h < 0.0 || h == skip {
                continue;
            }
            if h > max_step {
                break;
            }
            if !set.contains(&h) {
                set.push(h);
            }
        }
    }
    set.sort_by(f32::total_cmp);
    set
}
