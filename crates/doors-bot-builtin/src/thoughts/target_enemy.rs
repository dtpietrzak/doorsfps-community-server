//! Port of `thoughts/targetEnemy/*`: lock pick, lead, ADAD stand-ground, octant PWM.

use super::float_wall_duck::float_duck_blocks_stand_still;
use super::nav_layers::is_at_door_camp_plant;
use super::types::{AfterTargetDecision, NavDecision, TargetCombat};
use super::ThinkCtx;
use crate::combat::{
    aim_point_on_player, are_hostile, is_hidden_by_glitch,
    is_unarmed_for_combat, pick_bot_weapon_switch, pick_combat_aim_point,
    wants_bot_reload,
};
use crate::config::RangeTactics;
use crate::hooks::{CombatBiasKnobs, CombatBiasSituation};
use crate::nav::{enemy_door_target, pitch_toward, yaw_toward};
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::BotBrainState;
use doors_bot_protocol::ObjectiveDirective;
use doors_math::{
    HALF_PI, PI, QUARTER_PI, SQRT2, TWO_PI, abs, clamp, clamp01, decay_alpha, distance2, distance_squared2,
    fast_sin_cos, fast_tan, max, min, refined_atan2, round,
};
use doors_world::wall_corners::YAW_PLAYER_FOV_HALF_ANGLE;
use doors_world::yaw_pole::{MoveKeys, wish_move_yaw, yaw_in_half_angle, yaw_pole_signed_delta};
use doors_world::{MapCollision, Vec2, Vec3};

const BOT_TICK_HZ: f64 = 20.0;
const NET_TICK_HZ: f64 = 60.0;
const MAX_HEALTH: f64 = 100.0;
const WALK_SPEED: f64 = 6.0;
const SPRINT_SPEED_MULT: f64 = 1.5;

pub const MIN_TAP_BOT_TICKS: f64 = 2.0; // max(1, ceil(100*20/1000))
const VEL_EMA_TAU_SEC: f64 = 0.12;
const THREAT_STICKY_BONUS: f64 = 10.0;
const THREAT_WOUND_WEIGHT: f64 = 8.0;
const MIN_SEPARATION_HYSTERESIS: f64 = 0.25;
const VEL_MAX_SPEED: f64 = WALK_SPEED * SPRINT_SPEED_MULT * 1.25;
const SAMPLE_DT_SEC: f64 = 1.0 / BOT_TICK_HZ;
const PWM_AXIS_EPS: f64 = 0.04;
const PWM_DUTY_EPS: f64 = 0.02;
const BACK_S_DUTY_CAP: f64 = 0.55;
const STRAFE_EXIT_P: f64 = 0.18;
const STRAFE_PAUSE_P: f64 = 0.55;
const PAUSE_DEFAULT_MS_MIN: f64 = 250.0;
const PAUSE_DEFAULT_MS_MAX: f64 = 700.0;
const PAUSE_SCALE_MIN: f64 = 0.5;
const PAUSE_SCALE_MAX: f64 = 1.5;
const SIDE_FLIP_P: f64 = 0.72;
const DEPTH_NONE_P: f64 = 0.2;
const DEPTH_DUTY_MIN: f64 = 0.2;
const DEPTH_DUTY_MAX: f64 = 0.45;
const DOOR_AGGRESSION_SUPPRESS_BACKWARD: f64 = 0.5;

/// Door push idea 2 (shoot on the move): a pushed capture bot within this
/// distance (m) of the enemy door, doors open, keeps walking at the door
/// while it fires instead of stopping for the duel.
pub const PUSH_FIRE_ON_MOVE_DOOR_RADIUS: f64 = 12.0;

/// Does a pushed capture bot fire on the move here?
pub fn push_fires_on_move(push: f64, doors_open: bool, dist_to_enemy_door: f64) -> bool {
    push.is_finite()
        && push > 0.0
        && doors_open
        && dist_to_enemy_door.is_finite()
        && dist_to_enemy_door <= PUSH_FIRE_ON_MOVE_DOOR_RADIUS
}

/// Stand-ground chance under push: scaled down by the push, so a full push
/// (Terminal, two doors down or all-in) never stops to duel.
pub fn pushed_stand_ground_chance(chance: f64, push: f64) -> f64 {
    let p = if push.is_finite() { push.clamp(0.0, 1.0) } else { 0.0 };
    chance * (1.0 - p)
}
pub const HUNT_ACQUIRE_FOV_SCALE: f64 = 1.35;

fn threat_shooting_ticks() -> f64 {
    round(NET_TICK_HZ * 0.5)
}
fn hold_fov_half_angle() -> f64 {
    YAW_PLAYER_FOV_HALF_ANGLE * 1.5
}

fn fin_or(v: f64, d: f64) -> f64 {
    if v.is_finite() { v } else { d }
}

pub fn clear_target_enemy_state(s: &mut BotBrainState) {
    s.target_enemy_id.clear();
    s.target_enemy_stand_ground = false;
    s.target_enemy_range_band = "";
    s.target_enemy_strafe_phase = "";
    s.target_enemy_strafe_ticks_left = f64::NAN;
    s.target_enemy_strafe_dir = "";
    s.target_enemy_strafe_depth = "";
    s.target_enemy_strafe_depth_duty = f64::NAN;
    s.target_enemy_strafe_stopped = false;
    s.target_enemy_pwm_acc = f64::NAN;
    s.target_enemy_pwm_on = false;
    s.target_enemy_pwm_dwell = f64::NAN;
    s.target_enemy_pwm_sec = "";
    s.target_enemy_sample_x = f64::NAN;
    s.target_enemy_sample_z = f64::NAN;
    s.target_enemy_vx = f64::NAN;
    s.target_enemy_vz = f64::NAN;
    s.target_enemy_vy = f64::NAN;
    s.target_enemy_separating = false;
}

#[derive(Debug, Clone, Copy)]
pub struct Vel {
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
}

fn clamp_target_velocity(vx: f64, vz: f64) -> (f64, f64) {
    let mut x = fin_or(vx, 0.0);
    let mut z = fin_or(vz, 0.0);
    let sp = distance2(x, z);
    if sp > VEL_MAX_SPEED {
        let s = VEL_MAX_SPEED / sp;
        x *= s;
        z *= s;
    }
    (x, z)
}

fn ema_target_velocity(pvx: f64, pvz: f64, ivx: f64, ivz: f64) -> (f64, f64) {
    let a = decay_alpha(SAMPLE_DT_SEC, VEL_EMA_TAU_SEC);
    let px = fin_or(pvx, 0.0);
    let pz = fin_or(pvz, 0.0);
    let ix = fin_or(ivx, 0.0);
    let iz = fin_or(ivz, 0.0);
    clamp_target_velocity(px + a * (ix - px), pz + a * (iz - pz))
}

/// Returns (vel, sample patch applied later by the caller).
fn estimate_sticky_velocity(s: &BotBrainState, enemy: &Player, is_new_lock: bool) -> Vel {
    let dt = SAMPLE_DT_SEC;
    let (sx, sz) = (s.target_enemy_sample_x, s.target_enemy_sample_z);
    let has_sample = sx.is_finite() && sz.is_finite();
    let (mut vx, mut vz) = (0.0, 0.0);
    if !is_new_lock && has_sample {
        let inst = clamp_target_velocity((enemy.x - sx) / dt, (enemy.z - sz) / dt);
        let ema = ema_target_velocity(fin_or(s.target_enemy_vx, 0.0), fin_or(s.target_enemy_vz, 0.0), inst.0, inst.1);
        vx = ema.0;
        vz = ema.1;
    }
    Vel { vx, vy: fin_or(enemy.velocity_y, 0.0), vz }
}

fn combat_look(me: &Player, enemy: &Player, c: &MapCollision, fallback: (f64, f64)) -> (f64, f64) {
    let eye = Vec3 { x: me.x, y: me.y, z: me.z };
    let Some(aim) = pick_combat_aim_point(c, eye, enemy) else {
        return fallback;
    };
    (yaw_toward(eye.x, eye.z, aim.x, aim.z), pitch_toward(eye.x, eye.y, eye.z, aim.x, aim.y, aim.z))
}

pub fn agent_first_chance_from_aggression(a: f64) -> f64 {
    if !a.is_finite() {
        return 0.0;
    }
    clamp01(2.0 * a)
}

fn clamp_chance(c: f64) -> f64 {
    if !c.is_finite() || c <= 0.0 {
        return 0.0;
    }
    if c >= 1.0 { 1.0 } else { c }
}

fn clamp_non_neg_ms(ms: f64) -> f64 {
    if !ms.is_finite() || ms <= 0.0 { 0.0 } else { ms }
}

fn roll_unit01(rng: &mut BotRng) -> f64 {
    let u = rng.next();
    if u.is_finite() { clamp01(u) } else { 0.5 }
}

fn roll_strafe_duration_ms(avg: f64, variation: f64, rng: &mut BotRng) -> f64 {
    let base = clamp_non_neg_ms(avg);
    if !(base > 0.0) {
        return 0.0;
    }
    let var01 = clamp_chance(variation);
    let u = roll_unit01(rng);
    let ms = base * (1.0 + (2.0 * u - 1.0) * var01);
    if ms > 0.0 { ms } else { 0.0 }
}

fn strafe_ms_to_ticks(ms: f64) -> f64 {
    if !(ms > 0.0) || !ms.is_finite() {
        return 0.0;
    }
    max(1.0, ((ms * BOT_TICK_HZ) / 1000.0).ceil())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Forward,
    Backward,
    Left,
    Right,
}
impl Key {
    fn as_str(self) -> &'static str {
        match self {
            Key::Forward => "forward",
            Key::Backward => "backward",
            Key::Left => "left",
            Key::Right => "right",
        }
    }
    fn parse(s: &str) -> Option<Key> {
        match s {
            "forward" => Some(Key::Forward),
            "backward" => Some(Key::Backward),
            "left" => Some(Key::Left),
            "right" => Some(Key::Right),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Keys {
    forward: bool,
    backward: bool,
    left: bool,
    right: bool,
}
impl Keys {
    fn set(&mut self, k: Key) {
        match k {
            Key::Forward => self.forward = true,
            Key::Backward => self.backward = true,
            Key::Left => self.left = true,
            Key::Right => self.right = true,
        }
    }
    fn only(k: Key) -> Keys {
        let mut out = Keys::default();
        out.set(k);
        out
    }
}

struct Pwm {
    acc: f64,
    on: bool,
    dwell: f64,
    sec: Option<Key>,
}

impl Pwm {
    fn empty() -> Pwm {
        Pwm { acc: 0.0, on: false, dwell: MIN_TAP_BOT_TICKS, sec: None }
    }
    fn from_state(s: &BotBrainState) -> Pwm {
        Pwm {
            acc: fin_or(s.target_enemy_pwm_acc, 0.0),
            on: s.target_enemy_pwm_on,
            dwell: fin_or(s.target_enemy_pwm_dwell, MIN_TAP_BOT_TICKS),
            sec: Key::parse(s.target_enemy_pwm_sec),
        }
    }
    fn write(&self, s: &mut BotBrainState) {
        s.target_enemy_pwm_acc = fin_or(self.acc, f64::NAN);
        s.target_enemy_pwm_on = self.on;
        s.target_enemy_pwm_dwell = fin_or(self.dwell, f64::NAN);
        s.target_enemy_pwm_sec = self.sec.map_or("", Key::as_str);
    }
    fn step(&mut self, secondary: Option<Key>, duty: f64) -> bool {
        let d = clamp01(duty);
        let min_dwell = MIN_TAP_BOT_TICKS;
        if secondary.is_none() || d <= PWM_DUTY_EPS {
            self.acc = 0.0;
            self.on = false;
            self.dwell = min_dwell;
            self.sec = secondary;
            return false;
        }
        if d >= 1.0 - PWM_DUTY_EPS {
            self.acc = 0.0;
            self.on = true;
            self.dwell = min_dwell;
            self.sec = secondary;
            return true;
        }
        if self.sec != secondary {
            self.sec = secondary;
            self.acc = 0.0;
            self.on = false;
            self.dwell = min_dwell;
        }
        self.acc += d - if self.on { 1.0 } else { 0.0 };
        self.dwell += 1.0;
        if self.dwell >= min_dwell {
            if !self.on && self.acc > 0.0 {
                self.on = true;
                self.dwell = 0.0;
            } else if self.on && self.acc < 0.0 {
                self.on = false;
                self.dwell = 0.0;
            }
        }
        self.on
    }
}

struct Adad {
    keys: Keys,
    phase: &'static str,
    ticks_left: f64,
    dir: Option<&'static str>,
    depth: Option<&'static str>,
    depth_duty: f64,
    stopped: bool,
    pwm: Pwm,
}

fn pick_strafe_side(prior: Option<&'static str>, rng: &mut BotRng) -> &'static str {
    match prior {
        Some(p @ ("left" | "right")) => {
            if roll_unit01(rng) < SIDE_FLIP_P {
                if p == "left" { "right" } else { "left" }
            } else {
                p
            }
        }
        _ => {
            if roll_unit01(rng) < 0.5 { "left" } else { "right" }
        }
    }
}

fn roll_strafe_depth(rng: &mut BotRng) -> (Option<&'static str>, f64) {
    let u = roll_unit01(rng);
    if u < DEPTH_NONE_P {
        return (None, 0.0);
    }
    let half = (1.0 - DEPTH_NONE_P) * 0.5;
    let depth = if u < DEPTH_NONE_P + half { "forward" } else { "backward" };
    let t = roll_unit01(rng);
    (Some(depth), DEPTH_DUTY_MIN + t * (DEPTH_DUTY_MAX - DEPTH_DUTY_MIN))
}

/// `continuous` never pauses and never gives up on strafing.
#[allow(clippy::too_many_arguments)]
fn step_stand_ground_strafe(avg_strafe: f64, avg_pause: f64, variation: f64, rng: &mut BotRng, s: &BotBrainState, is_new_lock: bool, continuous: bool) -> Adad {
    let avg_strafe = clamp_non_neg_ms(avg_strafe);
    let avg_pause = clamp_non_neg_ms(avg_pause);
    let variation = clamp_chance(variation);
    let idle = |stopped: bool| {
        let mut st = Pwm::empty();
        st.step(None, 0.0);
        Adad { keys: Keys::default(), phase: "pause", ticks_left: 0.0, dir: None, depth: None, depth_duty: 0.0, stopped, pwm: st }
    };
    if !(avg_strafe > 0.0) {
        return idle(false);
    }
    if !is_new_lock && s.target_enemy_strafe_stopped {
        return idle(true);
    }
    let mut phase: Option<&'static str> = if is_new_lock {
        None
    } else {
        match s.target_enemy_strafe_phase {
            "strafe" => Some("strafe"),
            "pause" => Some("pause"),
            _ => None,
        }
    };
    let mut ticks_left = if is_new_lock { 0.0 } else { fin_or(s.target_enemy_strafe_ticks_left, 0.0) };
    let mut dir: Option<&'static str> = if is_new_lock {
        None
    } else {
        match s.target_enemy_strafe_dir {
            "left" => Some("left"),
            "right" => Some("right"),
            _ => None,
        }
    };
    let mut depth: Option<&'static str> = if is_new_lock {
        None
    } else {
        match s.target_enemy_strafe_depth {
            "forward" => Some("forward"),
            "backward" => Some("backward"),
            _ => None,
        }
    };
    let mut depth_duty = if is_new_lock {
        0.0
    } else if s.target_enemy_strafe_depth_duty.is_finite() {
        clamp01(s.target_enemy_strafe_depth_duty)
    } else {
        0.0
    };
    let mut pwm = if is_new_lock { Pwm::empty() } else { Pwm::from_state(s) };

    if phase.is_some() && ticks_left > 0.0 {
        ticks_left -= 1.0;
    }
    if phase.is_none() || ticks_left <= 0.0 {
        let next_phase = match phase {
            None => "strafe",
            Some(_) if continuous => "strafe",
            Some(p) => {
                if roll_unit01(rng) < STRAFE_EXIT_P {
                    return idle(true);
                }
                if p == "strafe" {
                    if roll_unit01(rng) < STRAFE_PAUSE_P { "pause" } else { "strafe" }
                } else {
                    "strafe"
                }
            }
        };
        phase = Some(next_phase);
        let mut base_ms = if next_phase == "strafe" { avg_strafe } else { avg_pause };
        if next_phase == "pause" && !(base_ms > 0.0) {
            let t = roll_unit01(rng);
            base_ms = PAUSE_DEFAULT_MS_MIN + t * (PAUSE_DEFAULT_MS_MAX - PAUSE_DEFAULT_MS_MIN);
        }
        let mut ms = roll_strafe_duration_ms(base_ms, variation, rng);
        if next_phase == "pause" {
            let t = roll_unit01(rng);
            ms *= PAUSE_SCALE_MIN + t * (PAUSE_SCALE_MAX - PAUSE_SCALE_MIN);
        }
        ticks_left = max(1.0, strafe_ms_to_ticks(ms));
        if next_phase == "strafe" {
            dir = Some(pick_strafe_side(dir, rng));
            let (d, duty) = roll_strafe_depth(rng);
            depth = d;
            depth_duty = duty;
        } else {
            depth = None;
            depth_duty = 0.0;
        }
    }
    let phase = phase.unwrap_or("strafe");
    let strafing = phase == "strafe";
    let mut keys = Keys { left: strafing && dir == Some("left"), right: strafing && dir == Some("right"), ..Keys::default() };
    if strafing && depth.is_some() && depth_duty > 0.0 {
        let k = Key::parse(depth.unwrap_or("")).unwrap_or(Key::Forward);
        if pwm.step(Some(k), depth_duty) {
            if k == Key::Forward {
                keys.forward = true;
            } else {
                keys.backward = true;
            }
        }
    } else {
        pwm.step(None, 0.0);
        if !strafing {
            depth_duty = 0.0;
        }
    }
    Adad {
        keys,
        phase,
        ticks_left,
        dir,
        depth: if strafing { depth } else { None },
        depth_duty: if strafing { depth_duty } else { 0.0 },
        stopped: false,
        pwm,
    }
}

pub fn world_move_yaw_from_prior(look_yaw: f64, forward: bool, backward: bool, left: bool, right: bool, fallback: f64) -> f64 {
    match wish_move_yaw(look_yaw, MoveKeys { forward, backward, left, right }) {
        Some(w) if w.is_finite() => w,
        _ => fallback,
    }
}

fn enemy_in_player_fov(sx: f64, sz: f64, facing: f64, ex: f64, ez: f64, half: f64) -> bool {
    let dx = ex - sx;
    let dz = ez - sz;
    if !(distance_squared2(dx, dz) > 1e-12) {
        return true;
    }
    let bearing = yaw_toward(sx, sz, ex, ez);
    yaw_in_half_angle(bearing, facing, half)
}

fn duty_0_to_45(theta: f64) -> f64 {
    let t = clamp(theta, 0.0, QUARTER_PI);
    if t <= 1e-9 {
        return 0.0;
    }
    if t >= QUARTER_PI - 1e-9 {
        return 1.0;
    }
    let s = SQRT2;
    let tan = fast_tan(t);
    tan / (1.0 / s + tan * (1.0 - 1.0 / s))
}

fn duty_45_to_90(theta: f64) -> f64 {
    let t = clamp(theta, QUARTER_PI, HALF_PI);
    if t <= QUARTER_PI + 1e-9 {
        return 1.0;
    }
    if t >= HALF_PI - 1e-9 {
        return 0.0;
    }
    let s = SQRT2;
    let tan = fast_tan(t);
    s / (tan - 1.0 + s)
}

#[allow(dead_code)]
fn theta_from_duty_0_to_45(duty: f64) -> f64 {
    let d = clamp01(duty);
    if d <= 1e-9 {
        return 0.0;
    }
    if d >= 1.0 - 1e-9 {
        return QUARTER_PI;
    }
    let s = SQRT2;
    refined_atan2(d / s, 1.0 - d + d / s)
}

struct OctantPlan {
    hard: Keys,
    secondary: Option<Key>,
    duty: f64,
}

fn hard_only(k: Key) -> OctantPlan {
    OctantPlan { hard: Keys::only(k), secondary: None, duty: 0.0 }
}

fn hard_plus_secondary(primary: Key, secondary: Key, duty: f64) -> OctantPlan {
    let d = clamp01(duty);
    if d <= PWM_DUTY_EPS {
        return hard_only(primary);
    }
    if d >= 1.0 - PWM_DUTY_EPS {
        let mut hard = Keys::only(primary);
        hard.set(secondary);
        return OctantPlan { hard, secondary: None, duty: 0.0 };
    }
    OctantPlan { hard: Keys::only(primary), secondary: Some(secondary), duty: d }
}

fn plan_octant_pwm(alpha: f64) -> OctantPlan {
    let mut a = alpha;
    while a > PI {
        a -= TWO_PI;
    }
    while a <= -PI {
        a += TWO_PI;
    }
    let abs_angle = abs(a);
    let strafe = if a >= 0.0 { Key::Left } else { Key::Right };
    if abs_angle < PWM_AXIS_EPS {
        return hard_only(Key::Forward);
    }
    if abs(abs_angle - PI) < PWM_AXIS_EPS {
        return hard_only(strafe);
    }
    if abs_angle <= HALF_PI {
        let theta = abs_angle;
        if theta <= QUARTER_PI {
            return hard_plus_secondary(Key::Forward, strafe, duty_0_to_45(theta));
        }
        if HALF_PI - theta < PWM_AXIS_EPS {
            return hard_only(strafe);
        }
        return hard_plus_secondary(strafe, Key::Forward, duty_45_to_90(theta));
    }
    let phi = PI - abs_angle;
    if phi <= QUARTER_PI {
        return hard_plus_secondary(strafe, Key::Backward, min(duty_0_to_45(phi), BACK_S_DUTY_CAP));
    }
    if HALF_PI - phi < PWM_AXIS_EPS {
        return hard_only(strafe);
    }
    hard_plus_secondary(strafe, Key::Backward, duty_45_to_90(phi))
}

fn world_move_progresses_toward(x: f64, z: f64, move_yaw: f64, target: Vec2) -> bool {
    if !move_yaw.is_finite() || !x.is_finite() || !z.is_finite() {
        return false;
    }
    if !target.x.is_finite() || !target.z.is_finite() {
        return false;
    }
    let d = fast_sin_cos(move_yaw);
    -d.sin * (target.x - x) + -d.cos * (target.z - z) > 1e-6
}

fn fold_alpha_forward(alpha: f64) -> f64 {
    let mut a = alpha;
    while a > PI {
        a -= TWO_PI;
    }
    while a <= -PI {
        a += TWO_PI;
    }
    if a > HALF_PI {
        return HALF_PI;
    }
    if a < -HALF_PI {
        return -HALF_PI;
    }
    a
}

fn combat_move_keys_pwm(look_yaw: f64, world_move_yaw: f64, s: &BotBrainState, suppress_backward: bool) -> (Keys, Pwm) {
    let mut alpha = yaw_pole_signed_delta(look_yaw, world_move_yaw);
    if suppress_backward {
        alpha = fold_alpha_forward(alpha);
    }
    let plan = plan_octant_pwm(alpha);
    let mut st = Pwm::from_state(s);
    let sec_on = st.step(plan.secondary, plan.duty);
    let mut keys = plan.hard;
    if let Some(k) = plan.secondary
        && sec_on
    {
        keys.set(k);
    }
    if suppress_backward {
        keys.backward = false;
    }
    (keys, st)
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    player: &'a Player,
    dist: f64,
    look_yaw: f64,
    look_pitch: f64,
}

struct PickOpts {
    ignore_door_priority: bool,
    door_priority_ratio: f64,
    acquire_fov_half: Option<f64>,
    hold_intent_yaw: f64,
    agent_first_chance: f64,
    assume_los: bool,
    enemy_door: Option<Vec2>,
    dist_to_enemy_door: f64,
    tick: f64,
}

fn score_hostile_threat(me: &Player, other: &Player, dist: f64, sticky: bool, o: &PickOpts) -> f64 {
    let mut score = -dist;
    let hp = other.health;
    if hp.is_finite() {
        score += (1.0 - clamp01(hp / MAX_HEALTH)) * THREAT_WOUND_WEIGHT;
    }
    let last = other.last_shot_at_tick;
    if o.tick.is_finite() && last.is_finite() && o.tick - last >= 0.0 && o.tick - last <= threat_shooting_ticks() {
        score += 6.0;
    }
    if let Some(door) = o.enemy_door {
        let d_self = if o.dist_to_enemy_door.is_finite() {
            o.dist_to_enemy_door
        } else {
            distance2(me.x - door.x, me.z - door.z)
        };
        let d_enemy = distance2(other.x - door.x, other.z - door.z);
        score += max(0.0, d_self - d_enemy) * 0.35;
    }
    if sticky {
        score += THREAT_STICKY_BONUS;
    }
    score
}

fn closer_to_enemy_door_than_target(view_map: &doors_world::DoorsMap, me: &Player, other: &Player, o: &PickOpts) -> bool {
    let dist_door = if o.dist_to_enemy_door.is_finite() {
        o.dist_to_enemy_door
    } else {
        let door = o.enemy_door.unwrap_or_else(|| enemy_door_target(view_map, me.team));
        distance2(me.x - door.x, me.z - door.z)
    };
    let dist_enemy = distance2(other.x - me.x, other.z - me.z);
    let raw = o.door_priority_ratio;
    let ratio = if raw.is_finite() && raw > 0.0 { raw } else { 1.0 };
    dist_door * ratio < dist_enemy
}

fn evaluate_candidate<'a>(
    map: &doors_world::DoorsMap,
    me: &Player,
    other: &'a Player,
    c: &MapCollision,
    fov_half: f64,
    intent_yaw: Option<f64>,
    o: &PickOpts,
) -> Option<Candidate<'a>> {
    if !other.alive || other.id == me.id || !are_hostile(me, other) {
        return None;
    }
    if is_hidden_by_glitch(other) {
        return None;
    }
    if !enemy_in_player_fov(me.x, me.z, me.yaw, other.x, other.z, fov_half)
        && !intent_yaw.is_some_and(|iy| iy.is_finite() && enemy_in_player_fov(me.x, me.z, iy, other.x, other.z, fov_half))
    {
        return None;
    }
    let aim = if o.assume_los {
        aim_point_on_player(other)
    } else {
        pick_combat_aim_point(c, Vec3 { x: me.x, y: me.y, z: me.z }, other)?
    };
    let dist = distance2(other.x - me.x, other.z - me.z);
    if !o.ignore_door_priority && closer_to_enemy_door_than_target(map, me, other, o) {
        return None;
    }
    Some(Candidate {
        player: other,
        dist,
        look_yaw: yaw_toward(me.x, me.z, aim.x, aim.z),
        look_pitch: pitch_toward(me.x, me.y, me.z, aim.x, aim.y, aim.z),
    })
}

fn pick_target_enemy<'a>(
    map: &doors_world::DoorsMap,
    me: &Player,
    pool: &[&'a Player],
    c: &MapCollision,
    sticky_id: Option<&str>,
    o: &PickOpts,
    rng: &mut BotRng,
) -> Option<Candidate<'a>> {
    if !me.alive {
        return None;
    }
    let acquire = match o.acquire_fov_half {
        Some(a) if a.is_finite() && a > 0.0 => a,
        _ => YAW_PLAYER_FOV_HALF_ANGLE,
    };
    let hold = max(hold_fov_half_angle(), acquire * 1.5);
    let mut sticky: Option<Candidate<'a>> = None;
    if let Some(sid) = sticky_id
        && let Some(p) = pool.iter().find(|p| p.id == sid)
    {
        sticky = evaluate_candidate(map, me, p, c, hold, Some(o.hold_intent_yaw), o);
    }
    let mut best_agent: Option<Candidate<'a>> = None;
    let mut best_agent_score = f64::NEG_INFINITY;
    let mut best_other: Option<Candidate<'a>> = None;
    let mut best_other_score = f64::NEG_INFINITY;
    for p in pool {
        if p.id == me.id || !p.alive || !are_hostile(me, p) {
            continue;
        }
        let is_sticky = sticky_id == Some(p.id.as_str());
        let cand = if is_sticky { sticky } else { evaluate_candidate(map, me, p, c, acquire, None, o) };
        let Some(cand) = cand else { continue };
        let score = score_hostile_threat(me, p, cand.dist, is_sticky, o);
        if p.is_agent {
            if score > best_agent_score {
                best_agent_score = score;
                best_agent = Some(cand);
            }
        } else if score > best_other_score {
            best_other_score = score;
            best_other = Some(cand);
        }
    }
    if let Some(st) = sticky {
        let sticky_score = score_hostile_threat(me, st.player, st.dist, true, o);
        let best_fresh = max(best_agent_score, best_other_score);
        if !(best_fresh > sticky_score) {
            return Some(st);
        }
        return if best_agent_score >= best_other_score { best_agent } else { best_other };
    }
    match (best_agent, best_other) {
        (None, None) => None,
        (None, b) => b,
        (a, None) => a,
        (a, b) => {
            let chance = clamp_chance(o.agent_first_chance);
            let roll = rng.next();
            if chance > 0.0 && roll.is_finite() && roll < chance { a } else { b }
        }
    }
}

fn should_separate(horiz: f64, min_sep: f64, was: bool) -> bool {
    if !(min_sep > 0.0) || !horiz.is_finite() {
        return false;
    }
    if was {
        return horiz < min_sep + MIN_SEPARATION_HYSTERESIS;
    }
    horiz < min_sep
}

fn apply_min_separation(keys: &mut Keys, me: &Player, target: &Player, min_sep: f64, was: bool) -> bool {
    let min_sep = fin_or(min_sep, 0.0);
    let horiz = distance2(target.x - me.x, target.z - me.z);
    let sep = should_separate(horiz, min_sep, was);
    if sep {
        keys.forward = false;
        keys.backward = true;
    }
    sep
}

/// Distance band to the target, with a metre of slack at each edge so a
/// target on the line doesn't flip the footwork every think.
fn range_band(t: &RangeTactics, dist: f64, was: &str) -> &'static str {
    const SLACK: f64 = 1.0;
    let (medium_from, far_from) = match was {
        "close" => (t.medium_from + SLACK, t.far_from + SLACK),
        "medium" => (t.medium_from - SLACK, t.far_from + SLACK),
        "far" => (t.medium_from - SLACK, t.far_from - SLACK),
        _ => (t.medium_from, t.far_from),
    };
    if dist < medium_from {
        "close"
    } else if dist < far_from {
        "medium"
    } else {
        "far"
    }
}

pub struct TargetEnemyKnobs {
    pub range_tactics: Option<RangeTactics>,
    pub stand_ground_chance: f64,
    pub strafe_avg_ms: f64,
    pub strafe_pause_avg_ms: f64,
    pub strafe_variation: f64,
    pub agent_aggression: f64,
    pub door_aggression: f64,
    pub min_separation: f64,
}

/// `stepTargetEnemy`, patch applied straight onto the bag.
#[allow(clippy::too_many_arguments)]
fn step_target_enemy(
    ctx: &ThinkCtx<'_>,
    world_move_yaw: f64,
    bag: &mut BotBrainState,
    stand_ground_chance: f64,
    strafe: (f64, f64, f64),
    door_aggression: f64,
    min_separation: f64,
    o: &PickOpts,
    pool: &[&Player],
    tactics: Option<RangeTactics>,
    rng: &mut BotRng,
) -> Option<TargetCombat> {
    let view = ctx.view;
    let me = view.me;
    let c = view.collision;
    let sticky_id = if bag.target_enemy_id.is_empty() { None } else { Some(bag.target_enemy_id.clone()) };
    let Some(picked) = pick_target_enemy(view.map, me, pool, c, sticky_id.as_deref(), o, rng) else {
        clear_target_enemy_state(bag);
        return None;
    };
    let enemy = picked.player;
    let is_new_lock = sticky_id.as_deref() != Some(enemy.id.as_str());
    let stand_ground = if is_new_lock {
        let chance = clamp_chance(stand_ground_chance);
        if chance >= 1.0 {
            true
        } else if chance <= 0.0 {
            false
        } else {
            let roll = rng.next();
            roll.is_finite() && roll < chance
        }
    } else {
        bag.target_enemy_stand_ground
    };
    let vel = estimate_sticky_velocity(bag, enemy, is_new_lock);
    let (look_yaw, look_pitch) = combat_look(me, enemy, c, (picked.look_yaw, picked.look_pitch));
    let was_separating = bag.target_enemy_separating;

    let write_sample = |bag: &mut BotBrainState| {
        bag.target_enemy_sample_x = fin_or(enemy.x, f64::NAN);
        bag.target_enemy_sample_z = fin_or(enemy.z, f64::NAN);
        bag.target_enemy_vx = fin_or(vel.vx, f64::NAN);
        bag.target_enemy_vz = fin_or(vel.vz, f64::NAN);
        bag.target_enemy_vy = fin_or(vel.vy, f64::NAN);
    };

    let was_band = if is_new_lock { "" } else { bag.target_enemy_range_band };
    let band = tactics.map_or("", |t| range_band(&t, distance2(enemy.x - me.x, enemy.z - me.z), was_band));
    bag.target_enemy_range_band = band;
    // Medium and far hold ground whatever was rolled; far doesn't strafe.
    let strafe = if band == "far" { (0.0, 0.0, 0.0) } else { strafe };

    if stand_ground || band == "medium" || band == "far" {
        let adad = step_stand_ground_strafe(strafe.0, strafe.1, strafe.2, rng, bag, is_new_lock, tactics.is_some());
        let mut keys = adad.keys;
        let separating = apply_min_separation(&mut keys, me, enemy, min_separation, was_separating);
        adad.pwm.write(bag);
        write_sample(bag);
        bag.target_enemy_id = enemy.id.clone();
        bag.target_enemy_stand_ground = stand_ground;
        bag.target_enemy_strafe_phase = adad.phase;
        bag.target_enemy_strafe_ticks_left = fin_or(adad.ticks_left, f64::NAN);
        if let Some(d) = adad.dir {
            bag.target_enemy_strafe_dir = d;
        }
        if let Some(d) = adad.depth {
            bag.target_enemy_strafe_depth = d;
        }
        bag.target_enemy_strafe_depth_duty = if adad.depth_duty > 0.0 { adad.depth_duty } else { f64::NAN };
        bag.target_enemy_strafe_stopped = adad.stopped;
        bag.target_enemy_separating = separating;
        return Some(TargetCombat {
            look_yaw,
            look_pitch,
            enemy_id: enemy.id.clone(),
            forward: keys.forward,
            backward: keys.backward,
            left: keys.left,
            right: keys.right,
            compiled_pitch_input: None,
        });
    }

    let door_agg = fin_or(door_aggression, 0.0);
    let enemy_door_pt = o.enemy_door.unwrap_or_else(|| enemy_door_target(view.map, me.team));
    let suppress_backward = door_agg >= DOOR_AGGRESSION_SUPPRESS_BACKWARD
        && world_move_progresses_toward(me.x, me.z, world_move_yaw, enemy_door_pt);
    let (mut keys, pwm) = combat_move_keys_pwm(look_yaw, world_move_yaw, bag, suppress_backward);
    let separating = apply_min_separation(&mut keys, me, enemy, min_separation, was_separating);
    pwm.write(bag);
    write_sample(bag);
    bag.target_enemy_id = enemy.id.clone();
    bag.target_enemy_stand_ground = false;
    bag.target_enemy_strafe_phase = "";
    bag.target_enemy_strafe_ticks_left = f64::NAN;
    bag.target_enemy_strafe_dir = "";
    bag.target_enemy_strafe_depth = "";
    bag.target_enemy_strafe_depth_duty = f64::NAN;
    bag.target_enemy_strafe_stopped = false;
    bag.target_enemy_separating = separating;
    Some(TargetCombat {
        look_yaw,
        look_pitch,
        enemy_id: enemy.id.clone(),
        forward: keys.forward,
        backward: keys.backward,
        left: keys.left,
        right: keys.right,
        compiled_pitch_input: None,
    })
}

pub fn run_target_enemy_step(
    ctx: &ThinkCtx<'_>,
    prior: NavDecision,
    bag: &mut BotBrainState,
    k: &TargetEnemyKnobs,
    rng: &mut BotRng,
) -> AfterTargetDecision {
    let view = ctx.view;
    let me = view.me;
    let camp_planted = bag.door_camp_active
        && bag.door_camp_plant_x.is_finite()
        && bag.door_camp_plant_z.is_finite()
        && is_at_door_camp_plant(me.x, me.z, bag.door_camp_plant_x, bag.door_camp_plant_z);

    if is_unarmed_for_combat(me) {
        clear_target_enemy_state(bag);
        return AfterTargetDecision { nav: prior, combat: None, weapon: None, reload: None, sprint: false };
    }

    let mut world_move_yaw = prior.move_yaw;
    if let Some(v) = prior.vault {
        world_move_yaw = world_move_yaw_from_prior(v.face_yaw, v.forward, false, v.left, v.right, prior.move_yaw);
    } else if let Some(d) = prior.duck {
        world_move_yaw = world_move_yaw_from_prior(d.face_yaw, d.forward, false, d.left, d.right, prior.move_yaw);
    }

    let hunt_active = bag.hunt_active;
    let duck_blocks_still = float_duck_blocks_stand_still(bag, view.collision, me.x, me.z) || prior.duck.is_some();
    let vault_blocks_still = prior.vault.is_some();
    let mobility_blocks_still = duck_blocks_still || vault_blocks_still;
    let directive_fight_bias = !me.is_agent
        && matches!(view.objective_directive, Some(ObjectiveDirective::Defend | ObjectiveDirective::Slay));
    let base_door_agg = if directive_fight_bias { min(k.door_aggression, 0.2) } else { k.door_aggression };
    let base_stand_ground = if mobility_blocks_still {
        0.0
    } else if camp_planted || me.is_agent {
        1.0
    } else if directive_fight_bias {
        max(k.stand_ground_chance, 0.65)
    } else {
        k.stand_ground_chance
    };
    let biased = ctx.hooks.combat_bias(
        me,
        view,
        CombatBiasKnobs {
            door_aggression: base_door_agg,
            stand_ground_chance: base_stand_ground,
            ignore_door_priority: hunt_active || directive_fight_bias,
            door_priority_ratio: 1.0,
        },
        CombatBiasSituation { camp_planted, hunt_active },
    );
    let no_combat_adad = camp_planted || me.is_agent;
    let perc = ctx.perception.as_ref();
    let push = view.capture_push();
    let fire_on_move = !me.is_agent
        && !camp_planted
        && !mobility_blocks_still
        && push_fires_on_move(
            push,
            view.doors_open,
            perc.map_or_else(
                || {
                    let d = enemy_door_target(view.map, me.team);
                    distance2(d.x - me.x, d.z - me.z)
                },
                |p| p.dist_to_enemy_door,
            ),
        );
    let stand_ground_chance = if fire_on_move {
        pushed_stand_ground_chance(biased.stand_ground_chance, push)
    } else {
        biased.stand_ground_chance
    };
    let door_aggression = if fire_on_move {
        max(biased.door_aggression, DOOR_AGGRESSION_SUPPRESS_BACKWARD)
    } else {
        biased.door_aggression
    };
    // A lock that rolled stand-ground before the bot got this close drops it
    // once the push rules standing out.
    if fire_on_move && stand_ground_chance <= 0.0 {
        bag.target_enemy_stand_ground = false;
    }
    let pool: Vec<&Player> = match perc {
        Some(p) => p.sensed_hostiles.iter().map(|h| h.player).collect(),
        None => view.players.iter().collect(),
    };
    let o = PickOpts {
        ignore_door_priority: biased.ignore_door_priority,
        door_priority_ratio: biased.door_priority_ratio,
        acquire_fov_half: if hunt_active { Some(YAW_PLAYER_FOV_HALF_ANGLE * HUNT_ACQUIRE_FOV_SCALE) } else { None },
        hold_intent_yaw: bag.yaw_humanize_last_desired,
        agent_first_chance: if hunt_active && !me.is_agent { agent_first_chance_from_aggression(k.agent_aggression) } else { 0.0 },
        assume_los: perc.is_some(),
        enemy_door: perc.map(|p| p.enemy_door),
        dist_to_enemy_door: perc.map_or(f64::NAN, |p| p.dist_to_enemy_door),
        tick: view.tick,
    };
    let strafe = if no_combat_adad {
        (0.0, 0.0, 0.0)
    } else {
        (k.strafe_avg_ms, k.strafe_pause_avg_ms, k.strafe_variation)
    };
    let mut combat = step_target_enemy(
        ctx,
        world_move_yaw,
        bag,
        stand_ground_chance,
        strafe,
        door_aggression,
        k.min_separation,
        &o,
        &pool,
        // Range tactics hold ground at medium / far (and stop to shoot); a
        // bot firing on the move skips them.
        k.range_tactics.filter(|_| !no_combat_adad && !mobility_blocks_still && !fire_on_move),
        rng,
    );

    if let Some(cb) = combat.as_mut() {
        if camp_planted || (me.is_agent && !mobility_blocks_still) {
            cb.forward = false;
            cb.backward = false;
            cb.left = false;
            cb.right = false;
        }
        if duck_blocks_still && let Some(d) = prior.duck {
            cb.forward = d.forward;
            cb.backward = false;
            cb.left = d.left;
            cb.right = d.right;
        }
        if vault_blocks_still && let Some(v) = prior.vault {
            cb.forward = v.forward;
            cb.backward = false;
            cb.left = v.left;
            cb.right = v.right;
        }
    }

    let lock_dist = combat
        .as_ref()
        .and_then(|cb| view.players.iter().find(|p| p.id == cb.enemy_id))
        .map(|foe| distance2(foe.x - me.x, foe.z - me.z));
    let weapon = pick_bot_weapon_switch(me, lock_dist);
    let reload = if wants_bot_reload(me, combat.is_none()) { Some(true) } else { None };
    AfterTargetDecision { nav: prior, combat, weapon, reload, sprint: false }
}

#[cfg(test)]
mod push_fire_tests {
    use super::*;

    #[test]
    fn fires_on_move_only_pushed_open_and_near() {
        assert!(push_fires_on_move(0.6, true, 5.0));
        assert!(push_fires_on_move(0.3, true, PUSH_FIRE_ON_MOVE_DOOR_RADIUS));
        assert!(!push_fires_on_move(0.0, true, 5.0));
        assert!(!push_fires_on_move(0.6, false, 5.0));
        assert!(!push_fires_on_move(0.6, true, PUSH_FIRE_ON_MOVE_DOOR_RADIUS + 0.1));
        assert!(!push_fires_on_move(f64::NAN, true, 5.0));
        assert!(!push_fires_on_move(0.6, true, f64::NAN));
    }

    #[test]
    fn push_scales_stand_ground_down() {
        assert_eq!(pushed_stand_ground_chance(0.5, 0.0), 0.5);
        assert_eq!(pushed_stand_ground_chance(0.5, 1.0), 0.0);
        assert!((pushed_stand_ground_chance(1.0, 0.3) - 0.7).abs() < 1e-12);
        assert_eq!(pushed_stand_ground_chance(0.4, f64::NAN), 0.4);
    }
}
