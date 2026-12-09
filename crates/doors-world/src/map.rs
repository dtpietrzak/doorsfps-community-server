//! Doors map schema and JSON loader matching `server-community/world/map.ts` and `gunRacks.ts`.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MAP_FORMAT_VERSION: u8 = 2;
pub const MAX_GUN_RACKS: usize = 16;
pub const GUN_RACK_WIDTH: f64 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f64,
    pub z: f64,
}

impl Vec2 {
    #[inline]
    pub const fn new(x: f64, z: f64) -> Self {
        Self { x, z }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    #[inline]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeId {
    South,
    East,
    North,
    West,
}

impl EdgeId {
    #[inline]
    pub const fn corners(self) -> [u8; 2] {
        match self {
            Self::South => [0, 1],
            Self::East => [1, 2],
            Self::North => [2, 3],
            Self::West => [3, 0],
        }
    }

    #[inline]
    pub const fn opposite(self) -> Self {
        match self {
            Self::South => Self::North,
            Self::North => Self::South,
            Self::East => Self::West,
            Self::West => Self::East,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WallKind {
    #[default]
    Full,
    Half,
    Float,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MapMirrorMode {
    #[serde(rename = "flipY")]
    FlipY,
    #[serde(rename = "flipXZ")]
    FlipXZ,
    #[serde(rename = "zombots")]
    Zombots,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wall {
    pub id: String,
    pub a: Vec2,
    pub b: Vec2,
    #[serde(default)]
    pub kind: WallKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub id: String,
    pub wall_id: String,
    pub center: Vec2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlidingDoor {
    pub id: String,
    pub wall_id: String,
    pub center: Vec2,
    #[serde(default)]
    pub cost: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GunRackKind {
    Pistol,
    Rifle,
    Shotgun,
    Power,
    Distractor,
}

impl GunRackKind {
    /// Wire index matching `GUN_RACK_WEAPONS` in `gunRacks.ts`.
    #[inline]
    pub const fn to_wire_index(self) -> u8 {
        match self {
            Self::Pistol => 0,
            Self::Rifle => 1,
            Self::Shotgun => 2,
            Self::Power => 3,
            Self::Distractor => 4,
        }
    }

    #[inline]
    pub const fn from_wire_index(idx: u8) -> Option<Self> {
        match idx {
            0 => Some(Self::Pistol),
            1 => Some(Self::Rifle),
            2 => Some(Self::Shotgun),
            3 => Some(Self::Power),
            4 => Some(Self::Distractor),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GunRack {
    pub id: String,
    pub wall_id: String,
    pub center: Vec2,
    pub weapon: GunRackKind,
    #[serde(default)]
    pub face: Option<i8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamSide {
    pub corners: [u8; 2],
    pub edge: EdgeId,
    pub door_half_width: f64,
    pub spawn_radius: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BotHintTeam {
    A,
    B,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BotHint {
    Spawn {
        id: String,
        team: BotHintTeam,
        a: Vec2,
        b: Vec2,
    },
    Nudge {
        id: String,
        team: BotHintTeam,
        points: Vec<Vec2>,
    },
    Camp {
        id: String,
        team: BotHintTeam,
        p: Vec2,
    },
    Sprint {
        id: String,
        team: BotHintTeam,
        polygon: Vec<Vec2>,
    },
    Stuck {
        id: String,
        team: BotHintTeam,
        center: Vec2,
        radius: f64,
        yaw: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapBounds {
    pub min_x: f64,
    pub max_x: f64,
    pub min_z: f64,
    pub max_z: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZombieSpawn {
    pub id: String,
    pub p: Vec2,
}

/// Bot map revisions hash this struct's serde output
/// (`doors_bot_protocol::default_map_revision`). Keep every field serialized
/// and keep `HashMap`/`HashSet` out of it, or equal maps stop hashing equal.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorsMap {
    pub version: u8,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub bounds: MapBounds,
    pub grid_size: f64,
    #[serde(default)]
    pub mirror_mode: Option<MapMirrorMode>,
    pub team_a: TeamSide,
    pub team_b: TeamSide,
    #[serde(default)]
    pub walls: Vec<Wall>,
    #[serde(default)]
    pub windows: Vec<Window>,
    #[serde(default)]
    pub doors: Vec<SlidingDoor>,
    #[serde(default)]
    pub spawn_corner: Option<u8>,
    #[serde(default)]
    pub zombie_spawns: Vec<ZombieSpawn>,
    #[serde(default)]
    pub gun_racks: Vec<GunRack>,
    #[serde(default)]
    pub wall_corners: Vec<Vec2>,
    #[serde(default)]
    pub bot_hints: Vec<BotHint>,
}

impl DoorsMap {
    pub fn from_json_str(json: &str) -> Result<Self, serde_json::Error> {
        let mut map: Self = serde_json::from_str(json)?;
        map.gun_racks = normalize_gun_racks(map.mirror_mode, &map.walls, &map.gun_racks);
        Ok(map)
    }

    #[inline]
    pub const fn is_zombots(&self) -> bool {
        matches!(self.mirror_mode, Some(MapMirrorMode::Zombots))
    }
}

#[inline]
pub const fn corner_world(bounds: MapBounds, corner: u8) -> Vec2 {
    match corner {
        0 => Vec2::new(bounds.min_x, bounds.min_z),
        1 => Vec2::new(bounds.max_x, bounds.min_z),
        2 => Vec2::new(bounds.max_x, bounds.max_z),
        _ => Vec2::new(bounds.min_x, bounds.max_z),
    }
}

pub fn door_segment(bounds: MapBounds, side: TeamSide) -> [Vec2; 2] {
    let [c0, c1] = side.edge.corners();
    let p0 = corner_world(bounds, c0);
    let p1 = corner_world(bounds, c1);
    let mx = (p0.x + p1.x) * 0.5;
    let mz = (p0.z + p1.z) * 0.5;
    let dx = p1.x - p0.x;
    let dz = p1.z - p0.z;
    let raw_len = (dx * dx + dz * dz).sqrt();
    let len = if raw_len == 0.0 { 1.0 } else { raw_len };
    let inv = 1.0 / len;
    let ux = dx * inv;
    let uz = dz * inv;
    let hw = side.door_half_width.min(len * 0.5 - 0.01);
    [
        Vec2::new(mx - ux * hw, mz - uz * hw),
        Vec2::new(mx + ux * hw, mz + uz * hw),
    ]
}

/// `doorSegment` as the bot engine's TS copy (`bots/engine/shared/map.ts`)
/// computes it: the edge length comes from the fast `distance2`, not `sqrt`.
pub fn door_segment_fast(bounds: MapBounds, side: TeamSide) -> [Vec2; 2] {
    let [c0, c1] = side.edge.corners();
    let p0 = corner_world(bounds, c0);
    let p1 = corner_world(bounds, c1);
    let mx = (p0.x + p1.x) * 0.5;
    let mz = (p0.z + p1.z) * 0.5;
    let dx = p1.x - p0.x;
    let dz = p1.z - p0.z;
    let raw_len = doors_math::distance2(dx, dz);
    let len = if raw_len == 0.0 { 1.0 } else { raw_len };
    let inv = 1.0 / len;
    let ux = dx * inv;
    let uz = dz * inv;
    let hw = doors_math::min(side.door_half_width, len * 0.5 - 0.01);
    [Vec2::new(mx - ux * hw, mz - uz * hw), Vec2::new(mx + ux * hw, mz + uz * hw)]
}

pub fn normalize_gun_racks(
    mirror_mode: Option<MapMirrorMode>,
    walls: &[Wall],
    racks: &[GunRack],
) -> Vec<GunRack> {
    if !matches!(mirror_mode, Some(MapMirrorMode::Zombots)) || racks.is_empty() {
        return Vec::new();
    }
    let wall_map: HashMap<&str, &Wall> = walls.iter().map(|w| (w.id.as_str(), w)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out = Vec::new();
    let half = GUN_RACK_WIDTH * 0.5;

    for rack in racks {
        if out.len() >= MAX_GUN_RACKS {
            break;
        }
        if rack.id.is_empty() || seen.contains(rack.id.as_str()) {
            continue;
        }
        if !rack.center.x.is_finite() || !rack.center.z.is_finite() {
            continue;
        }
        let Some(wall) = wall_map.get(rack.wall_id.as_str()) else {
            continue;
        };
        if wall.kind != WallKind::Full {
            continue;
        }
        let Some(mount) = crate::openings::wall_mount_offset(wall.a, wall.b, rack.center) else {
            continue;
        };
        if mount.s - half < -1e-3 || mount.s + half > mount.len + 1e-3 {
            continue;
        }
        seen.insert(rack.id.as_str());
        let face = rack.face.filter(|&f| f == 1 || f == -1);
        out.push(GunRack {
            id: rack.id.clone(),
            wall_id: rack.wall_id.clone(),
            center: rack.center,
            weapon: rack.weapon,
            face,
        });
    }
    out
}
