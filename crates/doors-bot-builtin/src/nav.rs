//! Port of `helpers/nav.ts` + `navigation/heading.ts` + `navigation/probes.ts`,
//! plus TS-default wrappers over `MapCollision`.

use doors_bot_protocol::BotTeam;
use doors_math::{
    HALF_PI, PI, QUARTER_PI, angle_delta, approximate_distance2, clamp, distance2, distance3,
    distance_squared2, fast_atan2, fast_sin_cos, max, min, yaw_from_world_direction,
};
use doors_sim::constants::MOVE_STAND_EYE;
use doors_world::{
    DOOR_CAPTURE_RADIUS, DoorsMap, MapCollision, PLAYER_RADIUS, ProbeClass,
    STAND_COLLISION_HEIGHT, TeamSide, Vec2, Vec3, door_segment_fast,
};

// ── TS-default collision wrappers ──────────────────────────────────────────

/// `collision.resolvePosition(x, z)` with every default.
pub fn resolve(c: &MapCollision, x: f64, z: f64) -> Vec2 {
    c.resolve_position(x, z, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0)
}

/// `collision.classifyProbe(x, z)`.
pub fn probe(c: &MapCollision, x: f64, z: f64) -> ProbeClass {
    c.classify_probe(x, z, PLAYER_RADIUS)
}

/// `collision.classifyForward(x, z, yaw, distance)`.
pub fn forward(c: &MapCollision, x: f64, z: f64, yaw: f64, distance: f64) -> ProbeClass {
    c.classify_forward(x, z, yaw, distance, PLAYER_RADIUS)
}

/// `collision.isInDoorZone(x, z, side)`.
pub fn in_door_zone(c: &MapCollision, x: f64, z: f64, side: TeamSide) -> bool {
    c.is_in_door_zone(x, z, side, DOOR_CAPTURE_RADIUS)
}

// ── heading.ts ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MovementKeys {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
}

pub fn yaw_toward(from_x: f64, from_z: f64, to_x: f64, to_z: f64) -> f64 {
    yaw_from_world_direction(to_x - from_x, to_z - from_z)
}

pub fn move_keys_for_world_yaw(look_yaw: f64, move_yaw: f64, dead_zone: f64) -> MovementKeys {
    let mv = fast_sin_cos(move_yaw);
    let look = fast_sin_cos(look_yaw);
    let move_x = -mv.sin;
    let move_z = -mv.cos;
    let forward_x = -look.sin;
    let forward_z = -look.cos;
    let right_x = look.cos;
    let right_z = -look.sin;
    let forward_amount = move_x * forward_x + move_z * forward_z;
    let right_amount = move_x * right_x + move_z * right_z;
    let threshold = max(0.05, dead_zone);
    MovementKeys {
        forward: forward_amount > threshold,
        backward: forward_amount < -threshold,
        left: right_amount < -threshold,
        right: right_amount > threshold,
    }
}

pub const DEFAULT_MOVE_DEAD_ZONE: f64 = 0.28;

pub fn pitch_toward(from_x: f64, from_y: f64, from_z: f64, to_x: f64, to_y: f64, to_z: f64) -> f64 {
    let dx = to_x - from_x;
    let dy = to_y - from_y;
    let dz = to_z - from_z;
    let horizontal = distance2(dx, dz);
    if horizontal < 0.35 {
        return clamp(fast_atan2(dy, max(horizontal, 0.35)), -0.2, 0.15);
    }
    fast_atan2(dy, horizontal)
}

pub fn point_along_yaw(x: f64, z: f64, yaw: f64, distance: f64) -> Vec2 {
    let d = fast_sin_cos(yaw);
    Vec2::new(x - d.sin * distance, z - d.cos * distance)
}

// ── probes.ts ──────────────────────────────────────────────────────────────

pub const DEFAULT_SPRINT_OPEN_DISTANCE: f64 = 2.0;
const WALL_AHEAD_DISTANCE: f64 = 0.85;
const WALL_CONTACT_LOOK_DISTANCE: f64 = 0.7;
const WALL_SEE_AHEAD_DISTANCES: [f64; 4] = [0.55, 1.0, 1.6, 2.4];
const JUMP_PROBE_DISTANCES: [f64; 5] = [0.5, 0.75, 0.95, 1.2, 1.45];
const HALF_WALL_FACE_OFFSETS: [f64; 18] = [
    0.0, 0.15, -0.15, 0.3, -0.3, 0.5, -0.5, 0.75, -0.75, 1.0, -1.0, 1.25, -1.25, HALF_PI,
    -HALF_PI, PI * 0.75, -PI * 0.75, PI,
];

pub fn has_open_space_ahead(c: &MapCollision, x: f64, z: f64, yaw: f64, distance: f64) -> bool {
    let step = 0.4;
    let mut sample = step;
    while sample <= distance + 0.000_001 {
        if forward(c, x, z, yaw, sample) != ProbeClass::Clear {
            return false;
        }
        sample += step;
    }
    forward(c, x, z, yaw, distance) == ProbeClass::Clear
}

pub fn is_look_into_full_wall(c: &MapCollision, x: f64, z: f64, yaw: f64) -> bool {
    let max_distance = WALL_CONTACT_LOOK_DISTANCE;
    for sample in [0.35, 0.5, max_distance] {
        if sample > max_distance + 0.000_001 {
            break;
        }
        if forward(c, x, z, yaw, sample) == ProbeClass::Blocked {
            return true;
        }
    }
    false
}

fn is_wall_blocking_ahead(c: &MapCollision, x: f64, z: f64, yaw: f64) -> bool {
    if forward(c, x, z, yaw, WALL_AHEAD_DISTANCE) == ProbeClass::Blocked {
        return true;
    }
    forward(c, x, z, yaw, 0.55) == ProbeClass::Blocked
}

pub fn is_full_wall_ahead(c: &MapCollision, x: f64, z: f64, yaw: f64, max_distance: f64) -> bool {
    for sample in WALL_SEE_AHEAD_DISTANCES {
        if sample > max_distance + 0.000_001 {
            break;
        }
        if forward(c, x, z, yaw, sample) == ProbeClass::Blocked {
            return true;
        }
    }
    if max_distance > 2.4 {
        let mut sample = 2.8;
        while sample <= max_distance + 0.000_001 {
            if forward(c, x, z, yaw, sample) == ProbeClass::Blocked {
                return true;
            }
            sample += 0.55;
        }
    }
    is_wall_blocking_ahead(c, x, z, yaw)
}

fn face_yaw_from_jumpable_probe(c: &MapCollision, x: f64, z: f64, yaw: f64, probe_distance: f64) -> Option<f64> {
    let target = point_along_yaw(x, z, yaw, probe_distance);
    let resolved = c.resolve_position(target.x, target.z, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
    let ox = resolved.x - target.x;
    let oz = resolved.z - target.z;
    if distance_squared2(ox, oz) < 0.000_000_01 {
        return None;
    }
    Some(fast_atan2(ox, oz))
}

pub fn estimate_half_wall_face_yaw(c: &MapCollision, x: f64, z: f64, seed_yaw: f64) -> Option<f64> {
    let mut best_face = None;
    let mut best_score = f64::INFINITY;
    for offset in HALF_WALL_FACE_OFFSETS {
        let yaw = seed_yaw + offset;
        for probe_distance in JUMP_PROBE_DISTANCES {
            if forward(c, x, z, yaw, probe_distance) != ProbeClass::Jumpable {
                continue;
            }
            let Some(face) = face_yaw_from_jumpable_probe(c, x, z, yaw, probe_distance) else {
                continue;
            };
            let score = probe_distance + angle_delta(yaw, face).abs() * 0.35;
            if score < best_score {
                best_score = score;
                best_face = Some(face);
            }
            break;
        }
    }
    best_face
}

// ── nav.ts ─────────────────────────────────────────────────────────────────

pub const STUCK_MOVE_EPS: f64 = 0.02;
pub const JUMP_PROBE_DIST: f64 = 0.95;
pub const SPRINT_OPEN_DIST: f64 = 2.0;
const DOOR_NAV_INSET: f64 = 0.28;
pub const DOOR_APPROACH_DIST: f64 = 3.5;

pub fn own_side(map: &DoorsMap, team: BotTeam) -> TeamSide {
    match team {
        BotTeam::A => map.team_a,
        BotTeam::B => map.team_b,
    }
}

pub fn enemy_door_side(map: &DoorsMap, team: BotTeam) -> TeamSide {
    match team {
        BotTeam::A => map.team_b,
        BotTeam::B => map.team_a,
    }
}

pub fn enemy_door_target(map: &DoorsMap, team: BotTeam) -> Vec2 {
    door_nav_point(map, enemy_door_side(map, team))
}

pub fn own_door_target(map: &DoorsMap, team: BotTeam) -> Vec2 {
    door_nav_point(map, own_side(map, team))
}

fn door_midpoint(map: &DoorsMap, side: TeamSide) -> Vec2 {
    let [d0, d1] = door_segment_fast(map.bounds, side);
    Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5)
}

/// JS `a || 1` for a length.
fn or_one(v: f64) -> f64 {
    if v == 0.0 || v.is_nan() { 1.0 } else { v }
}

fn door_nav_point(map: &DoorsMap, side: TeamSide) -> Vec2 {
    let mid = door_midpoint(map, side);
    let center = map_center(map);
    let dx = center.x - mid.x;
    let dz = center.z - mid.z;
    let inv = 1.0 / or_one(distance2(dx, dz));
    Vec2::new(mid.x + dx * inv * DOOR_NAV_INSET, mid.z + dz * inv * DOOR_NAV_INSET)
}

pub fn is_in_enemy_door_zone(c: &MapCollision, x: f64, z: f64, team: BotTeam) -> bool {
    in_door_zone(c, x, z, enemy_door_side(&c.map, team))
}

pub fn map_center(map: &DoorsMap) -> Vec2 {
    let b = map.bounds;
    Vec2::new((b.min_x + b.max_x) * 0.5, (b.min_z + b.max_z) * 0.5)
}

pub fn door_camp_anchor(map: &DoorsMap, door: Vec2, inset: f64) -> Vec2 {
    let center = map_center(map);
    let dx = center.x - door.x;
    let dz = center.z - door.z;
    let inv = 1.0 / or_one(distance2(dx, dz));
    Vec2::new(door.x + dx * inv * inset, door.z + dz * inv * inset)
}

const CAMP_EYE_Y: f64 = MOVE_STAND_EYE;
const CAMP_DOOR_SIGHT_Y: f64 = 1.2;
pub const CAMP_MIN_DOOR_DIST: f64 = 3.4;
pub const CAMP_MAX_DOOR_DIST: f64 = 11.0;
const CAMP_SWEET_DIST_MIN: f64 = 4.0;
const CAMP_SWEET_DIST_MAX: f64 = 8.5;
pub const CAMP_OCCUPY_RADIUS: f64 = 3.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverCampPickMode {
    Best,
    NextBest,
    FarFromEnemy,
    Spread,
}

/// `botLateralBias`: djb2 over UTF-16 code units.
pub fn bot_lateral_bias(player_id: &str) -> f64 {
    let mut h: i32 = 5381;
    for unit in player_id.encode_utf16() {
        h = (h.wrapping_shl(5)).wrapping_add(h).wrapping_add(i32::from(unit));
    }
    let u = f64::from((h as u32) % 1000) / 999.0;
    u * 2.0 - 1.0
}

pub fn min_dist_to_claims(x: f64, z: f64, avoid: &[Vec2]) -> f64 {
    let mut best = 1e30;
    for a in avoid {
        let d = approximate_distance2(x - a.x, z - a.z);
        if d < best {
            best = d;
        }
    }
    best
}

pub fn has_camp_line_of_sight(
    c: &MapCollision,
    from_x: f64,
    from_z: f64,
    to_x: f64,
    to_z: f64,
    eye_y: f64,
    target_y: f64,
) -> bool {
    let dx = to_x - from_x;
    let dy = target_y - eye_y;
    let dz = to_z - from_z;
    let dist = distance3(dx, dy, dz);
    if dist < 0.05 {
        return true;
    }
    match c.raycast_solid(Vec3::new(from_x, eye_y, from_z), Vec3::new(dx, dy, dz), dist) {
        None => true,
        Some(w) => w >= dist - 0.08,
    }
}

pub fn has_adjacent_wall_cover(c: &MapCollision, x: f64, z: f64) -> bool {
    let probe_dist = 1.05;
    let dir_x = [1.0, -1.0, 0.0, 0.0, 0.71, -0.71, 0.71, -0.71];
    let dir_z = [0.0, 0.0, 1.0, -1.0, 0.71, 0.71, -0.71, -0.71];
    for i in 0..8 {
        if probe(c, x + dir_x[i] * probe_dist, z + dir_z[i] * probe_dist) == ProbeClass::Blocked {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Copy)]
struct CampSample {
    x: f64,
    z: f64,
    score: f64,
}

pub fn is_near_camp_claim(x: f64, z: f64, avoid: &[Vec2], radius: f64) -> bool {
    let r2 = radius * radius;
    avoid.iter().any(|a| {
        let dx = x - a.x;
        let dz = z - a.z;
        dx * dx + dz * dz < r2
    })
}

pub struct CoverDoorCampOpts<'a> {
    pub min_door_dist: f64,
    pub max_door_dist: f64,
    pub prefer_tight: bool,
    pub prefer_mid: bool,
    pub avoid: &'a [Vec2],
    pub avoid_radius: f64,
    pub pick_mode: CoverCampPickMode,
    pub enemy_door: Option<Vec2>,
    pub lateral_bias: f64,
}

impl Default for CoverDoorCampOpts<'_> {
    fn default() -> Self {
        Self {
            min_door_dist: CAMP_MIN_DOOR_DIST,
            max_door_dist: CAMP_MAX_DOOR_DIST,
            prefer_tight: false,
            prefer_mid: false,
            avoid: &[],
            avoid_radius: CAMP_OCCUPY_RADIUS,
            pick_mode: CoverCampPickMode::Best,
            enemy_door: None,
            lateral_bias: 0.0,
        }
    }
}

pub fn pick_cover_door_camp(
    c: &MapCollision,
    door: Vec2,
    opts: &CoverDoorCampOpts<'_>,
    rng: &mut dyn FnMut() -> f64,
) -> Vec2 {
    let map = &c.map;
    let center = map_center(map);
    let min_dist = opts.min_door_dist;
    let max_dist = opts.max_door_dist;
    let avoid = opts.avoid;
    let refuse_occupied = !avoid.is_empty();
    let ix = center.x - door.x;
    let iz = center.z - door.z;
    let i_inv = 1.0 / or_one(distance2(ix, iz));
    let in_x = ix * i_inv;
    let in_z = iz * i_inv;
    let lat_x = -in_z;
    let lat_z = in_x;
    let depths: [f64; 7] = if opts.prefer_tight {
        [3.6, 4.4, 5.2, 6.2, 7.2, 8.5, 10.0]
    } else if opts.prefer_mid {
        [5.8, 6.8, 7.8, 9.0, 10.5, 5.0, 4.2]
    } else {
        [4.2, 5.0, 5.8, 6.8, 7.8, 9.0, 10.5]
    };
    let laterals = [0.0, 1.4, -1.4, 2.4, -2.4, 3.6, -3.6, 5.0, -5.0, 6.5, -6.5, 8.0, -8.0];
    let mut free = Vec::new();
    let mut occupied = Vec::new();
    for depth in depths {
        for lat in laterals {
            let j_lat = lat + (rng() - 0.5) * 0.55;
            let j_depth = depth + (rng() - 0.5) * 0.4;
            let raw_x = door.x + in_x * j_depth + lat_x * j_lat;
            let raw_z = door.z + in_z * j_depth + lat_z * j_lat;
            let r = resolve(c, raw_x, raw_z);
            let (x, z) = (r.x, r.z);
            if probe(c, x, z) != ProbeClass::Clear {
                continue;
            }
            let door_dist = distance2(x - door.x, z - door.z);
            if door_dist < min_dist || door_dist > max_dist {
                continue;
            }
            let inward = (x - door.x) * in_x + (z - door.z) * in_z;
            if inward < min_dist * 0.55 {
                continue;
            }
            if !has_camp_line_of_sight(c, x, z, door.x, door.z, CAMP_EYE_Y, CAMP_DOOR_SIGHT_Y) {
                continue;
            }
            let lat_signed = (x - door.x) * lat_x + (z - door.z) * lat_z;
            let lat_off = lat_signed.abs();
            let mut score = 0.0;
            score += min(lat_off, 7.0) * 1.35;
            if lat_off < 1.0 {
                score -= 4.5;
            } else if lat_off < 2.0 {
                score -= 1.5;
            }
            if opts.lateral_bias != 0.0 {
                score += opts.lateral_bias * lat_signed * 0.9;
            }
            if !avoid.is_empty() {
                let d_claim = min_dist_to_claims(x, z, avoid);
                if d_claim.is_finite() {
                    score += min(d_claim, 10.0) * 0.95;
                }
            }
            if (CAMP_SWEET_DIST_MIN..=CAMP_SWEET_DIST_MAX).contains(&door_dist) {
                score += 2.5;
            } else if door_dist < CAMP_SWEET_DIST_MIN {
                score -= (CAMP_SWEET_DIST_MIN - door_dist) * 1.2;
            } else {
                score -= (door_dist - CAMP_SWEET_DIST_MAX) * 0.45;
            }
            if opts.prefer_tight && door_dist <= 6.5 {
                score += 1.2;
            }
            if opts.prefer_mid && door_dist >= 6.0 {
                score += 1.4;
            }
            let adjacent = has_adjacent_wall_cover(c, x, z);
            if adjacent {
                score += 6.5;
            }
            let covered_from_mid =
                !has_camp_line_of_sight(c, center.x, center.z, x, z, CAMP_EYE_Y, CAMP_EYE_Y);
            if covered_from_mid && adjacent {
                score += 5.0;
            } else if covered_from_mid {
                score += 2.0;
            }
            score += rng() * 0.35;
            let sample = CampSample { x, z, score };
            if is_near_camp_claim(x, z, avoid, opts.avoid_radius) {
                occupied.push(sample);
            } else {
                free.push(sample);
            }
        }
    }
    if let Some(p) = select_camp_sample(&free, &occupied, opts.pick_mode, opts.enemy_door, refuse_occupied) {
        return Vec2::new(p.x, p.z);
    }
    fallback_door_camp(c, door, lat_x, lat_z, opts, min_dist, refuse_occupied, rng)
}

fn select_camp_sample(
    free: &[CampSample],
    occupied: &[CampSample],
    pick_mode: CoverCampPickMode,
    enemy_door: Option<Vec2>,
    refuse_occupied: bool,
) -> Option<CampSample> {
    let pool: &[CampSample] = if !free.is_empty() {
        free
    } else if refuse_occupied {
        &[]
    } else {
        occupied
    };
    if pool.is_empty() {
        return None;
    }
    let mut by_score: Vec<CampSample> = pool.to_vec();
    for i in 1..by_score.len() {
        let cur = by_score[i];
        let mut j = i;
        while j > 0 && by_score[j - 1].score < cur.score {
            by_score[j] = by_score[j - 1];
            j -= 1;
        }
        by_score[j] = cur;
    }
    match pick_mode {
        CoverCampPickMode::NextBest => {
            if free.len() >= 2 {
                return Some(by_score[1]);
            }
            if free.len() == 1 {
                return Some(by_score[0]);
            }
            if refuse_occupied {
                return None;
            }
            if occupied.len() >= 2 {
                let mut top = occupied[0];
                for s in &occupied[1..] {
                    if s.score >= top.score {
                        top = *s;
                    }
                }
                let mut best_alt = None;
                let mut best_dist = -1.0;
                for s in occupied {
                    let d = approximate_distance2(s.x - top.x, s.z - top.z);
                    if d > best_dist {
                        best_dist = d;
                        best_alt = Some(*s);
                    }
                }
                return best_alt.or(Some(by_score[0]));
            }
            Some(by_score[0])
        }
        CoverCampPickMode::Spread => {
            if free.len() >= 3 {
                return Some(by_score[2]);
            }
            if !free.is_empty() {
                let mut mx = 0.0;
                let mut mz = 0.0;
                for s in free {
                    mx += s.x;
                    mz += s.z;
                }
                mx /= free.len() as f64;
                mz /= free.len() as f64;
                let mut best = None;
                let mut best_d = -1.0;
                for s in free {
                    let d = approximate_distance2(s.x - mx, s.z - mz);
                    if d > best_d {
                        best_d = d;
                        best = Some(*s);
                    }
                }
                return best.or(Some(by_score[0]));
            }
            if refuse_occupied { None } else { Some(by_score[0]) }
        }
        CoverCampPickMode::FarFromEnemy if enemy_door.is_some() => {
            let enemy = enemy_door.unwrap_or(Vec2::new(0.0, 0.0));
            let ranked = if !free.is_empty() { free } else { pool };
            let mut max_score = -1e30f64;
            for s in ranked {
                max_score = max(max_score, s.score);
            }
            let floor = max_score - 8.0;
            let mut best: Option<CampSample> = None;
            let mut best_enemy_dist = -1.0;
            for s in ranked {
                if s.score < floor {
                    continue;
                }
                let d = approximate_distance2(s.x - enemy.x, s.z - enemy.z);
                if d > best_enemy_dist
                    || (d == best_enemy_dist && best.is_some_and(|b| s.score > b.score))
                {
                    best_enemy_dist = d;
                    best = Some(*s);
                }
            }
            best.or(Some(by_score[0]))
        }
        _ => Some(by_score[0]),
    }
}

#[allow(clippy::too_many_arguments)]
fn fallback_door_camp(
    c: &MapCollision,
    door: Vec2,
    lat_x: f64,
    lat_z: f64,
    opts: &CoverDoorCampOpts<'_>,
    min_dist: f64,
    refuse_occupied: bool,
    rng: &mut dyn FnMut() -> f64,
) -> Vec2 {
    let map = &c.map;
    let mut candidates = Vec::new();
    let door_reach = min_dist * 0.85;
    let door_reach_sq = door_reach * door_reach;
    for _ in 0..16 {
        let inset = if opts.prefer_tight { 3.2 + rng() * 1.4 } else { 4.5 + rng() * 2.2 };
        let anchor = door_camp_anchor(map, door, inset);
        let span = if opts.avoid.is_empty() { 4.5 } else { 10.0 };
        let lateral = (rng() - 0.5) * span + opts.lateral_bias * span * 0.35;
        let r = resolve(c, anchor.x + lat_x * lateral, anchor.z + lat_z * lateral);
        if probe(c, r.x, r.z) != ProbeClass::Clear {
            continue;
        }
        if door_reach > 0.0 && distance_squared2(r.x - door.x, r.z - door.z) < door_reach_sq {
            continue;
        }
        let near = is_near_camp_claim(r.x, r.z, opts.avoid, opts.avoid_radius);
        let mut score = if near { -10.0 } else { 0.0 };
        score += lateral.abs() * 0.3;
        score += opts.lateral_bias * lateral * 0.5;
        score += min(min_dist_to_claims(r.x, r.z, opts.avoid), 10.0) * 0.4;
        if let Some(e) = opts.enemy_door {
            score += approximate_distance2(r.x - e.x, r.z - e.z) * 0.05;
        }
        candidates.push(CampSample { x: r.x, z: r.z, score });
    }
    let free: Vec<CampSample> = candidates
        .iter()
        .copied()
        .filter(|s| !is_near_camp_claim(s.x, s.z, opts.avoid, opts.avoid_radius))
        .collect();
    if let Some(p) = select_camp_sample(&free, &candidates, opts.pick_mode, opts.enemy_door, refuse_occupied) {
        return Vec2::new(p.x, p.z);
    }
    let inset = if opts.prefer_tight { 3.2 + rng() * 1.4 } else { 4.5 + rng() * 1.8 };
    let anchor = door_camp_anchor(map, door, inset);
    let lat = opts.lateral_bias * 5.5 + (rng() - 0.5) * 2.0;
    resolve(c, anchor.x + lat_x * lat, anchor.z + lat_z * lat)
}

/// `smartDetourYawOffset` with default probe distance.
#[allow(clippy::too_many_arguments)]
pub fn smart_detour_yaw_offset(
    c: &MapCollision,
    x: f64,
    z: f64,
    base_yaw: f64,
    target_x: f64,
    target_z: f64,
    probe_dist: f64,
    rng: &mut dyn FnMut() -> f64,
) -> f64 {
    let candidates = [
        QUARTER_PI,
        -QUARTER_PI,
        PI * 0.454_545_454_545_454_53,
        -PI * 0.454_545_454_545_454_53,
        PI * 0.333_333_333_333_333_3,
        -PI * 0.333_333_333_333_333_3,
        PI * 0.384_615_384_615_384_6,
        -PI * 0.384_615_384_615_384_6,
    ];
    let mut best_offset = 0.0;
    let mut best_score = f64::NEG_INFINITY;
    let dist_now = distance2(target_x - x, target_z - z);
    for offset in candidates {
        let yaw = base_yaw + offset;
        let kind = forward(c, x, z, yaw, probe_dist);
        if kind == ProbeClass::Blocked {
            continue;
        }
        let next = point_along_yaw(x, z, yaw, probe_dist);
        let dist_after = distance2(target_x - next.x, target_z - next.z);
        let progress = dist_now - dist_after;
        if progress < -0.4 {
            continue;
        }
        let score = progress + if kind == ProbeClass::Clear { 0.15 } else { 0.05 };
        if score > best_score {
            best_score = score;
            best_offset = offset;
        }
    }
    if best_score > f64::NEG_INFINITY {
        return best_offset;
    }
    let u = rng();
    let u2 = rng();
    let sign = if (if u.is_finite() { u } else { 0.5 }) < 0.5 { -1.0 } else { 1.0 };
    let t = if u2.is_finite() { u2 } else { 0.5 };
    sign * (QUARTER_PI + t * (PI * 0.2))
}
