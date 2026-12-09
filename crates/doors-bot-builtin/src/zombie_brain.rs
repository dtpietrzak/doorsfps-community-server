//! Port of `pipeline/zombieBrain.ts`: the zombots melee brain. It reuses the
//! gate, perception, nav-mode/goal, path-heading, navigate and stuck-W-turn
//! steps, and adds target latch, window nav, melee lunge and crowd spacing.

use crate::config::BotBrainConfig;
use crate::hooks::BrainHooks;
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::{BotBrainState, is_set_number};
use crate::thoughts::ThinkCtx;
use crate::thoughts::gate::run_gate_step;
use crate::thoughts::nav_layers::{NavMode, NavModeDecision, YawPoleNavDecision, run_nav_goal_step, run_nav_mode_step};
use crate::thoughts::navigate::run_navigate_step;
use crate::thoughts::path_heading::run_path_heading_step;
use crate::thoughts::perception::{HuntGoalPose, build_bot_perception};
use crate::thoughts::stuck_w_turn::run_stuck_w_turn_step;
use crate::thoughts::types::{AfterTargetDecision, NavDecision};
use crate::thoughts::zombie::{
    SeparationSide, arm_melee_cooldown, pick_zombie_target, remember_zombie_target, zombie_holds_forward,
    zombie_last_known, zombie_look_at, zombie_melee_lunge, zombie_separation_strafe,
};
use crate::nav::yaw_toward;
use crate::view::{PlayerInput, Ready, WorldView};
use doors_math::{clamp01, fast_sin_cos};
use doors_world::{PLAYER_RADIUS, STAND_COLLISION_HEIGHT, Vec2};

/// `ZombieWindowPlan` (window.ts).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZombieWindowPlan {
    None,
    Walk { goal: Vec2 },
    Steer { yaw: f64, jump: bool },
}

/// `zombieWindowPlan(view.zombieWindows, self, goal, state)`. Engines without
/// window nav (every non-zombots map) pass `None`, which plans `none`.
pub trait ZombieWindowPlanner {
    fn plan(&mut self, me: &Player, goal: Vec2, state: &mut BotBrainState) -> ZombieWindowPlan;
}

pub struct ZombieBrain {
    agent_aggression: f64,
    door_aggression: f64,
    path_strafe: f64,
    nudge_strafe: f64,
    corner_round: f64,
}

impl ZombieBrain {
    pub fn new(c: &BotBrainConfig) -> Self {
        Self {
            agent_aggression: c.agent_aggression,
            door_aggression: if c.door_aggression.is_finite() { clamp01(c.door_aggression) } else { 0.0 },
            path_strafe: c.path_strafe,
            nudge_strafe: c.nudge_strafe.unwrap_or(c.path_strafe),
            corner_round: c.corner_round,
        }
    }

    pub fn think(
        &self,
        view: &WorldView<'_>,
        state: &mut BotBrainState,
        hooks: &dyn BrainHooks,
        rng: &mut BotRng,
        windows: Option<&mut dyn ZombieWindowPlanner>,
    ) -> Option<Ready> {
        let gate_ctx = ThinkCtx { view, hooks, perception: None };
        if let Some(done) = run_gate_step(&gate_ctx, state) {
            let ready = done?;
            return Some(Ready { input: ready.input, shoot: Some(false), ..Ready::default() });
        }
        let perception = build_bot_perception(view, &state.target_enemy_id);
        let mut ctx = ThinkCtx { view, hooks, perception: Some(perception) };
        let me = view.me;

        let lure = view.zombie_lure;
        let target: Option<&Player> = if lure.is_some() {
            None
        } else {
            let sticky = state.target_enemy_id.clone();
            pick_zombie_target(me, view.players, &sticky)
        };
        if lure.is_none() {
            remember_zombie_target(state, target);
        }
        let last = if lure.is_none() { zombie_last_known(state) } else { None };
        let goal_point = lure.or_else(|| target.map(|t| Vec2::new(t.x, t.z))).or(last);
        let Some(goal_point) = goal_point else {
            return Some(decorate(PlayerInput::idle(me.yaw, 0.0), &ctx, state, None, None, false, 0.0, None));
        };

        let window = match windows {
            Some(w) => w.plan(me, goal_point, state),
            None => ZombieWindowPlan::None,
        };
        if let ZombieWindowPlan::Steer { yaw, jump } = window {
            let steer = Ready {
                input: Some(PlayerInput { forward: true, jump, ..PlayerInput::idle(yaw, 0.0) }),
                shoot: Some(false),
                ..Ready::default()
            };
            return Some(run_stuck_w_turn_step(&ctx, steer, state, rng));
        }

        run_nav_mode_step(&ctx, state, self.agent_aggression, rng);
        state.hunt_active = true;
        state.door_camp_active = false;

        let walk_goal = match window {
            ZombieWindowPlan::Walk { goal } => Some(goal),
            _ => None,
        };
        if let Some(p) = ctx.perception.as_mut() {
            p.nearest_hunt_goal = if let Some(g) = walk_goal {
                Some(HuntGoalPose { x: g.x, z: g.z })
            } else if let Some(l) = lure {
                Some(HuntGoalPose { x: l.x, z: l.z })
            } else {
                target.map(|t| HuntGoalPose { x: t.x, z: t.z })
            };
        }
        if lure.is_none()
            && target.is_none()
            && let Some(l) = last
            && window == ZombieWindowPlan::None
        {
            state.hunt_last_agent_x = l.x;
            state.hunt_last_agent_z = l.z;
        }

        let nav_goal = run_nav_goal_step(
            &ctx,
            NavModeDecision { mode: NavMode::Hunt, force_noise_reroll: true },
            state,
            rng,
            self.door_aggression,
        );
        let pole = YawPoleNavDecision { mode: NavMode::Hunt, goal: nav_goal.goal, camp_arrived: false, target: None, next: None };
        let heading =
            run_path_heading_step(&ctx, pole, state, self.path_strafe, self.nudge_strafe, self.corner_round, rng);

        let mut desired_yaw = heading.raw_look;
        let mut pitch = 0.0;
        if window == ZombieWindowPlan::None {
            if let Some(l) = lure {
                desired_yaw = yaw_toward(me.x, me.z, l.x, l.z);
            } else if let Some(t) = target {
                (desired_yaw, pitch) = zombie_look_at(me, t);
            }
        }
        let paced = AfterTargetDecision {
            nav: NavDecision {
                target: heading.target,
                next: heading.next,
                desired_yaw,
                move_yaw: heading.move_yaw,
                nudge_dir: heading.nudge_dir,
                vault: None,
                duck: None,
            },
            combat: None,
            weapon: None,
            reload: None,
            sprint: false,
        };
        let navigate = run_navigate_step(&ctx, &paced, state);
        let stuck = run_stuck_w_turn_step(&ctx, navigate, state, rng);
        let peeling = is_set_number(state.stuck_w_turn_ticks_left) && state.stuck_w_turn_ticks_left > 0.0;
        let Some(input) = stuck.input else {
            return Some(Ready { input: None, shoot: Some(false), ..Ready::default() });
        };
        let hold_target = lure.or_else(|| target.map(|t| Vec2::new(t.x, t.z)));
        Some(decorate(input, &ctx, state, target, hold_target, peeling, pitch, walk_goal))
    }
}

#[allow(clippy::too_many_arguments)]
fn decorate(
    input: PlayerInput,
    ctx: &ThinkCtx<'_>,
    state: &mut BotBrainState,
    target: Option<&Player>,
    hold_target: Option<Vec2>,
    peeling: bool,
    pitch: f64,
    walk_goal: Option<Vec2>,
) -> Ready {
    if peeling {
        return Ready { input: Some(input), shoot: Some(false), ..Ready::default() };
    }
    let view = ctx.view;
    let me = view.me;
    let yaw = input.yaw;
    let mut next_pitch = input.pitch;
    let mut lunge = false;
    if let Some(t) = target
        && walk_goal.is_none()
    {
        next_pitch = pitch;
        lunge = zombie_melee_lunge(me, t, view.tick, state.reaction_ready_at_tick);
        if lunge {
            arm_melee_cooldown(state, view.tick);
        }
    }
    let mut side = zombie_separation_strafe(me, yaw, view.players);
    if side != SeparationSide::None {
        let sc = fast_sin_cos(yaw);
        let sign = if side == SeparationSide::Right { 1.0 } else { -1.0 };
        let probe_x = me.x + sc.cos * sign * 0.45;
        let probe_z = me.z - sc.sin * sign * 0.45;
        if !view.collision.has_headroom(probe_x, probe_z, 0.0, STAND_COLLISION_HEIGHT, PLAYER_RADIUS) {
            side = SeparationSide::None;
        }
    }
    let hold = match hold_target {
        Some(h) if walk_goal.is_none() => zombie_holds_forward(me, h, view.players),
        _ => false,
    };
    let steered = PlayerInput {
        forward: if hold { false } else { input.forward },
        yaw,
        pitch: next_pitch,
        left: match side {
            SeparationSide::Left => true,
            SeparationSide::Right => false,
            SeparationSide::None => input.left,
        },
        right: match side {
            SeparationSide::Right => true,
            SeparationSide::Left => false,
            SeparationSide::None => input.right,
        },
        ..input
    };
    Ready { input: Some(steered), shoot: Some(false), melee: lunge.then_some(true), ..Ready::default() }
}
