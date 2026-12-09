//! Port of `thoughts/floatWallDuck/*`. Bag numbers are NaN when unset and TS
//! `x ?? 0` keeps that NaN, so raw values flow through on purpose.

use super::half_wall_vault::pick_option;
use super::nav_layers::is_at_door_camp_plant;
use super::types::{DuckOverride, NavDecision};
use super::{ThinkCtx, ms_to_ticks};
use crate::combat::should_run_expensive_nav_probes;
use crate::nav::forward;
use crate::state::BotBrainState;
use doors_math::{HALF_PI, PI, TWO_PI, clamp, distance_squared2, fast_sin_cos, max, min};
use doors_world::{CROUCH_COLLISION_HEIGHT, MapCollision, PLAYER_RADIUS, ProbeClass, STAND_COLLISION_HEIGHT};

pub const FLOAT_WALL_DUCK_PROBE_TIRED: f64 = 1.0;
pub const FLOAT_WALL_DUCK_PROBE_FRESH: f64 = 2.0;
const STAMINA_FRAC: f64 = 0.3;
const SPRINT_DURATION_S: f64 = 1.0;
const SLIDE_STAMINA_COST: f64 = 0.3;
const PREFERRED_EXIT_MAX: f64 = 1.35;
const EXIT_PROBE_MAX: f64 = 4.5;
const EXIT_PROBE_STEP: f64 = 0.25;
const MIN_PROGRESS: f64 = 0.15;
const CRAWL_TIME_SCALE: f64 = 2.5;
const HEAD_ON: f64 = 0.0;

struct DuckOpt {
    forward: bool,
    left: bool,
    right: bool,
}
const OPTIONS: [DuckOpt; 5] = [
    DuckOpt { forward: true, left: false, right: false },
    DuckOpt { forward: true, left: true, right: false },
    DuckOpt { forward: false, left: true, right: false },
    DuckOpt { forward: true, left: false, right: true },
    DuckOpt { forward: false, left: false, right: true },
];

fn yaw_abs_delta(a: f64, b: f64) -> f64 {
    let mut d = b - a;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d.abs()
}

fn can_sprint_from_stamina(s: f64) -> bool {
    s.is_finite() && s >= SPRINT_DURATION_S * STAMINA_FRAC
}

fn can_slide_from_stamina(s: f64) -> bool {
    s.is_finite() && s >= SPRINT_DURATION_S * SLIDE_STAMINA_COST
}

pub fn is_crouchable_within(c: &MapCollision, x: f64, z: f64, yaw: f64, max_dist: f64) -> bool {
    if !(max_dist > 0.0) {
        return false;
    }
    let step = min(0.2, max_dist);
    let mut d = step;
    while d <= max_dist + 1e-6 {
        if forward(c, x, z, yaw, d) == ProbeClass::Crouchable {
            return true;
        }
        d += step;
    }
    forward(c, x, z, yaw, max_dist) == ProbeClass::Crouchable
}

fn first_obstacle(c: &MapCollision, x: f64, z: f64, yaw: f64, max_dist: f64) -> Option<ProbeClass> {
    let mut d = 0.35;
    while d <= max_dist + 1e-6 {
        let k = forward(c, x, z, yaw, d);
        if k != ProbeClass::Clear {
            return Some(k);
        }
        d += 0.3;
    }
    None
}

pub fn is_under_float_slab(c: &MapCollision, x: f64, z: f64) -> bool {
    !c.has_headroom(x, z, 0.0, STAND_COLLISION_HEIGHT, PLAYER_RADIUS)
        && c.has_headroom(x, z, 0.0, CROUCH_COLLISION_HEIGHT, PLAYER_RADIUS)
}

fn dist_to_standing_headroom(c: &MapCollision, x: f64, z: f64, yaw: f64) -> Option<f64> {
    let d0 = fast_sin_cos(yaw);
    let mut d = EXIT_PROBE_STEP;
    while d <= EXIT_PROBE_MAX + 1e-6 {
        let tx = x - d0.sin * d;
        let tz = z - d0.cos * d;
        if !c.has_headroom(tx, tz, 0.0, CROUCH_COLLISION_HEIGHT, PLAYER_RADIUS) {
            return None;
        }
        if c.has_headroom(tx, tz, 0.0, STAND_COLLISION_HEIGHT, PLAYER_RADIUS) {
            return Some(d);
        }
        d += EXIT_PROBE_STEP;
    }
    None
}

fn find_float_exit_yaw(c: &MapCollision, x: f64, z: f64, preferred: f64, commit: f64, forward_only: bool) -> f64 {
    let offsets = [0.0, 0.25, -0.25, 0.5, -0.5, 0.85, -0.85, 1.2, -1.2, HALF_PI, -HALF_PI, PI];
    let mut best_yaw = preferred;
    let mut best_score = f64::INFINITY;
    let mut best_fwd_yaw = preferred;
    let mut best_fwd_score = f64::INFINITY;
    let mut consider = |yaw: f64| {
        let Some(dist) = dist_to_standing_headroom(c, x, z, yaw) else {
            return;
        };
        let pref_delta = yaw_abs_delta(yaw, preferred);
        let score = dist + pref_delta * 0.15 + yaw_abs_delta(yaw, commit) * 0.05;
        if score < best_score {
            best_score = score;
            best_yaw = yaw;
        }
        if pref_delta <= HALF_PI + 1e-6 && score < best_fwd_score {
            best_fwd_score = score;
            best_fwd_yaw = yaw;
        }
    };
    consider(preferred);
    consider(commit);
    for o in offsets {
        consider(preferred + o);
    }
    if forward_only && best_fwd_score < f64::INFINITY {
        return best_fwd_yaw;
    }
    best_yaw
}

fn under_slab_move_yaw(c: &MapCollision, x: f64, z: f64, preferred: f64, commit: f64, elapsed: f64, time_scale: f64) -> f64 {
    let step = 0.45;
    let d = fast_sin_cos(preferred);
    let crouch_ok = c.has_headroom(x - d.sin * step, z - d.cos * step, 0.0, CROUCH_COLLISION_HEIGHT, PLAYER_RADIUS);
    let exit = dist_to_standing_headroom(c, x, z, preferred);
    let clears_soon = crouch_ok && exit.is_some_and(|e| e <= PREFERRED_EXIT_MAX);
    let force_exit = !clears_soon
        || elapsed >= ms_to_ticks(350.0) * time_scale
        || elapsed >= ms_to_ticks(1000.0) * time_scale;
    if !force_exit {
        return preferred;
    }
    let forward_only = time_scale > 1.0 && elapsed < ms_to_ticks(1000.0) * time_scale;
    find_float_exit_yaw(c, x, z, preferred, commit, forward_only)
}

fn clear(bag: &mut BotBrainState, cooldown: f64) -> Option<DuckOverride> {
    bag.float_wall_duck_ticks_left = f64::NAN;
    bag.float_wall_duck_face_yaw = f64::NAN;
    bag.float_wall_duck_option = f64::NAN;
    bag.float_wall_duck_start_x = f64::NAN;
    bag.float_wall_duck_start_z = f64::NAN;
    bag.float_wall_duck_elapsed = f64::NAN;
    bag.float_wall_duck_cooldown_until_tick = if cooldown.is_finite() { cooldown } else { f64::NAN };
    None
}

/// `emitOption`: start/elapsed are written only when `Some` (TS `extra` keys).
fn emit(bag: &mut BotBrainState, face: f64, option: f64, ticks_left: f64, start: Option<(f64, f64, f64)>, crouch: bool) -> Option<DuckOverride> {
    let opt = &OPTIONS[clamp(option, 0.0, 4.0) as usize];
    if let Some((sx, sz, el)) = start {
        bag.float_wall_duck_start_x = if sx.is_finite() { sx } else { f64::NAN };
        bag.float_wall_duck_start_z = if sz.is_finite() { sz } else { f64::NAN };
        bag.float_wall_duck_elapsed = if el.is_finite() { el } else { f64::NAN };
    }
    bag.float_wall_duck_ticks_left = if ticks_left.is_finite() { ticks_left } else { f64::NAN };
    bag.float_wall_duck_face_yaw = if face.is_finite() { face } else { f64::NAN };
    bag.float_wall_duck_option = if option.is_finite() { option } else { f64::NAN };
    Some(DuckOverride { face_yaw: face, forward: opt.forward, left: opt.left, right: opt.right, crouch })
}

#[allow(clippy::too_many_arguments)]
fn step_float_wall_duck(
    c: &MapCollision,
    x: f64,
    z: f64,
    desired: f64,
    stamina: f64,
    vault_active: bool,
    sim_delta: f64,
    tick: f64,
    bag: &mut BotBrainState,
) -> Option<DuckOverride> {
    if vault_active {
        return clear(bag, f64::NAN);
    }
    let time_scale = if can_slide_from_stamina(stamina) { 1.0 } else { CRAWL_TIME_SCALE };
    let max_ticks = ms_to_ticks(1000.0) * time_scale;

    if is_under_float_slab(c, x, z) {
        let elapsed = bag.float_wall_duck_elapsed + sim_delta;
        let commit = bag.float_wall_duck_face_yaw;
        let move_yaw = under_slab_move_yaw(c, x, z, desired, commit, elapsed, time_scale);
        let ticks_left = if elapsed >= max_ticks {
            ms_to_ticks(100.0)
        } else {
            max(ms_to_ticks(150.0), bag.float_wall_duck_ticks_left)
        };
        let (sx, sz) = (bag.float_wall_duck_start_x, bag.float_wall_duck_start_z);
        return emit(bag, move_yaw, HEAD_ON, ticks_left, Some((sx, sz, elapsed)), true);
    }

    let ticks_left = bag.float_wall_duck_ticks_left;
    let face = bag.float_wall_duck_face_yaw;
    let opt = bag.float_wall_duck_option;
    let elapsed_prev = bag.float_wall_duck_elapsed;
    let abort_cd = ms_to_ticks(700.0);

    if ticks_left > 0.0 && face.is_finite() {
        let elapsed = elapsed_prev + sim_delta;
        if elapsed >= ms_to_ticks(300.0) {
            let (sx, sz) = (bag.float_wall_duck_start_x, bag.float_wall_duck_start_z);
            if distance_squared2(x - sx, z - sz) < MIN_PROGRESS * MIN_PROGRESS {
                return clear(bag, tick + abort_cd);
            }
        }
        if elapsed >= max_ticks {
            return clear(bag, tick + abort_cd);
        }
        let next = ticks_left - sim_delta;
        if next <= 0.0 {
            return clear(bag, f64::NAN);
        }
        let mut refresh = next;
        let first = first_obstacle(c, x, z, face, 3.0);
        if first == Some(ProbeClass::Crouchable) && elapsed < max_ticks {
            refresh = max(next, ms_to_ticks(200.0));
        }
        if (first.is_none()
            || (first != Some(ProbeClass::Crouchable) && forward(c, x, z, face, 0.55) == ProbeClass::Clear))
            && elapsed >= ms_to_ticks(200.0)
            && first != Some(ProbeClass::Crouchable)
        {
            return clear(bag, f64::NAN);
        }
        let tap_release = time_scale == 1.0 && elapsed <= sim_delta;
        let (sx, sz) = (bag.float_wall_duck_start_x, bag.float_wall_duck_start_z);
        return emit(bag, face, opt, refresh, Some((sx, sz, elapsed)), !tap_release);
    }

    let cd = bag.float_wall_duck_cooldown_until_tick;
    if tick < cd {
        return None;
    }
    let first_obs = first_obstacle(c, x, z, desired, 4.0);
    if first_obs == Some(ProbeClass::Blocked) {
        return clear(bag, f64::NAN);
    }
    let probe = if can_sprint_from_stamina(stamina) { FLOAT_WALL_DUCK_PROBE_FRESH } else { FLOAT_WALL_DUCK_PROBE_TIRED };
    if !is_crouchable_within(c, x, z, desired, probe) {
        return clear(bag, f64::NAN);
    }
    if first_obs.is_some_and(|k| k != ProbeClass::Crouchable) {
        return clear(bag, f64::NAN);
    }
    let face = desired;
    let option = pick_option(face, desired, x, z, c) as f64;
    if option == HEAD_ON && forward(c, x, z, face, 0.55) == ProbeClass::Blocked {
        return clear(bag, tick + abort_cd);
    }
    emit(bag, face, option, ms_to_ticks(700.0) * time_scale, Some((x, z, 0.0)), true)
}

pub fn float_duck_blocks_stand_still(bag: &BotBrainState, c: &MapCollision, x: f64, z: f64) -> bool {
    bag.float_wall_duck_ticks_left > 0.0 || is_under_float_slab(c, x, z)
}

pub fn run_float_wall_duck_step(ctx: &ThinkCtx<'_>, prior: NavDecision, bag: &mut BotBrainState) -> NavDecision {
    let view = ctx.view;
    let me = view.me;
    let camp_planted = bag.door_camp_active
        && bag.door_camp_plant_x.is_finite()
        && bag.door_camp_plant_z.is_finite()
        && is_at_door_camp_plant(me.x, me.z, bag.door_camp_plant_x, bag.door_camp_plant_z);
    if camp_planted {
        return NavDecision { duck: None, ..prior };
    }
    if prior.vault.is_none()
        && !should_run_expensive_nav_probes(
            bag.half_wall_vault_ticks_left,
            bag.float_wall_duck_ticks_left,
            bag.stuck_w_elapsed,
            bag.stuck_w_turn_ticks_left,
            view.tick,
            &me.id,
        )
    {
        return NavDecision { duck: None, ..prior };
    }
    let duck = step_float_wall_duck(
        view.collision,
        me.x,
        me.z,
        prior.move_yaw,
        me.sprint_stamina,
        prior.vault.is_some(),
        view.sim_delta(),
        view.tick,
        bag,
    );
    if prior.vault.is_some() {
        return NavDecision { duck: None, ..prior };
    }
    NavDecision { vault: None, duck, ..prior }
}
