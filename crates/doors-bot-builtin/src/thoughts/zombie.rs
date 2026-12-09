//! Port of `thoughts/zombie/{latch,look,melee,target,separate}.ts`.
//! Window nav (`window.ts`) lives in `zombie_window.rs`.

use super::ms_to_ticks;
use crate::combat::{aim_point_on_player, is_hidden_by_glitch};
use crate::nav::{pitch_toward, yaw_toward};
use crate::player::Player;
use crate::state::{BotBrainState, is_set_number};
use doors_math::{abs, angle_delta, distance_squared2, fast_sin_cos, fast_sqrt, radians};
use doors_world::Vec2;

/// `ZOMBOTS_TUNING.zombie.meleeRange`.
pub const ZOMBIE_MELEE_RANGE: f64 = 0.7;
/// `MELEE_COOLDOWN_MS` (pistol melee cooldown).
pub const MELEE_COOLDOWN_MS: f64 = 700.0;
pub const ZOMBIE_TARGET_SWITCH_MARGIN: f64 = 1.5;
pub const ZOMBIE_SEPARATION_RADIUS: f64 = 1.25;
pub const ZOMBIE_STANDOFF: f64 = ZOMBIE_MELEE_RANGE * 0.6;
pub const ZOMBIE_YIELD_RADIUS: f64 = 0.9;

pub fn zombie_melee_yaw_tolerance() -> f64 {
    radians(30.0)
}

// ── latch.ts ───────────────────────────────────────────────────────────────

pub fn remember_zombie_target(state: &mut BotBrainState, target: Option<&Player>) {
    match target {
        Some(t) => {
            state.target_enemy_id = t.id.clone();
            state.target_enemy_sample_x = t.x;
            state.target_enemy_sample_z = t.z;
        }
        None => state.target_enemy_id.clear(),
    }
}

pub fn zombie_last_known(state: &BotBrainState) -> Option<Vec2> {
    if !is_set_number(state.target_enemy_sample_x) || !is_set_number(state.target_enemy_sample_z) {
        return None;
    }
    Some(Vec2::new(state.target_enemy_sample_x, state.target_enemy_sample_z))
}

pub fn arm_melee_cooldown(state: &mut BotBrainState, tick: f64) {
    if !tick.is_finite() {
        return;
    }
    state.reaction_ready_at_tick = tick + ms_to_ticks(MELEE_COOLDOWN_MS);
}

// ── look.ts ────────────────────────────────────────────────────────────────

pub fn zombie_look_at(me: &Player, target: &Player) -> (f64, f64) {
    let chest = aim_point_on_player(target);
    (
        yaw_toward(me.x, me.z, target.x, target.z),
        pitch_toward(me.x, me.y, me.z, chest.x, chest.y, chest.z),
    )
}

// ── melee.ts ───────────────────────────────────────────────────────────────

pub fn zombie_melee_lunge(me: &Player, target: &Player, tick: f64, ready_at_tick: f64) -> bool {
    let reach = ZOMBIE_MELEE_RANGE;
    if distance_squared2(me.x - target.x, me.z - target.z) > reach * reach {
        return false;
    }
    let bearing = yaw_toward(me.x, me.z, target.x, target.z);
    if abs(angle_delta(bearing, me.yaw)) > zombie_melee_yaw_tolerance() {
        return false;
    }
    !(is_set_number(ready_at_tick) && tick < ready_at_tick)
}

// ── target.ts ──────────────────────────────────────────────────────────────

pub fn is_zombie_prey(self_id: &str, p: &Player) -> bool {
    p.id != self_id
        && p.alive
        && !p.is_bot
        && !p.is_agent
        && !p.is_downed
        && !is_hidden_by_glitch(p)
        && p.x.is_finite()
        && p.z.is_finite()
}

pub fn pick_zombie_target<'a>(me: &Player, players: &'a [Player], current_id: &str) -> Option<&'a Player> {
    let mut best: Option<&Player> = None;
    let mut best_d2 = 0.0;
    let mut current: Option<&Player> = None;
    for p in players {
        if !is_zombie_prey(&me.id, p) {
            continue;
        }
        let d2 = distance_squared2(p.x - me.x, p.z - me.z);
        if !current_id.is_empty() && p.id == current_id {
            current = Some(p);
        }
        let better = match best {
            None => true,
            Some(b) => d2 < best_d2 || (d2 == best_d2 && p.id < b.id),
        };
        if better {
            best = Some(p);
            best_d2 = d2;
        }
    }
    let Some(cur) = current else { return best };
    let Some(b) = best else { return Some(cur) };
    if b.id == cur.id {
        return Some(cur);
    }
    let current_d2 = distance_squared2(cur.x - me.x, cur.z - me.z);
    let m = ZOMBIE_TARGET_SWITCH_MARGIN;
    let expanded = best_d2 + m * m + 2.0 * m * fast_sqrt(best_d2);
    if expanded < current_d2 { Some(b) } else { Some(cur) }
}

// ── separate.ts ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeparationSide {
    Left,
    Right,
    None,
}

pub fn zombie_separation_strafe(me: &Player, yaw: f64, players: &[Player]) -> SeparationSide {
    if !yaw.is_finite() || !me.x.is_finite() || !me.z.is_finite() {
        return SeparationSide::None;
    }
    let look = fast_sin_cos(yaw);
    let right_x = look.cos;
    let right_z = -look.sin;
    let radius2 = ZOMBIE_SEPARATION_RADIUS * ZOMBIE_SEPARATION_RADIUS;
    let mut right_accum = 0.0;
    for other in players {
        if other.id == me.id || !other.alive || !other.is_bot {
            continue;
        }
        if !other.x.is_finite() || !other.z.is_finite() {
            continue;
        }
        let away_x = me.x - other.x;
        let away_z = me.z - other.z;
        let d2 = distance_squared2(away_x, away_z);
        if d2 > radius2 {
            continue;
        }
        if d2 <= 1e-8 {
            right_accum += if me.id < other.id { 1.0 } else { -1.0 };
            continue;
        }
        let lateral = away_x * right_x + away_z * right_z;
        right_accum += lateral * (radius2 - d2);
    }
    if right_accum > 0.0 {
        SeparationSide::Right
    } else if right_accum < 0.0 {
        SeparationSide::Left
    } else {
        SeparationSide::None
    }
}

pub fn zombie_holds_forward(me: &Player, target: Vec2, players: &[Player]) -> bool {
    let to_x = target.x - me.x;
    let to_z = target.z - me.z;
    let self_d2 = distance_squared2(to_x, to_z);
    if !self_d2.is_finite() {
        return false;
    }
    if self_d2 <= ZOMBIE_STANDOFF * ZOMBIE_STANDOFF {
        return true;
    }
    let yield2 = ZOMBIE_YIELD_RADIUS * ZOMBIE_YIELD_RADIUS;
    for other in players {
        if other.id == me.id || !other.alive || !other.is_bot {
            continue;
        }
        let dx = other.x - me.x;
        let dz = other.z - me.z;
        let d2 = distance_squared2(dx, dz);
        if !(d2 <= yield2) {
            continue;
        }
        if dx * to_x + dz * to_z <= 0.0 {
            continue;
        }
        let other_d2 = distance_squared2(target.x - other.x, target.z - other.z);
        if other_d2 < self_d2 || (other_d2 == self_d2 && other.id < me.id) {
            return true;
        }
    }
    false
}
