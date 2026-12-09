//! Port of `thoughts/evalSprint/*`.

use super::hints::in_sprint_zone;
use super::types::AfterTargetDecision;
use super::ThinkCtx;
use crate::nav::{SPRINT_OPEN_DIST, enemy_door_target, has_open_space_ahead, yaw_toward};
use crate::rng::BotRng;
use crate::state::BotBrainState;
use doors_bot_protocol::BotTeam;
use doors_math::{clamp01, fast_sin_cos};
use doors_world::wall_corners::YAW_DOOR_FOV_HALF_ANGLE;
use doors_world::yaw_pole::yaw_in_half_angle;
use doors_world::{DoorsMap, MapCollision, Vec2};

const SPRINT_DURATION_S: f64 = 1.0;
const OPEN_SPRINT_MIN_STAMINA_FRAC: f64 = 0.58;
const OPEN_SPRINT_CHANCE_SCALE: f64 = 0.75;
const DOOR_RUSH_SPRINT_CHANCE_BONUS: f64 = 0.45;
const DOOR_RUSH_MIN_STAMINA_FRAC: f64 = 0.12;
const DOOR_RUSH_RESUME_STAMINA_FRAC: f64 = 0.45;
const DOOR_PUSH_RUSH_MIN_STAMINA_FRAC: f64 = 0.04;
const DOOR_PUSH_RUSH_RESUME_STAMINA_FRAC: f64 = 0.3;

struct DoorRun<'a> {
    map: &'a DoorsMap,
    team: BotTeam,
    x: f64,
    z: f64,
    move_yaw: f64,
    enemy_door: Option<Vec2>,
}

impl DoorRun<'_> {
    fn run_yaw(&self) -> Option<f64> {
        if self.move_yaw.is_finite() { Some(self.move_yaw) } else { None }
    }
    fn door(&self) -> Vec2 {
        self.enemy_door.unwrap_or_else(|| enemy_door_target(self.map, self.team))
    }
    fn toward_enemy_door(&self) -> bool {
        let Some(run) = self.run_yaw() else { return false };
        let door = self.door();
        yaw_in_half_angle(yaw_toward(self.x, self.z, door.x, door.z), run, YAW_DOOR_FOV_HALF_ANGLE)
    }
    fn toward_enemy_door_lenient(&self) -> bool {
        let Some(run) = self.run_yaw() else { return false };
        let door = self.door();
        let d = fast_sin_cos(run);
        -d.sin * (door.x - self.x) + -d.cos * (door.z - self.z) > 1e-6
    }
}

fn clamp_push(p: f64) -> f64 {
    if !p.is_finite() || p <= 0.0 {
        return 0.0;
    }
    if p >= 1.0 { 1.0 } else { p }
}

fn door_rush_sprint_chance(sprint_chance: f64, push: f64) -> f64 {
    let base = sprint_chance + DOOR_RUSH_SPRINT_CHANCE_BONUS;
    let c = base.clamp(0.0, 1.0);
    let p = clamp_push(push);
    c + p * (1.0 - c)
}

/// → (want, winded).
fn step_door_rush(run: &DoorRun<'_>, c: &MapCollision, stamina: f64, winded0: bool, push: f64) -> (bool, bool) {
    let max = SPRINT_DURATION_S;
    if !stamina.is_finite() {
        return (false, winded0);
    }
    let p = clamp_push(push);
    let min_frac = DOOR_RUSH_MIN_STAMINA_FRAC + p * (DOOR_PUSH_RUSH_MIN_STAMINA_FRAC - DOOR_RUSH_MIN_STAMINA_FRAC);
    let resume = DOOR_RUSH_RESUME_STAMINA_FRAC + p * (DOOR_PUSH_RUSH_RESUME_STAMINA_FRAC - DOOR_RUSH_RESUME_STAMINA_FRAC);
    let mut winded = winded0;
    if winded {
        if stamina >= max * resume {
            winded = false;
        }
    } else if stamina <= max * min_frac {
        winded = true;
    }
    if winded || !run.toward_enemy_door_lenient() {
        return (false, winded);
    }
    let Some(yaw) = run.run_yaw() else { return (false, winded) };
    (has_open_space_ahead(c, run.x, run.z, yaw, SPRINT_OPEN_DIST), winded)
}

fn step_open_sprint(run: &DoorRun<'_>, c: &MapCollision, stamina: f64) -> bool {
    if !stamina.is_finite() || !(stamina > SPRINT_DURATION_S * OPEN_SPRINT_MIN_STAMINA_FRAC) {
        return false;
    }
    if !run.toward_enemy_door_lenient() {
        return false;
    }
    let Some(yaw) = run.run_yaw() else { return false };
    has_open_space_ahead(c, run.x, run.z, yaw, SPRINT_OPEN_DIST)
}

fn roll_latch(latched: &mut bool, has: &mut bool, chance: f64, rng: &mut BotRng) -> bool {
    if chance >= 1.0 {
        return true;
    }
    if chance <= 0.0 {
        return false;
    }
    if !*has {
        *latched = rng.next() < chance;
        *has = true;
    }
    *latched
}

pub fn run_eval_sprint_step(
    ctx: &ThinkCtx<'_>,
    mut prior: AfterTargetDecision,
    bag: &mut BotBrainState,
    sprint: bool,
    sprint_chance: f64,
    rng: &mut BotRng,
) -> AfterTargetDecision {
    let open_chance = clamp01(sprint_chance * OPEN_SPRINT_CHANCE_SCALE);
    let view = ctx.view;
    let me = view.me;
    let run = DoorRun {
        map: view.map,
        team: me.team,
        x: me.x,
        z: me.z,
        move_yaw: prior.nav.move_yaw,
        enemy_door: ctx.perception.as_ref().map(|p| p.enemy_door),
    };
    let toward_door = run.toward_enemy_door();
    let perc_doors_open = ctx.perception.is_some() && view.doors_open;
    let rush_window = perc_doors_open && !bag.hunt_active && !bag.door_camp_active && !sprint;
    let mut rush_want = false;
    if rush_window {
        let push = view.capture_push();
        let (want, winded) = step_door_rush(&run, view.collision, me.sprint_stamina, bag.door_rush_winded, push);
        bag.door_rush_winded = winded;
        if !bag.door_rush_sprint_has_latch {
            let c = door_rush_sprint_chance(sprint_chance, push);
            bag.door_rush_sprint_latched = c >= 1.0 || (c > 0.0 && rng.next() < c);
            bag.door_rush_sprint_has_latch = true;
        }
        rush_want = want && bag.door_rush_sprint_latched;
    } else {
        bag.door_rush_sprint_latched = false;
        bag.door_rush_sprint_has_latch = false;
        bag.door_rush_winded = false;
    }
    let zone_want = in_sprint_zone(view.map, me.team, me.x, me.z) && run.toward_enemy_door();
    let open_want = step_open_sprint(&run, view.collision, me.sprint_stamina);

    let want = if sprint && toward_door {
        bag.sprint_chance_latched = false;
        bag.sprint_chance_has_latch = false;
        bag.open_sprint_chance_latched = false;
        bag.open_sprint_chance_has_latch = false;
        true
    } else if rush_want {
        true
    } else if zone_want {
        bag.open_sprint_chance_latched = false;
        bag.open_sprint_chance_has_latch = false;
        roll_latch(&mut bag.sprint_chance_latched, &mut bag.sprint_chance_has_latch, sprint_chance, rng)
    } else if open_want {
        bag.sprint_chance_latched = false;
        bag.sprint_chance_has_latch = false;
        roll_latch(&mut bag.open_sprint_chance_latched, &mut bag.open_sprint_chance_has_latch, open_chance, rng)
    } else {
        bag.sprint_chance_latched = false;
        bag.sprint_chance_has_latch = false;
        bag.open_sprint_chance_latched = false;
        bag.open_sprint_chance_has_latch = false;
        false
    };
    prior.sprint = want;
    prior
}
