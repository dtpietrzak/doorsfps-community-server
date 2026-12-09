//! Port of `thoughts/navigate/*`: decision → ReadyAction input.

use super::float_wall_duck::is_under_float_slab;
use super::nav_layers::{NudgeDir, is_at_door_camp_plant};
use super::target_enemy::world_move_yaw_from_prior;
use super::types::AfterTargetDecision;
use super::ThinkCtx;
use crate::nav::{DEFAULT_MOVE_DEAD_ZONE, MovementKeys, move_keys_for_world_yaw};
use crate::state::BotBrainState;
use crate::view::{PlayerInput, Ready};

const SPRINT_DURATION_S: f64 = 1.0;

fn keyed(yaw: f64, pitch: f64, k: MovementKeys) -> PlayerInput {
    PlayerInput { forward: k.forward, backward: k.backward, left: k.left, right: k.right, yaw, pitch, ..PlayerInput::default() }
}

fn combat_move_input(yaw: f64, pitch: f64, sprint: bool, crouch: bool, jump: bool, k: MovementKeys) -> PlayerInput {
    PlayerInput { jump, sprint: if crouch { false } else { sprint }, crouch, ..keyed(yaw, pitch, k) }
}

fn ready(input: PlayerInput, prior: &AfterTargetDecision, with_pitch: bool) -> Ready {
    Ready {
        input: Some(input),
        weapon: prior.weapon.map(f64::from),
        reload: prior.reload,
        compiled_pitch_input: if with_pitch { prior.combat.as_ref().and_then(|c| c.compiled_pitch_input.clone()) } else { None },
        ..Ready::default()
    }
}

pub fn run_navigate_step(ctx: &ThinkCtx<'_>, prior: &AfterTargetDecision, bag: &BotBrainState) -> Ready {
    let view = ctx.view;
    let me = view.me;
    let nav = &prior.nav;
    let want_sprint = prior.sprint;
    let camp_planted = bag.door_camp_active
        && bag.door_camp_plant_x.is_finite()
        && bag.door_camp_plant_z.is_finite()
        && is_at_door_camp_plant(me.x, me.z, bag.door_camp_plant_x, bag.door_camp_plant_z);
    let path_pitch = 0.0;

    if let (Some(v), false) = (nav.vault, camp_planted) {
        if let Some(c) = &prior.combat {
            let wm = world_move_yaw_from_prior(v.face_yaw, v.forward, false, v.left, v.right, nav.move_yaw);
            let keys = move_keys_for_world_yaw(c.look_yaw, wm, DEFAULT_MOVE_DEAD_ZONE);
            return ready(combat_move_input(c.look_yaw, c.look_pitch, want_sprint, false, v.jump, keys), prior, true);
        }
        let input = PlayerInput {
            forward: v.forward,
            left: v.left,
            right: v.right,
            jump: v.jump,
            sprint: want_sprint,
            yaw: v.face_yaw,
            pitch: path_pitch,
            ..PlayerInput::default()
        };
        return ready(input, prior, false);
    }
    if let (Some(d), false) = (nav.duck, camp_planted) {
        if let Some(c) = &prior.combat {
            let wm = world_move_yaw_from_prior(d.face_yaw, d.forward, false, d.left, d.right, nav.move_yaw);
            let keys = move_keys_for_world_yaw(c.look_yaw, wm, DEFAULT_MOVE_DEAD_ZONE);
            return ready(combat_move_input(c.look_yaw, c.look_pitch, false, d.crouch, false, keys), prior, true);
        }
        let input = PlayerInput {
            forward: d.forward,
            left: d.left,
            right: d.right,
            crouch: d.crouch,
            yaw: d.face_yaw,
            pitch: path_pitch,
            ..PlayerInput::default()
        };
        return ready(input, prior, false);
    }
    if let Some(c) = &prior.combat {
        let crouch = is_under_float_slab(view.collision, me.x, me.z);
        let mut keys = if camp_planted {
            MovementKeys::default()
        } else {
            MovementKeys { forward: c.forward, backward: c.backward, left: c.left, right: c.right }
        };
        if crouch && keys.backward {
            keys.forward = false;
        }
        return ready(combat_move_input(c.look_yaw, c.look_pitch, want_sprint, crouch, false, keys), prior, true);
    }
    if camp_planted {
        let mut input = PlayerInput::idle(nav.desired_yaw, path_pitch);
        if !view.doors_open && view.capture_push() > 0.0 && me.sprint_stamina < SPRINT_DURATION_S {
            input.crouch = true;
        }
        return ready(input, prior, false);
    }
    let mut keys = move_keys_for_world_yaw(nav.desired_yaw, nav.move_yaw, DEFAULT_MOVE_DEAD_ZONE);
    match nav.nudge_dir {
        NudgeDir::Left => {
            keys.left = true;
            keys.right = false;
        }
        NudgeDir::Right => {
            keys.left = false;
            keys.right = true;
        }
        NudgeDir::None => {}
    }
    ready(PlayerInput { sprint: want_sprint, ..keyed(nav.desired_yaw, path_pitch, keys) }, prior, false)
}
