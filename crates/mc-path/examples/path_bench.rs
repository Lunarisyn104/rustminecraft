//! Search cost on a generated hilly world (value-noise terrain, trees,
//! ponds and lava pools, 256 x 256 blocks):
//!
//!   cargo run --release -p mc-path --example path_bench [searches] [max_nodes]
//!
//! Prints time and nodes per search, nodes per second, how many searches
//! reached the goal, and the scratch memory a search thread keeps.

use mc_data::Blocks;
use mc_path::{find_path, scratch_bytes, Config, Goal, Navigator};
use mc_physics::BlockGetter;
use mc_protocol::ProtocolVersion;
use std::time::Instant;

const SIZE: i32 = 256;
const HEIGHT: i32 = 48;

struct Terrain {
    /// Block ids, x-major then z then y.
    blocks: Vec<u32>,
}

fn hash(x: i32, z: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d) ^ (z as u32).wrapping_mul(0x1656_67b1) ^ seed;
    h = (h ^ (h >> 15)).wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    (h & 0xffff) as f32 / 65535.0
}

fn noise(x: f32, z: f32, seed: u32) -> f32 {
    let (x0, z0) = (x.floor(), z.floor());
    let (fx, fz) = (x - x0, z - z0);
    let (sx, sz) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
    let (xi, zi) = (x0 as i32, z0 as i32);
    let a = hash(xi, zi, seed) + (hash(xi + 1, zi, seed) - hash(xi, zi, seed)) * sx;
    let b = hash(xi, zi + 1, seed) + (hash(xi + 1, zi + 1, seed) - hash(xi, zi + 1, seed)) * sx;
    a + (b - a) * sz
}

impl Terrain {
    fn new(v: ProtocolVersion) -> Self {
        let b = Blocks::of(v);
        let id = |s: &str| b.parse(s).unwrap().id();
        let (stone, grass, dirt, log, leaves, water, lava, sand) = (
            id("stone"),
            id("grass_block"),
            id("dirt"),
            id("oak_log"),
            id("oak_leaves"),
            id("water"),
            id("lava"),
            id("sand"),
        );
        let mut t = Terrain {
            blocks: vec![0; (SIZE * SIZE * HEIGHT) as usize],
        };
        for x in 0..SIZE {
            for z in 0..SIZE {
                let (fx, fz) = (x as f32, z as f32);
                let h = 16.0
                    + 10.0 * noise(fx / 32.0, fz / 32.0, 1)
                    + 4.0 * noise(fx / 9.0, fz / 9.0, 2)
                    + 1.5 * noise(fx / 3.0, fz / 3.0, 3);
                let h = h as i32;
                for y in 0..h {
                    let s = if y == h - 1 {
                        grass
                    } else if y > h - 4 {
                        dirt
                    } else {
                        stone
                    };
                    t.set(x, y, z, s);
                }
                let pond = noise(fx / 14.0, fz / 14.0, 7);
                if pond > 0.78 {
                    t.set(x, h - 1, z, sand);
                    t.set(x, h, z, water);
                } else if pond < 0.06 {
                    t.set(x, h - 1, z, lava);
                } else if hash(x, z, 9) > 0.985 && x % 2 == 0 {
                    for y in h..h + 5 {
                        t.set(x, y, z, log);
                    }
                    for dx in -2..=2 {
                        for dz in -2..=2 {
                            for y in h + 3..h + 6 {
                                if t.get(x + dx, y, z + dz) == Some(0) {
                                    t.set(x + dx, y, z + dz, leaves);
                                }
                            }
                        }
                    }
                }
            }
        }
        t
    }

    fn idx(x: i32, y: i32, z: i32) -> Option<usize> {
        ((0..SIZE).contains(&x) && (0..SIZE).contains(&z) && (0..HEIGHT).contains(&y))
            .then(|| ((x * SIZE + z) * HEIGHT + y) as usize)
    }

    fn set(&mut self, x: i32, y: i32, z: i32, s: u32) {
        if let Some(i) = Self::idx(x, y, z) {
            self.blocks[i] = s;
        }
    }

    fn get(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        Self::idx(x, y, z).map(|i| self.blocks[i])
    }

    /// Feet height of the top spot in a column.
    fn surface(&self, x: i32, z: i32) -> i32 {
        (0..HEIGHT)
            .rev()
            .find(|&y| self.get(x, y, z).is_some_and(|s| s != 0))
            .map_or(1, |y| y + 1)
    }
}

impl BlockGetter for Terrain {
    fn block_state(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        if !(0..SIZE).contains(&x) || !(0..SIZE).contains(&z) {
            return None;
        }
        Some(self.get(x, y, z).unwrap_or(0))
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let n: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(300);
    let max_nodes: u32 = args.next().and_then(|a| a.parse().ok()).unwrap_or(8_000);
    let v = ProtocolVersion::V26_3;
    let w = Terrain::new(v);
    let cfg = Config {
        max_nodes,
        ..Config::default()
    };
    // Warm the block table.
    let _ = find_path(
        &w,
        v,
        [128, w.surface(128, 128), 128],
        &Goal::Xz { x: 129, z: 128 },
        &cfg,
    );

    let (mut full, mut partial, mut failed) = (0u32, 0u32, 0u32);
    let (mut nodes, mut len, mut dist) = (0u64, 0u64, 0f64);
    let mut worst = 0f64;
    let t0 = Instant::now();
    for i in 0..n {
        let r = |k: u32| (hash(i as i32, k as i32, 42) * 1000.0) as i32;
        let (sx, sz) = (64 + r(1) % 128, 64 + r(2) % 128);
        let (gx, gz) = (sx + r(3) % 97 - 48, sz + r(4) % 97 - 48);
        let start = [sx, w.surface(sx, sz), sz];
        let goal = Goal::Block([gx, w.surface(gx, gz), gz]);
        let t = Instant::now();
        let res = find_path(&w, v, start, &goal, &cfg);
        worst = worst.max(t.elapsed().as_secs_f64());
        match res {
            Ok(r) => {
                nodes += r.expanded as u64;
                len += r.path.len() as u64;
                dist += (((gx - sx).pow(2) + (gz - sz).pow(2)) as f64).sqrt();
                if r.partial {
                    partial += 1
                } else {
                    full += 1
                }
            }
            Err(_) => failed += 1,
        }
    }
    let el = t0.elapsed().as_secs_f64();
    let ok = (full + partial).max(1) as f64;
    println!("{n} searches on a {SIZE}x{SIZE} hilly world (goals up to ~68 blocks away), max_nodes {max_nodes}:");
    println!(
        "  reached {full}, partial {partial}, no path/bad start {failed}; avg straight-line distance {:.1} blocks, avg path {:.1} nodes",
        dist / ok,
        len as f64 / ok
    );
    println!(
        "  {:.3} ms per search (worst {:.2} ms), {:.0} nodes per search, {:.2} M nodes/s",
        el * 1000.0 / n as f64,
        worst * 1000.0,
        nodes as f64 / ok,
        nodes as f64 / el / 1e6
    );
    println!(
        "  scratch kept by the search thread: {:.0} KiB; Navigator: {} bytes + path ({} bytes/node)",
        scratch_bytes() as f64 / 1024.0,
        std::mem::size_of::<Navigator>(),
        std::mem::size_of::<mc_path::PathNode>()
    );
}
