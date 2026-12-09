//! Scripted window crawl. Wish direction uses exact sin/cos. Facing yaw
//! uses the same fast atan2 as `yawFromWorldDir`.

use doors_math::{abs, clamp01, distance_squared2, exact_cos, exact_sin, fast_atan2, normalize2};

use doors_world::WINDOW_SILL_Y;

use crate::constants::{MOVE_STAND_EYE, TICK_HZ};

use super::layout::ZombotsLayout;
use super::types::Xz;
use doors_world::DoorsMap;

pub const WINDOW_CRAWL_SECONDS: f64 = 1.4;
pub const WINDOW_CRAWL_TICKS: u32 = 84;
pub const WINDOW_CRAWL_TRIGGER_MIN_DEPTH: f64 = 0.05;
pub const WINDOW_CRAWL_TRIGGER_MAX_DEPTH: f64 = 1.35;
pub const WINDOW_CRAWL_TRIGGER_LATERAL: f64 = 0.62;
pub const WINDOW_CRAWL_TRIGGER_DOT: f64 = 0.25;
pub const WINDOW_CRAWL_EXIT_DEPTH: f64 = 1.05;
const SIDE_PROBE: f64 = 1.1;
const YAW_DIR_EPS_SQ: f64 = 1e-12;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowCrawlPortal {
    pub window_id: String,
    pub center_x: f64,
    pub center_z: f64,
    pub out_x: f64,
    pub out_z: f64,
    pub two_way: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WindowCrawlState {
    pub variant: u8,
    pub tick: u32,
    pub start_x: f64,
    pub start_z: f64,
    pub center_x: f64,
    pub center_z: f64,
    pub end_x: f64,
    pub end_z: f64,
    pub yaw: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowCrawlPose {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub feet_lift: f64,
    pub on_ground: bool,
}

pub struct WindowCrawlWish {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub yaw: f64,
}

pub fn window_crawl_wish_direction(input: &WindowCrawlWish) -> Option<(f64, f64)> {
    let sin = exact_sin(input.yaw);
    let cos = exact_cos(input.yaw);
    let mut mx = 0.0;
    let mut mz = 0.0;
    if input.forward {
        mx -= sin;
        mz -= cos;
    }
    if input.backward {
        mx += sin;
        mz += cos;
    }
    if input.left {
        mx -= cos;
        mz += sin;
    }
    if input.right {
        mx += cos;
        mz -= sin;
    }
    let len = (mx * mx + mz * mz).sqrt();
    if len <= 1e-6 {
        return None;
    }
    let inv = 1.0 / len;
    Some((mx * inv, mz * inv))
}

pub fn pick_window_crawl_variant(entity_id: &str, tick: u32, window_id: &str) -> u8 {
    let mut h: u32 = 2_166_136_261;
    for byte in entity_id.bytes() {
        h ^= u32::from(byte);
        h = h.wrapping_mul(16_777_619);
    }
    h ^= tick;
    h = h.wrapping_mul(16_777_619);
    for byte in window_id.bytes() {
        h ^= u32::from(byte);
        h = h.wrapping_mul(16_777_619);
    }
    ((h % 3) + 1) as u8
}

fn yaw_from_world_dir(dx: f64, dz: f64) -> Option<f64> {
    if !(distance_squared2(dx, dz) > YAW_DIR_EPS_SQ) {
        return None;
    }
    Some(fast_atan2(-dx, -dz))
}

pub fn try_start_window_crawl(
    portals: &[WindowCrawlPortal],
    x: f64,
    z: f64,
    wish: Option<(f64, f64)>,
    entity_id: &str,
    tick: u32,
) -> Option<WindowCrawlState> {
    let wish = wish?;
    if portals.is_empty() {
        return None;
    }
    let mut best: Option<&WindowCrawlPortal> = None;
    let mut best_out_x = 0.0;
    let mut best_out_z = 0.0;
    let mut best_score = f64::INFINITY;
    for portal in portals {
        let dx = x - portal.center_x;
        let dz = z - portal.center_z;
        let mut out_x = portal.out_x;
        let mut out_z = portal.out_z;
        let mut depth = dx * out_x + dz * out_z;
        if portal.two_way && depth < 0.0 {
            out_x = -out_x;
            out_z = -out_z;
            depth = -depth;
        }
        if !(WINDOW_CRAWL_TRIGGER_MIN_DEPTH..WINDOW_CRAWL_TRIGGER_MAX_DEPTH).contains(&depth) {
            continue;
        }
        let lateral = abs(dx * -out_z + dz * out_x);
        if lateral > WINDOW_CRAWL_TRIGGER_LATERAL {
            continue;
        }
        let into_dot = -(wish.0 * out_x + wish.1 * out_z);
        if into_dot < WINDOW_CRAWL_TRIGGER_DOT {
            continue;
        }
        let score = depth + lateral;
        if score < best_score {
            best_score = score;
            best = Some(portal);
            best_out_x = out_x;
            best_out_z = out_z;
        }
    }
    let portal = best?;
    let in_x = -best_out_x;
    let in_z = -best_out_z;
    Some(WindowCrawlState {
        variant: pick_window_crawl_variant(entity_id, tick, &portal.window_id),
        tick: 0,
        start_x: x,
        start_z: z,
        center_x: portal.center_x,
        center_z: portal.center_z,
        end_x: portal.center_x + in_x * WINDOW_CRAWL_EXIT_DEPTH,
        end_z: portal.center_z + in_z * WINDOW_CRAWL_EXIT_DEPTH,
        yaw: yaw_from_world_dir(in_x, in_z).unwrap_or(0.0),
    })
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = clamp01((x - edge0) / (edge1 - edge0));
    t * t * (3.0 - 2.0 * t)
}

pub fn sample_window_crawl_pose(crawl: &WindowCrawlState, progress: f64) -> WindowCrawlPose {
    let u = clamp01(progress);
    let to_end_x = crawl.end_x - crawl.center_x;
    let to_end_z = crawl.end_z - crawl.center_z;
    let end_len = (to_end_x * to_end_x + to_end_z * to_end_z).sqrt();
    let inv = if end_len > 1e-6 { 1.0 / end_len } else { 0.0 };
    let in_x = if end_len > 1e-6 { to_end_x * inv } else { 0.0 };
    let in_z = if end_len > 1e-6 { to_end_z * inv } else { -1.0 };
    let sill_hold = 0.58;
    let grab_x = crawl.center_x - in_x * sill_hold;
    let grab_z = crawl.center_z - in_z * sill_hold;
    let drop_x = crawl.center_x + in_x * sill_hold;
    let drop_z = crawl.center_z + in_z * sill_hold;
    let (x, z) = if u < 0.24 {
        let t = smoothstep(0.0, 0.24, u);
        (
            crawl.start_x + (grab_x - crawl.start_x) * t,
            crawl.start_z + (grab_z - crawl.start_z) * t,
        )
    } else if u < 0.78 {
        let raw = (u - 0.24) / (0.78 - 0.24);
        let t = if crawl.variant == 1 {
            smoothstep(0.0, 1.0, raw)
        } else if crawl.variant == 2 {
            if raw < 0.45 {
                0.45 * smoothstep(0.0, 0.45, raw)
            } else {
                0.45 + 0.55 * smoothstep(0.45, 1.0, raw)
            }
        } else {
            let dive = 1.0 - (1.0 - raw) * (1.0 - raw);
            0.55 * smoothstep(0.0, 1.0, raw) + 0.45 * dive
        };
        (grab_x + (drop_x - grab_x) * t, grab_z + (drop_z - grab_z) * t)
    } else {
        let t = smoothstep(0.78, 1.0, u);
        (drop_x + (crawl.end_x - drop_x) * t, drop_z + (crawl.end_z - drop_z) * t)
    };
    let up = smoothstep(0.05, 0.24, u);
    let down = 1.0 - smoothstep(0.76, 0.96, u);
    let peak = if crawl.variant == 3 {
        WINDOW_SILL_Y * 0.54
    } else if crawl.variant == 2 {
        WINDOW_SILL_Y * 0.50
    } else {
        WINDOW_SILL_Y * 0.48
    };
    let feet_lift = up * down * peak;
    WindowCrawlPose {
        x,
        y: MOVE_STAND_EYE + feet_lift,
        z,
        yaw: crawl.yaw,
        pitch: 0.0,
        feet_lift,
        on_ground: feet_lift < 0.02,
    }
}

pub fn step_window_crawl(crawl: &mut WindowCrawlState) -> (bool, f64, WindowCrawlPose) {
    crawl.tick = WINDOW_CRAWL_TICKS.min(crawl.tick + 1);
    let progress = f64::from(crawl.tick) / f64::from(WINDOW_CRAWL_TICKS);
    let done = crawl.tick >= WINDOW_CRAWL_TICKS;
    let pose = sample_window_crawl_pose(crawl, if done { 1.0 } else { progress });
    (done, if done { 1.0 } else { progress }, pose)
}

/// Crawl portals for a zombots map. Empty on any other mirror mode.
pub fn build_window_crawl_portals(map: &DoorsMap, layout: &ZombotsLayout) -> Vec<WindowCrawlPortal> {
    if !map.is_zombots() || map.windows.is_empty() {
        return Vec::new();
    }
    if !layout.window_links.is_empty() {
        let raster = super::rooms::zombots_room_raster(map);
        let mut portals = Vec::new();
        for link in &layout.window_links {
            let Some(win) = map.windows.iter().find(|win| win.id == link.window_id) else {
                continue;
            };
            let Some(wall) = map.walls.iter().find(|wall| wall.id == win.wall_id) else {
                continue;
            };
            let dir = normalize2(wall.b.x - wall.a.x, wall.b.z - wall.a.z);
            if dir.length < 1e-6 {
                continue;
            }
            let mut out_x = -dir.z;
            let mut out_z = dir.x;
            // The layout's zombie room is the outside: flip the left normal
            // when it points into the player room (TS `layout.roomOf` probe).
            // Without this, a window whose wall runs the other way is one-way
            // from the wrong side and zombies can never crawl in through it.
            let probe = raster.room_at(Xz {
                x: win.center.x + out_x * SIDE_PROBE,
                z: win.center.z + out_z * SIDE_PROBE,
            });
            if probe != Some(link.zombie_room) {
                out_x = -out_x;
                out_z = -out_z;
            }
            portals.push(WindowCrawlPortal {
                window_id: win.id.clone(),
                center_x: win.center.x,
                center_z: win.center.z,
                out_x,
                out_z,
                two_way: false,
            });
        }
        if !portals.is_empty() {
            return portals;
        }
    }
    let mut portals = Vec::new();
    for win in &map.windows {
        let Some(wall) = map.walls.iter().find(|wall| wall.id == win.wall_id) else {
            continue;
        };
        let dir = normalize2(wall.b.x - wall.a.x, wall.b.z - wall.a.z);
        if dir.length < 1e-6 {
            continue;
        }
        portals.push(WindowCrawlPortal {
            window_id: win.id.clone(),
            center_x: win.center.x,
            center_z: win.center.z,
            out_x: -dir.z,
            out_z: dir.x,
            two_way: true,
        });
    }
    let _ = TICK_HZ;
    portals
}
