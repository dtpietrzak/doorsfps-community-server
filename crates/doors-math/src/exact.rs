//! Pinned pure-Rust `libm` transcendental functions for cross-platform bit-exact determinism
//! across ARM64, x86_64, Chrome WASM, and Safari WASM.

#[inline]
pub fn exact_sin(x: f64) -> f64 {
    libm::sin(x)
}

#[inline]
pub fn exact_cos(x: f64) -> f64 {
    libm::cos(x)
}

#[inline]
pub fn exact_atan2(y: f64, x: f64) -> f64 {
    libm::atan2(y, x)
}

#[inline]
pub fn exact_exp(x: f64) -> f64 {
    libm::exp(x)
}

#[inline]
pub fn exact_sqrt(x: f64) -> f64 {
    libm::sqrt(x)
}

#[inline]
pub fn exact_tan(x: f64) -> f64 {
    libm::tan(x)
}

#[inline]
pub fn exact_acos(x: f64) -> f64 {
    libm::acos(x)
}

#[inline]
pub fn exact_pow(x: f64, y: f64) -> f64 {
    libm::pow(x, y)
}

#[inline]
pub fn exact_log(x: f64) -> f64 {
    libm::log(x)
}
