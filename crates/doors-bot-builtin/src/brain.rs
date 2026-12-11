//! Port of `pipeline/brain.ts`: ctor knob normalization + the think pipeline.

use crate::combat_delay as cd;
use std::borrow::Cow;

use crate::config::{BotBrainConfig, RangeTactics};
use crate::hooks::{BrainHooks, LookAimKnobs, LookArgs};
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::thoughts::click::{ClickKnobs, run_click_step};
use crate::thoughts::combat_pitch::{CombatPitchKnobs, run_combat_pitch_step};
use crate::thoughts::eval_sprint::run_eval_sprint_step;
use crate::thoughts::float_wall_duck::run_float_wall_duck_step;
use crate::thoughts::gate::run_gate_step;
use crate::thoughts::half_wall_vault::{run_half_wall_vault_step, run_yaw_intent_step};
use crate::thoughts::nav_layers::{run_door_camp_look_step, run_nav_goal_step, run_nav_mode_step};
use crate::thoughts::navigate::run_navigate_step;
use crate::thoughts::path_heading::run_path_heading_step;
use crate::thoughts::perception::build_bot_perception;
use crate::thoughts::stuck_w_turn::run_stuck_w_turn_step;
use crate::thoughts::target_enemy::{TargetEnemyKnobs, run_target_enemy_step};
use crate::thoughts::use_skills::run_use_skills_step;
use crate::thoughts::yaw_pole_step::{YawPoleStepOpts, run_yaw_pole_step};
use crate::thoughts::ThinkCtx;
use crate::view::{Ready, WorldView};
use doors_math::{RAD_PER_DEG, clamp, clamp01, max};
use doors_world::yaw_pole::{
    DEFAULT_YAW_POLE_WEIGHTS, HUNT_YAW_POLE_NOISE_MAX, HUNT_YAW_POLE_NOISE_MIN, YAW_POLE_NOISE_MAX, YAW_POLE_NOISE_MIN,
    YawPoleScoreWeights,
};

fn fz(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

fn nonneg(v: f64) -> f64 {
    max(0.0, fz(v))
}

fn noise_band(lo: f64, hi: f64, flo: f64, fhi: f64) -> (f64, f64) {
    let lo = if lo.is_finite() { lo } else { flo };
    let hi = if hi.is_finite() { hi } else { fhi };
    if lo > hi { (hi, lo) } else { (lo, hi) }
}

fn path_weights(c: &BotBrainConfig) -> Option<YawPoleScoreWeights> {
    let mut w = DEFAULT_YAW_POLE_WEIGHTS;
    let mut any = false;
    if let Some(v) = c.yaw_pole_door_fov_score.filter(|v| v.is_finite()) {
        w.door_fov = v;
        any = true;
    }
    if let Some(v) = c.yaw_pole_door_dist_max.filter(|v| v.is_finite()) {
        w.door_dist_max = v;
        any = true;
    }
    if let Some(v) = c.yaw_pole_map_center_max.filter(|v| v.is_finite()) {
        w.map_center_max = v;
        any = true;
    }
    any.then_some(w)
}

/// A non-zombie brain's normalized knobs (TS `BotBrain` fields).
#[derive(Debug, Clone)]
pub struct BotBrain {
    pub id: Cow<'static, str>,
    sprint: bool,
    sprint_chance: f64,
    stand_ground_chance: f64,
    strafe_avg_ms: f64,
    strafe_pause_avg_ms: f64,
    strafe_variation: f64,
    agent_aggression: f64,
    door_aggression: f64,
    min_separation: f64,
    camping_anxiety: f64,
    path_strafe: f64,
    nudge_strafe: f64,
    corner_round: f64,
    yaw_look_tau_sec: f64,
    look_reaction_base_ms: f64,
    look_reaction_variance_ms: f64,
    yaw_overshoot_min_frac: f64,
    yaw_overshoot_max_frac: f64,
    yaw_micro_noise_amp: f64,
    yaw_track_error_amp: f64,
    pitch_micro_noise_amp: f64,
    pitch_track_error_amp: f64,
    shoot_aim_half_angle_rad: f64,
    look_aim: LookAimKnobs,
    reaction_base_ms: f64,
    reaction_variance_ms: f64,
    shot_interval_ms: f64,
    click_cadence_ms: f64,
    click_settle_ms: f64,
    hit_chance: f64,
    head_aim: f64,
    skill_use_chance: f64,
    yaw_pole: YawPoleStepOpts,
    is_raid_bot: bool,
    raid_allow_random_stops: bool,
    range_tactics: Option<RangeTactics>,
}

impl BotBrain {
    pub fn new(c: &BotBrainConfig) -> Self {
        let shoot_aim_half_angle_rad = if c.shoot_aim_half_angle_deg.is_finite() && c.shoot_aim_half_angle_deg > 0.0 {
            c.shoot_aim_half_angle_deg * RAD_PER_DEG
        } else {
            RAD_PER_DEG
        };
        let look_aim = LookAimKnobs {
            fitts_a_sec: nonneg(c.aim_fitts_a_sec),
            fitts_b_sec: nonneg(c.aim_fitts_b_sec),
            path_width_deg: nonneg(c.aim_path_width_deg),
            primary_gain_mean: if c.aim_primary_gain_mean.is_finite() { c.aim_primary_gain_mean } else { 1.0 },
            primary_gain_spread: nonneg(c.aim_primary_gain_spread),
            correction_delay_ms: nonneg(c.aim_correction_delay_ms),
            max_corrections: nonneg(c.aim_max_corrections),
            curvature: nonneg(c.aim_curvature),
            trail_odds: c.aim_trail_odds,
            trail_scale: 1.0,
            combat_width_rad: shoot_aim_half_angle_rad,
        };
        let (noise_min, noise_max) = noise_band(c.yaw_pole_noise_min, c.yaw_pole_noise_max, YAW_POLE_NOISE_MIN, YAW_POLE_NOISE_MAX);
        let (hunt_noise_min, hunt_noise_max) =
            noise_band(c.hunt_yaw_pole_noise_min, c.hunt_yaw_pole_noise_max, HUNT_YAW_POLE_NOISE_MIN, HUNT_YAW_POLE_NOISE_MAX);
        Self {
            range_tactics: c.range_tactics,
            id: c.id.clone(),
            sprint: c.sprint,
            sprint_chance: if c.sprint_chance.is_finite() { clamp01(c.sprint_chance) } else { 1.0 },
            stand_ground_chance: c.target_enemy_stand_ground_chance,
            strafe_avg_ms: nonneg(c.target_enemy_strafe_avg_ms),
            strafe_pause_avg_ms: nonneg(c.target_enemy_strafe_pause_avg_ms),
            strafe_variation: if c.target_enemy_strafe_variation.is_finite() { clamp01(c.target_enemy_strafe_variation) } else { 0.0 },
            agent_aggression: c.agent_aggression,
            door_aggression: if c.door_aggression.is_finite() { clamp01(c.door_aggression) } else { 0.0 },
            min_separation: if c.min_separation.is_finite() && c.min_separation > 0.0 { c.min_separation } else { 0.0 },
            camping_anxiety: c.camping_anxiety,
            path_strafe: c.path_strafe,
            nudge_strafe: c.nudge_strafe.unwrap_or(c.path_strafe),
            corner_round: c.corner_round,
            yaw_look_tau_sec: c.yaw_look_tau_sec,
            look_reaction_base_ms: nonneg(c.look_reaction_base_ms),
            look_reaction_variance_ms: nonneg(c.look_reaction_variance_ms),
            yaw_overshoot_min_frac: nonneg(c.yaw_overshoot_min_frac),
            yaw_overshoot_max_frac: nonneg(c.yaw_overshoot_max_frac),
            yaw_micro_noise_amp: nonneg(c.yaw_micro_noise_amp),
            yaw_track_error_amp: nonneg(c.yaw_track_error_amp),
            pitch_micro_noise_amp: nonneg(c.pitch_micro_noise_amp),
            pitch_track_error_amp: nonneg(c.pitch_track_error_amp),
            // The trigger's width; the aim motor above keeps its own.
            shoot_aim_half_angle_rad: c
                .trigger_half_angle_deg
                .filter(|d| d.is_finite() && *d > 0.0)
                .map_or(shoot_aim_half_angle_rad, |d| d * RAD_PER_DEG),
            look_aim,
            reaction_base_ms: nonneg(c.reaction_base_ms),
            reaction_variance_ms: nonneg(c.reaction_variance_ms),
            shot_interval_ms: nonneg(c.shot_interval_ms),
            click_cadence_ms: nonneg(c.click_cadence_ms),
            click_settle_ms: nonneg(c.click_settle_ms),
            hit_chance: if c.hit_chance.is_finite() { clamp01(c.hit_chance) } else { 1.0 },
            head_aim: if c.head_aim.is_finite() { clamp01(c.head_aim) } else { 0.0 },
            skill_use_chance: if c.skill_use_chance.is_finite() { clamp01(c.skill_use_chance) } else { 0.0 },
            yaw_pole: YawPoleStepOpts {
                noise_min,
                noise_max,
                hunt_noise_min,
                hunt_noise_max,
                path_weights: path_weights(c),
                human_heat_weight: if c.human_heat_weight.is_finite() { clamp(c.human_heat_weight, 0.0, 2.0) } else { 1.0 },
            },
            is_raid_bot: c.raid_allow_random_stops.is_some(),
            raid_allow_random_stops: c.raid_allow_random_stops == Some(true),
        }
    }

    /// `BotBrain.think`: mutates `state` in place; `None` ⇔ TS `null`.
    pub fn think(&self, view: &WorldView<'_>, state: &mut BotBrainState, hooks: &dyn BrainHooks, rng: &mut BotRng) -> Option<Ready> {
        let gate_ctx = ThinkCtx { view, hooks, perception: None };
        if let Some(done) = run_gate_step(&gate_ctx, state) {
            return done;
        }
        let perception = build_bot_perception(view, &state.target_enemy_id);
        let ctx = ThinkCtx { view, hooks, perception: Some(perception) };

        let nav_mode = run_nav_mode_step(&ctx, state, self.agent_aggression, rng);
        let nav_goal = run_nav_goal_step(&ctx, nav_mode, state, rng, self.door_aggression);
        let yaw_pole = run_yaw_pole_step(&ctx, nav_goal, state, &self.yaw_pole, rng);
        let heading = run_path_heading_step(&ctx, yaw_pole, state, self.path_strafe, self.nudge_strafe, self.corner_round, rng);
        let heading = run_door_camp_look_step(&ctx, heading, state, self.camping_anxiety, rng);
        let nav = run_yaw_intent_step(heading, state);
        let nav = run_half_wall_vault_step(&ctx, nav, state);
        let nav = run_float_wall_duck_step(&ctx, nav, state);
        let target = run_target_enemy_step(
            &ctx,
            nav,
            state,
            &TargetEnemyKnobs {
                range_tactics: self.range_tactics,
                stand_ground_chance: self.stand_ground_chance,
                strafe_avg_ms: self.strafe_avg_ms,
                strafe_pause_avg_ms: self.strafe_pause_avg_ms,
                strafe_variation: self.strafe_variation,
                agent_aggression: self.agent_aggression,
                door_aggression: self.door_aggression,
                min_separation: self.min_separation,
            },
            rng,
        );
        let target = run_combat_pitch_step(
            &ctx,
            target,
            state,
            &CombatPitchKnobs {
                hit_chance: self.hit_chance,
                head_aim: self.head_aim,
                micro_noise_amp: self.pitch_micro_noise_amp,
                track_error_amp: self.pitch_track_error_amp,
            },
            rng,
        );
        let target = run_eval_sprint_step(&ctx, target, state, self.sprint, self.sprint_chance, rng);
        let ready = run_navigate_step(&ctx, &target, state);
        let ready = run_stuck_w_turn_step(&ctx, ready, state, rng);

        let combat_delay_ms = max(0.0, fz(view.combat_delay_ms.unwrap_or(0.0)));
        let look_base = self.look_reaction_base_ms + combat_delay_ms * cd::LOOK_REACTION_FACTOR;
        let mut aim = self.look_aim;
        if combat_delay_ms > 0.0 && (aim.fitts_a_sec > 0.0 || aim.fitts_b_sec > 0.0) {
            let s = clamp(1.0 + combat_delay_ms * (1.0 / cd::AIM_SLOW_DIVISOR_MS), 1.0, cd::AIM_SLOW_MAX_SCALE);
            aim.fitts_a_sec *= s;
            aim.fitts_b_sec *= s;
            aim.correction_delay_ms *= s;
            aim.trail_scale = s;
        }
        let ready = hooks.look(
            &ctx,
            ready,
            state,
            rng,
            &LookArgs {
                look_reaction_base_ms: look_base,
                look_reaction_variance_ms: self.look_reaction_variance_ms,
                yaw_look_tau_sec: self.yaw_look_tau_sec,
                overshoot_min_frac: self.yaw_overshoot_min_frac,
                overshoot_max_frac: self.yaw_overshoot_max_frac,
                micro_noise_amp: self.yaw_micro_noise_amp,
                track_error_amp: self.yaw_track_error_amp,
                aim,
            },
        );
        let ready = run_click_step(
            &ctx,
            ready,
            state,
            &ClickKnobs {
                range_tactics: self.range_tactics,
                shoot_aim_half_angle_rad: self.shoot_aim_half_angle_rad,
                reaction_base_ms: self.reaction_base_ms + combat_delay_ms * cd::REACTION_FACTOR,
                reaction_variance_ms: self.reaction_variance_ms,
                shot_interval_ms: self.shot_interval_ms + combat_delay_ms * cd::SHOT_INTERVAL_FACTOR,
                click_cadence_ms: self.click_cadence_ms,
                click_settle_ms: self.click_settle_ms + combat_delay_ms * cd::CLICK_SETTLE_FACTOR,
                hit_chance: self.hit_chance,
            },
            rng,
        );
        let ready = run_use_skills_step(&ctx, ready, state, self.skill_use_chance);
        let ready = hooks.raid_temperament(&ctx, ready, state, self.is_raid_bot, self.raid_allow_random_stops, rng);
        Some(ready)
    }
}
