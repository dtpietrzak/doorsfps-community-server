//! Scalar helpers matching `server-community/shared/math/scalar.ts`.

const LN2: f64 = core::f64::consts::LN_2;
const INV_3: f64 = 1.0 / 3.0;
const INV_5: f64 = 1.0 / 5.0;
const INV_6: f64 = 1.0 / 6.0;
const INV_7: f64 = 1.0 / 7.0;

#[inline]
pub fn abs(value: f64) -> f64 {
    if value < 0.0 { -value } else { value }
}

#[inline]
pub fn min(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

#[inline]
pub fn max(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

#[inline]
pub fn clamp(value: f64, low: f64, high: f64) -> f64 {
    if value < low {
        low
    } else if value > high {
        high
    } else {
        value
    }
}

#[inline]
pub fn clamp01(value: f64) -> f64 {
    clamp(value, 0.0, 1.0)
}

#[inline]
pub fn sign(value: f64) -> f64 {
    if value > 0.0 {
        1.0
    } else if value < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// JS `(x | 0)` semantics for finite gameplay values (truncates toward zero to i32).
#[inline]
fn js_to_i32(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.trunc() as i64 as i32
}

#[inline]
pub fn round(value: f64) -> f64 {
    if value >= 0.0 {
        f64::from(js_to_i32(value + 0.5))
    } else {
        f64::from(js_to_i32(value - 0.5))
    }
}

#[inline]
pub fn ceil(value: f64) -> f64 {
    let truncated = f64::from(js_to_i32(value));
    if value > truncated {
        truncated + 1.0
    } else {
        truncated
    }
}

#[inline]
pub fn floor(value: f64) -> f64 {
    let truncated = f64::from(js_to_i32(value));
    if value < truncated {
        truncated - 1.0
    } else {
        truncated
    }
}

#[inline]
pub fn trunc(value: f64) -> f64 {
    f64::from(js_to_i32(value))
}

/// Positive log1p for heatmap residuals matching TS bit-for-bit.
pub fn log1p(value: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    let mut mantissa = 1.0 + value;
    let mut exponent = 0i32;
    while mantissa >= 2.0 {
        mantissa *= 0.5;
        exponent += 1;
    }
    while mantissa < 1.0 {
        mantissa *= 2.0;
        exponent -= 1;
    }
    let fraction = mantissa - 1.0;
    let f2 = fraction * fraction;
    let series = fraction
        - f2 * 0.5
        + f2 * fraction * INV_3
        - f2 * f2 * 0.25
        + f2 * f2 * fraction * INV_5
        - f2 * f2 * f2 * INV_6
        + f2 * f2 * f2 * fraction * INV_7;
    f64::from(exponent) * LN2 + series
}
