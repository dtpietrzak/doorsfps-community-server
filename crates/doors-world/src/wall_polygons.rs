//! Port of `server-community/shared/world/wallPolygons.ts` (closed wall faces)
//! plus the planar helpers `wallCorners.ts` duplicates. JS `Map`/`Set`
//! insertion order is replicated with [`InsertionMap`].

use crate::map::{MapBounds, Vec2};
use crate::wall_corners::js_int_string;
use doors_math::{abs, distance2, max, min, refined_atan2, round};
use std::cmp::Ordering;
use std::collections::HashMap;

pub const VERTEX_EPS: f64 = 1e-4;
const MIN_FACE_AREA: f64 = 1e-3;
const ON_EDGE_EPS: f64 = 1e-6;
const BOUNDS_SNAP_EPS: f64 = 1e-3;
const GAP_CROSS_EPS: f64 = 1e-2;
const GAP_ALONG_EPS: f64 = 1e-3;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallSegment {
    pub a: Vec2,
    pub b: Vec2,
}

/// A JS `Map<string, V>`: `set` on an existing key keeps its slot.
#[derive(Debug, Clone)]
pub struct InsertionMap<V> {
    pub entries: Vec<(String, V)>,
    index: HashMap<String, usize>,
}

impl<V> Default for InsertionMap<V> {
    fn default() -> Self {
        Self { entries: Vec::new(), index: HashMap::new() }
    }
}

impl<V> InsertionMap<V> {
    pub fn get(&self, k: &str) -> Option<&V> {
        self.index.get(k).map(|&i| &self.entries[i].1)
    }
    pub fn get_mut(&mut self, k: &str) -> Option<&mut V> {
        self.index.get(k).map(|&i| &mut self.entries[i].1)
    }
    pub fn has(&self, k: &str) -> bool {
        self.index.contains_key(k)
    }
    pub fn set(&mut self, k: String, v: V) {
        if let Some(&i) = self.index.get(&k) {
            self.entries[i].1 = v;
        } else {
            self.index.insert(k.clone(), self.entries.len());
            self.entries.push((k, v));
        }
    }
}

/// JS comparator `(u, v) => f(u) - f(v)` as an [`Ordering`] (NaN ⇒ Equal).
pub fn js_diff_order(d: f64) -> Ordering {
    if d < 0.0 {
        Ordering::Less
    } else if d > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

pub fn key_of(x: f64, z: f64) -> String {
    format!("{},{}", js_int_string(round(x / VERTEX_EPS)), js_int_string(round(z / VERTEX_EPS)))
}

pub fn edge_key(ka: &str, kb: &str) -> String {
    if ka < kb { format!("{ka}|{kb}") } else { format!("{kb}|{ka}") }
}

fn dist2(a: Vec2, b: Vec2) -> f64 {
    let dx = a.x - b.x;
    let dz = a.z - b.z;
    dx * dx + dz * dz
}

fn orient(a: Vec2, b: Vec2, c: Vec2) -> f64 {
    (b.x - a.x) * (c.z - a.z) - (b.z - a.z) * (c.x - a.x)
}

fn on_segment(a: Vec2, b: Vec2, p: Vec2, eps: f64) -> bool {
    p.x >= min(a.x, b.x) - eps && p.x <= max(a.x, b.x) + eps && p.z >= min(a.z, b.z) - eps && p.z <= max(a.z, b.z) + eps
}

fn segment_joint(a: Vec2, b: Vec2, c: Vec2, d: Vec2) -> Option<Vec2> {
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    let col = |o: f64| abs(o) < 1e-8;
    if col(o1) && on_segment(a, b, c, ON_EDGE_EPS) {
        return Some(c);
    }
    if col(o2) && on_segment(a, b, d, ON_EDGE_EPS) {
        return Some(d);
    }
    if col(o3) && on_segment(c, d, a, ON_EDGE_EPS) {
        return Some(a);
    }
    if col(o4) && on_segment(c, d, b, ON_EDGE_EPS) {
        return Some(b);
    }
    if o1 * o2 < 0.0 && o3 * o4 < 0.0 {
        let dx1 = b.x - a.x;
        let dz1 = b.z - a.z;
        let dx2 = d.x - c.x;
        let dz2 = d.z - c.z;
        let den = dx1 * dz2 - dz1 * dx2;
        if abs(den) < 1e-12 {
            return None;
        }
        let t = ((c.x - a.x) * dz2 - (c.z - a.z) * dx2) / den;
        return Some(Vec2::new(a.x + t * dx1, a.z + t * dz1));
    }
    None
}

pub fn split_segments_at_joints(segments: &[WallSegment]) -> Vec<WallSegment> {
    let n = segments.len();
    if n == 0 {
        return Vec::new();
    }
    let mut pts_on: Vec<Vec<Vec2>> = vec![Vec::new(); n];
    let mut keys_on: Vec<Vec<String>> = vec![Vec::new(); n];
    let mut add_pt = |i: usize, p: Vec2| {
        let key = key_of(p.x, p.z);
        if keys_on[i].contains(&key) {
            return;
        }
        keys_on[i].push(key);
        pts_on[i].push(p);
    };
    for (i, s) in segments.iter().enumerate() {
        add_pt(i, s.a);
        add_pt(i, s.b);
    }
    for i in 0..n {
        let si = segments[i];
        for (j, sj) in segments.iter().enumerate().skip(i + 1) {
            if let Some(joint) = segment_joint(si.a, si.b, sj.a, sj.b) {
                add_pt(i, joint);
                add_pt(j, joint);
            }
        }
    }
    let mut out = Vec::new();
    for (i, s) in segments.iter().enumerate() {
        let dx = s.b.x - s.a.x;
        let dz = s.b.z - s.a.z;
        let len2 = dx * dx + dz * dz;
        let mut items: Vec<(f64, Vec2)> = pts_on[i]
            .iter()
            .map(|&p| (if len2 < 1e-18 { 0.0 } else { ((p.x - s.a.x) * dx + (p.z - s.a.z) * dz) / len2 }, p))
            .collect();
        items.sort_by(|u, v| js_diff_order(u.0 - v.0));
        for k in 0..items.len().saturating_sub(1) {
            let p1 = items[k].1;
            let p2 = items[k + 1].1;
            if key_of(p1.x, p1.z) == key_of(p2.x, p2.z) {
                continue;
            }
            if dist2(p1, p2) < VERTEX_EPS * VERTEX_EPS {
                continue;
            }
            out.push(WallSegment { a: p1, b: p2 });
        }
    }
    out
}

fn snap_to_bounds(p: Vec2, b: MapBounds) -> Option<Vec2> {
    let (mut x, mut z) = (p.x, p.z);
    let mut on = false;
    if abs(x - b.min_x) <= BOUNDS_SNAP_EPS {
        x = b.min_x;
        on = true;
    } else if abs(x - b.max_x) <= BOUNDS_SNAP_EPS {
        x = b.max_x;
        on = true;
    }
    if abs(z - b.min_z) <= BOUNDS_SNAP_EPS {
        z = b.min_z;
        on = true;
    } else if abs(z - b.max_z) <= BOUNDS_SNAP_EPS {
        z = b.max_z;
        on = true;
    }
    if !on {
        return None;
    }
    if x < b.min_x - ON_EDGE_EPS || x > b.max_x + ON_EDGE_EPS || z < b.min_z - ON_EDGE_EPS || z > b.max_z + ON_EDGE_EPS {
        return None;
    }
    let on_perim = abs(x - b.min_x) <= ON_EDGE_EPS
        || abs(x - b.max_x) <= ON_EDGE_EPS
        || abs(z - b.min_z) <= ON_EDGE_EPS
        || abs(z - b.max_z) <= ON_EDGE_EPS;
    on_perim.then_some(Vec2::new(x, z))
}

/// `exteriorSegments`. `snap` picks the wallPolygons (strict `snapToBounds`)
/// or the wallCorners (inline, no on-perimeter re-check, 1e-6 range) variant.
pub fn exterior_segments(walls: &[WallSegment], b: MapBounds, polygons_variant: bool) -> Vec<WallSegment> {
    // south, north, west, east
    let mut buckets: [Vec<(f64, Vec2)>; 4] = Default::default();
    buckets[0].push((b.min_x, Vec2::new(b.min_x, b.min_z)));
    buckets[0].push((b.max_x, Vec2::new(b.max_x, b.min_z)));
    buckets[1].push((b.min_x, Vec2::new(b.min_x, b.max_z)));
    buckets[1].push((b.max_x, Vec2::new(b.max_x, b.max_z)));
    buckets[2].push((b.min_z, Vec2::new(b.min_x, b.min_z)));
    buckets[2].push((b.max_z, Vec2::new(b.min_x, b.max_z)));
    buckets[3].push((b.min_z, Vec2::new(b.max_x, b.min_z)));
    buckets[3].push((b.max_z, Vec2::new(b.max_x, b.max_z)));
    let mut add = |raw: Vec2| {
        let p = if polygons_variant {
            match snap_to_bounds(raw, b) {
                Some(p) => p,
                None => return,
            }
        } else {
            let snap_eps = 1e-3;
            let (mut x, mut z) = (raw.x, raw.z);
            let mut on = false;
            if abs(x - b.min_x) <= snap_eps {
                x = b.min_x;
                on = true;
            } else if abs(x - b.max_x) <= snap_eps {
                x = b.max_x;
                on = true;
            }
            if abs(z - b.min_z) <= snap_eps {
                z = b.min_z;
                on = true;
            } else if abs(z - b.max_z) <= snap_eps {
                z = b.max_z;
                on = true;
            }
            if !on || x < b.min_x - 1e-6 || x > b.max_x + 1e-6 || z < b.min_z - 1e-6 || z > b.max_z + 1e-6 {
                return;
            }
            Vec2::new(x, z)
        };
        if abs(p.z - b.min_z) <= ON_EDGE_EPS {
            buckets[0].push((p.x, p));
        }
        if abs(p.z - b.max_z) <= ON_EDGE_EPS {
            buckets[1].push((p.x, p));
        }
        if abs(p.x - b.min_x) <= ON_EDGE_EPS {
            buckets[2].push((p.z, p));
        }
        if abs(p.x - b.max_x) <= ON_EDGE_EPS {
            buckets[3].push((p.z, p));
        }
    };
    for w in walls {
        add(w.a);
        add(w.b);
    }
    let mut segs = Vec::new();
    for items in &buckets {
        let mut uniq: InsertionMap<(f64, Vec2)> = InsertionMap::default();
        for &item in items {
            uniq.set(key_of(item.1.x, item.1.z), item);
        }
        let mut sorted: Vec<(f64, Vec2)> = uniq.entries.into_iter().map(|(_, v)| v).collect();
        sorted.sort_by(|u, v| js_diff_order(u.0 - v.0));
        for i in 0..sorted.len().saturating_sub(1) {
            let (a, c) = (sorted[i].1, sorted[i + 1].1);
            if key_of(a.x, a.z) == key_of(c.x, c.z) {
                continue;
            }
            segs.push(WallSegment { a, b: c });
        }
    }
    segs
}

fn segment_length(segs: &[WallSegment]) -> f64 {
    let mut total = 0.0;
    for s in segs {
        total += distance2(s.b.x - s.a.x, s.b.z - s.a.z);
    }
    total
}

fn subtract_collinear_gaps(segments: &[WallSegment], gaps: &[WallSegment]) -> Vec<WallSegment> {
    let mut out = Vec::new();
    for seg in segments {
        let dx = seg.b.x - seg.a.x;
        let dz = seg.b.z - seg.a.z;
        let len = distance2(dx, dz);
        if len < 1e-6 {
            continue;
        }
        let inv = 1.0 / len;
        let (ux, uz) = (dx * inv, dz * inv);
        let (nx, nz) = (-uz, ux);
        let mut cuts: Vec<(f64, f64)> = Vec::new();
        for gap in gaps {
            let (ax, az) = (gap.a.x - seg.a.x, gap.a.z - seg.a.z);
            let (bx, bz) = (gap.b.x - seg.a.x, gap.b.z - seg.a.z);
            if abs(ax * nx + az * nz) > GAP_CROSS_EPS || abs(bx * nx + bz * nz) > GAP_CROSS_EPS {
                continue;
            }
            let s_a = ax * ux + az * uz;
            let s_b = bx * ux + bz * uz;
            let mut s0 = if s_a < s_b { s_a } else { s_b };
            let mut s1 = if s_a < s_b { s_b } else { s_a };
            if s1 <= GAP_ALONG_EPS || s0 >= len - GAP_ALONG_EPS {
                continue;
            }
            if s0 < 0.0 {
                s0 = 0.0;
            }
            if s1 > len {
                s1 = len;
            }
            if s1 - s0 < GAP_ALONG_EPS {
                continue;
            }
            cuts.push((s0, s1));
        }
        if cuts.is_empty() {
            out.push(*seg);
            continue;
        }
        cuts.sort_by(|p, q| js_diff_order(p.0 - q.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for cut in cuts {
            match merged.last_mut() {
                Some(last) if !(cut.0 > last.1 - GAP_ALONG_EPS) => {
                    if cut.1 > last.1 {
                        last.1 = cut.1;
                    }
                }
                _ => merged.push(cut),
            }
        }
        let mut cursor = 0.0;
        for cut in &merged {
            if cut.0 > cursor + GAP_ALONG_EPS {
                out.push(WallSegment {
                    a: Vec2::new(seg.a.x + ux * cursor, seg.a.z + uz * cursor),
                    b: Vec2::new(seg.a.x + ux * cut.0, seg.a.z + uz * cut.0),
                });
            }
            if cut.1 > cursor {
                cursor = cut.1;
            }
        }
        if cursor < len - GAP_ALONG_EPS {
            out.push(WallSegment { a: Vec2::new(seg.a.x + ux * cursor, seg.a.z + uz * cursor), b: seg.b });
        }
    }
    out
}

pub fn find_closed_wall_polygons(walls: &[WallSegment], bounds: Option<MapBounds>, gaps: Option<&[WallSegment]>) -> Vec<Vec<Vec2>> {
    let normalized: Vec<WallSegment> = match bounds {
        None => walls.to_vec(),
        Some(b) => walls
            .iter()
            .map(|w| WallSegment { a: snap_to_bounds(w.a, b).unwrap_or(w.a), b: snap_to_bounds(w.b, b).unwrap_or(w.b) })
            .collect(),
    };
    let opening = gaps.filter(|g| !g.is_empty());
    let mut seed: Vec<WallSegment> = match opening {
        Some(g) => subtract_collinear_gaps(&normalized, g),
        None => normalized.clone(),
    };
    let mut perimeter_open = false;
    if let Some(b) = bounds {
        let exterior = exterior_segments(&normalized, b, true);
        if let Some(g) = opening {
            let cut = subtract_collinear_gaps(&exterior, g);
            if segment_length(&exterior) - segment_length(&cut) > GAP_ALONG_EPS {
                perimeter_open = true;
            }
            seed.extend(cut);
        } else {
            seed.extend(exterior);
        }
    }
    let planar = split_segments_at_joints(&seed);
    if planar.is_empty() {
        return Vec::new();
    }
    let mut pos: InsertionMap<Vec2> = InsertionMap::default();
    let mut undirected: Vec<(String, String)> = Vec::new();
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
        if !seen_edge.insert(edge_key(&ka, &kb)) {
            continue;
        }
        undirected.push((ka, kb));
    }
    if undirected.is_empty() {
        return Vec::new();
    }
    let mut adj: InsertionMap<Vec<String>> = InsertionMap::default();
    let mut add_adj = |from: &str, to: &str| match adj.get_mut(from) {
        Some(list) => list.push(to.to_owned()),
        None => adj.set(from.to_owned(), vec![to.to_owned()]),
    };
    for (a, b) in &undirected {
        add_adj(a, b);
        add_adj(b, a);
    }
    for (node, neighbors) in adj.entries.iter_mut() {
        let p = *pos.get(node).expect("pos");
        neighbors.sort_by(|na, nb| {
            let pa = pos.get(na).expect("pos");
            let pb = pos.get(nb).expect("pos");
            js_diff_order(refined_atan2(pa.z - p.z, pa.x - p.x) - refined_atan2(pb.z - p.z, pb.x - p.x))
        });
    }
    let mut nbr_index: HashMap<String, usize> = HashMap::new();
    for (node, neighbors) in &adj.entries {
        for (i, n) in neighbors.iter().enumerate() {
            nbr_index.insert(format!("{node}>{n}"), i);
        }
    }
    let mut used_dir: std::collections::HashSet<String> = Default::default();
    let mut faces: Vec<(f64, Vec<String>)> = Vec::new();
    let max_steps = undirected.len() * 4 + 8;
    let mut walk_face = |start: &str, next: &str| {
        if used_dir.contains(&format!("{start}>{next}")) {
            return;
        }
        let mut face_keys: Vec<String> = vec![start.to_owned()];
        let mut cur = start.to_owned();
        let mut nxt = next.to_owned();
        let mut guard = 0;
        while guard < max_steps {
            guard += 1;
            used_dir.insert(format!("{cur}>{nxt}"));
            face_keys.push(nxt.clone());
            let Some(neighbors) = adj.get(&nxt).filter(|n| !n.is_empty()) else { break };
            let Some(&rev) = nbr_index.get(&format!("{nxt}>{cur}")) else { break };
            let ni = (rev + neighbors.len() - 1) % neighbors.len();
            let following = neighbors[ni].clone();
            cur = std::mem::replace(&mut nxt, following);
            if cur == start && nxt == next {
                break;
            }
        }
        if face_keys.len() < 4 || face_keys.last().map(String::as_str) != Some(start) {
            return;
        }
        face_keys.pop();
        if face_keys.len() < 3 {
            return;
        }
        let mut area = 0.0;
        for i in 0..face_keys.len() {
            let (Some(p), Some(q)) = (pos.get(&face_keys[i]), pos.get(&face_keys[(i + 1) % face_keys.len()])) else {
                return;
            };
            area += p.x * q.z - q.x * p.z;
        }
        area *= 0.5;
        if area < MIN_FACE_AREA {
            return;
        }
        faces.push((area, face_keys));
    };
    for (a, b) in &undirected {
        walk_face(a, b);
        walk_face(b, a);
    }
    if bounds.is_some() && !perimeter_open && !faces.is_empty() {
        let mut max_area = -1.0;
        let mut max_idx = 0;
        for (i, f) in faces.iter().enumerate() {
            if f.0 > max_area {
                max_area = f.0;
                max_idx = i;
            }
        }
        faces.remove(max_idx);
    }
    faces.into_iter().map(|(_, keys)| keys.iter().filter_map(|k| pos.get(k).copied()).collect()).collect()
}
