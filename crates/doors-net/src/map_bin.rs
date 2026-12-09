//! Binary map encoder/decoder matching `server-community/shared/net/mapBin.ts` byte-for-byte.

use crate::bytes::{ByteReader, ByteWriter};
use doors_world::{
    BotHint, BotHintTeam, DoorsMap, EdgeId, GunRack, GunRackKind, MapBounds, MapMirrorMode,
    SLIDING_DOOR_COST, SlidingDoor, TeamSide, Vec2, Wall, WallKind, Window,
};

const MAP_HAS_DESC: u8 = 1;
const MAP_HAS_CORNERS: u8 = 2;
const MAP_HAS_HINTS: u8 = 4;
const MAP_HAS_WINDOWS: u8 = 8;
const MAP_HAS_DOORS: u8 = 16;
const MAP_HAS_ZOMBOTS: u8 = 32;
const MAP_HAS_GUN_RACKS: u8 = 64;
const MAP_HAS_RACK_FACES: u8 = 128;

const HINT_HAS_AB: u8 = 1;
const HINT_HAS_P: u8 = 2;
const HINT_HAS_POINTS: u8 = 4;
const HINT_HAS_POLY: u8 = 8;
const HINT_HAS_STUCK: u8 = 16;

fn edge_to_u8(edge: EdgeId) -> u8 {
    match edge {
        EdgeId::South => 0,
        EdgeId::East => 1,
        EdgeId::North => 2,
        EdgeId::West => 3,
    }
}

fn u8_to_edge(v: u8) -> EdgeId {
    match v {
        1 => EdgeId::East,
        2 => EdgeId::North,
        3 => EdgeId::West,
        _ => EdgeId::South,
    }
}

fn wall_kind_to_u8(kind: WallKind) -> u8 {
    match kind {
        WallKind::Full => 0,
        WallKind::Half => 1,
        WallKind::Float => 2,
    }
}

fn u8_to_wall_kind(v: u8) -> WallKind {
    match v {
        1 => WallKind::Half,
        2 => WallKind::Float,
        _ => WallKind::Full,
    }
}

fn write_vec2(w: &mut ByteWriter, v: Vec2) {
    w.f32(v.x as f32);
    w.f32(v.z as f32);
}

fn read_vec2(r: &mut ByteReader<'_>) -> Vec2 {
    Vec2::new(f64::from(r.f32()), f64::from(r.f32()))
}

fn write_side(w: &mut ByteWriter, s: TeamSide) {
    w.u8(s.corners[0]);
    w.u8(s.corners[1]);
    w.u8(edge_to_u8(s.edge));
    w.f32(s.door_half_width as f32);
    w.f32(s.spawn_radius as f32);
}

fn read_side(r: &mut ByteReader<'_>) -> TeamSide {
    let c0 = r.u8();
    let c1 = r.u8();
    let edge = u8_to_edge(r.u8());
    TeamSide {
        corners: [c0, c1],
        edge,
        door_half_width: f64::from(r.f32()),
        spawn_radius: f64::from(r.f32()),
    }
}

fn write_hint(w: &mut ByteWriter, h: &BotHint) {
    match h {
        BotHint::Nudge { id, team, points } => {
            w.str8(id);
            w.u8(0);
            w.u8(if *team == BotHintTeam::B { 1 } else { 0 });
            w.u8(HINT_HAS_POINTS);
            let n = points.len().min(255);
            w.u8(n as u8);
            for p in &points[..n] {
                write_vec2(w, *p);
            }
        }
        BotHint::Camp { id, team, p } => {
            w.str8(id);
            w.u8(1);
            w.u8(if *team == BotHintTeam::B { 1 } else { 0 });
            w.u8(HINT_HAS_P);
            write_vec2(w, *p);
        }
        BotHint::Sprint { id, team, polygon } => {
            w.str8(id);
            w.u8(2);
            w.u8(if *team == BotHintTeam::B { 1 } else { 0 });
            w.u8(HINT_HAS_POLY);
            let n = polygon.len().min(255);
            w.u8(n as u8);
            for p in &polygon[..n] {
                write_vec2(w, *p);
            }
        }
        BotHint::Spawn { id, team, a, b } => {
            w.str8(id);
            w.u8(3);
            w.u8(if *team == BotHintTeam::B { 1 } else { 0 });
            w.u8(HINT_HAS_AB);
            write_vec2(w, *a);
            write_vec2(w, *b);
        }
        BotHint::Stuck {
            id,
            team,
            center,
            radius,
            yaw,
        } => {
            w.str8(id);
            w.u8(4);
            w.u8(if *team == BotHintTeam::B { 1 } else { 0 });
            w.u8(HINT_HAS_STUCK);
            write_vec2(w, *center);
            w.f32(*radius as f32);
            w.f32(*yaw as f32);
        }
    }
}

fn read_hint(r: &mut ByteReader<'_>) -> BotHint {
    let id = r.str8();
    let kind = r.u8();
    let team = if r.u8() == 1 {
        BotHintTeam::B
    } else {
        BotHintTeam::A
    };
    let flags = r.u8();
    let ab = if (flags & HINT_HAS_AB) != 0 {
        Some((read_vec2(r), read_vec2(r)))
    } else {
        None
    };
    let p = if (flags & HINT_HAS_P) != 0 {
        Some(read_vec2(r))
    } else {
        None
    };
    let points = if (flags & HINT_HAS_POINTS) != 0 {
        let n = usize::from(r.u8());
        (0..n).map(|_| read_vec2(r)).collect()
    } else {
        Vec::new()
    };
    let polygon = if (flags & HINT_HAS_POLY) != 0 {
        let n = usize::from(r.u8());
        (0..n).map(|_| read_vec2(r)).collect()
    } else {
        Vec::new()
    };
    let stuck = if (flags & HINT_HAS_STUCK) != 0 {
        Some((read_vec2(r), f64::from(r.f32()), f64::from(r.f32())))
    } else {
        None
    };

    match kind {
        0 => BotHint::Nudge { id, team, points },
        2 => BotHint::Sprint { id, team, polygon },
        3 => {
            let (a, b) = ab.unwrap_or((Vec2::new(0.0, 0.0), Vec2::new(0.0, 0.0)));
            BotHint::Spawn { id, team, a, b }
        }
        4 => {
            let (center, radius, yaw) = stuck.unwrap_or((Vec2::new(0.0, 0.0), 0.0, 0.0));
            BotHint::Stuck {
                id,
                team,
                center,
                radius,
                yaw,
            }
        }
        _ => BotHint::Camp {
            id,
            team,
            p: p.unwrap_or(Vec2::new(0.0, 0.0)),
        },
    }
}

pub fn write_map(w: &mut ByteWriter, map: &DoorsMap) {
    let mut flags = 0u8;
    if map.description.as_deref().is_some_and(|d| !d.is_empty()) {
        flags |= MAP_HAS_DESC;
    }
    if !map.wall_corners.is_empty() {
        flags |= MAP_HAS_CORNERS;
    }
    if !map.bot_hints.is_empty() {
        flags |= MAP_HAS_HINTS;
    }
    if !map.windows.is_empty() {
        flags |= MAP_HAS_WINDOWS;
    }
    if !map.doors.is_empty() {
        flags |= MAP_HAS_DOORS;
    }
    if map.is_zombots() {
        flags |= MAP_HAS_ZOMBOTS;
    }
    if map.is_zombots() && !map.gun_racks.is_empty() {
        flags |= MAP_HAS_GUN_RACKS;
    }
    if (flags & MAP_HAS_GUN_RACKS) != 0 && map.gun_racks.iter().any(|r| r.face.is_some()) {
        flags |= MAP_HAS_RACK_FACES;
    }

    w.u8(flags);
    w.u8(1); // wire map envelope v1
    w.str8(&map.name);
    if (flags & MAP_HAS_DESC) != 0 {
        w.str16(map.description.as_deref().unwrap_or(""));
    }
    w.f32(map.bounds.min_x as f32);
    w.f32(map.bounds.max_x as f32);
    w.f32(map.bounds.min_z as f32);
    w.f32(map.bounds.max_z as f32);
    w.f32(map.grid_size as f32);
    write_side(w, map.team_a);
    write_side(w, map.team_b);

    let wall_count = map.walls.len().min(65535);
    w.u16(wall_count as u16);
    for wall in &map.walls[..wall_count] {
        w.str8(&wall.id);
        write_vec2(w, wall.a);
        write_vec2(w, wall.b);
        w.u8(wall_kind_to_u8(wall.kind));
    }

    if (flags & MAP_HAS_CORNERS) != 0 {
        let n = map.wall_corners.len().min(65535);
        w.u16(n as u16);
        for c in &map.wall_corners[..n] {
            write_vec2(w, *c);
        }
    }
    if (flags & MAP_HAS_HINTS) != 0 {
        let n = map.bot_hints.len().min(65535);
        w.u16(n as u16);
        for h in &map.bot_hints[..n] {
            write_hint(w, h);
        }
    }
    if (flags & MAP_HAS_WINDOWS) != 0 {
        let n = map.windows.len().min(65535);
        w.u16(n as u16);
        for win in &map.windows[..n] {
            w.str8(&win.id);
            w.str8(&win.wall_id);
            write_vec2(w, win.center);
        }
    }
    if (flags & MAP_HAS_DOORS) != 0 {
        let n = map.doors.len().min(65535);
        w.u16(n as u16);
        for door in &map.doors[..n] {
            w.str8(&door.id);
            w.str8(&door.wall_id);
            write_vec2(w, door.center);
            let cost = door.cost.unwrap_or(SLIDING_DOOR_COST).min(65535) as u16;
            w.u16(cost);
        }
    }
    if (flags & MAP_HAS_ZOMBOTS) != 0 {
        let sc = map.spawn_corner.unwrap_or(0);
        w.u8(if sc <= 3 { sc } else { 0 });
    }
    if (flags & MAP_HAS_GUN_RACKS) != 0 {
        let n = map.gun_racks.len().min(255);
        w.u8(n as u8);
        for rack in &map.gun_racks[..n] {
            w.str8(&rack.id);
            w.str8(&rack.wall_id);
            write_vec2(w, rack.center);
            w.u8(rack.weapon.to_wire_index());
        }
        if (flags & MAP_HAS_RACK_FACES) != 0 {
            for rack in &map.gun_racks[..n] {
                w.u8(match rack.face {
                    Some(1) => 1,
                    Some(-1) => 2,
                    _ => 0,
                });
            }
        }
    }
}

pub fn read_map(r: &mut ByteReader<'_>) -> DoorsMap {
    let flags = r.u8();
    let _version = r.u8();
    let name = r.str8();
    let description = if (flags & MAP_HAS_DESC) != 0 {
        Some(r.str16())
    } else {
        None
    };
    let bounds = MapBounds {
        min_x: f64::from(r.f32()),
        max_x: f64::from(r.f32()),
        min_z: f64::from(r.f32()),
        max_z: f64::from(r.f32()),
    };
    let grid_size = f64::from(r.f32());
    let team_a = read_side(r);
    let team_b = read_side(r);

    let wall_count = usize::from(r.u16());
    let mut walls = Vec::with_capacity(wall_count);
    for _ in 0..wall_count {
        let id = r.str8();
        let a = read_vec2(r);
        let b = read_vec2(r);
        let kind = u8_to_wall_kind(r.u8());
        walls.push(Wall { id, a, b, kind });
    }

    let wall_corners = if (flags & MAP_HAS_CORNERS) != 0 {
        let n = usize::from(r.u16());
        (0..n).map(|_| read_vec2(r)).collect()
    } else {
        Vec::new()
    };
    let bot_hints = if (flags & MAP_HAS_HINTS) != 0 {
        let n = usize::from(r.u16());
        (0..n).map(|_| read_hint(r)).collect()
    } else {
        Vec::new()
    };
    let windows = if (flags & MAP_HAS_WINDOWS) != 0 {
        let n = usize::from(r.u16());
        (0..n)
            .map(|_| Window {
                id: r.str8(),
                wall_id: r.str8(),
                center: read_vec2(r),
            })
            .collect()
    } else {
        Vec::new()
    };
    let doors = if (flags & MAP_HAS_DOORS) != 0 {
        let n = usize::from(r.u16());
        (0..n)
            .map(|_| SlidingDoor {
                id: r.str8(),
                wall_id: r.str8(),
                center: read_vec2(r),
                cost: Some(u32::from(r.u16())),
            })
            .collect()
    } else {
        Vec::new()
    };
    let (mirror_mode, spawn_corner) = if (flags & MAP_HAS_ZOMBOTS) != 0 {
        let sc = r.u8();
        (
            Some(MapMirrorMode::Zombots),
            Some(if sc <= 3 { sc } else { 0 }),
        )
    } else {
        (None, None)
    };
    let mut gun_racks = if (flags & MAP_HAS_GUN_RACKS) != 0 {
        let n = usize::from(r.u8());
        (0..n)
            .map(|_| GunRack {
                id: r.str8(),
                wall_id: r.str8(),
                center: read_vec2(r),
                weapon: GunRackKind::from_wire_index(r.u8()).unwrap_or(GunRackKind::Pistol),
                face: None,
            })
            .collect()
    } else {
        Vec::new()
    };
    if (flags & MAP_HAS_RACK_FACES) != 0 {
        for rack in &mut gun_racks {
            rack.face = match r.u8() {
                1 => Some(1),
                2 => Some(-1),
                _ => None,
            };
        }
    }

    DoorsMap {
        version: 1,
        name,
        description,
        bounds,
        grid_size,
        mirror_mode,
        team_a,
        team_b,
        walls,
        windows,
        doors,
        spawn_corner,
        zombie_spawns: Vec::new(),
        gun_racks,
        wall_corners,
        bot_hints,
    }
}
