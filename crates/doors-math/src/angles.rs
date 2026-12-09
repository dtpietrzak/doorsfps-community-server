//! Fast angle & trig helpers matching `server-community/shared/math/angles.ts`.

use crate::constants::{HALF_PI, PI, TWO_PI};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SinCos {
    pub sin: f64,
    pub cos: f64,
}

#[inline]
pub fn wrap_radians(angle: f64) -> f64 {
    let mut wrapped = angle;
    while wrapped > PI {
        wrapped -= TWO_PI;
    }
    while wrapped < -PI {
        wrapped += TWO_PI;
    }
    wrapped
}

#[inline]
pub fn angle_delta(target: f64, current: f64) -> f64 {
    wrap_radians(target - current)
}

#[inline]
fn sin_series(x: f64, x2: f64) -> f64 {
    x * (1.0
        + x2 * (-0.16666666666666666
            + x2 * (0.008333333333333333
                + x2 * (-0.0001984126984126984
                    + x2 * (0.0000027557319223985893 + x2 * -0.00000002505210838544172)))))
}

#[inline]
fn cos_series(x2: f64, cos_sign: f64) -> f64 {
    cos_sign
        * (1.0
            + x2 * (-0.5
                + x2 * (0.041666666666666664
                    + x2 * (-0.001388888888888889
                        + x2 * (0.0000248015873015873
                            + x2 * (-0.0000002755731922398589
                                + x2 * 0.00000000208767569878681))))))
}

#[inline]
pub fn fast_sin_cos(angle: f64) -> SinCos {
    let mut x = wrap_radians(angle);
    let mut cos_sign = 1.0;

    if x > HALF_PI {
        x = PI - x;
        cos_sign = -1.0;
    } else if x < -HALF_PI {
        x = -PI - x;
        cos_sign = -1.0;
    }

    let x2 = x * x;
    SinCos {
        sin: sin_series(x, x2),
        cos: cos_series(x2, cos_sign),
    }
}

#[inline]
pub fn fast_sin(angle: f64) -> f64 {
    let mut x = wrap_radians(angle);
    if x > HALF_PI {
        x = PI - x;
    } else if x < -HALF_PI {
        x = -PI - x;
    }
    let x2 = x * x;
    sin_series(x, x2)
}

#[inline]
pub fn fast_cos(angle: f64) -> f64 {
    let mut x = wrap_radians(angle);
    let mut cos_sign = 1.0;
    if x > HALF_PI {
        x = PI - x;
        cos_sign = -1.0;
    } else if x < -HALF_PI {
        x = -PI - x;
        cos_sign = -1.0;
    }
    cos_series(x * x, cos_sign)
}

pub fn fast_atan2(y: f64, x: f64) -> f64 {
    if x == 0.0 && y == 0.0 {
        return 0.0;
    }
    if y == 0.0 {
        return if x < 0.0 { PI } else { 0.0 };
    }
    if x == 0.0 {
        return if y < 0.0 { -HALF_PI } else { HALF_PI };
    }

    let abs_y = if y < 0.0 { -y } else { y };
    let (ratio, mut angle) = if x >= 0.0 {
        ((x - abs_y) / (x + abs_y), PI * 0.25)
    } else {
        ((x + abs_y) / (abs_y - x), PI * 0.75)
    };

    let ratio2 = ratio * ratio;
    angle += (0.1963 * ratio2 - 0.9817) * ratio;
    if y < 0.0 { -angle } else { angle }
}

pub fn refined_atan2(y: f64, x: f64) -> f64 {
    if x == 0.0 || y == 0.0 {
        return fast_atan2(y, x);
    }
    let mut angle = fast_atan2(y, x);
    for _ in 0..2 {
        let pair = fast_sin_cos(angle);
        let cross = y * pair.cos - x * pair.sin;
        let dot = x * pair.cos + y * pair.sin;
        if dot > -0.000000000001 && dot < 0.000000000001 {
            break;
        }
        angle += cross / dot;
    }
    wrap_radians(angle)
}

#[inline]
pub fn yaw_from_world_direction(dx: f64, dz: f64) -> f64 {
    fast_atan2(-dx, -dz)
}

pub fn fast_tan(angle: f64) -> f64 {
    let pair = fast_sin_cos(angle);
    let cos_abs = if pair.cos < 0.0 { -pair.cos } else { pair.cos };
    if cos_abs < 0.000001 {
        return if pair.sin < 0.0 {
            -1_000_000.0
        } else {
            1_000_000.0
        };
    }
    pair.sin / pair.cos
}
