//! Shared angle and numeric constants matching `server-community/shared/math/constants.ts`.

pub const PI: f64 = core::f64::consts::PI;
pub const TWO_PI: f64 = core::f64::consts::TAU;
pub const HALF_PI: f64 = core::f64::consts::FRAC_PI_2;
pub const QUARTER_PI: f64 = core::f64::consts::FRAC_PI_4;
pub const RAD_PER_DEG: f64 = 0.017453292519943295;
pub const DEG_PER_RAD: f64 = 57.29577951308232;
pub const SQRT2: f64 = core::f64::consts::SQRT_2;

#[inline]
pub fn radians(degrees: f64) -> f64 {
    degrees * RAD_PER_DEG
}

#[inline]
pub fn degrees(radians_value: f64) -> f64 {
    radians_value * DEG_PER_RAD
}
