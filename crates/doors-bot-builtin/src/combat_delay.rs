//! How a team's dynamic-arena `combatDelayMs` turns into slower bots. The
//! admin Arena Bots page lists these, so change them here only.

/// Added to the look-start (reaction) delay: `delay * factor`.
pub const LOOK_REACTION_FACTOR: f64 = 0.5;
/// Added to the between-shot interval: `delay * factor`.
pub const SHOT_INTERVAL_FACTOR: f64 = 0.5;
/// Added to the click settle time: `delay * factor`.
pub const CLICK_SETTLE_FACTOR: f64 = 0.25;
/// The first-shot (lock to fire) reaction gets the full delay.
pub const REACTION_FACTOR: f64 = 1.0;
/// Aim stroke scale: `clamp(1 + delay / divisor, 1, max)` on Fitts timing,
/// correction delay and pursuit trail.
pub const AIM_SLOW_DIVISOR_MS: f64 = 550.0;
pub const AIM_SLOW_MAX_SCALE: f64 = 2.6;
/// Locked-on turn rate cap: `clamp(10 / (1 + delay / divisor), min, 10)` rad/s.
pub const SLEW_DIVISOR_MS: f64 = 300.0;
pub const SLEW_MIN_RAD_PER_SEC: f64 = 2.0;
pub const SLEW_MAX_RAD_PER_SEC: f64 = 10.0;
