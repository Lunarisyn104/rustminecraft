//! The bits of `net.minecraft.util.Mth` and `AABB` the movement code needs,
//! with Java's float/double behaviour.

use mc_protocol::ProtocolVersion;

/// `Mth.SIN[i] = (float)Math.sin(i / 10430.378350470453)`, computed on the
/// fly instead of a 256 KiB table.
#[inline]
fn sin_table(i: u32) -> f32 {
    (i as f64 / 10430.378350470453).sin() as f32
}

/// Java's `(int)` of a float/double: truncation, saturating, NaN -> 0.
#[inline]
fn java_int(x: f64) -> i64 {
    if x.is_nan() {
        0
    } else {
        x as i64 // Rust `as` saturates and truncates like Java's d2l
    }
}

/// `Mth.sin`: until 1.21.10 it takes a float (`(int)(f * 10430.378F)`),
/// from 1.21.11 a double (`(long)(d * 10430.378350470453)`).
#[inline]
pub fn sin(v: ProtocolVersion, a: f32) -> f32 {
    if v >= ProtocolVersion::V1_21_11 {
        sin_table((java_int(a as f64 * 10430.378350470453) & 65535) as u32)
    } else {
        // (int) of a float saturates at i32 bounds.
        let i = (a * 10430.378_f32) as i32;
        sin_table((i & 65535) as u32)
    }
}

#[inline]
pub fn cos(v: ProtocolVersion, a: f32) -> f32 {
    if v >= ProtocolVersion::V1_21_11 {
        sin_table((java_int(a as f64 * 10430.378350470453 + 16384.0) & 65535) as u32)
    } else {
        let i = (a * 10430.378_f32 + 16384.0_f32) as i32;
        sin_table((i & 65535) as u32)
    }
}

/// `Mth.floor(double)`.
#[inline]
pub fn floor(x: f64) -> i32 {
    x.floor() as i32
}

/// `Mth.equal(double, double)`: within 1e-5.
#[inline]
pub fn equal(a: f64, b: f64) -> bool {
    (b - a).abs() < 1.0e-5
}

/// `Mth.clamp(float)`.
#[inline]
pub fn clampf(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
pub fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// Java `Math.signum`.
#[inline]
pub fn signum(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// Axis-aligned box in world coordinates (vanilla `AABB`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    /// Like `new AABB(...)`: corners are sorted.
    pub fn new(x0: f64, y0: f64, z0: f64, x1: f64, y1: f64, z1: f64) -> Self {
        Self {
            min: [x0.min(x1), y0.min(y1), z0.min(z1)],
            max: [x0.max(x1), y0.max(y1), z0.max(z1)],
        }
    }

    pub fn offset(&self, d: [f64; 3]) -> Self {
        Self::new(
            self.min[0] + d[0],
            self.min[1] + d[1],
            self.min[2] + d[2],
            self.max[0] + d[0],
            self.max[1] + d[1],
            self.max[2] + d[2],
        )
    }

    pub fn move_axis(&self, axis: usize, d: f64) -> Self {
        let mut o = [0.0; 3];
        o[axis] = d;
        self.offset(o)
    }

    pub fn inflate(&self, x: f64, y: f64, z: f64) -> Self {
        Self::new(
            self.min[0] - x,
            self.min[1] - y,
            self.min[2] - z,
            self.max[0] + x,
            self.max[1] + y,
            self.max[2] + z,
        )
    }

    pub fn deflate(&self, d: f64) -> Self {
        self.inflate(-d, -d, -d)
    }

    pub fn expand_towards(&self, d: [f64; 3]) -> Self {
        let (mut min, mut max) = (self.min, self.max);
        for a in 0..3 {
            if d[a] < 0.0 {
                min[a] += d[a];
            } else if d[a] > 0.0 {
                max[a] += d[a];
            }
        }
        Self::new(min[0], min[1], min[2], max[0], max[1], max[2])
    }

    /// `AABB.intersects`: strict overlap on every axis.
    pub fn intersects(&self, o: &Aabb) -> bool {
        (0..3).all(|a| self.min[a] < o.max[a] && self.max[a] > o.min[a])
    }
}

/// Squared length.
#[inline]
pub fn len_sqr(v: [f64; 3]) -> f64 {
    v[0] * v[0] + v[1] * v[1] + v[2] * v[2]
}

#[inline]
pub fn horizontal_sqr(v: [f64; 3]) -> f64 {
    v[0] * v[0] + v[2] * v[2]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trig_matches_vanilla_table() {
        for v in [ProtocolVersion::V1_21_1, ProtocolVersion::V26_3] {
            assert_eq!(sin(v, 0.0), 0.0);
            assert_eq!(cos(v, 0.0), 1.0);
            // 90 degrees: table index 16384 is exactly sin(pi/2) = 1.
            let a = 90.0_f32 * (std::f64::consts::PI / 180.0) as f32;
            assert_eq!(sin(v, a), 1.0);
            assert!(cos(v, a).abs() < 1e-4);
            assert!((sin(v, -a) + 1.0).abs() < 1e-4);
        }
    }
}
