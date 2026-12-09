//! Port of `thoughts/stuckWTurn/*`: held-W with no progress → commit a peel turn.

use super::hints::{STUCK_BLEND, mix_yaw, stuck_hint_yaw};
use super::{ThinkCtx, ms_to_ticks};
use crate::nav::{JUMP_PROBE_DIST, STUCK_MOVE_EPS, point_along_yaw, smart_detour_yaw_offset};
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::view::Ready;
use doors_math::{HALF_PI, distance_squared2};

/// `takeNumber` for a present patch key.
fn take(v: f64) -> f64 {
    if v.is_finite() { v } else { f64::NAN }
}

struct Patch {
    last_x: Option<f64>,
    last_z: Option<f64>,
    elapsed: Option<f64>,
    ticks_left: Option<f64>,
    face_yaw: Option<f64>,
    cooldown: Option<f64>,
}

impl Patch {
    fn apply(&self, b: &mut BotBrainState) {
        if let Some(v) = self.last_x {
            b.stuck_w_last_x = take(v);
        }
        if let Some(v) = self.last_z {
            b.stuck_w_last_z = take(v);
        }
        if let Some(v) = self.elapsed {
            b.stuck_w_elapsed = take(v);
        }
        if let Some(v) = self.ticks_left {
            b.stuck_w_turn_ticks_left = take(v);
        }
        if let Some(v) = self.face_yaw {
            b.stuck_w_turn_face_yaw = take(v);
        }
        if let Some(v) = self.cooldown {
            b.stuck_w_cooldown_until_tick = take(v);
        }
    }
    fn watch(x: f64, z: f64, elapsed: f64) -> Patch {
        Patch { last_x: Some(x), last_z: Some(z), elapsed: Some(elapsed), ticks_left: None, face_yaw: None, cooldown: None }
    }
    fn keep_cooldown(cd: f64) -> Patch {
        Patch { last_x: None, last_z: None, elapsed: None, ticks_left: None, face_yaw: None, cooldown: Some(cd) }
    }
}

/// → (active, face_yaw, just_triggered).
#[allow(clippy::too_many_arguments)]
fn step(x: f64, z: f64, yaw: f64, holding_w: bool, sim_delta: f64, tick: f64, b: &mut BotBrainState, rng: &mut BotRng, peel: Option<f64>) -> (bool, f64, bool) {
    let sim_delta = if sim_delta.is_finite() && sim_delta > 0.0 { sim_delta } else { 1.0 };
    let tick = if tick.is_finite() { tick } else { 0.0 };
    let ticks_left = b.stuck_w_turn_ticks_left;
    let stored = b.stuck_w_turn_face_yaw;
    if ticks_left > 0.0 && stored.is_finite() {
        let next = ticks_left - sim_delta;
        if next <= 0.0 {
            b.stuck_w_last_x = f64::NAN;
            b.stuck_w_last_z = f64::NAN;
            b.stuck_w_elapsed = f64::NAN;
            b.stuck_w_turn_ticks_left = f64::NAN;
            b.stuck_w_turn_face_yaw = f64::NAN;
            b.stuck_w_cooldown_until_tick = take(tick + ms_to_ticks(1000.0));
            return (false, f64::NAN, false);
        }
        Patch { last_x: None, last_z: None, elapsed: None, ticks_left: Some(next), face_yaw: Some(stored), cooldown: None }.apply(b);
        return (true, stored, false);
    }
    let cd = b.stuck_w_cooldown_until_tick;
    if tick < cd || !holding_w {
        Patch::keep_cooldown(cd).apply(b);
        return (false, f64::NAN, false);
    }
    let (lx, lz) = (b.stuck_w_last_x, b.stuck_w_last_z);
    if !(lx.is_finite() && lz.is_finite()) {
        Patch::watch(x, z, 0.0).apply(b);
        return (false, f64::NAN, false);
    }
    let eps = STUCK_MOVE_EPS * sim_delta;
    if distance_squared2(x - lx, z - lz) >= eps * eps {
        Patch::watch(x, z, 0.0).apply(b);
        return (false, f64::NAN, false);
    }
    let elapsed = b.stuck_w_elapsed + sim_delta;
    if elapsed < ms_to_ticks(1800.0) {
        Patch::watch(x, z, elapsed).apply(b);
        return (false, f64::NAN, false);
    }
    let face = match peel {
        Some(p) if p.is_finite() => p,
        _ => {
            let u = rng.next();
            let left = if u.is_finite() { u < 0.5 } else { true };
            yaw + if left { HALF_PI } else { -HALF_PI }
        }
    };
    Patch { last_x: None, last_z: None, elapsed: None, ticks_left: Some(ms_to_ticks(600.0)), face_yaw: Some(face), cooldown: None }
        .apply(b);
    (true, face, true)
}

pub fn run_stuck_w_turn_step(ctx: &ThinkCtx<'_>, mut prior: Ready, bag: &mut BotBrainState, rng: &mut BotRng) -> Ready {
    let Some(input) = prior.input else { return prior };
    let view = ctx.view;
    let me = view.me;
    let holding_w = input.forward || input.backward || input.left || input.right;
    let sticky = bag.read_sticky();
    let peel = if let Some(sy) = stuck_hint_yaw(view.map, me.team, me.x, me.z) {
        Some(mix_yaw(me.yaw, sy, STUCK_BLEND))
    } else if holding_w {
        let goal = sticky.unwrap_or_else(|| point_along_yaw(me.x, me.z, me.yaw, 1.0));
        let mut r = || rng.next();
        let off = smart_detour_yaw_offset(view.collision, me.x, me.z, me.yaw, goal.x, goal.z, JUMP_PROBE_DIST, &mut r);
        Some(me.yaw + off)
    } else {
        None
    };
    let (active, face, _just) = step(me.x, me.z, me.yaw, holding_w, view.sim_delta(), view.tick, bag, rng, peel);
    if !active {
        return prior;
    }
    // The just-triggered dwell ban lands in yawPoleIgnore, which clearStickyYawPole
    // then wipes in the same think; only the clear is observable.
    bag.clear_sticky();
    let face = if face.is_finite() { face } else { me.yaw };
    prior.input = Some(crate::view::PlayerInput {
        forward: true,
        backward: false,
        left: false,
        right: false,
        jump: false,
        sprint: false,
        yaw: face,
        ..input
    });
    prior
}
