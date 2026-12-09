//! Port of `thoughts/yawPole/index.ts` + `helpers/playerAvoid.ts` (pole occupancy).

use super::nav_layers::{
    NavGoalDecision, NavMode, YawPoleNavDecision, apply_dwell_break, is_yaw_pole_sticky_locked,
    step_dwell_break,
};
use super::{CADENCE_YAW_POLE, ThinkCtx, should_run_cadenced_step};
use crate::nav::{JUMP_PROBE_DIST, forward};
use crate::player::{Player, player_move_yaw_for_fov};
use crate::rng::BotRng;
use crate::state::{BotBrainState, UNSET};
use crate::view::pole_team;
use doors_math::{clamp, distance_squared2, yaw_from_world_direction};
use doors_sim::player_clip::PLAYER_CLIP_RADIUS;
use doors_world::yaw_pole::{
    DEFAULT_YAW_POLE_WEIGHTS, HUNT_YAW_POLE_WEIGHTS, PATH_OWN_DOOR_POLE_EXCLUDE, PickYawPoleInput,
    YAW_POLE_HUMAN_HEAT_MAX, YawPoleScoreWeights, build_yaw_pole_noise, is_yaw_pole_arrived,
    is_yaw_pole_los_visible, own_door_midpoint, pick_next_yaw_pole_target, pick_yaw_pole_target,
    record_yaw_pole_clear, record_yaw_pole_commit, step_sticky_yaw_pole, yaw_pole_key,
};
use doors_world::wall_corners::YAW_POLE_SKIP_RADIUS;
use doors_world::{OrderedF64Map, ProbeClass, Vec2};

pub fn yaw_pole_body_occupy_radius() -> f64 {
    2.0 * PLAYER_CLIP_RADIUS + 0.36
}

/// `occupiedWallPoleKeys`.
pub fn occupied_wall_pole_keys(poles: &[Vec2], others: &[&Player]) -> OrderedF64Map {
    let r = yaw_pole_body_occupy_radius();
    let r2 = r * r;
    let mut out = OrderedF64Map::new();
    if poles.is_empty() || others.is_empty() {
        return out;
    }
    for pole in poles {
        if !pole.x.is_finite() || !pole.z.is_finite() {
            continue;
        }
        for o in others {
            if !o.x.is_finite() || !o.z.is_finite() {
                continue;
            }
            let dx = pole.x - o.x;
            let dz = pole.z - o.z;
            if dx * dx + dz * dz < r2 {
                out.set(&yaw_pole_key(pole.x, pole.z), 1.0);
                break;
            }
        }
    }
    out
}

fn merge_ignore_keys(bag_ignore: &OrderedF64Map, occupied: OrderedF64Map) -> OrderedF64Map {
    if occupied.is_empty() {
        return bag_ignore.clone();
    }
    let mut out = occupied;
    for (k, rem) in bag_ignore.iter() {
        if rem.is_finite() && rem > 0.0 {
            out.set(k, rem);
        }
    }
    out
}

fn read_pole_cache(bag: &BotBrainState) -> Option<YawPoleNavDecision> {
    if !bag.cadence_yaw_pole_valid {
        return None;
    }
    let mode = NavMode::parse(bag.cadence_yaw_pole_mode)?;
    if !bag.cadence_yaw_pole_goal_x.is_finite() || !bag.cadence_yaw_pole_goal_z.is_finite() {
        return None;
    }
    let target = (bag.cadence_yaw_pole_has_target
        && bag.cadence_yaw_pole_target_x.is_finite()
        && bag.cadence_yaw_pole_target_z.is_finite())
    .then(|| Vec2::new(bag.cadence_yaw_pole_target_x, bag.cadence_yaw_pole_target_z));
    let next = (bag.cadence_yaw_pole_has_next
        && bag.cadence_yaw_pole_next_x.is_finite()
        && bag.cadence_yaw_pole_next_z.is_finite())
    .then(|| Vec2::new(bag.cadence_yaw_pole_next_x, bag.cadence_yaw_pole_next_z));
    Some(YawPoleNavDecision {
        mode,
        goal: Vec2::new(bag.cadence_yaw_pole_goal_x, bag.cadence_yaw_pole_goal_z),
        camp_arrived: bag.cadence_yaw_pole_camp_arrived,
        target,
        next,
    })
}

fn write_pole_cache(bag: &mut BotBrainState, out: &YawPoleNavDecision) {
    bag.cadence_yaw_pole_valid = true;
    bag.cadence_yaw_pole_mode = out.mode.as_str();
    bag.cadence_yaw_pole_goal_x = out.goal.x;
    bag.cadence_yaw_pole_goal_z = out.goal.z;
    bag.cadence_yaw_pole_camp_arrived = out.camp_arrived;
    if let Some(t) = out.target {
        bag.cadence_yaw_pole_has_target = true;
        bag.cadence_yaw_pole_target_x = t.x;
        bag.cadence_yaw_pole_target_z = t.z;
    } else {
        bag.cadence_yaw_pole_has_target = false;
        bag.cadence_yaw_pole_target_x = UNSET;
        bag.cadence_yaw_pole_target_z = UNSET;
    }
    if let Some(n) = out.next {
        bag.cadence_yaw_pole_has_next = true;
        bag.cadence_yaw_pole_next_x = n.x;
        bag.cadence_yaw_pole_next_z = n.z;
    } else {
        bag.cadence_yaw_pole_has_next = false;
        bag.cadence_yaw_pole_next_x = UNSET;
        bag.cadence_yaw_pole_next_z = UNSET;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct YawPoleStepOpts {
    pub noise_min: f64,
    pub noise_max: f64,
    pub hunt_noise_min: f64,
    pub hunt_noise_max: f64,
    pub path_weights: Option<YawPoleScoreWeights>,
    pub human_heat_weight: f64,
}

pub fn run_yaw_pole_step(
    ctx: &ThinkCtx<'_>,
    prior: NavGoalDecision,
    bag: &mut BotBrainState,
    opts: &YawPoleStepOpts,
    rng: &mut BotRng,
) -> YawPoleNavDecision {
    let view = ctx.view;
    let me = view.me;
    let perc = ctx.perception.as_ref().expect("perception");
    let blocks = |ox: f64, oz: f64, tx: f64, tz: f64| perc.blocks_yaw_pole_los(ox, oz, tx, tz);
    let blocks_los: Option<&dyn Fn(f64, f64, f64, f64) -> bool> = Some(&blocks);
    let tick = view.tick;
    let spawned = f64::from(me.spawned_at_tick);

    let sticky_for_force = bag.read_sticky();
    let still_visible_for_force =
        sticky_for_force.is_none_or(|s| is_yaw_pole_los_visible(me.x, me.z, s, blocks_los));
    let force = prior.force_noise_reroll
        || (prior.mode == NavMode::DoorCamp && prior.camp_arrived)
        || !bag.yaw_pole_noise_ready
        || bag.yaw_pole_noise_spawned_at_tick != spawned
        || !is_yaw_pole_sticky_locked(me.x, me.z, sticky_for_force, still_visible_for_force);

    if !should_run_cadenced_step(CADENCE_YAW_POLE, tick, &me.id, force) {
        if prior.mode == NavMode::DoorCamp && prior.camp_arrived {
            return YawPoleNavDecision {
                mode: prior.mode,
                goal: prior.goal,
                camp_arrived: true,
                target: Some(prior.goal),
                next: None,
            };
        }
        if let Some(cache) = read_pole_cache(bag)
            && cache.mode == prior.mode
        {
            return YawPoleNavDecision {
                mode: prior.mode,
                goal: prior.goal,
                camp_arrived: prior.camp_arrived,
                target: bag.read_sticky().or(cache.target),
                next: cache.next,
            };
        }
    }

    let hunt_active = prior.mode == NavMode::Hunt;
    let door_camp_active = prior.mode == NavMode::DoorCamp;
    let door_camp_travel = door_camp_active && !prior.camp_arrived;
    let (lo, hi) = if hunt_active {
        (opts.hunt_noise_min, opts.hunt_noise_max)
    } else {
        (opts.noise_min, opts.noise_max)
    };
    let wall_poles = view.wall_poles;
    let enemy_door_poles = view.enemy_door_poles;

    if prior.force_noise_reroll || !bag.yaw_pole_noise_ready || bag.yaw_pole_noise_spawned_at_tick != spawned {
        bag.yaw_pole_noise = build_yaw_pole_noise(wall_poles, &mut || rng.next(), Some(lo), Some(hi));
        bag.yaw_pole_noise_ready = true;
        bag.yaw_pole_noise_spawned_at_tick = spawned;
        bag.clear_sticky();
    }

    let in_combat = !bag.target_enemy_id.is_empty();

    if door_camp_active && prior.camp_arrived {
        let plant = prior.goal;
        let camp_dwell = step_dwell_break(bag, me.x, me.z, tick, in_combat, None, Some(plant), true);
        apply_dwell_break(bag, &camp_dwell, tick);
        if camp_dwell.break_key.is_none() {
            let out = YawPoleNavDecision {
                mode: prior.mode,
                goal: prior.goal,
                camp_arrived: true,
                target: Some(plant),
                next: None,
            };
            write_pole_cache(bag, &out);
            bag.write_sticky(None);
            bag.clear_hunt();
            bag.door_camp_active = true;
            bag.door_camp_plant_x = plant.x;
            bag.door_camp_plant_z = plant.z;
            return out;
        }
    }

    let mut sticky = bag.read_sticky();
    let still_visible = sticky.is_none_or(|s| is_yaw_pole_los_visible(me.x, me.z, s, blocks_los));
    let arrived_sticky = sticky
        .is_some_and(|s| s.x.is_finite() && s.z.is_finite() && is_yaw_pole_arrived(me.x, me.z, s, YAW_POLE_SKIP_RADIUS));
    let sticky_dwell = step_dwell_break(bag, me.x, me.z, tick, in_combat, sticky, None, false);
    apply_dwell_break(bag, &sticky_dwell, tick);
    if sticky_dwell.break_key.is_some() {
        sticky = None;
    }

    let move_yaw_fov = player_move_yaw_for_fov(me);
    let heat_w = if opts.human_heat_weight.is_finite() { clamp(opts.human_heat_weight, 0.0, 2.0) } else { 1.0 };
    let heat_table = view.human_heat_by_pole;
    let score_heat = heat_table.is_some() && heat_w > 0.0;
    let heat_max = if score_heat { YAW_POLE_HUMAN_HEAT_MAX * heat_w } else { 0.0 };
    let base = if hunt_active {
        HUNT_YAW_POLE_WEIGHTS
    } else {
        opts.path_weights.unwrap_or(DEFAULT_YAW_POLE_WEIGHTS)
    };
    let weights = YawPoleScoreWeights { human_heat_max: heat_max, ..base };
    let exclude = if hunt_active { None } else { Some(PATH_OWN_DOOR_POLE_EXCLUDE) };
    if let (Some(ex), Some(s)) = (exclude, sticky)
        && let Some(own) = own_door_midpoint(&view.pole_map, pole_team(me.team))
        && distance_squared2(s.x - own.x, s.z - own.z) < ex * ex
    {
        sticky = None;
    }
    let others: Vec<&Player> = view.players.iter().filter(|p| p.alive && p.id != me.id).collect();
    let occupied = occupied_wall_pole_keys(wall_poles, &others);
    let ignore = merge_ignore_keys(&bag.yaw_pole_ignore, occupied);
    let collision = view.collision;
    let walkable = |tx: f64, tz: f64| -> bool {
        let dx = tx - me.x;
        let dz = tz - me.z;
        if dx * dx + dz * dz < 1e-8 {
            return true;
        }
        let yaw = yaw_from_world_direction(dx, dz);
        forward(collision, me.x, me.z, yaw, JUMP_PROBE_DIST) != ProbeClass::Blocked
    };
    let noise = bag.yaw_pole_noise.clone();
    let pick_input = PickYawPoleInput {
        x: me.x,
        z: me.z,
        yaw: me.yaw,
        move_yaw: move_yaw_fov,
        team: pole_team(me.team),
        map: view.pole_map,
        wall_poles,
        enemy_door_poles,
        blocks_los,
        pole_noise: Some(&noise),
        goal_point: (hunt_active || door_camp_travel).then_some(prior.goal),
        door_dist_point: if hunt_active { prior.door_dist_point } else { None },
        hard_prioritize_door_poles: !hunt_active,
        walkable_to: Some(&walkable),
        exclude_near_own_door_dist: exclude,
        weights,
        ignore_pole_keys: Some(&ignore),
        human_heat_by_pole: if score_heat { heat_table } else { None },
    };

    let new_pick = if is_yaw_pole_sticky_locked(me.x, me.z, sticky, still_visible) {
        None
    } else {
        pick_yaw_pole_target(&pick_input)
    };
    let stepped = step_sticky_yaw_pole(me.x, me.z, sticky, new_pick, false, still_visible);

    if arrived_sticky
        && let Some(s) = sticky
        && stepped.unlocked
    {
        record_yaw_pole_clear(&mut bag.yaw_pole_ignore, &yaw_pole_key(s.x, s.z));
    }
    if let Some(st) = stepped.sticky {
        let commit_key = yaw_pole_key(st.x, st.z);
        let prev_key = sticky.filter(|s| s.x.is_finite() && s.z.is_finite()).map(|s| yaw_pole_key(s.x, s.z));
        if prev_key.is_none() || (stepped.unlocked && prev_key.as_deref() != Some(commit_key.as_str())) {
            record_yaw_pole_commit(&mut bag.yaw_pole_commit_keys, &mut bag.yaw_pole_ignore, &commit_key);
        }
    }

    let next = match stepped.target {
        Some(t) => {
            let prev = read_pole_cache(bag);
            let same = prev
                .and_then(|c| c.target)
                .is_some_and(|pt| yaw_pole_key(pt.x, pt.z) == yaw_pole_key(t.x, t.z));
            if same {
                prev.and_then(|c| c.next)
            } else {
                pick_next_yaw_pole_target(&pick_input, Some(t))
            }
        }
        None => None,
    };
    let out = YawPoleNavDecision {
        mode: prior.mode,
        goal: prior.goal,
        camp_arrived: prior.camp_arrived,
        target: stepped.target,
        next,
    };
    write_pole_cache(bag, &out);
    bag.write_sticky(stepped.sticky);
    if !hunt_active {
        bag.clear_hunt();
    }
    if door_camp_travel {
        bag.door_camp_active = true;
        bag.door_camp_plant_x = prior.goal.x;
        bag.door_camp_plant_z = prior.goal.z;
    }
    out
}
