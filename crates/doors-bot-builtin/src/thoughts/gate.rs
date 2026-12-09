//! Port of `thoughts/gate/index.ts`.

use super::ThinkCtx;
use super::public_look::{planned_look_pitch, planned_look_yaw};
use crate::state::{BotBrainState, UNSET};
use crate::view::{PlayerInput, Ready};

/// `Some(ready)` ⇒ done (ready may be `None` = no action).
pub fn run_gate_step(ctx: &ThinkCtx<'_>, bag: &mut BotBrainState) -> Option<Option<Ready>> {
    let me = ctx.view.me;
    if ctx.view.match_over {
        return Some(Some(Ready {
            input: Some(PlayerInput::idle(
                planned_look_yaw(bag, me.yaw),
                planned_look_pitch(bag, me.pitch),
            )),
            ..Ready::default()
        }));
    }
    if !me.alive {
        bag.half_wall_vault_ticks_left = UNSET;
        bag.half_wall_vault_face_yaw = UNSET;
        bag.half_wall_vault_option = UNSET;
        bag.half_wall_vault_jump_hold_ticks_left = UNSET;
        bag.half_wall_vault_consec_count = UNSET;
        bag.half_wall_vault_consec_x = UNSET;
        bag.half_wall_vault_consec_z = UNSET;
        bag.half_wall_vault_consec_tick = UNSET;
        bag.float_wall_duck_ticks_left = UNSET;
        bag.float_wall_duck_face_yaw = UNSET;
        bag.float_wall_duck_option = UNSET;
        bag.float_wall_duck_start_x = UNSET;
        bag.float_wall_duck_start_z = UNSET;
        bag.float_wall_duck_elapsed = UNSET;
        bag.float_wall_duck_cooldown_until_tick = UNSET;
        bag.stuck_w_elapsed = UNSET;
        bag.stuck_w_turn_ticks_left = UNSET;
        bag.stuck_w_turn_face_yaw = UNSET;
        bag.stuck_w_cooldown_until_tick = UNSET;
        bag.smoothed_desired_yaw = UNSET;
        ctx.hooks.reset_look_life(bag);
        bag.clear_target_enemy();
        bag.clear_sticky();
        bag.clear_door_camp();
        bag.clear_hunt();
        bag.clear_path_strafe();
        bag.sprint_chance_latched = false;
        bag.sprint_chance_has_latch = false;
        bag.open_sprint_chance_latched = false;
        bag.open_sprint_chance_has_latch = false;
        bag.door_rush_sprint_latched = false;
        bag.door_rush_sprint_has_latch = false;
        bag.door_rush_winded = false;
        bag.reaction_for_enemy_id.clear();
        bag.reaction_ready_at_tick = UNSET;
        return Some(None);
    }
    None
}
