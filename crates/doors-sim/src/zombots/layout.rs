//! Closure labels: three player phases, zombie rooms, window links, rack facing.

use std::collections::HashMap;

use doors_math::{distance2, distance_squared2};
use doors_world::{DoorsMap, GunRackKind, WallKind};

use crate::constants::MOVE_PLAYER_RADIUS;

use super::rooms::{zombots_room_raster, DoorRooms, ZOMBOTS_ROOM_CELL, ZOMBOTS_ROOM_WALL_HALF_THICK};
use super::types::Xz;

pub const ZOMBOTS_LAYOUT_MIN_ROOM_AREA: f64 = 9.0;
const SIDE_PROBE: f64 = ZOMBOTS_ROOM_WALL_HALF_THICK + MOVE_PLAYER_RADIUS + ZOMBOTS_ROOM_CELL * 2.0;
const CENTER_ON_WALL: f64 = 0.25;

#[derive(Debug, Clone)]
pub struct ZombieRoom {
    pub room: i32,
    pub spawn_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WindowLink {
    pub window_id: String,
    pub zombie_room: i32,
    pub player_room: i32,
    pub phase: u8,
}

#[derive(Debug, Clone)]
pub struct RackPlacement {
    pub rack_id: String,
    pub player_room: Option<i32>,
    pub phase: Option<u8>,
    pub facing: Option<Xz>,
}

pub struct ZombotsLayout {
    pub phases: Option<[i32; 3]>,
    pub zombie_rooms: Vec<ZombieRoom>,
    pub window_links: Vec<WindowLink>,
    pub door_rooms: Vec<DoorRooms>,
    pub rack_phase: Vec<RackPlacement>,
    pub errors: Vec<String>,
}

pub fn zombots_layout(map: &DoorsMap) -> ZombotsLayout {
    let raster = zombots_room_raster(map);
    let min_cells = ZOMBOTS_LAYOUT_MIN_ROOM_AREA / (ZOMBOTS_ROOM_CELL * ZOMBOTS_ROOM_CELL);
    let is_sliver: Vec<bool> = raster.rooms.iter().map(|room| (room.cells as f64) < min_cells).collect();
    let mut errors = Vec::new();
    let mut depth: HashMap<i32, i32> = HashMap::new();
    let pad_room = raster.graph.pad_room;
    if let Some(pad) = pad_room
        && !is_sliver.get(pad as usize).copied().unwrap_or(true)
    {
        depth.insert(pad, 0);
        let mut queue = vec![pad];
        let mut head = 0;
        while head < queue.len() {
            let room = queue[head];
            head += 1;
            for door in &raster.graph.door_rooms {
                let Some((a, b)) = door.rooms else { continue };
                let next = if a == room {
                    Some(b)
                } else if b == room {
                    Some(a)
                } else {
                    None
                };
                let Some(next) = next else { continue };
                if depth.contains_key(&next) || is_sliver.get(next as usize).copied().unwrap_or(false) {
                    continue;
                }
                let next_depth = depth.get(&room).copied().unwrap_or(0) + 1;
                depth.insert(next, next_depth);
                queue.push(next);
            }
        }
    }
    let phase_of = |room: Option<i32>| -> Option<u8> {
        let room = room?;
        match depth.get(&room).copied() {
            Some(0) => Some(1),
            Some(1) => Some(2),
            Some(2) => Some(3),
            _ => None,
        }
    };
    let mut per_depth = [0, 0, 0];
    for d in depth.values() {
        if *d < 3 {
            per_depth[*d as usize] += 1;
        }
    }
    let player_rooms = depth.len();
    let phases = if pad_room.is_some_and(|pad| !is_sliver.get(pad as usize).copied().unwrap_or(true))
        && player_rooms == 3
        && per_depth == [1, 1, 1]
    {
        let mut by_depth = [0, 0, 0];
        for (room, d) in &depth {
            if *d < 3 {
                by_depth[*d as usize] = *room;
            }
        }
        Some(by_depth)
    } else {
        if pad_room.is_some_and(|pad| !is_sliver.get(pad as usize).copied().unwrap_or(true)) {
            errors.push(format!("expected 3 player closures, found {player_rooms}"));
        }
        None
    };

    let mut spawns_by_room: HashMap<i32, Vec<String>> = HashMap::new();
    for (spawn_id, room) in &raster.graph.spawn_rooms {
        let Some(room) = *room else { continue };
        if is_sliver.get(room as usize).copied().unwrap_or(false) || depth.contains_key(&room) {
            errors.push(format!("spawn {spawn_id} is not in a zombie closure"));
            continue;
        }
        spawns_by_room.entry(room).or_default().push(spawn_id.clone());
    }
    let mut zombie_rooms = Vec::new();
    for room in 0..raster.rooms.len() as i32 {
        if is_sliver.get(room as usize).copied().unwrap_or(false) || depth.contains_key(&room) {
            continue;
        }
        zombie_rooms.push(ZombieRoom {
            room,
            spawn_ids: spawns_by_room.remove(&room).unwrap_or_default(),
        });
    }
    let zombie_set: Vec<i32> = zombie_rooms.iter().map(|room| room.room).collect();

    let mut window_links = Vec::new();
    let mut seen_window = Vec::new();
    for win in &map.windows {
        if seen_window.iter().any(|id: &String| id == &win.id) {
            continue;
        }
        seen_window.push(win.id.clone());
        let Some(wall) = map.walls.iter().find(|wall| wall.id == win.wall_id) else {
            continue;
        };
        let Some(sides) = wall_sides(wall.kind == WallKind::Full, wall.a.x, wall.a.z, wall.b.x, wall.b.z, win.center.x, win.center.z)
        else {
            continue;
        };
        let left = closure_room(
            raster.room_near(offset(sides.0, sides.1, SIDE_PROBE)),
            &is_sliver,
        );
        let right = closure_room(
            raster.room_near(offset(sides.0, sides.1, -SIDE_PROBE)),
            &is_sliver,
        );
        let (Some(left), Some(right)) = (left, right) else { continue };
        if left == right {
            continue;
        }
        let left_phase = phase_of(Some(left));
        let right_phase = phase_of(Some(right));
        if left_phase.is_some() && right_phase.is_some() {
            continue;
        }
        let player_room = if left_phase.is_some() { left } else if right_phase.is_some() { right } else { continue };
        let zombie_room = if player_room == left { right } else { left };
        let Some(phase) = left_phase.or(right_phase) else { continue };
        if !zombie_set.contains(&zombie_room) {
            continue;
        }
        window_links.push(WindowLink {
            window_id: win.id.clone(),
            zombie_room,
            player_room,
            phase,
        });
    }

    let mut rack_phase = Vec::new();
    let mut seen_rack = Vec::new();
    for rack in &map.gun_racks {
        if seen_rack.iter().any(|id: &String| id == &rack.id) {
            continue;
        }
        seen_rack.push(rack.id.clone());
        let mut entry = RackPlacement {
            rack_id: rack.id.clone(),
            player_room: None,
            phase: None,
            facing: None,
        };
        let want = rack_min_phase(rack.weapon);
        let Some(wall) = map.walls.iter().find(|wall| wall.id == rack.wall_id) else {
            rack_phase.push(entry);
            continue;
        };
        let Some(sides) = wall_sides(
            wall.kind == WallKind::Full,
            wall.a.x,
            wall.a.z,
            wall.b.x,
            wall.b.z,
            rack.center.x,
            rack.center.z,
        ) else {
            rack_phase.push(entry);
            continue;
        };
        let left = closure_room(raster.room_near(offset(sides.0, sides.1, SIDE_PROBE)), &is_sliver);
        let right = closure_room(raster.room_near(offset(sides.0, sides.1, -SIDE_PROBE)), &is_sliver);
        let left_phase = if left != right { phase_of(left) } else { None };
        let right_phase = if left != right { phase_of(right) } else { None };
        let sign = if let Some(face) = rack.face {
            let sign = if face < 0 { -1 } else { 1 };
            let faces_player = if sign == 1 { left_phase.is_some() } else { right_phase.is_some() };
            if !faces_player {
                rack_phase.push(entry);
                continue;
            }
            sign
        } else if left_phase.is_some() == right_phase.is_some() {
            // Both sides or neither side is a player room: no facing.
            rack_phase.push(entry);
            continue;
        } else if left_phase.is_some() {
            1
        } else {
            -1
        };
        entry.player_room = if sign == 1 { left } else { right };
        entry.phase = if sign == 1 { left_phase } else { right_phase };
        entry.facing = Some(Xz {
            x: sides.1.x * f64::from(sign),
            z: sides.1.z * f64::from(sign),
        });
        if entry.phase.is_some_and(|phase| phase < want) {
            errors.push(format!("rack {} is in too early a phase", rack.id));
        }
        rack_phase.push(entry);
    }

    ZombotsLayout {
        phases,
        zombie_rooms,
        window_links,
        door_rooms: raster.graph.door_rooms,
        rack_phase,
        errors,
    }
}

fn closure_room(room: Option<i32>, is_sliver: &[bool]) -> Option<i32> {
    let room = room?;
    if is_sliver.get(room as usize).copied().unwrap_or(false) {
        None
    } else {
        Some(room)
    }
}

fn rack_min_phase(kind: GunRackKind) -> u8 {
    match kind {
        GunRackKind::Pistol | GunRackKind::Power | GunRackKind::Distractor => 1,
        GunRackKind::Rifle => 2,
        GunRackKind::Shotgun => 3,
    }
}

/// Point on the wall and the unit left normal, or null off a full wall.
fn wall_sides(full: bool, ax: f64, az: f64, bx: f64, bz: f64, cx: f64, cz: f64) -> Option<(Xz, Xz)> {
    if !full {
        return None;
    }
    let dx = bx - ax;
    let dz = bz - az;
    let len = distance2(dx, dz);
    if len < 1e-6 {
        return None;
    }
    let inv = 1.0 / len;
    let ux = dx * inv;
    let uz = dz * inv;
    let s = (cx - ax) * ux + (cz - az) * uz;
    if s < -CENTER_ON_WALL || s > len + CENTER_ON_WALL {
        return None;
    }
    let p = Xz {
        x: ax + ux * s,
        z: az + uz * s,
    };
    if distance_squared2(cx - p.x, cz - p.z) > CENTER_ON_WALL * CENTER_ON_WALL {
        return None;
    }
    Some((p, Xz { x: -uz, z: ux }))
}

fn offset(p: Xz, n: Xz, d: f64) -> Xz {
    Xz {
        x: p.x + n.x * d,
        z: p.z + n.z * d,
    }
}

pub fn zombots_door_phases(layout: &ZombotsLayout) -> Vec<(String, u8, u8)> {
    let Some(phases) = layout.phases else {
        return Vec::new();
    };
    let mut phase_of_room = HashMap::new();
    for (i, room) in phases.iter().enumerate() {
        phase_of_room.insert(*room, (i as u8) + 1);
    }
    let mut out = Vec::new();
    for door in &layout.door_rooms {
        let Some((a, b)) = door.rooms else { continue };
        let Some(&pa) = phase_of_room.get(&a) else { continue };
        let Some(&pb) = phase_of_room.get(&b) else { continue };
        if pa < pb {
            out.push((door.door_id.clone(), pa, pb));
        } else {
            out.push((door.door_id.clone(), pb, pa));
        }
    }
    out
}

pub fn zombots_unlocked_phases(layout: &ZombotsLayout, open_door_ids: &[String]) -> u8 {
    if layout.phases.is_none() {
        return (1 + open_door_ids.len() as u8).min(3);
    }
    let pairs = zombots_door_phases(layout);
    let mut unlocked = 1_u8;
    let mut grew = true;
    while grew {
        grew = false;
        for id in open_door_ids {
            if let Some((_, lo, hi)) = pairs.iter().find(|(door, _, _)| door == id)
                && *lo <= unlocked
                && *hi > unlocked
            {
                unlocked = *hi;
                grew = true;
            }
        }
    }
    unlocked
}

pub fn zombots_spawn_gate(layout: &ZombotsLayout, unlocked_phases: u8) -> Vec<String> {
    let mut live = Vec::new();
    for room in &layout.zombie_rooms {
        let open = layout
            .window_links
            .iter()
            .any(|link| link.zombie_room == room.room && link.phase <= unlocked_phases);
        if open {
            for id in &room.spawn_ids {
                if !live.iter().any(|have: &String| have == id) {
                    live.push(id.clone());
                }
            }
        }
    }
    live
}

pub fn zombots_sealed_window_ids(layout: &ZombotsLayout, is_open: &dyn Fn(&str) -> bool) -> Vec<String> {
    let Some(phases) = layout.phases else {
        return Vec::new();
    };
    let mut reached = vec![phases[0]];
    let mut grew = true;
    while grew {
        grew = false;
        for door in &layout.door_rooms {
            let Some((a, b)) = door.rooms else { continue };
            if !is_open(&door.door_id) {
                continue;
            }
            let has_a = reached.contains(&a);
            let has_b = reached.contains(&b);
            if has_a == has_b {
                continue;
            }
            reached.push(if has_a { b } else { a });
            grew = true;
        }
    }
    let mut out = Vec::new();
    for link in &layout.window_links {
        if !reached.contains(&link.player_room) && !out.iter().any(|id: &String| id == &link.window_id) {
            out.push(link.window_id.clone());
        }
    }
    out
}
