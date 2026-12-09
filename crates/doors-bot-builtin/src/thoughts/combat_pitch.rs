//! Port of `thoughts/combatPitch/*`: head/torso latch + pitch micro/track wander.

use super::types::AfterTargetDecision;
use super::ThinkCtx;
use crate::combat::{CombatAimHeight, aim_point_head, aim_point_on_player, pick_combat_aim_point_preferred};
use crate::nav::pitch_toward;
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::BotBrainState;
use doors_math::{clamp, clamp01, fast_exp_negative, max, radians};
use doors_world::{MapCollision, Vec3};

const BOT_YAW_EASE_DT: f64 = 0.016666666666666666;
const HEAD_AIM_SKILL_ALWAYS: f64 = 0.9;
const HEAD_AIM_CHANCE_AT_ZERO: f64 = 0.05;
const PITCH_MICRO_CORR_SEC: f64 = 0.15;
const PITCH_TRACK_DECAY_SEC: f64 = 0.25;

#[derive(Debug, Clone, PartialEq)]
pub struct CombatPitchMotorInput {
    pub target_id: String,
    pub base_pitch: f64,
    pub fallback_pitch: f64,
    pub delta_seconds: f64,
    pub micro_noise_amp: f64,
    pub track_error_amp: f64,
}

fn noise_cap() -> f64 {
    radians(12.0)
}

fn fin_or(v: f64, d: f64) -> f64 {
    if v.is_finite() { v } else { d }
}

fn unit01(rng: &mut BotRng) -> f64 {
    let u = rng.next();
    if u.is_finite() { clamp01(u) } else { 0.5 }
}

pub fn head_aim_chance(skill: f64) -> f64 {
    let s = if skill.is_finite() { clamp01(skill) } else { 0.0 };
    if s >= HEAD_AIM_SKILL_ALWAYS {
        return 1.0;
    }
    HEAD_AIM_CHANCE_AT_ZERO + (1.0 - HEAD_AIM_CHANCE_AT_ZERO) * (s / HEAD_AIM_SKILL_ALWAYS)
}

fn roll_aim_height(hit_chance: f64, rng: &mut BotRng) -> CombatAimHeight {
    let p = head_aim_chance(hit_chance);
    if p >= 1.0 {
        return CombatAimHeight::Head;
    }
    if p <= 0.0 {
        return CombatAimHeight::Torso;
    }
    if unit01(rng) < p { CombatAimHeight::Head } else { CombatAimHeight::Torso }
}

fn base_pitch_for_height(me: &Player, enemy: &Player, c: &MapCollision, h: CombatAimHeight, fallback: f64) -> f64 {
    let eye = Vec3 { x: me.x, y: me.y, z: me.z };
    let aim = pick_combat_aim_point_preferred(c, eye, enemy, h).unwrap_or_else(|| match h {
        CombatAimHeight::Head => aim_point_head(enemy),
        CombatAimHeight::Torso => aim_point_on_player(enemy),
    });
    let p = pitch_toward(eye.x, eye.y, eye.z, aim.x, aim.y, aim.z);
    if p.is_finite() { p } else { fallback }
}

/// `stepPitchWander` → (offset, micro, track).
pub fn step_pitch_wander(micro0: f64, track0: f64, dt: f64, micro_amp: f64, track_amp: f64, rng: &mut BotRng) -> (f64, f64, f64) {
    let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
    let micro_amp = max(0.0, micro_amp);
    let track_amp = max(0.0, track_amp);
    let cap = noise_cap();
    let rho = if dt > 0.0 { fast_exp_negative(dt / PITCH_MICRO_CORR_SEC) } else { 1.0 };
    let mut micro = fin_or(micro0, 0.0);
    if micro_amp > 0.0 && dt > 0.0 {
        let kick = (unit01(rng) * 2.0 - 1.0) * micro_amp;
        micro = rho * micro + (1.0 - rho) * kick;
    } else if dt > 0.0 {
        micro *= rho;
    }
    micro = clamp(micro, -cap, cap);
    let mut track = fin_or(track0, 0.0);
    if track_amp > 0.0 && dt > 0.0 {
        let kick = (unit01(rng) * 2.0 - 1.0) * track_amp;
        track = (track + kick) * fast_exp_negative(dt / PITCH_TRACK_DECAY_SEC);
    } else if dt > 0.0 {
        track *= fast_exp_negative(dt / (PITCH_TRACK_DECAY_SEC * 0.5));
    }
    track = clamp(track, -cap, cap);
    (clamp(micro + track, -cap, cap), micro, track)
}

fn clear(bag: &mut BotBrainState) {
    bag.combat_pitch_micro = f64::NAN;
    bag.combat_pitch_track = f64::NAN;
    bag.combat_aim_height_for_id.clear();
    bag.combat_aim_height = "";
}

pub struct CombatPitchKnobs {
    pub hit_chance: f64,
    pub head_aim: f64,
    pub micro_noise_amp: f64,
    pub track_error_amp: f64,
}

pub fn run_combat_pitch_step(
    ctx: &ThinkCtx<'_>,
    mut prior: AfterTargetDecision,
    bag: &mut BotBrainState,
    k: &CombatPitchKnobs,
    rng: &mut BotRng,
) -> AfterTargetDecision {
    let Some(combat) = prior.combat.as_mut() else {
        clear(bag);
        return prior;
    };
    let view = ctx.view;
    let Some(enemy) = view.players.iter().find(|p| p.id == combat.enemy_id).filter(|p| p.alive) else {
        clear(bag);
        return prior;
    };
    let dt = view.sim_delta() * BOT_YAW_EASE_DT;
    let skill = if k.head_aim.is_finite() { k.head_aim } else { k.hit_chance };
    let height = if bag.combat_aim_height_for_id == enemy.id
        && (bag.combat_aim_height == "head" || bag.combat_aim_height == "torso")
    {
        if bag.combat_aim_height == "head" { CombatAimHeight::Head } else { CombatAimHeight::Torso }
    } else {
        roll_aim_height(skill, rng)
    };
    let base = base_pitch_for_height(view.me, enemy, view.collision, height, combat.look_pitch);
    let input = CombatPitchMotorInput {
        target_id: enemy.id.clone(),
        base_pitch: base,
        fallback_pitch: combat.look_pitch,
        delta_seconds: dt,
        micro_noise_amp: k.micro_noise_amp,
        track_error_amp: k.track_error_amp,
    };
    let (offset, micro, track) =
        step_pitch_wander(bag.combat_pitch_micro, bag.combat_pitch_track, dt, k.micro_noise_amp, k.track_error_amp, rng);
    let pitch = base + offset;
    combat.look_pitch = if pitch.is_finite() { pitch } else { input.fallback_pitch };
    combat.compiled_pitch_input = Some(input);
    bag.combat_pitch_micro = fin_or(micro, f64::NAN);
    bag.combat_pitch_track = fin_or(track, f64::NAN);
    bag.combat_aim_height_for_id = enemy.id.clone();
    bag.combat_aim_height = match height {
        CombatAimHeight::Head => "head",
        CombatAimHeight::Torso => "torso",
    };
    prior
}
