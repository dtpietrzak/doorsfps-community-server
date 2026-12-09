//! Aim assist for pool pawns with a player account, the
//! server-side twin of what a human's client does before it sends a shot:
//! `client/src/game/sim/aimAssist.ts`, same cone and aim points. The bot's
//! look stays where its brain put it; only the shot bends. Fill bots, agents,
//! raid bots and zombies get none.
//!
//! One difference: the client eases the shot onto the target (almost all the
//! way within 100 ms up close), this snaps it there.

use doors_sim::{
    EntityRole, PlayerHitVolumes, PlayerManager, direction_from_yaw_pitch, get_player_hit_volumes,
    get_weapon, hit_player_volumes,
};
use doors_world::Vec3;

/// An enemy counts when its aim point is within this many metres of the
/// crosshair line, as a half-angle clamped to the two below.
const CATCH_RADIUS: f64 = 3.0;
const MIN_CONE_DEG: f64 = 10.0;
const MAX_CONE_DEG: f64 = 45.0;
const MAX_RANGE: f64 = 150.0;
/// Body-axis fractions above the hips: the chest, then what to try when it is
/// behind cover (after the head).
const CHEST_UP: f64 = 0.5;
const FALLBACK_BODY_UP: [f64; 3] = [0.0, -0.45, -0.8];

struct Best {
    angle: f64,
    yaw: f64,
    pitch: f64,
}

/// The yaw and pitch a shot by `shooter_id`, looking along `yaw` / `pitch`,
/// should leave on. `view_tick` is the tick the bot saw the world at.
pub fn assisted_shot_aim(
    pm: &PlayerManager,
    shooter_id: &str,
    yaw: f64,
    pitch: f64,
    view_tick: u32,
) -> (f64, f64) {
    let raw = (yaw, pitch);
    let Some(me) = pm.get_player(shooter_id) else {
        return raw;
    };
    if me.role != EntityRole::Bot || !me.pool_account {
        return raw;
    }
    let eye = Vec3::new(me.move_state.x, me.move_state.y, me.move_state.z);
    let dir = direction_from_yaw_pitch(yaw, pitch);
    let reach = get_weapon(me.active_weapon).max_range;
    let wall = pm.collision.raycast_solid(eye, dir, reach).unwrap_or(reach);
    let targets: Vec<PlayerHitVolumes> = pm
        .players
        .iter()
        .filter(|t| t.id != me.id && t.alive && (t.team != me.team || t.role == EntityRole::Agent))
        .filter_map(|t| t.hit_pose_at(view_tick))
        .map(|pose| get_player_hit_volumes(&pose))
        .collect();
    // Already on someone: the shot goes where the bot aims, headshots included.
    if targets.iter().any(|v| hit_player_volumes(eye, dir, wall, v).is_some()) {
        return raw;
    }

    let mut best: Option<Best> = None;
    let mut consider = |point: Vec3| -> bool {
        let (dx, dy, dz) = (point.x - eye.x, point.y - eye.y, point.z - eye.z);
        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
        if !(0.5..=MAX_RANGE).contains(&dist) {
            return false;
        }
        let toward = Vec3::new(dx / dist, dy / dist, dz / dist);
        if pm.collision.raycast_solid(eye, toward, dist).is_some() {
            return false;
        }
        let to_yaw = (-dx).atan2(-dz);
        let to_pitch = (dy / dist).clamp(-1.0, 1.0).asin();
        let turn = (to_yaw - yaw).sin().atan2((to_yaw - yaw).cos());
        let angle = (turn * to_pitch.cos()).hypot(to_pitch - pitch);
        let cone = (CATCH_RADIUS / dist)
            .atan()
            .clamp(MIN_CONE_DEG.to_radians(), MAX_CONE_DEG.to_radians());
        if angle <= cone && best.as_ref().is_none_or(|b| angle < b.angle) {
            best = Some(Best { angle, yaw: to_yaw, pitch: to_pitch });
        }
        true
    };
    for v in &targets {
        let body = |up: f64| {
            Vec3::new(
                v.body.center.x + v.body.y_axis.x * up,
                v.body.center.y + v.body.y_axis.y * up,
                v.body.center.z + v.body.y_axis.z * up,
            )
        };
        // A visible chest is the only point for that target, in the cone or not.
        if !consider(body(CHEST_UP)) {
            consider(v.head.center);
            for up in FALLBACK_BODY_UP {
                consider(body(up));
            }
        }
    }
    best.map_or(raw, |b| (b.yaw, b.pitch))
}
