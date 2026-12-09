//! Port of `server-community/shared/world/yawPole.ts`: shared yaw-pole target
//! selection (client blue guide + bot brain). Bit-for-bit with TS: same float
//! op order, stable sorts, insertion-ordered key maps.

use crate::map::{EdgeId, MapBounds, TeamSide, Vec2};
use crate::ordered_map::OrderedF64Map;
use crate::wall_corners::{
    YAW_DOOR_FOV_HALF_ANGLE, YAW_MOVEMENT_FOV_HALF_ANGLE, YAW_PLAYER_FOV_HALF_ANGLE,
    YAW_POLE_SKIP_RADIUS, compute_door_yaw_dots, door_line_segment, js_int_string,
    resolve_stored_wall_corners,
};
use doors_math::{
    HALF_PI, PI, TWO_PI, abs, clamp01, distance2, distance_squared2, fast_atan2, fast_sin_cos,
    max, min, round,
};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

const YAW_DIR_EPS_SQ: f64 = 1e-6 * 1e-6;

pub const YAW_BELLY_FROM_FEET_STAND: f64 = 1.0;
pub const YAW_BELLY_FROM_FEET_CROUCH: f64 = 0.55;
pub const YAW_POLE_LOS_RANGE_INSET: f64 = 0.15;
pub const YAW_POLE_DOOR_FOV_SCORE: f64 = 10.0;
pub const YAW_POLE_PLAYER_FOV_CENTER: f64 = 10.0;
pub const YAW_POLE_PLAYER_FOV_EDGE: f64 = 0.0;
pub const YAW_POLE_MOVEMENT_FOV_CENTER: f64 = 10.0;
pub const YAW_POLE_MOVEMENT_FOV_EDGE: f64 = 5.0;
pub const YAW_POLE_PROXIMITY_CLOSEST: f64 = 8.0;
pub const YAW_POLE_PROXIMITY_SECOND: f64 = 5.0;
pub const YAW_POLE_DOOR_DIST_MAX: f64 = 10.0;
pub const PATH_OWN_DOOR_POLE_EXCLUDE: f64 = 5.0;
pub const YAW_POLE_MAP_CENTER_MAX: f64 = 5.0;
pub const YAW_POLE_NOISE_MIN: f64 = -10.0;
pub const YAW_POLE_NOISE_MAX: f64 = 10.0;
pub const HUNT_DOOR_BIAS_FLIP_RADIUS: f64 = 8.0;
pub const HUNT_YAW_POLE_NOISE_MIN: f64 = -15.0;
pub const HUNT_YAW_POLE_NOISE_MAX: f64 = 15.0;
pub const HUNT_DOOR_DIST_MAX: f64 = 18.0;
pub const HUNT_DOOR_FOV_HALF_ANGLE: f64 = HALF_PI;
pub const HUNT_YAW_POLE_DOOR_FOV_SCORE: f64 = 20.0;
pub const HUNT_YAW_POLE_MAP_CENTER_MAX: f64 = 4.0;
pub const HUNT_YAW_POLE_PLAYER_FOV_CENTER: f64 = 6.0;
pub const HUNT_YAW_POLE_MOVEMENT_FOV_CENTER: f64 = 4.0;
pub const HUNT_YAW_POLE_MOVEMENT_FOV_EDGE: f64 = 0.0;
pub const YAW_POLE_HUMAN_HEAT_MAX: f64 = 8.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct YawPoleScoreWeights {
    pub door_fov: f64,
    pub player_fov_center: f64,
    pub player_fov_edge: f64,
    pub movement_fov_center: f64,
    pub movement_fov_edge: f64,
    pub proximity_closest: f64,
    pub proximity_second: f64,
    pub door_dist_max: f64,
    pub map_center_max: f64,
    pub door_fov_half_angle: f64,
    pub player_fov_half_angle: f64,
    pub movement_fov_half_angle: f64,
    pub human_heat_max: f64,
}

pub const DEFAULT_YAW_POLE_WEIGHTS: YawPoleScoreWeights = YawPoleScoreWeights {
    door_fov: YAW_POLE_DOOR_FOV_SCORE,
    player_fov_center: YAW_POLE_PLAYER_FOV_CENTER,
    player_fov_edge: YAW_POLE_PLAYER_FOV_EDGE,
    movement_fov_center: YAW_POLE_MOVEMENT_FOV_CENTER,
    movement_fov_edge: YAW_POLE_MOVEMENT_FOV_EDGE,
    proximity_closest: YAW_POLE_PROXIMITY_CLOSEST,
    proximity_second: YAW_POLE_PROXIMITY_SECOND,
    door_dist_max: YAW_POLE_DOOR_DIST_MAX,
    map_center_max: YAW_POLE_MAP_CENTER_MAX,
    door_fov_half_angle: YAW_DOOR_FOV_HALF_ANGLE,
    player_fov_half_angle: YAW_PLAYER_FOV_HALF_ANGLE,
    movement_fov_half_angle: YAW_MOVEMENT_FOV_HALF_ANGLE,
    human_heat_max: YAW_POLE_HUMAN_HEAT_MAX,
};

pub const HUNT_YAW_POLE_WEIGHTS: YawPoleScoreWeights = YawPoleScoreWeights {
    door_fov: HUNT_YAW_POLE_DOOR_FOV_SCORE,
    player_fov_center: HUNT_YAW_POLE_PLAYER_FOV_CENTER,
    player_fov_edge: YAW_POLE_PLAYER_FOV_EDGE,
    movement_fov_center: HUNT_YAW_POLE_MOVEMENT_FOV_CENTER,
    movement_fov_edge: HUNT_YAW_POLE_MOVEMENT_FOV_EDGE,
    proximity_closest: YAW_POLE_PROXIMITY_CLOSEST,
    proximity_second: YAW_POLE_PROXIMITY_SECOND,
    door_dist_max: HUNT_DOOR_DIST_MAX,
    map_center_max: HUNT_YAW_POLE_MAP_CENTER_MAX,
    door_fov_half_angle: HUNT_DOOR_FOV_HALF_ANGLE,
    player_fov_half_angle: YAW_PLAYER_FOV_HALF_ANGLE,
    movement_fov_half_angle: YAW_MOVEMENT_FOV_HALF_ANGLE,
    human_heat_max: YAW_POLE_HUMAN_HEAT_MAX,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YawPoleTeam {
    A,
    B,
}

/// Minimal map slice for pole split + door bearings.
#[derive(Debug, Clone, Copy)]
pub struct YawPoleMap<'a> {
    pub bounds: MapBounds,
    pub team_a: Option<TeamSide>,
    pub team_b: Option<TeamSide>,
    pub wall_corners: &'a [Vec2],
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct YawPoleScoreBreakdown {
    pub door_fov: f64,
    pub player_fov: f64,
    pub movement_fov: f64,
    pub proximity: f64,
    pub random: f64,
    pub door_dist: f64,
    pub map_center: f64,
    pub human_heat: f64,
    pub total: f64,
    pub base: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoredYawPole {
    pub pole: Vec2,
    pub score: YawPoleScoreBreakdown,
}

pub type BlocksLos<'a> = &'a dyn Fn(f64, f64, f64, f64) -> bool;
pub type WalkableTo<'a> = &'a dyn Fn(f64, f64) -> bool;

#[derive(Clone, Copy)]
pub struct PickYawPoleInput<'a> {
    pub x: f64,
    pub z: f64,
    pub yaw: f64,
    /// `None` ⇔ TS null / undefined / non-finite.
    pub move_yaw: Option<f64>,
    pub team: YawPoleTeam,
    pub map: YawPoleMap<'a>,
    pub wall_poles: &'a [Vec2],
    pub enemy_door_poles: &'a [Vec2],
    pub blocks_los: Option<BlocksLos<'a>>,
    pub pole_noise: Option<&'a OrderedF64Map>,
    pub goal_point: Option<Vec2>,
    pub door_dist_point: Option<Vec2>,
    /// TS default true.
    pub hard_prioritize_door_poles: bool,
    pub walkable_to: Option<WalkableTo<'a>>,
    pub exclude_near_own_door_dist: Option<f64>,
    pub weights: YawPoleScoreWeights,
    /// Record variant: banned while remaining > 0.
    pub ignore_pole_keys: Option<&'a OrderedF64Map>,
    pub human_heat_by_pole: Option<&'a OrderedF64Map>,
}

pub fn yaw_pole_belly_y(crouch: bool, eye_y: Option<f64>, stand_eye: f64, crouch_eye: f64) -> f64 {
    let belly = if crouch {
        YAW_BELLY_FROM_FEET_CROUCH
    } else {
        YAW_BELLY_FROM_FEET_STAND
    };
    let eye_h = if crouch { crouch_eye } else { stand_eye };
    match eye_y {
        Some(y) if y.is_finite() => y - eye_h + belly,
        _ => belly,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct YawPoleLosQuery {
    pub dir_x: f64,
    pub dir_z: f64,
    pub range: f64,
}

pub fn yaw_pole_los_query(ox: f64, oz: f64, tx: f64, tz: f64) -> Option<YawPoleLosQuery> {
    let dx = tx - ox;
    let dz = tz - oz;
    let dist = distance2(dx, dz);
    let range = dist - YAW_POLE_LOS_RANGE_INSET;
    if range <= 1e-4 || range.is_nan() {
        return None;
    }
    let inv = 1.0 / dist;
    Some(YawPoleLosQuery {
        dir_x: dx * inv,
        dir_z: dz * inv,
        range,
    })
}

pub fn yaw_pole_key_ignored(ignore: Option<&OrderedF64Map>, key: &str) -> bool {
    let Some(ignore) = ignore else { return false };
    matches!(ignore.get(key), Some(rem) if rem.is_finite() && rem > 0.0)
}

pub fn yaw_pole_key(x: f64, z: f64) -> String {
    format!(
        "{},{}",
        js_int_string(round(x * 1e4)),
        js_int_string(round(z * 1e4))
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct SplitYawPoles {
    pub wall_poles: Vec<Vec2>,
    pub door_poles_a: Vec<Vec2>,
    pub door_poles_b: Vec<Vec2>,
}

/// `splitYawPoles` over already-resolved corners. TS recomputes empty corners
/// here; the bot engine resolves them at load (`recompute_wall_corners`), so an
/// empty list here means the walls yield none either way.
pub fn split_yaw_poles(map: &YawPoleMap<'_>) -> SplitYawPoles {
    let door_pts = match (map.team_a, map.team_b) {
        (Some(a), Some(b)) => compute_door_yaw_dots(map.bounds, a, b),
        _ => Vec::new(),
    };
    let door_poles_a: Vec<Vec2> = door_pts.iter().take(3).copied().collect();
    let door_poles_b: Vec<Vec2> = door_pts.iter().skip(3).take(3).copied().collect();
    let door_keys: HashSet<String> = door_pts.iter().map(|p| yaw_pole_key(p.x, p.z)).collect();
    let corners = resolve_stored_wall_corners(map.wall_corners, Some(map.bounds), None).unwrap_or_default();
    let wall_poles = corners
        .into_iter()
        .filter(|p| p.x.is_finite() && p.z.is_finite())
        .filter(|p| !door_keys.contains(&yaw_pole_key(p.x, p.z)))
        .collect();
    SplitYawPoles {
        wall_poles,
        door_poles_a,
        door_poles_b,
    }
}

pub fn poles_for_team(map: &YawPoleMap<'_>, team: YawPoleTeam) -> (Vec<Vec2>, Vec<Vec2>) {
    let s = split_yaw_poles(map);
    let enemy = match team {
        YawPoleTeam::A => s.door_poles_b,
        YawPoleTeam::B => s.door_poles_a,
    };
    (s.wall_poles, enemy)
}

/// `!(d2 > eps)` also rejects NaN, like TS.
pub fn yaw_toward_point(x: f64, z: f64, tx: f64, tz: f64) -> Option<f64> {
    let dx = tx - x;
    let dz = tz - z;
    if !(distance_squared2(dx, dz) > YAW_DIR_EPS_SQ) {
        return None;
    }
    Some(fast_atan2(-dx, -dz))
}

pub fn yaw_toward_enemy_door(map: &YawPoleMap<'_>, team: YawPoleTeam, x: f64, z: f64) -> Option<f64> {
    let mid = enemy_door_midpoint(map, team)?;
    yaw_toward_point(x, z, mid.x, mid.z)
}

pub fn resolve_goal_yaw(
    x: f64,
    z: f64,
    team: YawPoleTeam,
    map: &YawPoleMap<'_>,
    goal_point: Option<Vec2>,
) -> Option<f64> {
    if let Some(g) = goal_point
        && g.x.is_finite()
        && g.z.is_finite()
    {
        return yaw_toward_point(x, z, g.x, g.z);
    }
    yaw_toward_enemy_door(map, team, x, z)
}

pub fn yaw_in_half_angle(yaw: f64, center: f64, half_angle: f64) -> bool {
    yaw_abs_delta(yaw, center) <= half_angle + 1e-9
}

pub fn yaw_abs_delta(a: f64, b: f64) -> f64 {
    let mut d = a - b;
    while d > PI {
        d -= TWO_PI;
    }
    while d < -PI {
        d += TWO_PI;
    }
    abs(d)
}

pub fn continuous_fov_pole_score(
    center_yaw: f64,
    pole_bearing_yaw: f64,
    half_angle: f64,
    center_score: f64,
    edge_score: f64,
) -> f64 {
    if !(half_angle > 0.0) {
        return 0.0;
    }
    let delta = yaw_abs_delta(center_yaw, pole_bearing_yaw);
    if delta > half_angle + 1e-9 {
        return 0.0;
    }
    let t = delta / half_angle;
    center_score - t * (center_score - edge_score)
}

pub fn player_fov_pole_score(facing_yaw: f64, pole_bearing_yaw: f64, half_angle: f64) -> f64 {
    continuous_fov_pole_score(
        facing_yaw,
        pole_bearing_yaw,
        half_angle,
        YAW_POLE_PLAYER_FOV_CENTER,
        YAW_POLE_PLAYER_FOV_EDGE,
    )
}

pub fn movement_fov_pole_score(move_yaw: f64, pole_bearing_yaw: f64, half_angle: f64) -> f64 {
    continuous_fov_pole_score(
        move_yaw,
        pole_bearing_yaw,
        half_angle,
        YAW_POLE_MOVEMENT_FOV_CENTER,
        YAW_POLE_MOVEMENT_FOV_EDGE,
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MoveKeys {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
}

pub fn wish_move_yaw(look_yaw: f64, keys: MoveKeys) -> Option<f64> {
    let sc = fast_sin_cos(look_yaw);
    let (sin, cos) = (sc.sin, sc.cos);
    let mut mx = 0.0;
    let mut mz = 0.0;
    if keys.forward {
        mx -= sin;
        mz -= cos;
    }
    if keys.backward {
        mx += sin;
        mz += cos;
    }
    if keys.left {
        mx -= cos;
        mz += sin;
    }
    if keys.right {
        mx += cos;
        mz -= sin;
    }
    if !(distance_squared2(mx, mz) > YAW_DIR_EPS_SQ) {
        return None;
    }
    Some(fast_atan2(-mx, -mz))
}

pub fn yaw_from_world_dir(dx: f64, dz: f64) -> Option<f64> {
    if !(distance_squared2(dx, dz) > YAW_DIR_EPS_SQ) {
        return None;
    }
    Some(fast_atan2(-dx, -dz))
}

fn side_mid(bounds: MapBounds, side: TeamSide) -> Vec2 {
    let [d0, d1] = door_line_segment(bounds, side);
    Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5)
}

pub fn enemy_door_midpoint(map: &YawPoleMap<'_>, team: YawPoleTeam) -> Option<Vec2> {
    let side = match team {
        YawPoleTeam::A => map.team_b,
        YawPoleTeam::B => map.team_a,
    }?;
    Some(side_mid(map.bounds, side))
}

pub fn own_door_midpoint(map: &YawPoleMap<'_>, team: YawPoleTeam) -> Option<Vec2> {
    let side = match team {
        YawPoleTeam::A => map.team_a,
        YawPoleTeam::B => map.team_b,
    }?;
    Some(side_mid(map.bounds, side))
}

pub fn center_enemy_door_pole(poles: &[Vec2], mid: Option<Vec2>) -> Option<Vec2> {
    let mut best = None;
    let mut best_d2 = f64::INFINITY;
    let mx = mid.filter(|m| m.x.is_finite()).map(|m| m.x);
    let mz = mid.filter(|m| m.z.is_finite()).map(|m| m.z);
    let mut cx = 0.0;
    let mut cz = 0.0;
    let mut n = 0.0;
    for p in poles {
        if !p.x.is_finite() || !p.z.is_finite() {
            continue;
        }
        cx += p.x;
        cz += p.z;
        n += 1.0;
    }
    let tx = mx.unwrap_or(if n > 0.0 { cx / n } else { 0.0 });
    let tz = mz.unwrap_or(if n > 0.0 { cz / n } else { 0.0 });
    for p in poles {
        if !p.x.is_finite() || !p.z.is_finite() {
            continue;
        }
        let d2 = (p.x - tx).powi(2) + (p.z - tz).powi(2);
        if d2 < best_d2 {
            best_d2 = d2;
            best = Some(*p);
        }
    }
    best
}

pub fn yaw_pole_map_center(map: &YawPoleMap<'_>) -> Vec2 {
    let b = map.bounds;
    Vec2::new((b.min_x + b.max_x) * 0.5, (b.min_z + b.max_z) * 0.5)
}

/// true ⇔ "z" axis.
pub fn lateral_map_axis_is_z(map: &YawPoleMap<'_>, team: YawPoleTeam) -> bool {
    let (enemy, own) = match team {
        YawPoleTeam::A => (map.team_b, map.team_a),
        YawPoleTeam::B => (map.team_a, map.team_b),
    };
    let edge = enemy.map(|s| s.edge).or(own.map(|s| s.edge));
    matches!(edge, Some(EdgeId::East | EdgeId::West))
}

pub fn yaw_pole_map_center_score(
    map: &YawPoleMap<'_>,
    team: YawPoleTeam,
    pole: Vec2,
    max_score: f64,
) -> f64 {
    let z_axis = lateral_map_axis_is_z(map, team);
    let b = map.bounds;
    let (lo, hi, lat) = if z_axis {
        (b.min_z, b.max_z, pole.z)
    } else {
        (b.min_x, b.max_x, pole.x)
    };
    let mid = (lo + hi) * 0.5;
    let half_span = (hi - lo) * 0.5;
    if !(half_span > 1e-9) {
        return max_score;
    }
    let t = min(1.0, abs(lat - mid) / half_span);
    max_score * (1.0 - t)
}

/// Pole key → door-distance score. Later duplicate keys overwrite (JS Map).
pub fn yaw_pole_door_dist_scores(
    map: &YawPoleMap<'_>,
    team: YawPoleTeam,
    wall_poles: &[Vec2],
    mid: Option<Vec2>,
    max_score: Option<f64>,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    let max_score = max_score
        .filter(|v| v.is_finite())
        .unwrap_or(YAW_POLE_DOOR_DIST_MAX);
    let mid = mid
        .filter(|m| m.x.is_finite() && m.z.is_finite())
        .or_else(|| enemy_door_midpoint(map, team));
    let Some(mid) = mid.filter(|_| !wall_poles.is_empty()) else {
        for p in wall_poles {
            out.insert(yaw_pole_key(p.x, p.z), 0.0);
        }
        return out;
    };
    let mut dists = Vec::with_capacity(wall_poles.len());
    let mut d_min = f64::INFINITY;
    let mut d_max = f64::NEG_INFINITY;
    for p in wall_poles {
        let d = distance2(p.x - mid.x, p.z - mid.z);
        dists.push((yaw_pole_key(p.x, p.z), d));
        if d < d_min {
            d_min = d;
        }
        if d > d_max {
            d_max = d;
        }
    }
    let span = d_max - d_min;
    for (key, d) in dists {
        let v = if !(span > 1e-9) {
            max_score
        } else {
            max_score * ((d_max - d) / span)
        };
        out.insert(key, v);
    }
    out
}

/// `buildYawPoleNoise`: one rng draw per pole, in pole order.
pub fn build_yaw_pole_noise(
    wall_poles: &[Vec2],
    rng: &mut dyn FnMut() -> f64,
    lo: Option<f64>,
    hi: Option<f64>,
) -> OrderedF64Map {
    let lo = lo.filter(|v| v.is_finite()).unwrap_or(YAW_POLE_NOISE_MIN);
    let hi = hi.filter(|v| v.is_finite()).unwrap_or(YAW_POLE_NOISE_MAX);
    let mut out = OrderedF64Map::new();
    let span = hi - lo;
    for p in wall_poles {
        let u = rng();
        let n = if u.is_finite() { u } else { 0.5 };
        out.set(&yaw_pole_key(p.x, p.z), lo + min(1.0, max(0.0, n)) * span);
    }
    out
}

fn lookup_noise(noise: Option<&OrderedF64Map>, key: &str) -> f64 {
    match noise.and_then(|n| n.get(key)) {
        Some(v) if v.is_finite() => v,
        _ => 0.0,
    }
}

fn lookup_human_heat(heat: Option<&OrderedF64Map>, key: &str) -> f64 {
    match heat.and_then(|h| h.get(key)) {
        Some(v) if v.is_finite() && v > 0.0 => min(1.0, v),
        _ => 0.0,
    }
}

/// JS comparator result → Ordering (NaN compares equal, like a 0 return).
fn js_cmp(v: f64) -> Ordering {
    if v < 0.0 {
        Ordering::Less
    } else if v > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

/// JS `a || b` chain over comparator numbers.
fn js_or(a: f64, b: impl FnOnce() -> f64) -> f64 {
    if a != 0.0 && !a.is_nan() { a } else { b() }
}

pub fn score_yaw_wall_poles(input: &PickYawPoleInput<'_>) -> Vec<ScoredYawPole> {
    let (x, z) = (input.x, input.z);
    let w = input.weights;
    let human_heat_max = if w.human_heat_max.is_finite() && w.human_heat_max > 0.0 {
        w.human_heat_max
    } else {
        0.0
    };
    let Some(door_yaw) = resolve_goal_yaw(x, z, input.team, &input.map, input.goal_point) else {
        return Vec::new();
    };
    let move_yaw = input.move_yaw.filter(|v| v.is_finite());
    let skip_r2 = YAW_POLE_SKIP_RADIUS * YAW_POLE_SKIP_RADIUS;
    let door_dist_by_key = yaw_pole_door_dist_scores(
        &input.map,
        input.team,
        input.wall_poles,
        input.door_dist_point,
        Some(w.door_dist_max),
    );

    struct Cand {
        pole: Vec2,
        d2: f64,
        door_fov: f64,
        player_fov: f64,
        movement_fov: f64,
        random: f64,
        door_dist: f64,
        map_center: f64,
    }

    let own_excl = input
        .exclude_near_own_door_dist
        .filter(|v| v.is_finite() && *v > 0.0);
    let own_mid = own_excl.and_then(|_| own_door_midpoint(&input.map, input.team));
    let own_excl_r2 = match (own_mid, own_excl) {
        (Some(_), Some(e)) => e * e,
        _ => 0.0,
    };

    let mut cands: Vec<Cand> = Vec::new();
    for c in input.wall_poles {
        let dx = c.x - x;
        let dz = c.z - z;
        let d2 = dx * dx + dz * dz;
        if d2 < skip_r2 {
            continue;
        }
        let key = yaw_pole_key(c.x, c.z);
        if yaw_pole_key_ignored(input.ignore_pole_keys, &key) {
            continue;
        }
        if let Some(om) = own_mid
            && own_excl_r2 > 0.0
        {
            let odx = c.x - om.x;
            let odz = c.z - om.z;
            if odx * odx + odz * odz < own_excl_r2 {
                continue;
            }
        }
        let to_yaw = fast_atan2(-dx, -dz);
        let in_door = yaw_in_half_angle(to_yaw, door_yaw, w.door_fov_half_angle);
        let player_fov = continuous_fov_pole_score(
            input.yaw,
            to_yaw,
            w.player_fov_half_angle,
            w.player_fov_center,
            w.player_fov_edge,
        );
        let movement_fov = match move_yaw {
            None => 0.0,
            Some(my) => continuous_fov_pole_score(
                my,
                to_yaw,
                w.movement_fov_half_angle,
                w.movement_fov_center,
                w.movement_fov_edge,
            ),
        };
        let in_player = player_fov > 0.0;
        let in_move = movement_fov > 0.0;
        if !in_door && !in_player && !in_move {
            continue;
        }
        if let Some(blocks) = input.blocks_los
            && d2 >= 1e-8
            && blocks(x, z, c.x, c.z)
        {
            continue;
        }
        cands.push(Cand {
            pole: *c,
            d2,
            door_fov: if in_door { w.door_fov } else { 0.0 },
            player_fov,
            movement_fov,
            random: lookup_noise(input.pole_noise, &key),
            door_dist: door_dist_by_key.get(&key).copied().unwrap_or(0.0),
            map_center: yaw_pole_map_center_score(&input.map, input.team, *c, w.map_center_max),
        });
    }

    cands.sort_by(|a, b| {
        js_cmp(js_or(a.d2 - b.d2, || {
            js_or(a.pole.x - b.pole.x, || a.pole.z - b.pole.z)
        }))
    });

    let mut scored: Vec<ScoredYawPole> = cands
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let proximity = match i {
                0 => w.proximity_closest,
                1 => w.proximity_second,
                _ => 0.0,
            };
            let human_heat = if human_heat_max > 0.0 {
                lookup_human_heat(input.human_heat_by_pole, &yaw_pole_key(c.pole.x, c.pole.z))
                    * human_heat_max
            } else {
                0.0
            };
            let base = c.door_fov
                + c.player_fov
                + c.movement_fov
                + proximity
                + c.door_dist
                + c.map_center
                + human_heat;
            ScoredYawPole {
                pole: c.pole,
                score: YawPoleScoreBreakdown {
                    door_fov: c.door_fov,
                    player_fov: c.player_fov,
                    movement_fov: c.movement_fov,
                    proximity,
                    random: c.random,
                    door_dist: c.door_dist,
                    map_center: c.map_center,
                    human_heat,
                    total: base + c.random,
                    base,
                },
            }
        })
        .collect();

    scored.sort_by(|a, b| {
        if b.score.total != a.score.total {
            return js_cmp(b.score.total - a.score.total);
        }
        let da = (a.pole.x - x).powi(2) + (a.pole.z - z).powi(2);
        let db = (b.pole.x - x).powi(2) + (b.pole.z - z).powi(2);
        if da != db {
            return js_cmp(da - db);
        }
        yaw_pole_key(a.pole.x, a.pole.z).cmp(&yaw_pole_key(b.pole.x, b.pole.z))
    });
    scored
}

pub fn pick_yaw_pole_target(input: &PickYawPoleInput<'_>) -> Option<Vec2> {
    let (x, z) = (input.x, input.z);
    resolve_goal_yaw(x, z, input.team, &input.map, input.goal_point)?;
    let skip_r2 = YAW_POLE_SKIP_RADIUS * YAW_POLE_SKIP_RADIUS;
    let blocked = |tx: f64, tz: f64, d2: f64| -> bool {
        match input.blocks_los {
            None => false,
            Some(_) if d2 < 1e-8 => false,
            Some(b) => b(x, z, tx, tz),
        }
    };
    if input.hard_prioritize_door_poles {
        let mid = enemy_door_midpoint(&input.map, input.team);
        if let Some(center) = center_enemy_door_pole(input.enemy_door_poles, mid) {
            let dx = center.x - x;
            let dz = center.z - z;
            let d2 = dx * dx + dz * dz;
            if d2 >= skip_r2
                && !blocked(center.x, center.z, d2)
                && !yaw_pole_key_ignored(input.ignore_pole_keys, &yaw_pole_key(center.x, center.z))
                && input.walkable_to.is_none_or(|f| f(center.x, center.z))
            {
                return Some(center);
            }
        }
    }
    score_yaw_wall_poles(input).first().map(|s| s.pole)
}

pub fn pick_next_yaw_pole_target(input: &PickYawPoleInput<'_>, current: Option<Vec2>) -> Option<Vec2> {
    let current = current.filter(|c| c.x.is_finite() && c.z.is_finite())?;
    let mut moved = *input;
    moved.x = current.x;
    moved.z = current.z;
    let next = pick_yaw_pole_target(&moved)?;
    if yaw_pole_key(next.x, next.z) == yaw_pole_key(current.x, current.z) {
        return None;
    }
    Some(next)
}

pub const YAW_POLE_CORNER_START_DIST: f64 = 7.0;
pub const YAW_POLE_CORNER_END_DIST: f64 = 1.5;
pub const YAW_POLE_CORNER_LOOK_BLEND: f64 = 1.0;
pub const YAW_POLE_CORNER_STRAFE_REF_ANGLE: f64 = HALF_PI;
pub const YAW_POLE_CORNER_MAX_STRAFE: f64 = 0.75;
pub const YAW_POLE_CORNER_OVER_STRAFE_MAX: f64 = 1.2;
pub const YAW_POLE_CORNER_MIN_TURN: f64 = 0.12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct YawPoleCornerRound {
    pub look_yaw: f64,
    pub move_yaw: f64,
    pub approach_t: f64,
    pub turn_signed: f64,
    pub strafe_sign: f64,
    pub strafe_amount: f64,
}

pub fn yaw_pole_signed_delta(from: f64, to: f64) -> f64 {
    let mut d = to - from;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d
}

pub fn yaw_pole_toward(from_x: f64, from_z: f64, to_x: f64, to_z: f64) -> f64 {
    fast_atan2(-(to_x - from_x), -(to_z - from_z))
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CornerRoundOpts {
    pub start_dist: Option<f64>,
    pub end_dist: Option<f64>,
    pub look_blend: Option<f64>,
    pub strafe_ref_angle: Option<f64>,
    pub max_strafe: Option<f64>,
    pub min_turn: Option<f64>,
}

pub fn compute_yaw_pole_corner_round(
    x: f64,
    z: f64,
    current: Vec2,
    next: Option<Vec2>,
    opts: CornerRoundOpts,
) -> Option<YawPoleCornerRound> {
    let next = next?;
    if !current.x.is_finite() || !current.z.is_finite() || !next.x.is_finite() || !next.z.is_finite() {
        return None;
    }
    let dx_cur = current.x - x;
    let dz_cur = current.z - z;
    let dist = distance2(dx_cur, dz_cur);
    if !(dist > 1e-6) {
        return None;
    }
    let dx_exit = next.x - current.x;
    let dz_exit = next.z - current.z;
    if !(distance_squared2(dx_exit, dz_exit) > YAW_DIR_EPS_SQ) {
        return None;
    }
    let to_current = yaw_pole_toward(x, z, current.x, current.z);
    let to_next = yaw_pole_toward(current.x, current.z, next.x, next.z);
    let turn_signed = yaw_pole_signed_delta(to_current, to_next);
    let min_turn = opts.min_turn.unwrap_or(YAW_POLE_CORNER_MIN_TURN);
    if abs(turn_signed) < min_turn {
        return None;
    }
    let mut start_dist = opts.start_dist.unwrap_or(YAW_POLE_CORNER_START_DIST);
    let end_dist = opts.end_dist.unwrap_or(YAW_POLE_CORNER_END_DIST);
    if !(start_dist > 0.0) {
        start_dist = YAW_POLE_CORNER_START_DIST;
    }
    let end_dist = max(YAW_POLE_SKIP_RADIUS * 0.5, min(end_dist, start_dist - 1e-3));
    let mut approach_t = if dist >= start_dist {
        0.0
    } else if dist <= end_dist {
        1.0
    } else {
        (start_dist - dist) / (start_dist - end_dist)
    };
    approach_t = approach_t * approach_t * (3.0 - 2.0 * approach_t);
    let look_blend = clamp01(opts.look_blend.unwrap_or(YAW_POLE_CORNER_LOOK_BLEND));
    let look_yaw = to_current + turn_signed * approach_t * look_blend;

    let sc = fast_sin_cos(to_current);
    let (sin, cos) = (sc.sin, sc.cos);
    let rx = cos;
    let rz = -sin;
    let side = dx_exit * rx + dz_exit * rz;
    let mut strafe_sign = 0.0;
    if side > 1e-8 {
        strafe_sign = -1.0;
    } else if side < -1e-8 {
        strafe_sign = 1.0;
    }
    if strafe_sign == 0.0 {
        strafe_sign = if turn_signed > 0.0 { 1.0 } else { -1.0 };
    }
    let ref_angle = max(1e-3, opts.strafe_ref_angle.unwrap_or(YAW_POLE_CORNER_STRAFE_REF_ANGLE));
    let max_strafe = clamp_over_strafe(opts.max_strafe.unwrap_or(YAW_POLE_CORNER_MAX_STRAFE));
    let angle_scale = min(1.0, abs(turn_signed) / ref_angle);
    let strafe_amount = approach_t * angle_scale * max_strafe;

    let fx = -sin;
    let fz = -cos;
    let fwd_w = 1.0 - strafe_amount;
    let lat_w = strafe_amount * strafe_sign;
    let mut mx = fx * fwd_w + rx * lat_w;
    let mut mz = fz * fwd_w + rz * lat_w;
    let m_len = distance2(mx, mz);
    if !(m_len > 1e-8) {
        mx = fx;
        mz = fz;
    } else {
        let inv = 1.0 / m_len;
        mx *= inv;
        mz *= inv;
    }
    Some(YawPoleCornerRound {
        look_yaw,
        move_yaw: fast_atan2(-mx, -mz),
        approach_t,
        turn_signed,
        strafe_sign,
        strafe_amount,
    })
}

fn clamp_over_strafe(v: f64) -> f64 {
    if !(v > 0.0) || !v.is_finite() {
        return 0.0;
    }
    if v > YAW_POLE_CORNER_OVER_STRAFE_MAX {
        return YAW_POLE_CORNER_OVER_STRAFE_MAX;
    }
    v
}

pub fn max_strafe_from_corner_round(corner_round: f64) -> f64 {
    if !(corner_round > 0.0) || !corner_round.is_finite() {
        return 0.0;
    }
    clamp_over_strafe(corner_round * YAW_POLE_CORNER_MAX_STRAFE)
}

pub fn yaw_pole_corner_approach_t(dist: f64, start_dist: f64, end_dist: f64) -> f64 {
    let mut start = start_dist;
    if !(start > 0.0) {
        start = YAW_POLE_CORNER_START_DIST;
    }
    let end = max(YAW_POLE_SKIP_RADIUS * 0.5, min(end_dist, start - 1e-3));
    if !(dist > 0.0) || !dist.is_finite() {
        return 1.0;
    }
    let t = if dist >= start {
        0.0
    } else if dist <= end {
        1.0
    } else {
        (start - dist) / (start - end)
    };
    t * t * (3.0 - 2.0 * t)
}

// --- Sticky lock + ping-pong memory ---------------------------------------

pub const YAW_POLE_COMMIT_HISTORY_LEN: usize = 3;
pub const YAW_POLE_PINGPONG_CLEARS_REQUIRED: f64 = 2.0;

pub fn is_yaw_pole_arrived(x: f64, z: f64, pole: Vec2, radius: f64) -> bool {
    let dx = pole.x - x;
    let dz = pole.z - z;
    dx * dx + dz * dz < radius * radius
}

pub fn is_yaw_pole_los_visible(x: f64, z: f64, pole: Vec2, blocks_los: Option<BlocksLos<'_>>) -> bool {
    let Some(blocks) = blocks_los else { return true };
    if !pole.x.is_finite() || !pole.z.is_finite() {
        return false;
    }
    let dx = pole.x - x;
    let dz = pole.z - z;
    if dx * dx + dz * dz < 1e-8 {
        return true;
    }
    !blocks(x, z, pole.x, pole.z)
}

/// `recordYawPoleCommit` on the bag's commit history + ignore map.
pub fn record_yaw_pole_commit(commit_keys: &mut Vec<String>, ignore: &mut OrderedF64Map, key: &str) {
    if key.is_empty() {
        return;
    }
    commit_keys.retain(|k| !k.is_empty());
    if commit_keys.last().is_some_and(|k| k == key) {
        return;
    }
    commit_keys.push(key.to_owned());
    while commit_keys.len() > YAW_POLE_COMMIT_HISTORY_LEN {
        commit_keys.remove(0);
    }
    if commit_keys.len() < YAW_POLE_COMMIT_HISTORY_LEN {
        return;
    }
    let n = commit_keys.len();
    let (a, b, c) = (&commit_keys[n - 3], &commit_keys[n - 2], &commit_keys[n - 1]);
    if a == c && a != b {
        let b = b.clone();
        ignore.set(&b, YAW_POLE_PINGPONG_CLEARS_REQUIRED);
    }
}

/// `recordYawPoleClear`: rebuilds the ignore map in iteration order.
pub fn record_yaw_pole_clear(ignore: &mut OrderedF64Map, arrived_key: &str) {
    let mut next = OrderedF64Map::new();
    for (banned, rem_raw) in ignore.iter() {
        let rem = if rem_raw.is_finite() { rem_raw } else { 0.0 };
        if !(rem > 0.0) {
            continue;
        }
        if banned == arrived_key {
            next.set(banned, rem);
            continue;
        }
        let left = rem - 1.0;
        if left > 0.0 {
            next.set(banned, left);
        }
    }
    *ignore = next;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StickyStep {
    pub target: Option<Vec2>,
    pub sticky: Option<Vec2>,
    pub unlocked: bool,
}

pub fn step_sticky_yaw_pole(
    x: f64,
    z: f64,
    sticky: Option<Vec2>,
    new_pick: Option<Vec2>,
    clear: bool,
    still_visible: bool,
) -> StickyStep {
    let mut sticky = sticky.filter(|s| s.x.is_finite() && s.z.is_finite());
    let mut unlocked = false;
    if let Some(s) = sticky
        && (clear || !still_visible || is_yaw_pole_arrived(x, z, s, YAW_POLE_SKIP_RADIUS))
    {
        sticky = None;
        unlocked = true;
    }
    if let Some(s) = sticky {
        return StickyStep {
            target: Some(s),
            sticky: Some(s),
            unlocked: false,
        };
    }
    StickyStep {
        target: new_pick,
        sticky: new_pick,
        unlocked,
    }
}
