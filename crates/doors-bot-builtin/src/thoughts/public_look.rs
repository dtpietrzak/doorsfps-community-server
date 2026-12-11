//! Port of `thoughts/publicLook.ts` (instant look for the built-in brain).

use crate::combat_delay as cd;
use super::ThinkCtx;
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::view::{LookSample, PlayerInput, Ready};
use doors_math::{PI, TWO_PI, clamp, clamp01, max, round};

pub const TICK_HZ: f64 = 60.0;

/// `yawSignedDelta`.
pub fn yaw_signed_delta(from: f64, to: f64) -> f64 {
    let mut d = to - from;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d
}

pub fn planned_look_yaw(state: &BotBrainState, fallback: f64) -> f64 {
    let servo = state.yaw_humanize_servo_yaw;
    if !servo.is_finite() {
        return fallback;
    }
    let noise = state.yaw_humanize_noise_out;
    servo + if noise.is_finite() { noise } else { 0.0 }
}

pub fn planned_look_pitch(state: &BotBrainState, fallback: f64) -> f64 {
    if state.look_plan_pitch.is_finite() { state.look_plan_pitch } else { fallback }
}

pub fn reset_public_look_life(state: &mut BotBrainState) {
    state.yaw_humanize_last_desired = f64::NAN;
    state.yaw_humanize_servo_yaw = f64::NAN;
    state.look_plan_pitch = f64::NAN;
    state.yaw_humanize_noise_out = f64::NAN;
    state.look_reaction_for_enemy_id.clear();
    state.look_reaction_ready_at_tick = f64::NAN;
    state.look_overshoot_pending = false;
    state.yaw_humanize_spawned_at_tick = f64::NAN;
}

fn begin_public_look_life(state: &mut BotBrainState, spawned_at_tick: f64) {
    if state.yaw_humanize_spawned_at_tick == spawned_at_tick {
        return;
    }
    reset_public_look_life(state);
    state.yaw_humanize_spawned_at_tick = spawned_at_tick;
}

pub fn pack_look(mut prior: Ready, input: PlayerInput, yaws: &[f64], pitches: &[f64]) -> Ready {
    let count = yaws.len();
    let yaw = yaws[count - 1];
    let pitch = pitches[count - 1];
    if count > 1 {
        prior.look_samples = Some(
            yaws.iter()
                .zip(pitches)
                .map(|(&yaw, &pitch)| LookSample { yaw, pitch })
                .collect(),
        );
    }
    prior.input = Some(PlayerInput { yaw, pitch, ..input });
    prior.compiled_pitch_input = None;
    prior
}

pub fn run_public_look_step(
    ctx: &ThinkCtx<'_>,
    prior: Ready,
    state: &mut BotBrainState,
    look_reaction_base_ms: f64,
    look_reaction_variance_ms: f64,
    rng: &mut BotRng,
) -> Ready {
    let view = ctx.view;
    let me = view.me;
    begin_public_look_life(state, f64::from(me.spawned_at_tick));
    let Some(input) = prior.input else {
        return prior;
    };
    let combat_locked = !state.target_enemy_id.is_empty();
    let substeps = max(1.0, round(view.sim_delta())) as usize;
    let servo = state.yaw_humanize_servo_yaw;
    let chain_yaw = if servo.is_finite() { servo } else { me.yaw };
    let from_pitch = planned_look_pitch(state, me.pitch);

    if combat_locked {
        if state.look_reaction_for_enemy_id != state.target_enemy_id {
            state.look_reaction_for_enemy_id = state.target_enemy_id.clone();
            let u = rng.next();
            let t = if u.is_finite() { clamp01(u) } else { 0.5 };
            let delay_ms = look_reaction_base_ms + t * look_reaction_variance_ms;
            let delay_ticks = max(0.0, round((delay_ms / 1000.0) * TICK_HZ));
            state.look_reaction_ready_at_tick = view.tick + delay_ticks;
        }
        let ready_at = state.look_reaction_ready_at_tick;
        if ready_at.is_finite() && view.tick < ready_at {
            let held_yaw = planned_look_yaw(state, me.yaw);
            state.yaw_humanize_last_desired = f64::NAN;
            state.yaw_humanize_servo_yaw = held_yaw;
            state.look_plan_pitch = from_pitch;
            state.yaw_humanize_noise_out = 0.0;
            let yaws = vec![held_yaw; substeps];
            let pitches = vec![from_pitch; substeps];
            return pack_look(prior, input, &yaws, &pitches);
        }
    } else {
        state.look_reaction_for_enemy_id.clear();
        state.look_reaction_ready_at_tick = f64::NAN;
        state.look_overshoot_pending = false;
    }

    let target_yaw = input.yaw;
    let target_pitch = input.pitch;
    state.yaw_humanize_last_desired = target_yaw;
    let delta_yaw = yaw_signed_delta(chain_yaw, target_yaw);
    let delta_pitch = target_pitch - from_pitch;
    let combat_delay_ms = match view.combat_delay_ms {
        Some(v) if v.is_finite() && v > 0.0 => v,
        _ => 0.0,
    };
    let slew_capped = combat_locked && combat_delay_ms > 0.0;
    let max_turn = if slew_capped {
        clamp(
            cd::SLEW_MAX_RAD_PER_SEC / (1.0 + combat_delay_ms * (1.0 / cd::SLEW_DIVISOR_MS)),
            cd::SLEW_MIN_RAD_PER_SEC,
            cd::SLEW_MAX_RAD_PER_SEC,
        ) / TICK_HZ
    } else {
        f64::INFINITY
    };
    let mut yaws = Vec::with_capacity(substeps);
    let mut pitches = Vec::with_capacity(substeps);
    let mut cur_yaw = chain_yaw;
    let mut cur_pitch = from_pitch;
    let n = substeps as f64;
    for k in 0..substeps {
        let last = k + 1 >= substeps;
        if slew_capped {
            let rem_yaw = yaw_signed_delta(cur_yaw, target_yaw);
            let step_yaw = if rem_yaw.abs() <= max_turn {
                rem_yaw
            } else if rem_yaw >= 0.0 {
                max_turn
            } else {
                -max_turn
            };
            let rem_pitch = target_pitch - cur_pitch;
            let step_pitch = if rem_pitch.abs() <= max_turn {
                rem_pitch
            } else if rem_pitch >= 0.0 {
                max_turn
            } else {
                -max_turn
            };
            cur_yaw += step_yaw;
            cur_pitch += step_pitch;
        } else {
            let f = (k as f64 + 1.0) / n;
            cur_yaw = if last { target_yaw } else { chain_yaw + delta_yaw * f };
            cur_pitch = if last { target_pitch } else { from_pitch + delta_pitch * f };
        }
        yaws.push(cur_yaw);
        pitches.push(cur_pitch);
    }
    state.yaw_humanize_servo_yaw = cur_yaw;
    state.look_plan_pitch = cur_pitch;
    state.yaw_humanize_noise_out = 0.0;
    pack_look(prior, input, &yaws, &pitches)
}
