//! `BotWorldView`, the per-think `Ready` action, and shared enums.

use crate::player::Player;
use doors_bot_protocol::{BotTeam, ObjectiveDirective};
use doors_world::yaw_pole::{YawPoleMap, YawPoleTeam};
use doors_world::{DoorsMap, MapCollision, OrderedF64Map, Vec2};

#[derive(Debug, Clone, Copy)]
pub struct TeammateCampClaim {
    pub x: f64,
    pub z: f64,
}

pub struct WorldView<'a> {
    pub tick: f64,
    pub sim_delta: f64,
    pub me: &'a Player,
    pub players: &'a [Player],
    pub collision: &'a MapCollision,
    pub map: &'a DoorsMap,
    pub pole_map: YawPoleMap<'a>,
    /// Cached `polesForTeam(map, me.team)`.
    pub wall_poles: &'a [Vec2],
    pub enemy_door_poles: &'a [Vec2],
    pub doors_open: bool,
    /// NaN when the frame carries none.
    pub door_change_tick: f64,
    pub teammate_camps: &'a [TeammateCampClaim],
    pub team_score_a: i32,
    pub team_score_b: i32,
    pub human_heat_by_pole: Option<&'a OrderedF64Map>,
    pub match_over: bool,
    pub zombie_lure: Option<Vec2>,
    pub combat_delay_ms: Option<f64>,
    pub objective_directive: Option<ObjectiveDirective>,
    pub door_push: Option<f64>,
}

impl WorldView<'_> {
    /// `viewSimDelta`.
    pub fn sim_delta(&self) -> f64 {
        if self.sim_delta.is_finite() && self.sim_delta > 0.0 { self.sim_delta } else { 1.0 }
    }

    /// `capturePush`.
    pub fn capture_push(&self) -> f64 {
        if self.objective_directive != Some(ObjectiveDirective::Capture) {
            return 0.0;
        }
        match self.door_push {
            Some(p) if p.is_finite() && p > 0.0 => p.min(1.0),
            _ => 0.0,
        }
    }
}

pub fn pole_team(team: BotTeam) -> YawPoleTeam {
    match team {
        BotTeam::A => YawPoleTeam::A,
        BotTeam::B => YawPoleTeam::B,
    }
}

pub fn other_team(team: BotTeam) -> BotTeam {
    match team {
        BotTeam::A => BotTeam::B,
        BotTeam::B => BotTeam::A,
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlayerInput {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub sprint: bool,
    pub crouch: bool,
    pub yaw: f64,
    pub pitch: f64,
}

impl PlayerInput {
    pub fn idle(yaw: f64, pitch: f64) -> Self {
        Self { yaw, pitch, ..Self::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookSample {
    pub yaw: f64,
    pub pitch: f64,
}

/// `pipeline/types.ts` ReadyAction (in-pipeline form).
#[derive(Debug, Clone, Default)]
pub struct Ready {
    pub input: Option<PlayerInput>,
    pub look_samples: Option<Vec<LookSample>>,
    pub shoot: Option<bool>,
    pub melee: Option<bool>,
    pub reload: Option<bool>,
    pub weapon: Option<f64>,
    pub ability: Option<&'static str>,
    pub compiled_pitch_input: Option<crate::thoughts::combat_pitch::CombatPitchMotorInput>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrafeDir {
    Left,
    Right,
    None,
}
