//! Port of `thoughts/click/*`: reaction, rate, aim box, settle, hit-chance gate,
//! plus the medium-range stop-and-shoot of range tactics.

use super::public_look::yaw_signed_delta;
use super::{ThinkCtx, ms_to_ticks};
use crate::config::RangeTactics;
use crate::combat::{CombatAimHeight, are_hostile, is_hidden_by_glitch, pick_combat_aim_point, pick_combat_aim_point_preferred};
use crate::nav::{pitch_toward, yaw_toward};
use crate::player::{Player, player_is_ability_active};
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::view::{PlayerInput, Ready};
use doors_math::{abs, clamp01, distance_squared2, max, min, radians, round};
use doors_world::yaw_pole::yaw_abs_delta;
use doors_world::Vec3;

const TICK_HZ: f64 = 60.0;

fn horiz_moving(i: &PlayerInput) -> bool {
    i.forward || i.backward || i.left || i.right
}

fn weapon_ready_for_shot(last: f64, tick: f64, cooldown_ms: f64, extra_ms: f64) -> bool {
    if !last.is_finite() {
        return true;
    }
    let extra = if extra_ms.is_finite() && extra_ms > 0.0 { extra_ms } else { 0.0 };
    let cd = if cooldown_ms.is_finite() && cooldown_ms > 0.0 { cooldown_ms } else { 0.0 };
    tick - last >= max(1.0, ms_to_ticks(cd + extra))
}

fn pursuit_trail_allowance(eye: Vec3, aim: Vec3, s: &BotBrainState, lag: f64) -> f64 {
    if !(lag > 0.0) {
        return 0.0;
    }
    let f = |v: f64| if v.is_finite() { v } else { 0.0 };
    let (vx, vy, vz) = (f(s.target_enemy_vx), f(s.target_enemy_vy), f(s.target_enemy_vz));
    if vx == 0.0 && vy == 0.0 && vz == 0.0 {
        return 0.0;
    }
    let (tx, ty, tz) = (aim.x - vx * lag, aim.y - vy * lag, aim.z - vz * lag);
    let d_yaw = yaw_abs_delta(yaw_toward(eye.x, eye.z, aim.x, aim.z), yaw_toward(eye.x, eye.z, tx, tz));
    let d_pitch = abs(pitch_toward(eye.x, eye.y, eye.z, aim.x, aim.y, aim.z) - pitch_toward(eye.x, eye.y, eye.z, tx, ty, tz));
    let trail = max(d_yaw, d_pitch);
    if trail.is_finite() { min(radians(4.0), trail) } else { 0.0 }
}

fn in_shoot_aim_box(eye: Vec3, cam_yaw: f64, cam_pitch: f64, aim: Vec3, half: f64) -> bool {
    let dx = aim.x - eye.x;
    let dy = aim.y - eye.y;
    let dz = aim.z - eye.z;
    if distance_squared2(dx, dz) < 1e-12 && abs(dy) < 1e-6 {
        return true;
    }
    let by = yaw_toward(eye.x, eye.z, aim.x, aim.z);
    let bp = pitch_toward(eye.x, eye.y, eye.z, aim.x, aim.y, aim.z);
    if yaw_abs_delta(by, cam_yaw) > half + 1e-9 {
        return false;
    }
    abs(bp - cam_pitch) <= half + 1e-9
}

#[allow(clippy::too_many_arguments)]
fn step_click(
    ctx: &ThinkCtx<'_>,
    yaw: f64,
    pitch: f64,
    pref: Option<&str>,
    half: f64,
    s: &BotBrainState,
    prefer: Option<CombatAimHeight>,
    lag: f64,
) -> bool {
    let view = ctx.view;
    let me = view.me;
    let c = view.collision;
    let eye = Vec3 { x: me.x, y: me.y, z: me.z };
    let pool: Vec<&Player> = match ctx.perception.as_ref() {
        Some(p) => p.sensed_hostiles.iter().map(|h| h.player).collect(),
        None => view.players.iter().collect(),
    };
    let ordered: Vec<&Player> = match pref {
        Some(id) => pool.iter().copied().filter(|p| p.id == id).chain(pool.iter().copied().filter(|p| p.id != id)).collect(),
        None => pool,
    };
    for other in ordered {
        if !other.alive || other.id == me.id || !are_hostile(me, other) || is_hidden_by_glitch(other) {
            continue;
        }
        let is_pref = pref == Some(other.id.as_str());
        let aim = match prefer.filter(|_| is_pref) {
            Some(h) => pick_combat_aim_point_preferred(c, eye, other, h),
            None => pick_combat_aim_point(c, eye, other),
        };
        let Some(aim) = aim else { continue };
        let box_half = if is_pref { half + pursuit_trail_allowance(eye, aim, s, lag) } else { half };
        if in_shoot_aim_box(eye, yaw, pitch, aim, box_half) {
            return true;
        }
    }
    false
}

pub struct ClickKnobs {
    pub shoot_aim_half_angle_rad: f64,
    pub reaction_base_ms: f64,
    pub reaction_variance_ms: f64,
    pub shot_interval_ms: f64,
    pub click_cadence_ms: f64,
    pub click_settle_ms: f64,
    pub hit_chance: f64,
    pub range_tactics: Option<RangeTactics>,
}

pub fn run_click_step(ctx: &ThinkCtx<'_>, mut prior: Ready, bag: &mut BotBrainState, k: &ClickKnobs, rng: &mut BotRng) -> Ready {
    let Some(mut input) = prior.input else { return prior };
    let view = ctx.view;
    let me = view.me;
    let tick = view.tick;
    let locked = if bag.target_enemy_id.is_empty() { None } else { Some(bag.target_enemy_id.clone()) };
    let cooldown_ms = f64::from(me.weapon.fire_cooldown_ms);

    let mut reaction_ok = true;
    if let Some(id) = &locked {
        if bag.reaction_for_enemy_id != *id {
            bag.reaction_for_enemy_id = id.clone();
            bag.hit_chance_miss_until_tick = f64::NAN;
            let u = rng.next();
            let t = if u.is_finite() { clamp01(u) } else { 0.5 };
            let delay_ms = k.reaction_base_ms + t * k.reaction_variance_ms;
            bag.reaction_ready_at_tick = tick + max(0.0, round((delay_ms / 1000.0) * TICK_HZ));
        }
        let ready_at = bag.reaction_ready_at_tick;
        if ready_at.is_finite() && tick < ready_at {
            reaction_ok = false;
        }
    } else {
        bag.reaction_for_enemy_id.clear();
        bag.reaction_ready_at_tick = f64::NAN;
        bag.hit_chance_miss_until_tick = f64::NAN;
        bag.click_settle_ready_at_tick = f64::NAN;
    }

    let mut rate_ok = true;
    let own_last = bag.click_last_shot_tick;
    let cadence_ms = if k.click_cadence_ms > 0.0 { k.click_cadence_ms } else { 0.0 };
    if own_last.is_finite() {
        let ct = bag.click_cadence_ticks;
        let gap = max(1.0, ms_to_ticks(cooldown_ms + k.shot_interval_ms) + if ct.is_finite() { ct } else { 0.0 });
        if tick - own_last < gap {
            rate_ok = false;
        }
    }
    if rate_ok && !weapon_ready_for_shot(me.last_shot_at_tick, tick, cooldown_ms, k.shot_interval_ms) {
        rate_ok = false;
    }

    // Medium range while strafing: the feet and the trigger are one move. Stop
    // on a rhythm and fire, wherever the crosshair is. The server fires a tick
    // after the stop, so the shot leaves from a standstill.
    let hawkeyes = player_is_ability_active(me, "hawkeyes", tick);
    let stop_shot = k.range_tactics.filter(|_| {
        locked.is_some() && bag.target_enemy_range_band == "medium" && horiz_moving(&input) && !input.jump && !hawkeyes
    });
    if let Some(t) = stop_shot {
        let due = !own_last.is_finite() || tick - own_last >= ms_to_ticks(t.stop_shot_every_ms);
        let loaded = me.ammo_in_mag > 0 && !me.reloading;
        let shoot = reaction_ok && rate_ok && due && loaded;
        if shoot {
            bag.click_last_shot_tick = tick;
            bag.click_cadence_ticks = 0.0;
            input = PlayerInput { forward: false, backward: false, left: false, right: false, sprint: false, ..input };
        }
        prior.input = Some(input);
        prior.shoot = if shoot { Some(true) } else { None };
        return prior;
    }

    let prefer = match bag.combat_aim_height {
        "head" => Some(CombatAimHeight::Head),
        "torso" => Some(CombatAimHeight::Torso),
        _ => None,
    };
    let (shot_yaw, shot_pitch) = match prior.look_samples.as_ref().and_then(|s| s.first()) {
        Some(s) => (s.yaw, s.pitch),
        None => (input.yaw, input.pitch),
    };
    let in_box = step_click(
        ctx,
        shot_yaw,
        shot_pitch,
        locked.as_deref(),
        k.shoot_aim_half_angle_rad,
        bag,
        prefer,
        bag.aim_trail_sec,
    );

    let mut aim_ok = in_box;
    if in_box {
        let (from, to) = (bag.aim_move_from_yaw, bag.aim_move_to_yaw);
        if bag.aim_move_active
            && from.is_finite()
            && to.is_finite()
            && abs(yaw_signed_delta(from, to)) > k.shoot_aim_half_angle_rad * 3.0
        {
            aim_ok = false;
        }
    }
    if aim_ok {
        if !bag.click_settle_ready_at_tick.is_finite() {
            let jitter = 0.6 + clamp01(rng.next()) * 0.8;
            bag.click_settle_ready_at_tick = tick + max(0.0, round((k.click_settle_ms * jitter / 1000.0) * TICK_HZ));
        }
        let ready_at = bag.click_settle_ready_at_tick;
        if ready_at.is_finite() && tick < ready_at {
            aim_ok = false;
        }
    } else {
        bag.click_settle_ready_at_tick = f64::NAN;
    }

    let mut accuracy_ok = true;
    if reaction_ok && rate_ok && aim_ok {
        let miss_until = bag.hit_chance_miss_until_tick;
        if miss_until.is_finite() && tick < miss_until {
            accuracy_ok = false;
        } else {
            bag.hit_chance_miss_until_tick = f64::NAN;
            if k.hit_chance < 1.0 {
                let u = rng.next();
                let roll = if u.is_finite() { clamp01(u) } else { 0.5 };
                if roll >= k.hit_chance {
                    accuracy_ok = false;
                    bag.hit_chance_miss_until_tick = tick + max(1.0, ms_to_ticks(cooldown_ms + k.shot_interval_ms));
                }
            }
        }
    }

    let shoot = reaction_ok && rate_ok && aim_ok && accuracy_ok;
    if shoot {
        bag.click_last_shot_tick = tick;
        let jitter = 0.75 + clamp01(rng.next()) * 0.5;
        bag.click_cadence_ticks = max(0.0, round((cadence_ms * jitter / 1000.0) * TICK_HZ));
    }
    prior.input = Some(input);
    prior.shoot = if shoot { Some(true) } else { None };
    prior
}
