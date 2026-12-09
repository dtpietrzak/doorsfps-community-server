//! Port of `thoughts/helpers/hints.ts` + `helpers/playerAvoid.ts` (body avoid).

use crate::nav::yaw_toward;
use crate::player::Player;
use crate::view::StrafeDir;
use doors_bot_protocol::BotTeam;
use doors_math::{PI, TWO_PI, clamp01, distance2, fast_sin_cos, min};
use doors_sim::player_clip::PLAYER_CLIP_RADIUS;
use doors_world::{BotHint, BotHintTeam, DoorsMap, Vec2};

pub const NUDGE_MAX_DIST: f64 = 5.0;
pub const NUDGE_CENTER_DEAD_BAND: f64 = 0.12;
pub const SPAWN_HINT_MAX_DIST: f64 = 6.0;
pub const STUCK_BLEND: f64 = 0.9;

fn hint_team(h: &BotHint) -> BotHintTeam {
    match h {
        BotHint::Spawn { team, .. }
        | BotHint::Nudge { team, .. }
        | BotHint::Camp { team, .. }
        | BotHint::Sprint { team, .. }
        | BotHint::Stuck { team, .. } => *team,
    }
}

fn team_hints(map: &DoorsMap, team: BotTeam) -> impl Iterator<Item = &BotHint> {
    let want = match team {
        BotTeam::A => BotHintTeam::A,
        BotTeam::B => BotHintTeam::B,
    };
    map.bot_hints.iter().filter(move |h| hint_team(h) == want)
}

pub fn mix_yaw(a: f64, b: f64, t: f64) -> f64 {
    if t <= 0.0 {
        return a;
    }
    if t >= 1.0 {
        return b;
    }
    let mut d = b - a;
    while d > PI {
        d -= TWO_PI;
    }
    while d < -PI {
        d += TWO_PI;
    }
    a + d * t
}

pub fn point_in_polygon(p: Vec2, poly: &[Vec2]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let pi = poly[i];
        let pj = poly[j];
        let intersect =
            (pi.z > p.z) != (pj.z > p.z) && p.x < ((pj.x - pi.x) * (p.z - pi.z)) / (pj.z - pi.z + 1e-12) + pi.x;
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Returns (dist, point).
pub fn dist_point_to_segment(p: Vec2, a: Vec2, b: Vec2) -> (f64, Vec2) {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let apx = p.x - a.x;
    let apz = p.z - a.z;
    let ab2 = abx * abx + abz * abz;
    if ab2 < 1e-9 {
        return (distance2(apx, apz), a);
    }
    let t = clamp01((apx * abx + apz * abz) / ab2);
    let q = Vec2::new(a.x + abx * t, a.z + abz * t);
    (distance2(p.x - q.x, p.z - q.z), q)
}

/// `sampleNudgeStrafe` → Some(dir) when a nudge line is in range.
pub fn sample_nudge_strafe(map: &DoorsMap, team: BotTeam, x: f64, z: f64, approach_yaw: f64) -> Option<StrafeDir> {
    let p = Vec2::new(x, z);
    let mut best: Option<(f64, Vec2)> = None;
    for h in team_hints(map, team) {
        let BotHint::Nudge { points, .. } = h else { continue };
        if points.len() < 2 {
            continue;
        }
        for i in 1..points.len() {
            let (dist, point) = dist_point_to_segment(p, points[i - 1], points[i]);
            if dist <= NUDGE_MAX_DIST && best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, point));
            }
        }
    }
    let (_, point) = best?;
    let dx = point.x - x;
    let dz = point.z - z;
    let d = fast_sin_cos(approach_yaw);
    let lateral = dx * d.cos - dz * d.sin;
    Some(if lateral.abs() <= NUDGE_CENTER_DEAD_BAND {
        StrafeDir::None
    } else if lateral > 0.0 {
        StrafeDir::Right
    } else {
        StrafeDir::Left
    })
}

/// `sampleBotHintInfluence` + `applyHintMoveYaw`.
pub fn apply_stuck_hint(map: &DoorsMap, team: BotTeam, x: f64, z: f64, natural_yaw: f64) -> f64 {
    let mut best = f64::INFINITY;
    let mut stuck_yaw = None;
    for h in team_hints(map, team) {
        if let BotHint::Stuck { center, radius, yaw, .. } = h {
            let d = distance2(x - center.x, z - center.z);
            if d <= *radius && d < best {
                best = d;
                stuck_yaw = Some(*yaw);
            }
        }
    }
    match stuck_yaw {
        Some(y) => mix_yaw(natural_yaw, y, STUCK_BLEND),
        None => natural_yaw,
    }
}

pub fn spawn_hint_yaw(map: &DoorsMap, team: BotTeam, x: f64, z: f64) -> Option<f64> {
    let p = Vec2::new(x, z);
    let mut best_dist = SPAWN_HINT_MAX_DIST;
    let mut best_yaw = None;
    for h in team_hints(map, team) {
        let BotHint::Spawn { a, b, .. } = h else { continue };
        let (dist, _) = dist_point_to_segment(p, *a, *b);
        let d = min(dist, distance2(x - a.x, z - a.z));
        if d < best_dist {
            best_dist = d;
            best_yaw = Some(yaw_toward(a.x, a.z, b.x, b.z));
        }
    }
    best_yaw
}

pub fn in_sprint_zone(map: &DoorsMap, team: BotTeam, x: f64, z: f64) -> bool {
    let p = Vec2::new(x, z);
    team_hints(map, team).any(|h| matches!(h, BotHint::Sprint { polygon, .. } if polygon.len() >= 3 && point_in_polygon(p, polygon)))
}

pub fn list_camp_hints(map: &DoorsMap, team: BotTeam) -> Vec<Vec2> {
    team_hints(map, team)
        .filter_map(|h| if let BotHint::Camp { p, .. } = h { Some(*p) } else { None })
        .collect()
}

pub fn player_avoid_dist() -> f64 {
    2.0 * PLAYER_CLIP_RADIUS + 0.56
}
pub const PLAYER_AVOID_YAW_MAX: f64 = 0.45;

/// `bodyAvoidMoveYaw` over living players (self skipped by id).
pub fn body_avoid_move_yaw(x: f64, z: f64, move_yaw: f64, others: &[&Player], self_id: &str) -> f64 {
    if !x.is_finite() || !z.is_finite() || !move_yaw.is_finite() {
        return move_yaw;
    }
    let max_dist = player_avoid_dist();
    if others.is_empty() {
        return move_yaw;
    }
    let d = fast_sin_cos(move_yaw);
    let fx = -d.sin;
    let fz = -d.cos;
    let mut found = false;
    let mut best_dist = max_dist;
    let mut best_cross = 0.0;
    for o in others {
        if !self_id.is_empty() && o.id == self_id {
            continue;
        }
        if !o.x.is_finite() || !o.z.is_finite() {
            continue;
        }
        let dx = o.x - x;
        let dz = o.z - z;
        let dist = distance2(dx, dz);
        if !(dist < best_dist) || dist < 1e-6 {
            continue;
        }
        if fx * dx + fz * dz <= 0.0 {
            continue;
        }
        found = true;
        best_dist = dist;
        best_cross = fx * dz - fz * dx;
    }
    if !found {
        return move_yaw;
    }
    let t = 1.0 - best_dist / max_dist;
    let mag = PLAYER_AVOID_YAW_MAX * clamp01(t);
    move_yaw + if best_cross >= 0.0 { mag } else { -mag }
}

/// `sampleBotHintInfluence(...).stuckYaw`: nearest covering stuck hint.
pub fn stuck_hint_yaw(map: &DoorsMap, team: BotTeam, x: f64, z: f64) -> Option<f64> {
    let mut best = f64::INFINITY;
    let mut out = None;
    for h in team_hints(map, team) {
        if let BotHint::Stuck { center, radius, yaw, .. } = h {
            let d = distance2(x - center.x, z - center.z);
            if d <= *radius && d < best {
                best = d;
                out = Some(*yaw);
            }
        }
    }
    out
}
