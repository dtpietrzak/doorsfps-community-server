//! Deterministic math, angle, decay, and distance primitives shared across server and WASM client.

pub mod angles;
pub mod constants;
pub mod decay;
pub mod distance;
pub mod exact;
pub mod rng;
pub mod scalar;

pub use angles::*;
pub use constants::*;
pub use decay::*;
pub use distance::*;
pub use exact::*;
pub use rng::*;
pub use scalar::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_and_conversions() {
        assert_eq!(TWO_PI, PI * 2.0);
        assert_eq!(HALF_PI, PI * 0.5);
        assert!((radians(180.0) - PI).abs() < 1e-12);
        assert!((degrees(PI) - 180.0).abs() < 1e-12);
    }

    #[test]
    fn trig_and_atan2_accuracy() {
        for deg in (-360..=360).step_by(15) {
            let rad = radians(f64::from(deg));
            let sc = fast_sin_cos(rad);
            assert!((sc.sin - rad.sin()).abs() < 1e-6);
            assert!((sc.cos - rad.cos()).abs() < 1e-6);
            assert_eq!(sc.sin, fast_sin(rad));
            assert_eq!(sc.cos, fast_cos(rad));
        }

        assert_eq!(fast_atan2(0.0, 0.0), 0.0);
        assert_eq!(fast_atan2(0.0, -1.0), PI);
        assert_eq!(fast_atan2(1.0, 0.0), HALF_PI);
        assert_eq!(fast_atan2(-1.0, 0.0), -HALF_PI);
        assert!((refined_atan2(3.0, 4.0) - 3.0_f64.atan2(4.0)).abs() < 1e-9);
        assert!((refined_atan2(-7.0, -2.0) - (-7.0_f64).atan2(-2.0)).abs() < 1e-6);
    }

    #[test]
    fn bit_exact_parity_with_ts_shared_math() {
        let cases: &[(&str, f64, u64)] = &[
            ("fastSin(1.2345)", fast_sin(1.2345), 0x3fee351c82b70e62),
            ("fastCos(1.2345)", fast_cos(1.2345), 0x3fd51e9b9f4458de),
            ("fastSin(-2.7)", fast_sin(-2.7), 0xbfdb5a312424a6c4),
            ("fastCos(-2.7)", fast_cos(-2.7), 0xbfecee28b36603a8),
            ("fastAtan2(3,4)", fast_atan2(3.0, 4.0), 0x3fe4a9ccf2986084),
            ("fastAtan2(-7,-2)", fast_atan2(-7.0, -2.0), 0xbffd82ed711944dc),
            ("refinedAtan2(3,4)", refined_atan2(3.0, 4.0), 0x3fe4978fa326ae05),
            ("refinedAtan2(-7,-2)", refined_atan2(-7.0, -2.0), 0xbffd95e5abb2fdc4),
            ("fastTan(0.8)", fast_tan(0.8), 0x3ff079664792cab7),
            ("fastSqrt(1234.567)", fast_sqrt(1234.567), 0x40419175bd49b5c4),
            ("fastSqrt(0.001)", fast_sqrt(0.001), 0x3fa030dc4ea03a72),
            ("fastExpNegative(1.37)", fast_exp_negative(1.37), 0x3fd0434a8a13fa82),
            ("decayAlpha20Hz(0.18)", decay_alpha_20hz(0.18), 0x3fcf0b61f67d8058),
            ("log1p(3.5)", log1p(3.5), 0x3ff810b377a9c4e8),
            ("approxDist(3.5,-7.2)", approximate_distance2(3.5, -7.2), 0x40209d720207045e),
        ];
        for &(name, actual, expected_bits) in cases {
            assert_eq!(
                actual.to_bits(),
                expected_bits,
                "bit mismatch for {name}: got 0x{:016x}, expected 0x{:016x}",
                actual.to_bits(),
                expected_bits,
            );
        }
    }

    #[test]
    fn sqrt_exp_log1p_sanity() {
        for &v in &[0.0, 0.001, 0.25, 1.0, 2.0, 9.0, 1234.567] {
            assert!((fast_sqrt(v) - v.sqrt()).abs() <= 1e-6 * v.sqrt().max(1.0));
        }
        assert_eq!(fast_exp_negative(0.0), 1.0);
        assert_eq!(fast_exp_negative(12.0), 0.0);
        assert!((fast_exp_negative(1.0) - (-1.0_f64).exp()).abs() < 1e-4);
        assert_eq!(log1p(0.0), 0.0);
        assert!((log1p(3.5) - 3.5_f64.ln_1p()).abs() < 1e-3);
    }
}
