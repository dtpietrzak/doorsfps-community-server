//! Port of `helpers/combat.ts` (LOS, aim points, hostility, ammo, work slots).
//! The combat LOS cache epoch is never enabled at runtime, so no cache here.

use crate::player::{Player, player_ammo_in_mag_for, player_spare_clips_for};
use doors_bot_protocol::{GlitchVisibility, SIM_TICKS_PER_BOT_TICK};
use doors_math::{HALF_PI, RAD_PER_DEG, distance3, fast_sin_cos, max, min};
use doors_sim::constants::{MOVE_CROUCH_EYE, MOVE_STAND_EYE};
use doors_sim::weapons::{WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN};
use doors_world::{MapCollision, Vec3};

pub const WEAPON_ORDER: [u16; 3] = [
    WEAPON_PISTOL as u16,
    WEAPON_RIFLE as u16,
    WEAPON_SHOTGUN as u16,
];
const PISTOL: u16 = WEAPON_PISTOL as u16;
const RIFLE: u16 = WEAPON_RIFLE as u16;
const SHOTGUN: u16 = WEAPON_SHOTGUN as u16;

pub fn are_hostile(a: &Player, b: &Player) -> bool {
    if a.id == b.id {
        return false;
    }
    if a.is_agent || b.is_agent {
        return a.is_agent != b.is_agent;
    }
    a.team != b.team
}

pub const BOT_CLOSE_SHOTGUN_RANGE: f64 = 10.0;
pub const BOT_LONG_RIFLE_RANGE: f64 = 20.0;
pub const BOT_WEAPON_RANGE_HYSTERESIS: f64 = 2.0;

const CLOSE_PREFERENCE: [u16; 3] = [SHOTGUN, PISTOL, RIFLE];
const MID_PREFERENCE: [u16; 3] = [PISTOL, RIFLE, SHOTGUN];
const LONG_PREFERENCE: [u16; 3] = [RIFLE, PISTOL, SHOTGUN];

pub fn bot_weapon_preference_for_range(lock_dist: f64, current_weapon_id: u16) -> [u16; 3] {
    let m = BOT_WEAPON_RANGE_HYSTERESIS;
    let close_edge = BOT_CLOSE_SHOTGUN_RANGE + if current_weapon_id == SHOTGUN { m } else { -m };
    let long_edge = BOT_LONG_RIFLE_RANGE + if current_weapon_id == RIFLE { -m } else { m };
    if lock_dist <= close_edge {
        return CLOSE_PREFERENCE;
    }
    if lock_dist >= long_edge {
        return LONG_PREFERENCE;
    }
    MID_PREFERENCE
}

/// `pickBotWeaponSwitch`; `lock_dist` None ⇔ TS undefined / non-finite.
pub fn pick_bot_weapon_switch(p: &Player, lock_dist: Option<f64>) -> Option<u16> {
    if p.unlimited_ammo {
        return None;
    }
    if let Some(lock_dist) = lock_dist.filter(|d| d.is_finite()) {
        for id in bot_weapon_preference_for_range(lock_dist, p.weapon_id) {
            if player_ammo_in_mag_for(p, id) > 0 {
                return if id == p.weapon_id { None } else { Some(id) };
            }
        }
        return None;
    }
    if p.ammo_in_mag > 0 {
        return None;
    }
    if p.weapon_id != RIFLE && player_ammo_in_mag_for(p, RIFLE) > 0 {
        return Some(RIFLE);
    }
    for id in WEAPON_ORDER {
        if id == p.weapon_id {
            continue;
        }
        if player_ammo_in_mag_for(p, id) > 0 {
            return Some(id);
        }
    }
    None
}

pub fn wants_bot_reload(p: &Player, idle: bool) -> bool {
    if p.unlimited_ammo || p.reloading || p.spare_clips <= 0 {
        return false;
    }
    if p.ammo_in_mag > 0 {
        return idle
            && p.weapon.shell_reload.is_some()
            && f64::from(p.ammo_in_mag) < f64::from(p.weapon.mag_size);
    }
    for id in WEAPON_ORDER {
        if id == p.weapon_id {
            continue;
        }
        if player_ammo_in_mag_for(p, id) > 0 {
            return false;
        }
    }
    true
}

pub fn is_unarmed_for_combat(p: &Player) -> bool {
    if p.unlimited_ammo {
        return false;
    }
    if p.ammo_in_mag > 0 || p.spare_clips > 0 {
        return false;
    }
    for id in WEAPON_ORDER {
        if player_ammo_in_mag_for(p, id) > 0 || player_spare_clips_for(p, id) > 0 {
            return false;
        }
    }
    true
}

pub fn feet_y(p: &Player) -> f64 {
    let eye_h = if p.crouch { MOVE_CROUCH_EYE } else { MOVE_STAND_EYE };
    p.y - eye_h
}

/// `hasLineOfSight` (no epoch cache).
pub fn has_line_of_sight(collision: &MapCollision, from: Vec3, to: Vec3) -> bool {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;
    let dist = distance3(dx, dy, dz);
    if dist < 0.05 {
        return true;
    }
    match collision.raycast_solid(from, Vec3::new(dx, dy, dz), dist) {
        None => true,
        Some(wall) => wall >= dist - 0.08,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatAimHeight {
    Head,
    Torso,
}

impl CombatAimHeight {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Torso => "torso",
        }
    }
}

pub fn pick_combat_aim_point(collision: &MapCollision, eye: Vec3, target: &Player) -> Option<Vec3> {
    pick_combat_aim_point_preferred(collision, eye, target, CombatAimHeight::Torso)
}

pub fn pick_combat_aim_point_preferred(
    collision: &MapCollision,
    eye: Vec3,
    target: &Player,
    prefer: CombatAimHeight,
) -> Option<Vec3> {
    let torso = aim_point_on_player(target);
    let head = aim_point_head(target);
    let (first, second) = match prefer {
        CombatAimHeight::Head => (head, torso),
        CombatAimHeight::Torso => (torso, head),
    };
    if has_line_of_sight(collision, eye, first) {
        return Some(first);
    }
    if has_line_of_sight(collision, eye, second) {
        return Some(second);
    }
    None
}

pub fn is_hidden_by_glitch(player: &Player) -> bool {
    player.glitch_state == GlitchVisibility::Hidden
}

/// `canSensePlayer`; `with_tick` ⇔ TS passed a numeric `tick`.
pub fn can_sense_player(collision: &MapCollision, me: &Player, other: &Player, with_tick: bool) -> bool {
    if !other.alive || other.id == me.id {
        return false;
    }
    if with_tick && is_hidden_by_glitch(other) {
        return false;
    }
    let eye = Vec3::new(me.x, me.y, me.z);
    pick_combat_aim_point(collision, eye, other).is_some()
}

pub fn aim_point_on_player(target: &Player) -> Vec3 {
    let fy = feet_y(target);
    let body_y = fy + if target.crouch { 0.55 } else { 1.1 };
    Vec3::new(target.x, body_y, target.z)
}

// shared/sim/aimPitchVisual.ts
const AIM_PITCH_LIMIT: f64 = HALF_PI - 0.01;
const BODY_AIM_PITCH_LIMIT: f64 = 20.0 * RAD_PER_DEG;
const SPINE_PIVOT_Y: f64 = 0.88;
const STAND_HEAD_CENTER_Y: f64 = 1.55;
const CROUCH_HEAD_CENTER_Y: f64 = 0.861_634_846_986_233_3;

/// `headHitOffsetFromFeet`.
pub fn head_hit_offset_from_feet(yaw: f64, pitch: f64, crouch: bool) -> Vec3 {
    let yaw = if yaw.is_finite() { yaw } else { 0.0 };
    let pitch = if pitch.is_finite() { pitch } else { 0.0 };
    let rest_y = if crouch { CROUCH_HEAD_CENTER_Y } else { STAND_HEAD_CENTER_Y };
    let stance_scale = rest_y / STAND_HEAD_CENTER_Y;
    let look = max(-AIM_PITCH_LIMIT, min(AIM_PITCH_LIMIT, pitch));
    let half = look * 0.5;
    let body = max(-BODY_AIM_PITCH_LIMIT, min(BODY_AIM_PITCH_LIMIT, half));
    let lever = STAND_HEAD_CENTER_Y - SPINE_PIVOT_Y;
    let b = fast_sin_cos(body);
    let y = fast_sin_cos(yaw);
    let local_y = stance_scale * (SPINE_PIVOT_Y + lever * b.cos);
    let local_back = lever * b.sin;
    Vec3::new(local_back * y.sin, local_y, local_back * y.cos)
}

pub fn aim_point_head(target: &Player) -> Vec3 {
    let fy = feet_y(target);
    let off = head_hit_offset_from_feet(target.yaw, target.pitch, target.crouch);
    Vec3::new(target.x + off.x, fy + off.y, target.z + off.z)
}

pub const BOT_FULL_LOS_EVERY_TICKS: f64 = 2.0;
pub const BOT_NAV_PROBE_EVERY_TICKS: f64 = 2.0;

/// `botWorkSlot`: 31-hash over UTF-16 code units, `|0` each step.
pub fn bot_work_slot(player_id: &str, n: f64) -> f64 {
    let modulus = max(1.0, n.floor());
    let mut h: i32 = 0;
    for unit in player_id.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(i32::from(unit));
    }
    (f64::from(h)).abs() % modulus
}

pub fn bot_cadence_work_tick(sim_tick: f64) -> f64 {
    let step = max(1.0, f64::from(SIM_TICKS_PER_BOT_TICK));
    (sim_tick / step).floor()
}

/// `shouldRunExpensiveNavProbes` with the default cadence.
pub fn should_run_expensive_nav_probes(
    half_wall_vault_ticks_left: f64,
    float_wall_duck_ticks_left: f64,
    stuck_w_elapsed: f64,
    stuck_w_turn_ticks_left: f64,
    tick: f64,
    player_id: &str,
) -> bool {
    if half_wall_vault_ticks_left > 0.0 || float_wall_duck_ticks_left > 0.0 {
        return true;
    }
    if stuck_w_turn_ticks_left > 0.0 {
        return true;
    }
    if stuck_w_elapsed >= 3.0 {
        return true;
    }
    let n = max(1.0, BOT_NAV_PROBE_EVERY_TICKS.floor());
    bot_cadence_work_tick(tick) % n == bot_work_slot(player_id, n)
}
