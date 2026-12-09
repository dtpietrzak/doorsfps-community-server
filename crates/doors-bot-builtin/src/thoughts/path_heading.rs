//! Port of `thoughts/pathHeading/*` (pathStrafe, doorCenterBline, step).

use super::float_wall_duck::{FLOAT_WALL_DUCK_PROBE_FRESH, is_crouchable_within, is_under_float_slab};
use super::half_wall_vault::{HALF_WALL_VAULT_PROBE, is_jumpable_within};
use super::hints::{apply_stuck_hint, body_avoid_move_yaw, sample_nudge_strafe};
use super::nav_layers::{HeadingDecision, NavMode, NudgeDir, YawPoleNavDecision};
use super::ThinkCtx;
use crate::nav::{forward, yaw_toward};
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::view::{StrafeDir, pole_team};
use doors_math::{HALF_PI, distance2, distance_squared2, fast_sin_cos, max, min, round, sign, yaw_from_world_direction};
use doors_world::wall_corners::YAW_PLAYER_FOV_HALF_ANGLE;
use doors_world::yaw_pole::{
    CornerRoundOpts, YAW_POLE_CORNER_END_DIST, YAW_POLE_CORNER_START_DIST, compute_yaw_pole_corner_round,
    enemy_door_midpoint, max_strafe_from_corner_round, yaw_in_half_angle, yaw_pole_corner_approach_t,
    yaw_pole_signed_delta, yaw_pole_toward, yaw_toward_point,
};
use doors_world::{MapCollision, MapMirrorMode, ProbeClass, Vec2};

const HOLD_SEC_MIN: f64 = 0.18;
const HOLD_SEC_MAX: f64 = 0.65;
const DEAD_SEC_MIN: f64 = 0.4;
const DEAD_SEC_MAX: f64 = 1.2;
const REST_SEC_MIN: f64 = 1.2;
const REST_SEC_MAX: f64 = 3.0;
const DEAD_FLOOR: f64 = 0.22;
const EXIT_P: f64 = 0.2;
const FEELER_DIST: f64 = 1.75;
const MAX_LATERAL: f64 = 0.4;
const NUDGE_MIN_OPEN_SCALE: f64 = 0.5;
const JUMP_QUEUE_DIST: f64 = 0.85;
const OUTSIDE_HOLD_MULT: f64 = 2.0;
const TICK_HZ: f64 = 60.0;

/// pathStrafe's local clamp01 (NaN / ≤0 → 0).
fn clamp01(v: f64) -> f64 {
    if !(v > 0.0) || !v.is_finite() {
        return 0.0;
    }
    if v > 1.0 { 1.0 } else { v }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn dir_str(d: StrafeDir) -> &'static str {
    match d {
        StrafeDir::Left => "left",
        StrafeDir::Right => "right",
        StrafeDir::None => "none",
    }
}

fn side_clear_dist(c: &MapCollision, x: f64, z: f64, face: f64, left: bool) -> f64 {
    let max_dist = FEELER_DIST;
    let side_yaw = if left { face + HALF_PI } else { face - HALF_PI };
    let step = min(0.25, max_dist);
    let mut d = step;
    while d <= max_dist + 1e-6 {
        if forward(c, x, z, side_yaw, d) != ProbeClass::Clear {
            return max(0.0, d - step);
        }
        d += step;
    }
    max_dist
}

fn open_space_scale(c: &MapCollision, x: f64, z: f64, face: f64, dir: StrafeDir) -> f64 {
    match dir {
        StrafeDir::Left => clamp01(side_clear_dist(c, x, z, face, true) / FEELER_DIST),
        StrafeDir::Right => clamp01(side_clear_dist(c, x, z, face, false) / FEELER_DIST),
        StrafeDir::None => {
            let l = side_clear_dist(c, x, z, face, true);
            let r = side_clear_dist(c, x, z, face, false);
            clamp01(min(l, r) / FEELER_DIST)
        }
    }
}

fn should_suppress(c: &MapCollision, x: f64, z: f64, path_yaw: f64, vault_left: f64, duck_left: f64) -> bool {
    if vault_left > 0.0 || duck_left > 0.0 {
        return true;
    }
    if is_under_float_slab(c, x, z) {
        return true;
    }
    if is_jumpable_within(c, x, z, path_yaw, max(HALF_WALL_VAULT_PROBE, JUMP_QUEUE_DIST)) {
        return true;
    }
    is_crouchable_within(c, x, z, path_yaw, FLOAT_WALL_DUCK_PROBE_FRESH)
}

fn outside_sign(x: f64, z: f64, current: Vec2, next: Option<Vec2>) -> f64 {
    let Some(next) = next else { return 0.0 };
    if !current.x.is_finite() || !current.z.is_finite() || !next.x.is_finite() || !next.z.is_finite() {
        return 0.0;
    }
    let to_current = yaw_pole_toward(x, z, current.x, current.z);
    let dx = next.x - current.x;
    let dz = next.z - current.z;
    if !(distance_squared2(dx, dz) > 1e-12) {
        return 0.0;
    }
    let d = fast_sin_cos(to_current);
    let side = dx * d.cos + dz * -d.sin;
    if side > 1e-8 {
        return -1.0;
    }
    if side < -1e-8 {
        return 1.0;
    }
    let turn = yaw_pole_signed_delta(to_current, yaw_pole_toward(current.x, current.z, next.x, next.z));
    if turn.abs() < 0.12 {
        return 0.0;
    }
    if turn > 0.0 { 1.0 } else { -1.0 }
}

fn sec_to_ticks(sec: f64) -> f64 {
    max(1.0, round(sec * TICK_HZ))
}

fn roll_uniform(rng: &mut BotRng, lo: f64, hi: f64) -> f64 {
    let u = rng.next();
    lerp(lo, hi, if u.is_finite() { clamp01(u) } else { 0.5 })
}

fn roll_hold_ticks(dir: StrafeDir, outside: f64, rng: &mut BotRng) -> f64 {
    if dir == StrafeDir::None {
        return sec_to_ticks(roll_uniform(rng, DEAD_SEC_MIN, DEAD_SEC_MAX));
    }
    let mut sec = roll_uniform(rng, HOLD_SEC_MIN, HOLD_SEC_MAX);
    if outside != 0.0 {
        let dir_sign = if dir == StrafeDir::Left { -1.0 } else { 1.0 };
        if dir_sign == sign(outside) {
            sec *= OUTSIDE_HOLD_MULT;
        }
    }
    sec_to_ticks(sec)
}

fn dead_chance(p: f64) -> f64 {
    let p = clamp01(p);
    if p <= 0.0 {
        return 1.0;
    }
    max(1.0 - p, DEAD_FLOOR)
}

/// `preferred`: None ⇔ TS undefined; Some(dir) ⇔ nudge dir.
fn step_phase(
    bag: &mut BotBrainState,
    personality: f64,
    outside: f64,
    sim_delta: f64,
    rng: &mut BotRng,
    preferred: Option<StrafeDir>,
    suppress: bool,
) -> StrafeDir {
    let p = clamp01(personality);
    let sim_delta = if sim_delta.is_finite() && sim_delta > 0.0 { sim_delta } else { 1.0 };
    if suppress || p <= 0.0 {
        bag.path_strafe_dir = "none";
        bag.path_strafe_ticks_left = 0.0;
        return StrafeDir::None;
    }
    let ticks_left = if bag.path_strafe_ticks_left.is_finite() { bag.path_strafe_ticks_left } else { 0.0 };
    let dir = match bag.path_strafe_dir {
        "left" => StrafeDir::Left,
        "right" => StrafeDir::Right,
        _ => StrafeDir::None,
    };
    if ticks_left > 0.0 {
        let next = ticks_left - sim_delta;
        if next > 0.0 {
            bag.path_strafe_ticks_left = next;
            bag.path_strafe_dir = dir_str(dir);
            return dir;
        }
    }
    if bag.path_strafe_first != "left" && bag.path_strafe_first != "right" {
        bag.path_strafe_first = if rng.next() < 0.5 { "left" } else { "right" };
    }
    let first = if bag.path_strafe_first == "right" { StrafeDir::Right } else { StrafeDir::Left };
    if dir != StrafeDir::None && preferred != Some(StrafeDir::None) && rng.next() < EXIT_P {
        let rest = sec_to_ticks(roll_uniform(rng, REST_SEC_MIN, REST_SEC_MAX));
        bag.path_strafe_dir = "none";
        bag.path_strafe_ticks_left = rest;
        return StrafeDir::None;
    }
    let next_dir = if preferred == Some(StrafeDir::None) || rng.next() < dead_chance(p) {
        StrafeDir::None
    } else if let Some(pd @ (StrafeDir::Left | StrafeDir::Right)) = preferred {
        pd
    } else if dir == StrafeDir::Left {
        StrafeDir::Right
    } else if dir == StrafeDir::Right {
        StrafeDir::Left
    } else {
        first
    };
    let hold = roll_hold_ticks(next_dir, outside, rng);
    bag.path_strafe_dir = dir_str(next_dir);
    bag.path_strafe_ticks_left = hold;
    next_dir
}

fn lateral_amount(dir: StrafeDir, personality: f64, open: f64, approach_t: f64) -> f64 {
    if dir == StrafeDir::None {
        return 0.0;
    }
    let mag = clamp01(personality) * clamp01(open) * clamp01(1.0 - clamp01(approach_t)) * clamp01(MAX_LATERAL);
    if !(mag > 0.0) {
        return 0.0;
    }
    if dir == StrafeDir::Left { -mag } else { mag }
}

pub fn move_yaw_from_approach_lateral(approach_yaw: f64, strafe_amount: f64, strafe_sign: f64) -> f64 {
    let amount = if strafe_amount.is_finite() && strafe_amount > 0.0 { strafe_amount } else { 0.0 };
    if !(amount > 0.0) || strafe_sign == 0.0 {
        return approach_yaw;
    }
    let s = if strafe_sign > 0.0 { 1.0 } else { -1.0 };
    let d = fast_sin_cos(approach_yaw);
    let (fx, fz, rx, rz) = (-d.sin, -d.cos, d.cos, -d.sin);
    let fwd_w = 1.0 - amount;
    let lat_w = amount * s;
    let mut mx = fx * fwd_w + rx * lat_w;
    let mut mz = fz * fwd_w + rz * lat_w;
    let len = distance2(mx, mz);
    if !(len > 1e-8) {
        return approach_yaw;
    }
    let inv = 1.0 / len;
    mx *= inv;
    mz *= inv;
    yaw_from_world_direction(mx, mz)
}

fn pick_door_center_bline(ctx: &ThinkCtx<'_>) -> Option<Vec2> {
    let view = ctx.view;
    let me = view.me;
    if !view.doors_open || view.map.mirror_mode == Some(MapMirrorMode::Zombots) {
        return None;
    }
    let (x, z, face) = (me.x, me.z, me.yaw);
    if !x.is_finite() || !z.is_finite() || !face.is_finite() {
        return None;
    }
    let max_dist = 5.0;
    let enemy = enemy_door_midpoint(&view.pole_map, pole_team(me.team))?;
    let d_sq = distance_squared2(enemy.x - x, enemy.z - z);
    if !(d_sq <= max_dist * max_dist) || !(d_sq > 1e-6 * 1e-6) {
        return None;
    }
    let bearing = yaw_toward_point(x, z, enemy.x, enemy.z)?;
    let commit = min(4.0, max_dist);
    if d_sq <= commit * commit {
        return Some(enemy);
    }
    if !yaw_in_half_angle(face, bearing, YAW_PLAYER_FOV_HALF_ANGLE) {
        return None;
    }
    Some(enemy)
}

pub fn run_path_heading_step(
    ctx: &ThinkCtx<'_>,
    prior: YawPoleNavDecision,
    bag: &mut BotBrainState,
    path_strafe: f64,
    nudge_strafe: f64,
    corner_round: f64,
    rng: &mut BotRng,
) -> HeadingDecision {
    let view = ctx.view;
    let me = view.me;
    let eff_path_strafe = if me.is_agent { 0.0 } else { path_strafe };
    let eff_corner_round = if me.is_agent { 0.0 } else { corner_round };
    let living: Vec<&Player> = view.players.iter().filter(|p| p.alive).collect();

    if prior.mode == NavMode::DoorCamp && prior.camp_arrived {
        let to_plant = yaw_toward(me.x, me.z, prior.goal.x, prior.goal.z);
        return HeadingDecision {
            mode: prior.mode,
            goal: prior.goal,
            camp_arrived: true,
            target: prior.target,
            next: None,
            raw_look: to_plant,
            move_yaw: to_plant,
            nudge_dir: NudgeDir::None,
        };
    }

    if let Some(center) = pick_door_center_bline(ctx) {
        let to_center = yaw_toward(me.x, me.z, center.x, center.z);
        bag.path_strafe_dir = "none";
        bag.path_strafe_ticks_left = 0.0;
        let move_yaw = body_avoid_move_yaw(me.x, me.z, to_center, &living, &me.id);
        return HeadingDecision {
            mode: prior.mode,
            goal: prior.goal,
            camp_arrived: prior.camp_arrived,
            target: Some(center),
            next: None,
            raw_look: to_center,
            move_yaw,
            nudge_dir: NudgeDir::None,
        };
    }

    let goal = prior.target.unwrap_or(prior.goal);
    let to_goal = yaw_toward(me.x, me.z, goal.x, goal.z);
    let mut raw_look = to_goal;
    let approach_yaw = to_goal;
    let mut corner_lateral = 0.0;
    if let (Some(t), Some(n)) = (prior.target, prior.next)
        && eff_corner_round > 0.0
        && let Some(corner) = compute_yaw_pole_corner_round(
            me.x,
            me.z,
            t,
            Some(n),
            CornerRoundOpts { max_strafe: Some(max_strafe_from_corner_round(eff_corner_round)), ..CornerRoundOpts::default() },
        )
    {
        raw_look = corner.look_yaw;
        corner_lateral = corner.strafe_amount * corner.strafe_sign;
    }

    let nudge = sample_nudge_strafe(view.map, me.team, me.x, me.z, raw_look);
    let active_strafe = if nudge.is_some() { nudge_strafe } else { eff_path_strafe };
    let c = view.collision;
    let suppress = should_suppress(c, me.x, me.z, approach_yaw, bag.half_wall_vault_ticks_left, bag.float_wall_duck_ticks_left);

    // stepPathStrafeMove
    let approach_t = match prior.target {
        Some(cur) if cur.x.is_finite() && cur.z.is_finite() => yaw_pole_corner_approach_t(
            distance2(cur.x - me.x, cur.z - me.z),
            YAW_POLE_CORNER_START_DIST,
            YAW_POLE_CORNER_END_DIST,
        ),
        _ => 0.0,
    };
    let outside = prior.target.map_or(0.0, |cur| outside_sign(me.x, me.z, cur, prior.next));
    let dir = step_phase(bag, active_strafe, outside, view.sim_delta(), rng, nudge, suppress);
    let open = open_space_scale(c, me.x, me.z, approach_yaw, dir);
    let phase_only = nudge.is_some();
    let active_dir = if phase_only && open < NUDGE_MIN_OPEN_SCALE { StrafeDir::None } else { dir };
    let path_lateral = if phase_only { 0.0 } else { lateral_amount(dir, active_strafe, open, approach_t) };
    let total = corner_lateral + path_lateral;
    let amount = total.abs();
    let s = if total == 0.0 { 0.0 } else if total > 0.0 { 1.0 } else { -1.0 };
    let step_move = if s == 0.0 { approach_yaw } else { move_yaw_from_approach_lateral(approach_yaw, amount, s) };

    let mut move_yaw = body_avoid_move_yaw(me.x, me.z, step_move, &living, &me.id);
    move_yaw = apply_stuck_hint(view.map, me.team, me.x, me.z, move_yaw);
    HeadingDecision {
        mode: prior.mode,
        goal: prior.goal,
        camp_arrived: prior.camp_arrived,
        target: prior.target,
        next: prior.next,
        raw_look,
        move_yaw,
        nudge_dir: if nudge.is_some() {
            match active_dir {
                StrafeDir::Left => NudgeDir::Left,
                StrafeDir::Right => NudgeDir::Right,
                StrafeDir::None => NudgeDir::None,
            }
        } else {
            NudgeDir::None
        },
    }
}
