//! Window openings and sliding door cutouts matching `wallWindows.ts` and `slidingDoors.ts`.

use crate::map::{SlidingDoor, Vec2, Wall, WallKind, Window};
use doors_math::abs;

pub const WINDOW_WIDTH: f64 = 1.5;
pub const WINDOW_SILL_Y: f64 = 0.9;
pub const WINDOW_HEAD_Y: f64 = 2.55;

pub const SLIDING_DOOR_WIDTH: f64 = 1.85;
pub const SLIDING_DOOR_COST: u32 = 500;
pub const ZOMBOTS_STARTING_POINTS: u32 = 500;
pub const ZOMBOTS_DOOR_REACH: f64 = 2.2;
pub const SLIDING_DOOR_HEIGHT: f64 = 3.45;

const CENTER_ON_WALL: f64 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowBody {
    Human,
    Zombie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum WindowPart {
    #[default]
    None = 0,
    Header = 1,
    Pane = 2,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallSpan {
    pub a: Vec2,
    pub b: Vec2,
    pub y_min: f64,
    pub y_max: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollisionWallSpan {
    pub a: Vec2,
    pub b: Vec2,
    pub y_min: f64,
    pub y_max: f64,
    pub window_part: WindowPart,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallMountOffset {
    pub s: f64,
    pub len: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlidingDoorPlacement {
    pub a: Vec2,
    pub b: Vec2,
    pub mid: Vec2,
    pub yaw: f64,
}

#[derive(Debug, Clone, Copy)]
struct WallAxis {
    ux: f64,
    uz: f64,
    len: f64,
}

#[derive(Debug, Clone, Copy)]
struct OpeningInterval {
    s0: f64,
    s1: f64,
}

fn wall_axis(a: Vec2, b: Vec2) -> Option<WallAxis> {
    let dx = b.x - a.x;
    let dz = b.z - a.z;
    let len = (dx * dx + dz * dz).sqrt();
    if len < 1e-6 {
        return None;
    }
    let inv_len = 1.0 / len;
    Some(WallAxis {
        ux: dx * inv_len,
        uz: dz * inv_len,
        len,
    })
}

fn merge_intervals(mut gaps: Vec<OpeningInterval>) -> Vec<OpeningInterval> {
    if gaps.is_empty() {
        return gaps;
    }
    gaps.sort_by(|p, q| p.s0.total_cmp(&q.s0));
    let mut merged: Vec<OpeningInterval> = Vec::with_capacity(gaps.len());
    for gap in gaps {
        if let Some(last) = merged.last_mut()
            && gap.s0 <= last.s1 - 1e-4
        {
            last.s1 = last.s1.max(gap.s1);
            continue;
        }
        merged.push(gap);
    }
    merged
}

fn opening_intervals(
    a: Vec2,
    axis: WallAxis,
    centers: &[Vec2],
    half_width: f64,
) -> Vec<OpeningInterval> {
    if centers.is_empty() {
        return Vec::new();
    }
    let mut gaps = Vec::new();
    for &center in centers {
        let s = (center.x - a.x) * axis.ux + (center.z - a.z) * axis.uz;
        let px = a.x + axis.ux * s;
        let pz = a.z + axis.uz * s;
        let off_x = center.x - px;
        let off_z = center.z - pz;
        if off_x * off_x + off_z * off_z > CENTER_ON_WALL * CENTER_ON_WALL {
            continue;
        }
        let raw0 = s - half_width;
        let raw1 = s + half_width;
        if raw1 <= 1e-4 || raw0 >= axis.len - 1e-4 {
            continue;
        }
        let s0 = raw0.max(0.0);
        let s1 = raw1.min(axis.len);
        if s1 - s0 < 1e-3 {
            continue;
        }
        gaps.push(OpeningInterval { s0, s1 });
    }
    merge_intervals(gaps)
}

pub fn wall_mount_offset(a: Vec2, b: Vec2, center: Vec2) -> Option<WallMountOffset> {
    let axis = wall_axis(a, b)?;
    let s = (center.x - a.x) * axis.ux + (center.z - a.z) * axis.uz;
    let px = a.x + axis.ux * s;
    let pz = a.z + axis.uz * s;
    let off_x = center.x - px;
    let off_z = center.z - pz;
    if off_x * off_x + off_z * off_z > CENTER_ON_WALL * CENTER_ON_WALL {
        return None;
    }
    Some(WallMountOffset { s, len: axis.len })
}

pub fn sliding_door_yaw(a: Vec2, b: Vec2) -> f64 {
    (b.x - a.x).atan2(b.z - a.z)
}

pub fn sliding_door_placement(a: Vec2, b: Vec2, center: Vec2) -> Option<SlidingDoorPlacement> {
    let mount = wall_mount_offset(a, b, center)?;
    let inv_len = 1.0 / mount.len;
    let ux = (b.x - a.x) * inv_len;
    let uz = (b.z - a.z) * inv_len;
    let half = SLIDING_DOOR_WIDTH * 0.5;
    if mount.s - half < -1e-3 || mount.s + half > mount.len + 1e-3 {
        return None;
    }
    let at = |t: f64| Vec2::new(a.x + ux * t, a.z + uz * t);
    Some(SlidingDoorPlacement {
        a: at(mount.s - half),
        b: at(mount.s + half),
        mid: at(mount.s),
        yaw: sliding_door_yaw(a, b),
    })
}

pub fn sliding_door_block(wall: &Wall, center: Vec2) -> Option<(Vec2, Vec2)> {
    if wall.kind != WallKind::Full {
        return None;
    }
    let place = sliding_door_placement(wall.a, wall.b, center)?;
    Some((place.a, place.b))
}

pub fn cut_wall_openings(
    a: Vec2,
    b: Vec2,
    y_min: f64,
    y_max: f64,
    centers: &[Vec2],
) -> Vec<WallSpan> {
    let whole = WallSpan { a, b, y_min, y_max };
    if centers.is_empty() {
        return vec![whole];
    }
    if y_min > WINDOW_SILL_Y + 1e-4 || y_max < WINDOW_HEAD_Y - 1e-4 {
        return vec![whole];
    }
    let Some(axis) = wall_axis(a, b) else {
        return vec![whole];
    };
    let merged = opening_intervals(a, axis, centers, WINDOW_WIDTH * 0.5);
    if merged.is_empty() {
        return vec![whole];
    }
    let at = |s: f64| Vec2::new(a.x + axis.ux * s, a.z + axis.uz * s);
    let mut spans = Vec::new();
    let mut cursor = 0.0;
    for gap in merged {
        if gap.s0 > cursor + 1e-4 {
            spans.push(WallSpan {
                a: at(cursor),
                b: at(gap.s0),
                y_min,
                y_max,
            });
        }
        if WINDOW_SILL_Y > y_min + 1e-4 {
            spans.push(WallSpan {
                a: at(gap.s0),
                b: at(gap.s1),
                y_min,
                y_max: WINDOW_SILL_Y,
            });
        }
        if y_max > WINDOW_HEAD_Y + 1e-4 {
            spans.push(WallSpan {
                a: at(gap.s0),
                b: at(gap.s1),
                y_min: WINDOW_HEAD_Y,
                y_max,
            });
        }
        cursor = gap.s1;
    }
    if cursor < axis.len - 1e-4 {
        spans.push(WallSpan {
            a: at(cursor),
            b: at(axis.len),
            y_min,
            y_max,
        });
    }
    if spans.is_empty() { vec![whole] } else { spans }
}

fn subtract_door_gaps(
    spans: &[WallSpan],
    origin_a: Vec2,
    origin_b: Vec2,
    centers: &[Vec2],
) -> Vec<WallSpan> {
    if centers.is_empty() || spans.is_empty() {
        return spans.to_vec();
    }
    let Some(axis) = wall_axis(origin_a, origin_b) else {
        return spans.to_vec();
    };
    let merged = opening_intervals(origin_a, axis, centers, SLIDING_DOOR_WIDTH * 0.5);
    if merged.is_empty() {
        return spans.to_vec();
    }
    let at = |s: f64| Vec2::new(origin_a.x + axis.ux * s, origin_a.z + axis.uz * s);
    let project = |p: Vec2| (p.x - origin_a.x) * axis.ux + (p.z - origin_a.z) * axis.uz;

    let mut out = Vec::new();
    for &span in spans {
        let mut lo = project(span.a);
        let mut hi = project(span.b);
        if hi < lo {
            core::mem::swap(&mut lo, &mut hi);
        }
        let mut cursor = lo;
        for &gap in &merged {
            if gap.s1 <= cursor + 1e-4 {
                continue;
            }
            if gap.s0 >= hi - 1e-4 {
                break;
            }
            let cut0 = gap.s0.max(lo);
            let cut1 = gap.s1.min(hi);
            if cut0 > cursor + 1e-4 {
                out.push(WallSpan {
                    a: at(cursor),
                    b: at(cut0),
                    y_min: span.y_min,
                    y_max: span.y_max,
                });
            }
            cursor = cursor.max(cut1);
        }
        if cursor < hi - 1e-4 {
            out.push(WallSpan {
                a: at(cursor),
                b: at(hi),
                y_min: span.y_min,
                y_max: span.y_max,
            });
        }
    }
    out
}

pub fn authored_wall_spans(
    wall: &Wall,
    windows: &[Window],
    y_min: f64,
    y_max: f64,
    doors: &[SlidingDoor],
) -> Vec<WallSpan> {
    let full = wall.kind == WallKind::Full;
    let win_centers: Vec<Vec2> = if full {
        windows
            .iter()
            .filter(|w| w.wall_id == wall.id)
            .map(|w| w.center)
            .collect()
    } else {
        Vec::new()
    };
    let cut = cut_wall_openings(wall.a, wall.b, y_min, y_max, &win_centers);
    if !full {
        return cut;
    }
    let door_centers: Vec<Vec2> = doors
        .iter()
        .filter(|d| d.wall_id == wall.id)
        .map(|d| d.center)
        .collect();
    subtract_door_gaps(&cut, wall.a, wall.b, &door_centers)
}

pub fn collision_wall_spans(
    wall: &Wall,
    windows: &[Window],
    y_min: f64,
    y_max: f64,
    doors: &[SlidingDoor],
    seal_windows: bool,
) -> Vec<CollisionWallSpan> {
    let spans = authored_wall_spans(wall, windows, y_min, y_max, doors);
    let full = wall.kind == WallKind::Full;
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        let header = full && span.y_min > y_min + 1e-4 && abs(span.y_min - WINDOW_HEAD_Y) <= 1e-4;
        out.push(CollisionWallSpan {
            a: span.a,
            b: span.b,
            y_min: span.y_min,
            y_max: span.y_max,
            window_part: if header {
                WindowPart::Header
            } else {
                WindowPart::None
            },
        });
        let sill = full && span.y_max < y_max - 1e-4 && abs(span.y_max - WINDOW_SILL_Y) <= 1e-4;
        if sill && seal_windows {
            out.push(CollisionWallSpan {
                a: span.a,
                b: span.b,
                y_min: WINDOW_SILL_Y,
                y_max: WINDOW_HEAD_Y,
                window_part: WindowPart::Pane,
            });
        }
    }
    out
}

#[inline]
pub const fn window_part_passable(part: WindowPart, zombie_climb: bool) -> bool {
    zombie_climb && !matches!(part, WindowPart::None)
}

pub fn window_id_at_span<'a>(
    wall_id: &str,
    a: Vec2,
    b: Vec2,
    windows: &'a [Window],
) -> Option<&'a str> {
    let mx = (a.x + b.x) * 0.5;
    let mz = (a.z + b.z) * 0.5;
    let limit = WINDOW_WIDTH * 0.5;
    let mut best: Option<&str> = None;
    let mut best_d = limit * limit;
    for w in windows {
        if w.wall_id != wall_id {
            continue;
        }
        let dx = w.center.x - mx;
        let dz = w.center.z - mz;
        let d = dx * dx + dz * dz;
        if d <= best_d {
            best = Some(w.id.as_str());
            best_d = d;
        }
    }
    best
}

/// `interiorOpeningGaps`: window and (open) sliding-door gaps on full walls.
/// `open_door_ids = None` keeps every door as a gap (TS `openDoorIds == null`).
pub fn interior_opening_gaps(
    walls: &[Wall],
    windows: &[Window],
    doors: &[SlidingDoor],
    open_door_ids: Option<&[String]>,
) -> Vec<(Vec2, Vec2)> {
    let gap_doors: Vec<&SlidingDoor> = match open_door_ids {
        Some(open) if !doors.is_empty() => doors.iter().filter(|d| open.contains(&d.id)).collect(),
        _ => doors.iter().collect(),
    };
    let mut out = Vec::new();
    if windows.is_empty() && gap_doors.is_empty() {
        return out;
    }
    for wall in walls {
        if wall.id.is_empty() || wall.kind == WallKind::Half || wall.kind == WallKind::Float {
            continue;
        }
        let Some(axis) = wall_axis(wall.a, wall.b) else { continue };
        let window_centers: Vec<Vec2> = windows.iter().filter(|w| w.wall_id == wall.id).map(|w| w.center).collect();
        let door_centers: Vec<Vec2> = gap_doors.iter().filter(|d| d.wall_id == wall.id).map(|d| d.center).collect();
        let mut gaps = opening_intervals(wall.a, axis, &window_centers, WINDOW_WIDTH * 0.5);
        gaps.extend(opening_intervals(wall.a, axis, &door_centers, SLIDING_DOOR_WIDTH * 0.5));
        for gap in merge_intervals(gaps) {
            out.push((
                Vec2::new(wall.a.x + axis.ux * gap.s0, wall.a.z + axis.uz * gap.s0),
                Vec2::new(wall.a.x + axis.ux * gap.s1, wall.a.z + axis.uz * gap.s1),
            ));
        }
    }
    out
}
