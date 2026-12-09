//! Port of `thoughts/halfWallVault/*` and `thoughts/yawIntent`.

use super::nav_layers::{HeadingDecision, is_at_door_camp_plant};
use super::types::{NavDecision, VaultOverride};
use super::{ThinkCtx, ms_to_ticks};
use crate::combat::should_run_expensive_nav_probes;
use crate::nav::{estimate_half_wall_face_yaw, forward};
use crate::state::BotBrainState;
use doors_math::{HALF_PI, PI, QUARTER_PI, TWO_PI, clamp, max, radians};
use doors_world::{MapCollision, ProbeClass};

pub const HALF_WALL_VAULT_PROBE: f64 = 1.2;
const PROBE_DISTS: [f64; 5] = [0.35, 0.5, 0.75, 0.95, 1.2];
const SIDE_CLEAR_DIST: f64 = 1.0;
const CONSEC_AREA: f64 = 2.0;
const CONSEC_FORCE_HEAD_ON: f64 = 3.0;
const HEAD_ON: usize = 0;

struct VaultOption {
    move_offset: f64,
    forward: bool,
    left: bool,
    right: bool,
}

const OPTIONS: [VaultOption; 5] = [
    VaultOption { move_offset: 0.0, forward: true, left: false, right: false },
    VaultOption { move_offset: -QUARTER_PI, forward: true, left: true, right: false },
    VaultOption { move_offset: -HALF_PI, forward: false, left: true, right: false },
    VaultOption { move_offset: QUARTER_PI, forward: true, left: false, right: true },
    VaultOption { move_offset: HALF_PI, forward: false, left: false, right: true },
];

fn yaw_signed_delta(from: f64, to: f64) -> f64 {
    let mut d = to - from;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d
}

pub fn side_wall_within(c: &MapCollision, x: f64, z: f64, face: f64, left: bool) -> bool {
    let side_yaw = if left { face + HALF_PI } else { face - HALF_PI };
    forward(c, x, z, side_yaw, SIDE_CLEAR_DIST) != ProbeClass::Clear
}

pub fn pick_option(face: f64, desired: f64, x: f64, z: f64, c: &MapCollision) -> usize {
    let delta = yaw_signed_delta(face, desired);
    let abs_delta = delta.abs();
    let eps = 1e-9;
    let best = if abs_delta <= radians(40.0) + eps {
        HEAD_ON
    } else if abs_delta <= radians(75.0) + eps {
        if delta < 0.0 { 1 } else { 3 }
    } else if delta < 0.0 {
        2
    } else {
        4
    };
    let picked = &OPTIONS[best];
    if picked.left && side_wall_within(c, x, z, face, true) {
        return HEAD_ON;
    }
    if picked.right && side_wall_within(c, x, z, face, false) {
        return HEAD_ON;
    }
    best
}

fn commit_ticks(option: f64) -> f64 {
    let i = clamp(option, 0.0, 4.0) as usize;
    let offset = OPTIONS[i].move_offset.abs();
    let mut ticks = ms_to_ticks(1200.0);
    if offset >= HALF_PI - 1e-6 {
        ticks += ms_to_ticks(500.0);
    } else if offset > 1e-6 {
        ticks += ms_to_ticks(300.0);
    }
    ticks
}

pub fn is_jumpable_within(c: &MapCollision, x: f64, z: f64, yaw: f64, max_dist: f64) -> bool {
    if !(max_dist > 0.0) {
        return false;
    }
    let mut saw_exact = false;
    for d in PROBE_DISTS {
        if d > max_dist + 1e-6 {
            break;
        }
        if (d - max_dist).abs() < 1e-6 {
            saw_exact = true;
        }
        if forward(c, x, z, yaw, d) == ProbeClass::Jumpable {
            return true;
        }
    }
    if !saw_exact {
        return forward(c, x, z, yaw, max_dist) == ProbeClass::Jumpable;
    }
    false
}

pub fn is_jumpable_face(c: &MapCollision, x: f64, z: f64, face: f64, max_dist: f64) -> bool {
    if !(max_dist > 0.0) {
        return false;
    }
    let mut saw_exact = false;
    for d in PROBE_DISTS {
        if d > max_dist + 1e-6 {
            break;
        }
        if (d - max_dist).abs() < 1e-6 {
            saw_exact = true;
        }
        let k = forward(c, x, z, face, d);
        if k == ProbeClass::Clear {
            continue;
        }
        return k == ProbeClass::Jumpable;
    }
    if !saw_exact {
        let k = forward(c, x, z, face, max_dist);
        if k == ProbeClass::Clear {
            return false;
        }
        return k == ProbeClass::Jumpable;
    }
    false
}

fn dormant(bag: &mut BotBrainState) -> Option<VaultOverride> {
    bag.half_wall_vault_ticks_left = f64::NAN;
    bag.half_wall_vault_face_yaw = f64::NAN;
    bag.half_wall_vault_option = f64::NAN;
    bag.half_wall_vault_jump_hold_ticks_left = f64::NAN;
    None
}

fn emit(bag: &mut BotBrainState, face: f64, option: f64, ticks_left: f64, jump_hold: f64, consec: Option<(f64, f64, f64, f64)>) -> Option<VaultOverride> {
    let opt = &OPTIONS[clamp(option, 0.0, 4.0) as usize];
    bag.half_wall_vault_ticks_left = ticks_left;
    bag.half_wall_vault_face_yaw = face;
    bag.half_wall_vault_option = option;
    bag.half_wall_vault_jump_hold_ticks_left = if jump_hold > 0.0 { jump_hold } else { f64::NAN };
    if let Some((count, x, z, tick)) = consec {
        bag.half_wall_vault_consec_count = count;
        bag.half_wall_vault_consec_x = x;
        bag.half_wall_vault_consec_z = z;
        bag.half_wall_vault_consec_tick = tick;
    }
    Some(VaultOverride { face_yaw: face, forward: opt.forward, left: opt.left, right: opt.right, jump: jump_hold > 0.0 })
}

fn next_consec_count(bag: &BotBrainState, x: f64, z: f64, tick: f64) -> f64 {
    let prev_count = bag.half_wall_vault_consec_count;
    let (pt, px, pz) = (bag.half_wall_vault_consec_tick, bag.half_wall_vault_consec_x, bag.half_wall_vault_consec_z);
    if prev_count <= 0.0 || !pt.is_finite() || !px.is_finite() || !pz.is_finite() {
        return 1.0;
    }
    let dt = tick - pt;
    if dt < 0.0 || dt > ms_to_ticks(3000.0) {
        return 1.0;
    }
    let dx = x - px;
    let dz = z - pz;
    if dx * dx + dz * dz > CONSEC_AREA * CONSEC_AREA {
        return 1.0;
    }
    prev_count + 1.0
}

/// `stepHalfWallVault` (applies its state patch directly).
#[allow(clippy::too_many_arguments)]
fn step_half_wall_vault(c: &MapCollision, x: f64, z: f64, desired: f64, on_ground: bool, sim_delta: f64, tick: f64, bag: &mut BotBrainState) -> Option<VaultOverride> {
    let ticks_left = bag.half_wall_vault_ticks_left;
    let face = bag.half_wall_vault_face_yaw;
    let opt = bag.half_wall_vault_option;
    // `?? 0` keeps NaN (closed bag): a NaN hold never re-arms.
    let jump_hold = bag.half_wall_vault_jump_hold_ticks_left;
    if ticks_left > 0.0 && face.is_finite() {
        let next = ticks_left - sim_delta;
        if next <= 0.0 {
            return dormant(bag);
        }
        let mut next_jump = max(0.0, jump_hold - sim_delta);
        if next_jump <= 0.0 && on_ground && is_jumpable_face(c, x, z, face, HALF_WALL_VAULT_PROBE) {
            next_jump = ms_to_ticks(200.0);
        }
        return emit(bag, face, opt, next, next_jump, None);
    }
    if !on_ground || !is_jumpable_within(c, x, z, desired, HALF_WALL_VAULT_PROBE) {
        return dormant(bag);
    }
    let face = estimate_half_wall_face_yaw(c, x, z, desired).unwrap_or(desired);
    if !is_jumpable_face(c, x, z, face, HALF_WALL_VAULT_PROBE) {
        return dormant(bag);
    }
    let consec = next_consec_count(bag, x, z, tick);
    let option = if consec >= CONSEC_FORCE_HEAD_ON { HEAD_ON } else { pick_option(face, desired, x, z, c) } as f64;
    emit(bag, face, option, commit_ticks(option), ms_to_ticks(750.0), Some((consec, x, z, tick)))
}

pub fn run_yaw_intent_step(prior: HeadingDecision, bag: &mut BotBrainState) -> NavDecision {
    let desired_yaw = prior.raw_look;
    bag.smoothed_desired_yaw = desired_yaw;
    NavDecision {
        target: prior.target,
        next: prior.next,
        desired_yaw,
        move_yaw: if prior.camp_arrived { desired_yaw } else { prior.move_yaw },
        nudge_dir: prior.nudge_dir,
        vault: None,
        duck: None,
    }
}

pub fn run_half_wall_vault_step(ctx: &ThinkCtx<'_>, prior: NavDecision, bag: &mut BotBrainState) -> NavDecision {
    let view = ctx.view;
    let me = view.me;
    let camp_planted = bag.door_camp_active
        && bag.door_camp_plant_x.is_finite()
        && bag.door_camp_plant_z.is_finite()
        && is_at_door_camp_plant(me.x, me.z, bag.door_camp_plant_x, bag.door_camp_plant_z);
    if camp_planted {
        return NavDecision { vault: None, ..prior };
    }
    if !should_run_expensive_nav_probes(
        bag.half_wall_vault_ticks_left,
        bag.float_wall_duck_ticks_left,
        bag.stuck_w_elapsed,
        bag.stuck_w_turn_ticks_left,
        view.tick,
        &me.id,
    ) {
        return NavDecision { vault: None, ..prior };
    }
    let vault = step_half_wall_vault(view.collision, me.x, me.z, prior.move_yaw, me.on_ground, view.sim_delta(), view.tick, bag);
    NavDecision { vault, ..prior }
}
