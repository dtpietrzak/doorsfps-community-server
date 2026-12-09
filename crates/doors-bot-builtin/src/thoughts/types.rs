//! Port of `thoughts/helpers/types.ts`: decisions passed between steps.

use super::nav_layers::NudgeDir;
use doors_world::Vec2;

#[derive(Debug, Clone, Copy)]
pub struct VaultOverride {
    pub face_yaw: f64,
    pub forward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct DuckOverride {
    pub face_yaw: f64,
    pub forward: bool,
    pub left: bool,
    pub right: bool,
    pub crouch: bool,
}

/// YawIntentDecision / AfterVaultDecision / NavDecision in one shape.
#[derive(Debug, Clone, Copy)]
pub struct NavDecision {
    pub target: Option<Vec2>,
    pub next: Option<Vec2>,
    pub desired_yaw: f64,
    pub move_yaw: f64,
    pub nudge_dir: NudgeDir,
    pub vault: Option<VaultOverride>,
    pub duck: Option<DuckOverride>,
}

#[derive(Debug, Clone)]
pub struct TargetCombat {
    pub look_yaw: f64,
    pub look_pitch: f64,
    pub enemy_id: String,
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub compiled_pitch_input: Option<super::combat_pitch::CombatPitchMotorInput>,
}

#[derive(Debug, Clone)]
pub struct AfterTargetDecision {
    pub nav: NavDecision,
    pub combat: Option<TargetCombat>,
    pub weapon: Option<u16>,
    /// `wantsBotReload(...) || undefined`.
    pub reload: Option<bool>,
    /// Set by evalSprint (AfterSprintDecision); false before it.
    pub sprint: bool,
}
