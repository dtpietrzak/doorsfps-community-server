//! Think steps (`bots/engine/thoughts/*`), in pipeline order.

pub mod click;
pub mod combat_pitch;
pub mod eval_sprint;
pub mod float_wall_duck;
pub mod gate;
pub mod half_wall_vault;
pub mod hints;
pub mod nav_layers;
pub mod path_heading;
pub mod navigate;
pub mod perception;
pub mod public_look;
pub mod stuck_w_turn;
pub mod target_enemy;
pub mod use_skills;
pub mod types;
pub mod yaw_pole_step;
pub mod zombie;

use crate::hooks::BrainHooks;
use crate::view::WorldView;
pub use perception::Perception;

pub struct ThinkCtx<'a> {
    pub view: &'a WorldView<'a>,
    pub hooks: &'a dyn BrainHooks,
    pub perception: Option<Perception<'a>>,
}

// ── stepCadence.ts ─────────────────────────────────────────────────────────

pub const CADENCE_NAV_MODE: f64 = 10.0;
pub const CADENCE_NAV_GOAL: f64 = 4.0;
pub const CADENCE_PERSONALITY: f64 = 4.0;
pub const CADENCE_YAW_POLE: f64 = 2.0;

/// `shouldRunCadencedStep`.
pub fn should_run_cadenced_step(period: f64, sim_tick: f64, bot_id: &str, force: bool) -> bool {
    if force {
        return true;
    }
    if period <= 1.0 {
        return true;
    }
    let work_tick = crate::combat::bot_cadence_work_tick(sim_tick);
    work_tick % period == crate::combat::bot_work_slot(bot_id, period)
}

/// `msToTicks` (60 Hz sim).
pub fn ms_to_ticks(ms: f64) -> f64 {
    ((ms * 60.0) / 1000.0).ceil()
}
