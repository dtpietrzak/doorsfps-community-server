//! Port of `server-community/shared/world/wallCorners.ts` (door yaw dots,
//! door line, stored-corner resolution).
//!
//! `computeWallCorners` / `mapClosureGaps` recompute corners from walls (bot
//! engine: maps without stored corners, and after sliding doors open).

use crate::map::{DoorsMap, EdgeId, MapBounds, TeamSide, Vec2, Wall, WallKind};
use crate::openings::interior_opening_gaps;
use crate::wall_polygons::{
    InsertionMap, WallSegment, edge_key, exterior_segments, find_closed_wall_polygons, js_diff_order, key_of,
    split_segments_at_joints,
};
use doors_math::{HALF_PI, PI, RAD_PER_DEG, TWO_PI, abs, distance2, distance_squared2, fast_sin_cos, min, refined_atan2, round};
use std::collections::HashMap;

pub const WALL_CORNER_OFFSET: f64 = 1.2;
pub const YAW_PLAYER_FOV_HALF_ANGLE: f64 = PI * 0.333_333_333_333_333_3;
pub const YAW_MOVEMENT_FOV_HALF_ANGLE: f64 = HALF_PI;
pub const YAW_DOOR_FOV_HALF_ANGLE: f64 = PI * 0.333_333_333_333_333_3;
pub const SHOOT_AIM_FOV_HALF_ANGLE: f64 = RAD_PER_DEG;
pub const YAW_POLE_SKIP_RADIUS: f64 = 1.0;
const TARGET_SNAP: f64 = 0.05;

/// JS template-literal of an integer-valued number (`${n}`); -0 prints "0".
pub fn js_int_string(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    format!("{}", v as i64)
}

fn target_key(x: f64, z: f64) -> String {
    format!(
        "{},{}",
        js_int_string(round(x / TARGET_SNAP)),
        js_int_string(round(z / TARGET_SNAP))
    )
}

/// Door line endpoints, same geometry as `doorSegment` (SW, SE, NE, NW order).
pub fn door_line_segment(bounds: MapBounds, side: TeamSide) -> [Vec2; 2] {
    let MapBounds {
        min_x,
        max_x,
        min_z,
        max_z,
    } = bounds;
    let (p0, p1) = match side.edge {
        EdgeId::South => (Vec2::new(min_x, min_z), Vec2::new(max_x, min_z)),
        EdgeId::East => (Vec2::new(max_x, min_z), Vec2::new(max_x, max_z)),
        EdgeId::North => (Vec2::new(max_x, max_z), Vec2::new(min_x, max_z)),
        EdgeId::West => (Vec2::new(min_x, max_z), Vec2::new(min_x, min_z)),
    };
    let mx = (p0.x + p1.x) * 0.5;
    let mz = (p0.z + p1.z) * 0.5;
    let dx = p1.x - p0.x;
    let dz = p1.z - p0.z;
    let raw = distance2(dx, dz);
    let len = if raw == 0.0 || raw.is_nan() { 1.0 } else { raw };
    let inv = 1.0 / len;
    let ux = dx * inv;
    let uz = dz * inv;
    let hw = min(side.door_half_width, len * 0.5 - 0.01);
    [
        Vec2::new(mx - ux * hw, mz - uz * hw),
        Vec2::new(mx + ux * hw, mz + uz * hw),
    ]
}

fn door_yaw_dots_for_side(bounds: MapBounds, side: TeamSide) -> [Vec2; 3] {
    let [d0, d1] = door_line_segment(bounds, side);
    [
        d0,
        Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5),
        d1,
    ]
}

/// Three orange poles per door (left, center, right), team A then team B.
pub fn compute_door_yaw_dots(bounds: MapBounds, team_a: TeamSide, team_b: TeamSide) -> Vec<Vec2> {
    let mut out = Vec::with_capacity(6);
    out.extend(door_yaw_dots_for_side(bounds, team_a));
    out.extend(door_yaw_dots_for_side(bounds, team_b));
    out
}

fn merge_corner_lists(base: Vec<Vec2>, extra: &[Vec2]) -> Vec<Vec2> {
    if extra.is_empty() {
        return base;
    }
    // JS Map: set() on an existing key keeps its original position.
    let mut order: Vec<String> = Vec::new();
    let mut vals: HashMap<String, Vec2> = HashMap::new();
    for p in base {
        let k = target_key(p.x, p.z);
        if !vals.contains_key(&k) {
            order.push(k.clone());
        }
        vals.insert(k, p);
    }
    for &p in extra {
        let k = target_key(p.x, p.z);
        if let std::collections::hash_map::Entry::Vacant(slot) = vals.entry(k.clone()) {
            order.push(k);
            slot.insert(p);
        }
    }
    order.into_iter().map(|k| vals[&k]).collect()
}

/// `resolveWallCorners` for maps with stored corners. Returns `None` when the
/// map has no stored corners (use [`recompute_wall_corners`]).
pub fn resolve_stored_wall_corners(
    stored: &[Vec2],
    bounds: Option<MapBounds>,
    doors: Option<(TeamSide, TeamSide)>,
) -> Option<Vec<Vec2>> {
    if stored.is_empty() {
        return None;
    }
    let mut corners: Vec<Vec2> = stored
        .iter()
        .copied()
        .filter(|p| p.x.is_finite() && p.z.is_finite())
        .collect();
    if let (Some(b), Some((a, bb))) = (bounds, doors) {
        corners = merge_corner_lists(corners, &compute_door_yaw_dots(b, a, bb));
    }
    Some(corners)
}

const MIN_SEG_LEN: f64 = 1e-4;
const COLLINEAR_ANGLE_EPS: f64 = 8.0 * RAD_PER_DEG;

fn point_in_polygon(p: Vec2, poly: &[Vec2]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (pi, pj) = (poly[i], poly[j]);
        let intersect = (pi.z > p.z) != (pj.z > p.z) && p.x < ((pj.x - pi.x) * (p.z - pi.z)) / (pj.z - pi.z + 1e-12) + pi.x;
        if intersect {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn point_in_any_solid(p: Vec2, solids: &[Vec<Vec2>]) -> bool {
    solids.iter().any(|poly| poly.len() >= 3 && point_in_polygon(p, poly))
}

fn unit_from_to(from: Vec2, to: Vec2) -> Option<Vec2> {
    let dx = to.x - from.x;
    let dz = to.z - from.z;
    let len = distance2(dx, dz);
    if len < MIN_SEG_LEN {
        return None;
    }
    let inv = 1.0 / len;
    Some(Vec2::new(dx * inv, dz * inv))
}

/// `computeWallCorners(walls, bounds, gaps)`.
pub fn compute_wall_corners(walls: &[Wall], bounds: Option<MapBounds>, gaps: Option<&[WallSegment]>) -> Vec<Vec2> {
    let solid_probe = WALL_CORNER_OFFSET * 0.55;
    let outside_angle_min = PI + COLLINEAR_ANGLE_EPS;
    let mut interior: Vec<WallSegment> = Vec::new();
    for w in walls {
        if w.kind == WallKind::Half || w.kind == WallKind::Float {
            continue;
        }
        if !w.a.x.is_finite() || !w.a.z.is_finite() || !w.b.x.is_finite() || !w.b.z.is_finite() {
            continue;
        }
        if distance_squared2(w.b.x - w.a.x, w.b.z - w.a.z) < MIN_SEG_LEN * MIN_SEG_LEN {
            continue;
        }
        interior.push(WallSegment { a: w.a, b: w.b });
    }
    if interior.is_empty() {
        return Vec::new();
    }
    let mut seed = interior.clone();
    if let Some(b) = bounds {
        seed.extend(exterior_segments(&interior, b, false));
    }
    let planar = split_segments_at_joints(&seed);
    let mut interior_keys: std::collections::HashSet<String> = Default::default();
    for s in split_segments_at_joints(&interior) {
        let ka = key_of(s.a.x, s.a.z);
        let kb = key_of(s.b.x, s.b.z);
        if ka != kb {
            interior_keys.insert(edge_key(&ka, &kb));
        }
    }
    let mut pos: InsertionMap<Vec2> = InsertionMap::default();
    let mut edges: Vec<(String, String, bool)> = Vec::new();
    let mut seen_edge: std::collections::HashSet<String> = Default::default();
    for wall in &planar {
        let ka = key_of(wall.a.x, wall.a.z);
        let kb = key_of(wall.b.x, wall.b.z);
        if ka == kb {
            continue;
        }
        if !pos.has(&ka) {
            pos.set(ka.clone(), wall.a);
        }
        if !pos.has(&kb) {
            pos.set(kb.clone(), wall.b);
        }
        let e = edge_key(&ka, &kb);
        if !seen_edge.insert(e.clone()) {
            continue;
        }
        let is_interior = interior_keys.contains(&e);
        edges.push((ka, kb, is_interior));
    }
    let mut adj: InsertionMap<Vec<String>> = InsertionMap::default();
    let mut has_interior: std::collections::HashSet<String> = Default::default();
    for (a, b, inner) in &edges {
        match adj.get_mut(a) {
            Some(l) => l.push(b.clone()),
            None => adj.set(a.clone(), vec![b.clone()]),
        }
        match adj.get_mut(b) {
            Some(l) => l.push(a.clone()),
            None => adj.set(b.clone(), vec![a.clone()]),
        }
        if *inner {
            has_interior.insert(a.clone());
            has_interior.insert(b.clone());
        }
    }
    let solids = find_closed_wall_polygons(&interior, bounds, gaps);
    let mut emitted: InsertionMap<Vec2> = InsertionMap::default();
    let mut emit = |p: Vec2| {
        if let Some(b) = bounds
            && !(p.x >= b.min_x - 0.01 && p.x <= b.max_x + 0.01 && p.z >= b.min_z - 0.01 && p.z <= b.max_z + 0.01)
        {
            return;
        }
        if point_in_any_solid(p, &solids) {
            return;
        }
        let k = target_key(p.x, p.z);
        if !emitted.has(&k) {
            emitted.set(k, p);
        }
    };
    for (node, neighbors) in &adj.entries {
        if !has_interior.contains(node) {
            continue;
        }
        let v = *pos.get(node).expect("pos");
        let mut dirs: Vec<(Vec2, f64)> = Vec::new();
        let mut seen_n: std::collections::HashSet<&str> = Default::default();
        for nk in neighbors {
            if !seen_n.insert(nk.as_str()) {
                continue;
            }
            let n = *pos.get(nk).expect("pos");
            let Some(u) = unit_from_to(v, n) else { continue };
            dirs.push((u, refined_atan2(u.z, u.x)));
        }
        dirs.sort_by(|a, b| js_diff_order(a.1 - b.1));
        let mut unique: Vec<(Vec2, f64)> = Vec::new();
        for d in dirs {
            if let Some(prev) = unique.last()
                && abs(d.1 - prev.1) < 1e-6
            {
                continue;
            }
            if let Some(first) = unique.first()
                && abs(d.1 - first.1 + TWO_PI) < 1e-6
            {
                continue;
            }
            unique.push(d);
        }
        match unique.len() {
            0 => continue,
            1 => {
                let t = unique[0].0;
                emit(Vec2::new(v.x - t.x * WALL_CORNER_OFFSET, v.z - t.z * WALL_CORNER_OFFSET));
                continue;
            }
            _ => {}
        }
        for i in 0..unique.len() {
            let d0 = unique[i].0;
            let d1 = unique[(i + 1) % unique.len()].0;
            let mut theta = refined_atan2(d1.z, d1.x) - refined_atan2(d0.z, d0.x);
            if theta < 0.0 {
                theta += TWO_PI;
            }
            if !(theta > outside_angle_min) {
                continue;
            }
            let mid = refined_atan2(d0.z, d0.x) + theta * 0.5;
            let sc = fast_sin_cos(mid);
            let bis = Vec2::new(sc.cos, sc.sin);
            let probe = Vec2::new(v.x + bis.x * solid_probe, v.z + bis.z * solid_probe);
            if point_in_any_solid(probe, &solids) {
                continue;
            }
            emit(Vec2::new(v.x + bis.x * WALL_CORNER_OFFSET, v.z + bis.z * WALL_CORNER_OFFSET));
        }
    }
    emitted.entries.into_iter().map(|(_, p)| p).collect()
}

/// `mapClosureGaps({ walls, windows, doors, openDoorIds, bounds, mirrorMode, teamA, teamB })`.
pub fn map_closure_gaps(map: &DoorsMap, open_door_ids: Option<&[String]>) -> Vec<WallSegment> {
    let mut gaps: Vec<WallSegment> = interior_opening_gaps(&map.walls, &map.windows, &map.doors, open_door_ids)
        .into_iter()
        .map(|(a, b)| WallSegment { a, b })
        .collect();
    if map.is_zombots() {
        return gaps;
    }
    let [a0, a1] = door_line_segment(map.bounds, map.team_a);
    let [b0, b1] = door_line_segment(map.bounds, map.team_b);
    gaps.push(WallSegment { a: a0, b: a1 });
    gaps.push(WallSegment { a: b0, b: b1 });
    gaps
}

/// The bot engine's corner recompute (runtimeMap fallback and the open
/// sliding-door refresh in batch.ts).
pub fn recompute_wall_corners(map: &DoorsMap, open_door_ids: Option<&[String]>) -> Vec<Vec2> {
    let gaps = map_closure_gaps(map, open_door_ids);
    compute_wall_corners(&map.walls, Some(map.bounds), Some(&gaps))
}
