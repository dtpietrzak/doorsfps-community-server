//! Exponential decay helpers matching `server-community/shared/math/decay.ts`.

use crate::scalar::clamp01;

const INV_6: f64 = 1.0 / 6.0;
const INV_24: f64 = 1.0 / 24.0;

pub fn fast_exp_negative(value: f64) -> f64 {
    if value <= 0.0 {
        return 1.0;
    }
    if value >= 12.0 {
        return 0.0;
    }

    let x = value * 0.0625;
    let x2 = x * x;
    let mut result = 1.0 - x + x2 * 0.5 - x2 * x * INV_6 + x2 * x2 * INV_24;
    result *= result;
    result *= result;
    result *= result;
    result *= result;
    clamp01(result)
}

#[inline]
pub fn decay_alpha(delta_seconds: f64, tau_seconds: f64) -> f64 {
    if tau_seconds <= 0.0 {
        return 1.0;
    }
    if delta_seconds <= 0.0 {
        return 0.0;
    }
    1.0 - fast_exp_negative(delta_seconds / tau_seconds)
}

#[inline]
pub fn decay_alpha_20hz(tau_seconds: f64) -> f64 {
    decay_alpha(0.05, tau_seconds)
}
