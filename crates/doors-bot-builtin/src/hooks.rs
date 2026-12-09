//! Port of `hooks.ts`: the extension surface (official brain installs its own).

use crate::config::{AimTrailOdds, BotBrainConfig, public_resolve_config};
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::BotBrainState;
use crate::thoughts::ThinkCtx;
use crate::view::{Ready, WorldView};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookAimKnobs {
    pub fitts_a_sec: f64,
    pub fitts_b_sec: f64,
    pub path_width_deg: f64,
    pub primary_gain_mean: f64,
    pub primary_gain_spread: f64,
    pub correction_delay_ms: f64,
    pub max_corrections: f64,
    pub curvature: f64,
    pub trail_odds: AimTrailOdds,
    /// Stretches the trail (arena combat delay).
    pub trail_scale: f64,
    pub combat_width_rad: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatBiasKnobs {
    pub door_aggression: f64,
    pub stand_ground_chance: f64,
    pub ignore_door_priority: bool,
    pub door_priority_ratio: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatBiasSituation {
    pub camp_planted: bool,
    pub hunt_active: bool,
}

/// Arguments of the look hook beyond ctx/prior/state/rng.
#[derive(Debug, Clone, Copy)]
pub struct LookArgs {
    pub look_reaction_base_ms: f64,
    pub look_reaction_variance_ms: f64,
    pub yaw_look_tau_sec: f64,
    pub overshoot_min_frac: f64,
    pub overshoot_max_frac: f64,
    pub micro_noise_amp: f64,
    pub track_error_amp: f64,
    pub aim: LookAimKnobs,
}

pub trait BrainHooks: Send + Sync {
    fn look(
        &self,
        ctx: &ThinkCtx<'_>,
        prior: Ready,
        state: &mut BotBrainState,
        rng: &mut BotRng,
        args: &LookArgs,
    ) -> Ready {
        crate::thoughts::public_look::run_public_look_step(
            ctx,
            prior,
            state,
            args.look_reaction_base_ms,
            args.look_reaction_variance_ms,
            rng,
        )
    }

    fn combat_bias(
        &self,
        _me: &Player,
        _view: &WorldView<'_>,
        knobs: CombatBiasKnobs,
        _situation: CombatBiasSituation,
    ) -> CombatBiasKnobs {
        knobs
    }

    fn resolve_config(&self, profile: &str) -> BotBrainConfig {
        public_resolve_config(profile)
    }

    fn reset_look_life(&self, state: &mut BotBrainState) {
        crate::thoughts::public_look::reset_public_look_life(state);
    }

    /// `raidTemperament`, the last think step. The public step passes its
    /// input through; raid bot temperament is host content.
    #[allow(clippy::too_many_arguments)]
    fn raid_temperament(
        &self,
        _ctx: &ThinkCtx<'_>,
        prior: Ready,
        _state: &mut BotBrainState,
        _is_raid_bot: bool,
        _allow_random_stops: bool,
        _rng: &mut BotRng,
    ) -> Ready {
        prior
    }
}

/// Public behavior: every hook at its default.
pub struct PublicHooks;

impl BrainHooks for PublicHooks {}
