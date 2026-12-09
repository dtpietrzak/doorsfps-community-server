//! Distance and normalization helpers matching `server-community/shared/math/distance.ts`.

use crate::scalar::{abs, max, min};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Normalized2 {
    pub x: f64,
    pub z: f64,
    pub length: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Normalized3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub length: f64,
}

#[inline]
pub fn distance_squared2(dx: f64, dz: f64) -> f64 {
    dx * dx + dz * dz
}

#[inline]
pub fn distance_squared3(dx: f64, dy: f64, dz: f64) -> f64 {
    dx * dx + dy * dy + dz * dz
}

/// Deterministic positive square root matching TS `fastSqrt` bit-for-bit.
pub fn fast_sqrt(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }

    let mut normalized = value;
    let mut scale = 1.0;
    while normalized >= 4.0 {
        normalized *= 0.25;
        scale *= 2.0;
    }
    while normalized < 1.0 {
        normalized *= 4.0;
        scale *= 0.5;
    }

    let mut root = (normalized + 1.0) * 0.5;
    root = (root + normalized / root) * 0.5;
    root = (root + normalized / root) * 0.5;
    root = (root + normalized / root) * 0.5;
    root * scale
}

#[inline]
pub fn distance2(dx: f64, dz: f64) -> f64 {
    fast_sqrt(distance_squared2(dx, dz))
}

#[inline]
pub fn distance3(dx: f64, dy: f64, dz: f64) -> f64 {
    fast_sqrt(distance_squared3(dx, dy, dz))
}

#[inline]
pub fn approximate_distance2(dx: f64, dz: f64) -> f64 {
    let ax = abs(dx);
    let az = abs(dz);
    let largest = max(ax, az);
    let smallest = min(ax, az);
    0.960433870103 * largest + 0.397824734759 * smallest
}

#[inline]
pub fn normalize2(x: f64, z: f64) -> Normalized2 {
    let length = distance2(x, z);
    if length <= 0.000000001 {
        return Normalized2 {
            x: 0.0,
            z: 0.0,
            length: 0.0,
        };
    }
    let inv = 1.0 / length;
    Normalized2 {
        x: x * inv,
        z: z * inv,
        length,
    }
}

#[inline]
pub fn normalize3(x: f64, y: f64, z: f64) -> Normalized3 {
    let length = distance3(x, y, z);
    if length <= 0.000000001 {
        return Normalized3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
            length: 0.0,
        };
    }
    let inv = 1.0 / length;
    Normalized3 {
        x: x * inv,
        y: y * inv,
        z: z * inv,
        length,
    }
}
