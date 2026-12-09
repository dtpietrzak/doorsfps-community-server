//! Port of `thoughts/helpers/navLayers.ts`, `doorCamp.ts`, `dwellBreak.ts`, and
//! the navMode / navGoal / doorCampLook step wrappers.

use super::{CADENCE_NAV_GOAL, CADENCE_NAV_MODE, ThinkCtx, ms_to_ticks, should_run_cadenced_step};
use crate::nav::{
    CoverDoorCampOpts, bot_lateral_bias, enemy_door_side, enemy_door_target,
    in_door_zone, own_door_target, pick_cover_door_camp, probe, resolve, yaw_toward,
};
use crate::player::Player;
use crate::rng::BotRng;
use crate::state::{BotBrainState, UNSET};
use crate::view::{other_team, pole_team};
use doors_bot_protocol::{BotTeam, ObjectiveDirective};
use doors_math::{PI, TWO_PI, clamp, clamp01, distance2, distance_squared2, max, min, round};
use doors_sim::player_clip::PLAYER_CLIP_RADIUS;
use doors_world::yaw_pole::{
    HUNT_DOOR_BIAS_FLIP_RADIUS, YawPoleMap, enemy_door_midpoint, is_yaw_pole_arrived,
    own_door_midpoint, yaw_pole_key, yaw_pole_map_center,
};
use doors_world::wall_corners::YAW_POLE_SKIP_RADIUS;
use doors_world::{DoorsMap, MapCollision, OrderedF64Map, ProbeClass, Vec2, corner_world, door_segment_fast};

const TICK_HZ: f64 = 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Path,
    Hunt,
    DoorCamp,
}

impl NavMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Hunt => "hunt",
            Self::DoorCamp => "doorCamp",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "path" => Some(Self::Path),
            "hunt" => Some(Self::Hunt),
            "doorCamp" => Some(Self::DoorCamp),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct NavModeDecision {
    pub mode: NavMode,
    pub force_noise_reroll: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct NavGoalDecision {
    pub mode: NavMode,
    pub goal: Vec2,
    pub door_dist_point: Option<Vec2>,
    pub camp_arrived: bool,
    pub force_noise_reroll: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct YawPoleNavDecision {
    pub mode: NavMode,
    pub goal: Vec2,
    pub camp_arrived: bool,
    pub target: Option<Vec2>,
    pub next: Option<Vec2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NudgeDir {
    Left,
    Right,
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct HeadingDecision {
    pub mode: NavMode,
    pub goal: Vec2,
    pub camp_arrived: bool,
    pub target: Option<Vec2>,
    pub next: Option<Vec2>,
    pub raw_look: f64,
    pub move_yaw: f64,
    pub nudge_dir: NudgeDir,
}

// ── hunt goal / door bias ──────────────────────────────────────────────────

pub fn nearest_hunt_goal_from(x: f64, z: f64, players: &[Player], self_id: &str, prefer_agents: bool) -> Option<Vec2> {
    let mut best = None;
    let mut best_d2 = f64::INFINITY;
    for p in players {
        if !p.alive || p.id == self_id {
            continue;
        }
        if if prefer_agents { !p.is_agent } else { p.is_agent } {
            continue;
        }
        let dx = p.x - x;
        let dz = p.z - z;
        let d2 = dx * dx + dz * dz;
        if d2 < best_d2 {
            best_d2 = d2;
            best = Some(Vec2::new(p.x, p.z));
        }
    }
    best
}

pub fn door_bias_midpoint(map: &YawPoleMap<'_>, team: BotTeam, bias_own: bool) -> Option<Vec2> {
    if bias_own {
        own_door_midpoint(map, pole_team(team))
    } else {
        enemy_door_midpoint(map, pole_team(team))
    }
}

/// Returns (bias_own, dist NaN-able).
pub fn step_hunt_door_bias(x: f64, z: f64, map: &YawPoleMap<'_>, team: BotTeam, bias_own: bool, prev_dist: f64) -> (bool, f64) {
    let Some(mid) = door_bias_midpoint(map, team, bias_own) else {
        return (bias_own, prev_dist);
    };
    let d = distance2(x - mid.x, z - mid.z);
    let was_outside = !prev_dist.is_finite() || prev_dist > HUNT_DOOR_BIAS_FLIP_RADIUS;
    if was_outside && d <= HUNT_DOOR_BIAS_FLIP_RADIUS {
        let next = !bias_own;
        let next_d = door_bias_midpoint(map, team, next).map_or(f64::NAN, |m| distance2(x - m.x, z - m.z));
        return (next, next_d);
    }
    (bias_own, d)
}

// ── doorCamp.ts ────────────────────────────────────────────────────────────

pub fn door_camp_occupy_radius() -> f64 {
    max(1.5, 2.0 * PLAYER_CLIP_RADIUS + 0.5)
}
pub const DOOR_CAMP_ARRIVE_EPS: f64 = 0.4;
const DOOR_CAMP_LATERAL_PAD: f64 = 0.35;
const DOOR_CAMP_LATERALS: [f64; 9] = [0.0, 0.7, -0.7, 1.4, -1.4, 2.1, -2.1, 2.8, -2.8];
pub const DOOR_CAMP_CLAIM_RADIUS: f64 = 4.0;
pub const DOOR_LIP_CAMP_SEC: f64 = 3.0;
pub const DOOR_PUSH_LIP_EXTRA_SEC: f64 = 5.0;
pub const DOOR_LIP_CAMP_AGGRESSION: f64 = 0.75;

pub fn lip_camp_sec_for_push(push: f64) -> f64 {
    let p = if push.is_finite() { min(1.0, max(0.0, push)) } else { 0.0 };
    DOOR_LIP_CAMP_SEC + p * DOOR_PUSH_LIP_EXTRA_SEC
}

pub fn wants_lip_door_camp(door_aggression: f64, tick: f64, door_change_tick: f64, lip_sec: f64) -> bool {
    if door_aggression.is_finite() && door_aggression >= DOOR_LIP_CAMP_AGGRESSION {
        return true;
    }
    if tick.is_finite() && door_change_tick.is_finite() {
        let remain = door_change_tick - tick;
        let sec = if lip_sec.is_finite() && lip_sec > 0.0 { lip_sec } else { DOOR_LIP_CAMP_SEC };
        return remain >= 0.0 && remain <= sec * TICK_HZ;
    }
    false
}

pub fn wants_enemy_door_camp(agent_aggression: f64) -> bool {
    agent_aggression.is_finite() && agent_aggression < 0.5
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

pub fn roll_camp_look_hold_sec(camping_anxiety: f64, rng: &mut BotRng) -> f64 {
    let a = clamp01(if camping_anxiety.is_finite() { camping_anxiety } else { 0.5 });
    let lo = lerp(2.0, 1.25, a);
    let hi = lerp(5.0, 2.0, a);
    let u = rng.next();
    let t = if u.is_finite() { clamp01(u) } else { 0.5 };
    lo + t * (hi - lo)
}

pub fn enemy_spawn_corners(map: &DoorsMap, team: BotTeam) -> [Vec2; 2] {
    let side = enemy_door_side(map, team);
    [corner_world(map.bounds, side.corners[0]), corner_world(map.bounds, side.corners[1])]
}

pub fn door_camp_look_yaw(from_x: f64, from_z: f64, map: &DoorsMap, team: BotTeam, look_index: u8) -> f64 {
    let c = enemy_spawn_corners(map, team)[usize::from(look_index.min(1))];
    yaw_toward(from_x, from_z, c.x, c.z)
}

pub fn door_camp_own_door_yaw(from_x: f64, from_z: f64, map: &DoorsMap, team: BotTeam) -> f64 {
    let own = own_door_target(map, team);
    yaw_toward(from_x, from_z, own.x, own.z)
}

pub fn door_camp_yaw_signed_delta(from: f64, to: f64) -> f64 {
    let mut d = to - from;
    while d > PI {
        d -= TWO_PI;
    }
    while d <= -PI {
        d += TWO_PI;
    }
    d
}

pub fn shortest_arc_passes_near(from_yaw: f64, to_yaw: f64, via_yaw: f64) -> bool {
    let near_eps = 0.45;
    let total = door_camp_yaw_signed_delta(from_yaw, to_yaw);
    if total.abs() < 1e-4 {
        return true;
    }
    let to_via = door_camp_yaw_signed_delta(from_yaw, via_yaw);
    if total > 0.0 {
        return to_via >= -near_eps && to_via <= total + near_eps;
    }
    to_via <= near_eps && to_via >= total - near_eps
}

pub fn pick_enemy_door_camp_plant(c: &MapCollision, team: BotTeam, avoid: &[Vec2], rng: &mut BotRng) -> Vec2 {
    let map = &c.map;
    let side = enemy_door_side(map, team);
    let base = enemy_door_target(map, team);
    let [d0, d1] = door_segment_fast(map.bounds, side);
    let mid_x = (d0.x + d1.x) * 0.5;
    let mid_z = (d0.z + d1.z) * 0.5;
    let along_x = d1.x - d0.x;
    let along_z = d1.z - d0.z;
    let along_len = {
        let l = distance2(along_x, along_z);
        if l == 0.0 || l.is_nan() { 1.0 } else { l }
    };
    let along_inv = 1.0 / along_len;
    let ux = along_x * along_inv;
    let uz = along_z * along_inv;
    let half_w = min(side.door_half_width, along_len * 0.5) - DOOR_CAMP_LATERAL_PAD;
    let max_along = max(0.4, half_w);
    let in_x = base.x - mid_x;
    let in_z = base.z - mid_z;
    let occupy = door_camp_occupy_radius();
    struct Sample {
        x: f64,
        z: f64,
        min_d: f64,
        lat_abs: f64,
    }
    let mut samples: Vec<Sample> = Vec::new();
    for lat in DOOR_CAMP_LATERALS {
        let j = lat + (rng.next() - 0.5) * 0.25;
        let along = clamp(j, -max_along, max_along);
        let r = resolve(c, mid_x + ux * along + in_x, mid_z + uz * along + in_z);
        let (x, z) = (r.x, r.z);
        if probe(c, x, z) != ProbeClass::Clear {
            continue;
        }
        if !in_door_zone(c, x, z, side) {
            continue;
        }
        let mut min_d = f64::INFINITY;
        for a in avoid {
            let d = distance2(x - a.x, z - a.z);
            if d < min_d {
                min_d = d;
            }
        }
        if !min_d.is_finite() {
            min_d = 999.0;
        }
        samples.push(Sample { x, z, min_d, lat_abs: along.abs() });
    }
    if samples.is_empty() {
        return base;
    }
    samples.sort_by(|a, b| {
        let a_free = if a.min_d >= occupy { 1.0 } else { 0.0 };
        let b_free = if b.min_d >= occupy { 1.0 } else { 0.0 };
        let v: f64 = if a_free != b_free {
            b_free - a_free
        } else if a.min_d != b.min_d {
            b.min_d - a.min_d
        } else {
            b.lat_abs - a.lat_abs
        };
        v.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    Vec2::new(samples[0].x, samples[0].z)
}

pub fn collect_enemy_door_camp_claims(map: &DoorsMap, team: BotTeam, players: &[Player], self_id: &str) -> Vec<Vec2> {
    let door = enemy_door_target(map, team);
    let r = DOOR_CAMP_CLAIM_RADIUS;
    players
        .iter()
        .filter(|p| p.alive && p.id != self_id && p.team == team && !p.is_agent)
        .filter(|p| distance_squared2(p.x - door.x, p.z - door.z) <= r * r)
        .map(|p| Vec2::new(p.x, p.z))
        .collect()
}

pub fn is_at_door_camp_plant(x: f64, z: f64, px: f64, pz: f64) -> bool {
    distance_squared2(x - px, z - pz) <= DOOR_CAMP_ARRIVE_EPS * DOOR_CAMP_ARRIVE_EPS
}

// ── dwellBreak.ts ──────────────────────────────────────────────────────────

pub const YAW_POLE_DWELL_MS: f64 = 3200.0;
pub const CAMP_PLANT_DWELL_MS: f64 = 4500.0;
pub const YAW_POLE_DWELL_NEAR_RADIUS: f64 = 2.25;
pub const YAW_POLE_DWELL_BAN_CLEARS: f64 = 3.0;
pub const CAMP_DWELL_FORCE_HUNT_MS: f64 = 4000.0;

#[derive(Debug, Clone)]
pub struct DwellBreakResult {
    pub break_key: Option<String>,
    pub clear_sticky: bool,
    pub clear_camp_plant: bool,
    pub dwell_key: Option<String>,
    pub dwell_since_tick: Option<f64>,
}

fn is_near(x: f64, z: f64, p: Vec2, r: f64) -> bool {
    let dx = x - p.x;
    let dz = z - p.z;
    dx * dx + dz * dz <= r * r
}

#[allow(clippy::too_many_arguments)]
pub fn step_dwell_break(
    bag: &BotBrainState,
    x: f64,
    z: f64,
    tick: f64,
    in_combat: bool,
    sticky: Option<Vec2>,
    camp_plant: Option<Vec2>,
    camp_arrived: bool,
) -> DwellBreakResult {
    let none = DwellBreakResult {
        break_key: None,
        clear_sticky: false,
        clear_camp_plant: false,
        dwell_key: None,
        dwell_since_tick: None,
    };
    let r = YAW_POLE_DWELL_NEAR_RADIUS;
    let anchor = sticky
        .filter(|s| s.x.is_finite() && s.z.is_finite() && is_near(x, z, *s, r))
        .map(|s| (false, yaw_pole_key(s.x, s.z)))
        .or_else(|| {
            camp_plant
                .filter(|p| camp_arrived && p.x.is_finite() && p.z.is_finite() && is_near(x, z, *p, r))
                .map(|p| (true, yaw_pole_key(p.x, p.z)))
        });
    let Some((is_camp, key)) = anchor else {
        return none;
    };
    if in_combat {
        return none;
    }
    let prev_key = if bag.dwell_break_key.is_empty() { None } else { Some(bag.dwell_break_key.as_str()) };
    let prev_since = if bag.dwell_break_since_tick.is_finite() { Some(bag.dwell_break_since_tick) } else { None };
    let since = if prev_key != Some(key.as_str()) || prev_since.is_none() { tick } else { prev_since.unwrap_or(tick) };
    let limit = if is_camp { ms_to_ticks(CAMP_PLANT_DWELL_MS) } else { ms_to_ticks(YAW_POLE_DWELL_MS) };
    if tick - since >= limit {
        return DwellBreakResult {
            break_key: Some(key),
            clear_sticky: true,
            clear_camp_plant: is_camp,
            dwell_key: None,
            dwell_since_tick: None,
        };
    }
    DwellBreakResult {
        break_key: None,
        clear_sticky: false,
        clear_camp_plant: false,
        dwell_key: Some(key),
        dwell_since_tick: Some(since),
    }
}

pub fn apply_dwell_break(bag: &mut BotBrainState, result: &DwellBreakResult, tick: f64) {
    match &result.dwell_key {
        None => {
            bag.dwell_break_key.clear();
            bag.dwell_break_since_tick = UNSET;
        }
        Some(k) => {
            bag.dwell_break_key = k.clone();
            bag.dwell_break_since_tick = result.dwell_since_tick.unwrap_or(0.0);
        }
    }
    let Some(break_key) = &result.break_key else {
        return;
    };
    let mut ignore = OrderedF64Map::new();
    for (k, rem) in bag.yaw_pole_ignore.iter() {
        if rem.is_finite() && rem > 0.0 {
            ignore.set(k, rem);
        }
    }
    let cur = ignore.get(break_key).unwrap_or(0.0);
    ignore.set(break_key, max(cur, YAW_POLE_DWELL_BAN_CLEARS));
    bag.yaw_pole_ignore = ignore;
    if result.clear_sticky {
        bag.write_sticky(None);
    }
    if result.clear_camp_plant {
        bag.door_camp_plant_x = UNSET;
        bag.door_camp_plant_z = UNSET;
        bag.door_camp_want_lip = false;
        bag.door_camp_active = false;
        if tick.is_finite() {
            bag.dwell_force_hunt_until_tick = tick + ms_to_ticks(CAMP_DWELL_FORCE_HUNT_MS);
        }
    }
    bag.dwell_break_key.clear();
    bag.dwell_break_since_tick = UNSET;
}

pub fn is_dwell_force_hunt_active(bag: &BotBrainState, tick: f64) -> bool {
    let until = bag.dwell_force_hunt_until_tick;
    until.is_finite() && tick < until
}

pub fn is_yaw_pole_sticky_locked(x: f64, z: f64, sticky: Option<Vec2>, still_visible: bool) -> bool {
    let Some(s) = sticky else {
        return false;
    };
    if !still_visible || !s.x.is_finite() || !s.z.is_finite() {
        return false;
    }
    !is_yaw_pole_arrived(x, z, s, YAW_POLE_SKIP_RADIUS)
}

// ── navMode ────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub fn step_nav_mode(
    doors_open: bool,
    is_grey_agent: bool,
    agent_aggression: f64,
    bag: &mut BotBrainState,
    rng: &mut BotRng,
    tick: f64,
    objective: Option<ObjectiveDirective>,
    push_capture: bool,
) -> NavModeDecision {
    let prev_doors_open = bag.hunt_doors_open;
    let force_hunt = is_dwell_force_hunt_active(bag, tick);
    let defend_own_door = !is_grey_agent && objective == Some(ObjectiveDirective::Defend);
    let roam_slay = !is_grey_agent && objective == Some(ObjectiveDirective::Slay);
    let prefer_camp = !is_grey_agent
        && !force_hunt
        && (defend_own_door || (!roam_slay && (push_capture || wants_enemy_door_camp(agent_aggression))));
    let can_closed_mode = !doors_open || defend_own_door || roam_slay;

    let mut hunt_active = bag.hunt_active && can_closed_mode && !prefer_camp;
    let mut door_camp_active = bag.door_camp_active && can_closed_mode && prefer_camp;
    let mut hunt_bias_own = bag.hunt_door_bias != "enemy";
    let mut force_noise_reroll = false;

    let initial_bias_own = |rng: &mut BotRng| -> bool {
        if is_grey_agent { false } else { rng.next() < 0.5 }
    };
    let enter_closed_mode = |bag: &mut BotBrainState,
                             rng: &mut BotRng,
                             door_camp_active: &mut bool,
                             hunt_active: &mut bool,
                             hunt_bias_own: &mut bool,
                             force_noise_reroll: &mut bool| {
        if prefer_camp {
            *door_camp_active = true;
            *hunt_active = false;
            *hunt_bias_own = true;
            bag.clear_hunt();
            bag.clear_door_camp();
        } else {
            *door_camp_active = false;
            *hunt_active = true;
            *hunt_bias_own = initial_bias_own(rng);
            bag.clear_door_camp();
            bag.hunt_door_bias = if *hunt_bias_own { "own" } else { "enemy" };
            bag.hunt_active = true;
        }
        *force_noise_reroll = true;
        bag.clear_sticky();
    };

    if bag.hunt_doors_sampled {
        if prev_doors_open && !doors_open {
            enter_closed_mode(bag, rng, &mut door_camp_active, &mut hunt_active, &mut hunt_bias_own, &mut force_noise_reroll);
        } else if !prev_doors_open && doors_open && !defend_own_door && !roam_slay {
            hunt_active = false;
            door_camp_active = false;
            hunt_bias_own = true;
            bag.clear_door_camp();
            bag.clear_hunt();
            force_noise_reroll = true;
            bag.clear_sticky();
        }
    } else if can_closed_mode {
        if prefer_camp {
            door_camp_active = true;
            hunt_active = false;
            if !bag.has_door_camp_plant() {
                bag.door_camp_plant_x = UNSET;
                bag.door_camp_plant_z = UNSET;
            }
        } else {
            door_camp_active = false;
            hunt_active = true;
            if bag.hunt_door_bias != "own" && bag.hunt_door_bias != "enemy" {
                hunt_bias_own = initial_bias_own(rng);
            }
        }
        force_noise_reroll = !bag.yaw_pole_noise_ready;
        if force_noise_reroll {
            bag.clear_sticky();
        }
    }

    if (defend_own_door && !force_hunt && !door_camp_active)
        || (roam_slay && !hunt_active)
        || (push_capture && prefer_camp && !doors_open && !door_camp_active)
    {
        enter_closed_mode(bag, rng, &mut door_camp_active, &mut hunt_active, &mut hunt_bias_own, &mut force_noise_reroll);
    }

    if force_hunt && can_closed_mode {
        door_camp_active = false;
        hunt_active = true;
        if bag.hunt_door_bias != "own" && bag.hunt_door_bias != "enemy" {
            hunt_bias_own = initial_bias_own(rng);
        }
        bag.clear_door_camp();
    }

    if doors_open && !defend_own_door && !roam_slay {
        hunt_active = false;
        door_camp_active = false;
    }
    if door_camp_active {
        hunt_active = false;
    }
    if hunt_active {
        door_camp_active = false;
    }

    bag.hunt_doors_open = doors_open;
    bag.hunt_doors_sampled = true;
    if door_camp_active {
        bag.door_camp_active = true;
        bag.clear_hunt();
    } else if hunt_active {
        bag.hunt_active = true;
        bag.hunt_door_bias = if hunt_bias_own { "own" } else { "enemy" };
        bag.clear_door_camp();
    } else {
        bag.clear_hunt();
        bag.clear_door_camp();
    }
    let mode = if door_camp_active {
        NavMode::DoorCamp
    } else if hunt_active {
        NavMode::Hunt
    } else {
        NavMode::Path
    };
    NavModeDecision { mode, force_noise_reroll }
}

fn should_force_nav_mode(bag: &BotBrainState, doors_open: bool, tick: f64, objective: Option<ObjectiveDirective>, push_capture: bool) -> bool {
    if !bag.hunt_doors_sampled {
        return true;
    }
    if push_capture && !doors_open && bag.hunt_active && !is_dwell_force_hunt_active(bag, tick) {
        return true;
    }
    if bag.hunt_doors_open != doors_open {
        return true;
    }
    if is_dwell_force_hunt_active(bag, tick) && bag.door_camp_active {
        return true;
    }
    if objective == Some(ObjectiveDirective::Defend) && !bag.door_camp_active {
        return true;
    }
    if objective == Some(ObjectiveDirective::Slay) && !bag.hunt_active {
        return true;
    }
    if objective == Some(ObjectiveDirective::Capture) && doors_open && (bag.door_camp_active || bag.hunt_active) {
        return true;
    }
    false
}

pub fn run_nav_mode_step(ctx: &ThinkCtx<'_>, bag: &mut BotBrainState, agent_aggression: f64, rng: &mut BotRng) -> NavModeDecision {
    let view = ctx.view;
    let me = view.me;
    let doors_open = view.doors_open;
    let tick = view.tick;
    let objective = view.objective_directive;
    let push_capture = view.capture_push() > 0.0;
    let force = should_force_nav_mode(bag, doors_open, tick, objective, push_capture);
    if !should_run_cadenced_step(CADENCE_NAV_MODE, tick, &me.id, force) {
        let mode = if bag.door_camp_active {
            NavMode::DoorCamp
        } else if bag.hunt_active {
            NavMode::Hunt
        } else {
            NavMode::Path
        };
        return NavModeDecision { mode, force_noise_reroll: false };
    }
    step_nav_mode(doors_open, me.is_agent, agent_aggression, bag, rng, tick, objective, push_capture)
}

// ── navGoal ────────────────────────────────────────────────────────────────

fn nearest_enemy_player_goal(x: f64, z: f64, players: &[Player], self_id: &str, team: BotTeam) -> Option<Vec2> {
    let mut best = None;
    let mut best_d2 = f64::INFINITY;
    for p in players {
        if !p.alive || p.id == self_id {
            continue;
        }
        if !p.is_agent && p.team == team {
            continue;
        }
        let dx = p.x - x;
        let dz = p.z - z;
        let d2 = dx * dx + dz * dz;
        if d2 < best_d2 {
            best_d2 = d2;
            best = Some(Vec2::new(p.x, p.z));
        }
    }
    best
}

fn read_nav_goal_cache(bag: &BotBrainState) -> Option<NavGoalDecision> {
    if !bag.cadence_nav_goal_valid || !bag.cadence_nav_goal_x.is_finite() || !bag.cadence_nav_goal_z.is_finite() {
        return None;
    }
    let door_dist_point = if bag.cadence_nav_goal_has_door_dist
        && bag.cadence_nav_goal_door_dist_x.is_finite()
        && bag.cadence_nav_goal_door_dist_z.is_finite()
    {
        Some(Vec2::new(bag.cadence_nav_goal_door_dist_x, bag.cadence_nav_goal_door_dist_z))
    } else {
        None
    };
    let mode = NavMode::parse(bag.cadence_nav_goal_mode)?;
    Some(NavGoalDecision {
        mode,
        goal: Vec2::new(bag.cadence_nav_goal_x, bag.cadence_nav_goal_z),
        door_dist_point,
        camp_arrived: bag.cadence_nav_goal_camp_arrived,
        force_noise_reroll: bag.cadence_nav_goal_force_noise_reroll,
    })
}

fn write_nav_goal_cache(bag: &mut BotBrainState, out: &NavGoalDecision) {
    bag.cadence_nav_goal_valid = true;
    bag.cadence_nav_goal_mode = out.mode.as_str();
    bag.cadence_nav_goal_x = out.goal.x;
    bag.cadence_nav_goal_z = out.goal.z;
    if let Some(d) = out.door_dist_point {
        bag.cadence_nav_goal_has_door_dist = true;
        bag.cadence_nav_goal_door_dist_x = d.x;
        bag.cadence_nav_goal_door_dist_z = d.z;
    } else {
        bag.cadence_nav_goal_has_door_dist = false;
        bag.cadence_nav_goal_door_dist_x = f64::NAN;
        bag.cadence_nav_goal_door_dist_z = f64::NAN;
    }
    bag.cadence_nav_goal_camp_arrived = out.camp_arrived;
    bag.cadence_nav_goal_force_noise_reroll = out.force_noise_reroll;
}

pub fn run_nav_goal_step(ctx: &ThinkCtx<'_>, prior: NavModeDecision, bag: &mut BotBrainState, rng: &mut BotRng, door_aggression: f64) -> NavGoalDecision {
    let view = ctx.view;
    let me = view.me;
    let force = prior.force_noise_reroll
        || match read_nav_goal_cache(bag) {
            None => true,
            Some(c) => c.mode != prior.mode || (prior.mode == NavMode::DoorCamp && !bag.has_door_camp_plant()),
        };
    if !should_run_cadenced_step(CADENCE_NAV_GOAL, view.tick, &me.id, force)
        && let Some(cache) = read_nav_goal_cache(bag)
        && cache.mode == prior.mode
    {
        let camp_arrived = prior.mode == NavMode::DoorCamp
            && bag.has_door_camp_plant()
            && is_at_door_camp_plant(me.x, me.z, bag.door_camp_plant_x, bag.door_camp_plant_z);
        return NavGoalDecision {
            mode: prior.mode,
            goal: cache.goal,
            door_dist_point: cache.door_dist_point,
            camp_arrived,
            force_noise_reroll: false,
        };
    }
    let out = step_nav_goal(ctx, prior, bag, rng, door_aggression);
    write_nav_goal_cache(bag, &out);
    out
}

fn step_nav_goal(ctx: &ThinkCtx<'_>, prior: NavModeDecision, bag: &mut BotBrainState, rng: &mut BotRng, door_aggression: f64) -> NavGoalDecision {
    let view = ctx.view;
    let me = view.me;
    let perc = ctx.perception.as_ref().expect("perception");
    let map = view.map;
    let team = me.team;
    let mode = prior.mode;
    let force_noise_reroll = prior.force_noise_reroll;
    let enemy_door = perc.enemy_door;
    let is_grey_agent = me.is_agent;
    let defend_own = !is_grey_agent && view.objective_directive == Some(ObjectiveDirective::Defend);
    let roam_slay = !is_grey_agent && view.objective_directive == Some(ObjectiveDirective::Slay);

    if mode == NavMode::DoorCamp {
        let own_door = own_door_target(map, team);
        let camp_anchor = if defend_own { own_door } else { enemy_door };
        let opposite = if defend_own { enemy_door } else { own_door };
        if bag.has_door_camp_plant() {
            let d_target = distance2(bag.door_camp_plant_x - camp_anchor.x, bag.door_camp_plant_z - camp_anchor.z);
            let d_opp = distance2(bag.door_camp_plant_x - opposite.x, bag.door_camp_plant_z - opposite.z);
            if d_opp < d_target {
                bag.door_camp_plant_x = UNSET;
                bag.door_camp_plant_z = UNSET;
            }
        }
        let want_lip = if defend_own {
            false
        } else {
            wants_lip_door_camp(door_aggression, view.tick, view.door_change_tick, lip_camp_sec_for_push(view.capture_push()))
        };
        if bag.door_camp_want_lip != want_lip {
            bag.door_camp_want_lip = want_lip;
            bag.door_camp_plant_x = UNSET;
            bag.door_camp_plant_z = UNSET;
        }
        if !bag.has_door_camp_plant() {
            let claim_team = if defend_own { other_team(team) } else { team };
            let mut claims = collect_enemy_door_camp_claims(map, claim_team, view.players, &me.id);
            for c in view.teammate_camps {
                claims.push(Vec2::new(c.x, c.z));
            }
            let plant = if want_lip {
                pick_enemy_door_camp_plant(view.collision, team, &claims, rng)
            } else {
                let opts = CoverDoorCampOpts {
                    avoid: &claims,
                    lateral_bias: bot_lateral_bias(&me.id),
                    prefer_tight: !defend_own && door_aggression >= 0.5,
                    ..CoverDoorCampOpts::default()
                };
                pick_cover_door_camp(view.collision, camp_anchor, &opts, &mut || rng.next())
            };
            bag.door_camp_plant_x = plant.x;
            bag.door_camp_plant_z = plant.z;
        }
        if bag.has_door_camp_plant() {
            bag.door_camp_active = true;
            let (px, pz) = (bag.door_camp_plant_x, bag.door_camp_plant_z);
            return NavGoalDecision {
                mode,
                goal: Vec2::new(px, pz),
                door_dist_point: None,
                camp_arrived: is_at_door_camp_plant(me.x, me.z, px, pz),
                force_noise_reroll,
            };
        }
        return NavGoalDecision { mode, goal: camp_anchor, door_dist_point: None, camp_arrived: false, force_noise_reroll };
    }

    if mode == NavMode::Hunt {
        let pm = &view.pole_map;
        let bias_own = bag.hunt_door_bias != "enemy";
        let (bias_own, dist) = step_hunt_door_bias(me.x, me.z, pm, team, bias_own, bag.hunt_door_bias_dist);
        bag.hunt_door_bias = if bias_own { "own" } else { "enemy" };
        bag.hunt_door_bias_dist = if dist.is_finite() { dist } else { UNSET };
        bag.hunt_active = true;
        let live = if roam_slay {
            nearest_enemy_player_goal(me.x, me.z, view.players, &me.id, team)
        } else {
            perc.nearest_hunt_goal.map(|g| Vec2::new(g.x, g.z))
        };
        let goal = if let Some(live) = live {
            bag.hunt_last_agent_x = live.x;
            bag.hunt_last_agent_z = live.z;
            live
        } else if bag.hunt_last_agent_x.is_finite() && bag.hunt_last_agent_z.is_finite() {
            Vec2::new(bag.hunt_last_agent_x, bag.hunt_last_agent_z)
        } else {
            yaw_pole_map_center(pm)
        };
        let door_dist_point = door_bias_midpoint(pm, team, bias_own);
        return NavGoalDecision { mode, goal, door_dist_point, camp_arrived: false, force_noise_reroll };
    }

    NavGoalDecision { mode: NavMode::Path, goal: enemy_door, door_dist_point: None, camp_arrived: false, force_noise_reroll }
}

// ── doorCampLook ───────────────────────────────────────────────────────────

pub fn run_door_camp_look_step(ctx: &ThinkCtx<'_>, prior: HeadingDecision, bag: &mut BotBrainState, camping_anxiety: f64, rng: &mut BotRng) -> HeadingDecision {
    let view = ctx.view;
    let me = view.me;
    let team = if !me.is_agent && view.objective_directive == Some(ObjectiveDirective::Defend) {
        other_team(me.team)
    } else {
        me.team
    };
    if prior.mode != NavMode::DoorCamp || !prior.camp_arrived {
        return prior;
    }
    let map = view.map;
    let tick = view.tick;
    let (px, pz) = (prior.goal.x, prior.goal.z);
    let mut look_index: u8 = if bag.door_camp_look_index == 1.0 { 1 } else { 0 };
    let mut via_own = bag.door_camp_via_own;
    let mut next_switch_at = bag.door_camp_next_switch_at;
    if !next_switch_at.is_finite() {
        look_index = if rng.next() < 0.5 { 0 } else { 1 };
        via_own = false;
        let hold = roll_camp_look_hold_sec(camping_anxiety, rng);
        next_switch_at = tick + max(1.0, round(hold * TICK_HZ));
    } else if tick >= next_switch_at {
        let from_index = look_index;
        look_index = if from_index == 0 { 1 } else { 0 };
        let from_yaw = door_camp_look_yaw(px, pz, map, team, from_index);
        let to_yaw = door_camp_look_yaw(px, pz, map, team, look_index);
        let own_yaw = door_camp_own_door_yaw(px, pz, map, team);
        via_own = !shortest_arc_passes_near(from_yaw, to_yaw, own_yaw);
        let hold = roll_camp_look_hold_sec(camping_anxiety, rng);
        next_switch_at = tick + max(1.0, round(hold * TICK_HZ));
    }
    let raw_look = if via_own {
        let own_yaw = door_camp_own_door_yaw(px, pz, map, team);
        if door_camp_yaw_signed_delta(me.yaw, own_yaw).abs() < 0.35 {
            via_own = false;
            door_camp_look_yaw(px, pz, map, team, look_index)
        } else {
            own_yaw
        }
    } else {
        door_camp_look_yaw(px, pz, map, team, look_index)
    };
    bag.door_camp_look_index = f64::from(look_index);
    bag.door_camp_via_own = via_own;
    bag.door_camp_next_switch_at = next_switch_at;
    bag.door_camp_active = true;
    bag.door_camp_plant_x = px;
    bag.door_camp_plant_z = pz;
    HeadingDecision { raw_look, move_yaw: raw_look, next: None, ..prior }
}
