//! Core simulation constants matching `server-community/shared/sim/game.ts`
//! and `playerModelDimensions.ts`.

use doors_math::{floor, max, min};

pub const TICK_HZ: u32 = 60;
pub const DT: f64 = 1.0 / 60.0;
pub const SNAPSHOT_EVERY_TICKS: u32 = 3;

pub const SIMULATION_VERSION: u32 = 7;

pub const PLAYER_VISOR_CENTER_Y: f64 = 1.5084066999260404;
pub const PLAYER_CROUCH_VISOR_CENTER_Y: f64 = 0.8385134039250213;

pub const MOVE_GRAVITY: f64 = 20.0;
pub const MOVE_JUMP_VELOCITY: f64 = 8.25;
pub const MOVE_STAND_EYE: f64 = PLAYER_VISOR_CENTER_Y;
pub const MOVE_CROUCH_EYE: f64 = PLAYER_CROUCH_VISOR_CENTER_Y;
pub const MOVE_STAND_COLLISION_H: f64 = 1.7;
pub const MOVE_CROUCH_COLLISION_H: f64 = 1.3;
pub const MOVE_PLAYER_RADIUS: f64 = 0.35;

pub const SPRINT_DURATION_S: f64 = 1.0;
pub const SPRINT_DRAIN_MULT: f64 = 0.35;
pub const SPRINT_REGEN_PER_S: f64 = 0.25;
pub const SPRINT_CROUCH_REGEN_MULT: f64 = 1.75;
pub const SPRINT_MOVE_REGEN_MULT: f64 = 0.8;

pub const WALK_SPEED: f64 = 6.0;
pub const SPRINT_SPEED_MULT: f64 = 1.5;
pub const CROUCH_SPEED_MULT: f64 = 0.5;

pub const SLIDE_DURATION_S: f64 = 0.4;
pub const MELEE_LUNGE_DURATION_S: f64 = SLIDE_DURATION_S * 0.5;
pub const SLIDE_STAMINA_COST: f64 = 0.3;
pub const JUMP_STAMINA_COST: f64 = 0.1;

/// `Math.round(TICK_HZ * 0.18)` = 11 ticks.
pub const CROUCH_HOLD_TICKS: u32 = 11;

pub const HIT_SLOW_PER_STACK: f64 = 0.05;
pub const HIT_SLOW_MAX_STACKS: i32 = 3;
pub const HIT_SLOW_DURATION_MS: u32 = 1500;

pub const POSE_HISTORY_MS: u32 = 3500;
/// `msToTicks(3500) + 1 = 211` slots for lag-comp + Skill E Rewind (3s).
pub const POSE_HISTORY_CAPACITY: usize = 211;
/// Hard lag-comp rewind cap: 250 ms = 15 ticks at 60 Hz.
pub const LAG_COMP_MAX_REWIND_TICKS: u32 = 15;

pub const RESPAWN_DELAY_MS: u32 = 5000;
pub const RESPAWN_DELAY_CLOSED_MS: u32 = 15_000;
pub const RAID_RESPAWN_DELAY_MS: u32 = 30_000;
pub const SCORE_COOLDOWN_MS: u32 = 500;
pub const DOOR_CAPTURE_DWELL_MS: u32 = 250;
pub const SPAWN_INVULN_MS: u32 = 500;
pub const SPAWN_INVULN_TICKS: u32 = ms_to_ticks(SPAWN_INVULN_MS);
pub const SHOOT_ORIGIN_MAX_ERROR: f64 = 2.5;
pub const PLAYER_LANDING_RECOVER_SECONDS: f64 = 0.18;

#[inline]
pub const fn ms_to_ticks(ms: u32) -> u32 {
    // Math.round(ms * TICK_HZ / 1000)
    (ms * TICK_HZ + 500) / 1000
}

/// `Math.ceil((ms * TICK_HZ) / 1000)`, including fractional milliseconds.
/// Rapid Fire halves the wall-clock stat before this conversion.
#[inline]
pub fn ms_to_ticks_ceil(ms: f64) -> u32 {
    if !(ms.is_finite() && ms > 0.0) {
        return 0;
    }
    let ticks = ((ms * f64::from(TICK_HZ)) / 1000.0).ceil();
    if ticks <= 0.0 {
        0
    } else if ticks >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        ticks as u32
    }
}

#[inline]
pub const fn move_eye_height(crouch: bool) -> f64 {
    if crouch {
        MOVE_CROUCH_EYE
    } else {
        MOVE_STAND_EYE
    }
}

#[inline]
pub const fn move_collision_height(crouch: bool) -> f64 {
    if crouch {
        MOVE_CROUCH_COLLISION_H
    } else {
        MOVE_STAND_COLLISION_H
    }
}

#[inline]
pub fn retarget_eye_y(eye_y: f64, from_crouch: bool, to_crouch: bool) -> f64 {
    if from_crouch == to_crouch {
        return eye_y;
    }
    eye_y - move_eye_height(from_crouch) + move_eye_height(to_crouch)
}

#[inline]
pub const fn slide_stamina_cost_seconds() -> f64 {
    SPRINT_DURATION_S * SLIDE_STAMINA_COST
}

#[inline]
pub const fn jump_stamina_cost_seconds() -> f64 {
    SPRINT_DURATION_S * JUMP_STAMINA_COST
}

#[inline]
pub const fn sprint_drain_per_second() -> f64 {
    SPRINT_DRAIN_MULT
}

#[inline]
pub fn sprint_regen_per_second(crouch: bool, moving: bool) -> f64 {
    let mut mult = 1.0;
    if crouch {
        mult *= SPRINT_CROUCH_REGEN_MULT;
    }
    if moving {
        mult *= SPRINT_MOVE_REGEN_MULT;
    }
    SPRINT_REGEN_PER_S * mult
}

#[inline]
pub fn move_speed_for_input(
    sprint: bool,
    crouch: bool,
    weapon_move_mult: f64,
    sliding: bool,
    airborne: bool,
) -> f64 {
    let mult = max(0.1, weapon_move_mult);
    if sliding {
        return WALK_SPEED * SPRINT_SPEED_MULT * mult;
    }
    if crouch && !airborne {
        return WALK_SPEED * CROUCH_SPEED_MULT * mult;
    }
    if sprint {
        return WALK_SPEED * SPRINT_SPEED_MULT * mult;
    }
    WALK_SPEED * mult
}

#[inline]
pub fn hit_slow_move_speed_scale(stacks: f64) -> f64 {
    let safe = if stacks.is_finite() {
        max(0.0, min(f64::from(HIT_SLOW_MAX_STACKS), floor(stacks)))
    } else {
        0.0
    };
    1.0 - safe * HIT_SLOW_PER_STACK
}

#[inline]
pub fn player_landing_hit_amount(seconds_since_landing: f64) -> f64 {
    if !seconds_since_landing.is_finite()
        || seconds_since_landing < 0.0
        || seconds_since_landing >= PLAYER_LANDING_RECOVER_SECONDS
    {
        return 0.0;
    }
    let t = (seconds_since_landing / PLAYER_LANDING_RECOVER_SECONDS).clamp(0.0, 1.0);
    let smooth = t * t * (3.0 - 2.0 * t);
    0.5 * (1.0 - smooth)
}
