//! Floor flood fill with every sliding door shut. Windows stay solid.

use doors_math::{abs, ceil, clamp, distance2, distance_squared2, floor, max, min};
use doors_world::{authored_wall_spans, corner_world, sliding_door_block, DoorsMap, Vec2, WallKind};

use crate::constants::MOVE_PLAYER_RADIUS;

use super::types::Xz;

pub const ZOMBOTS_ROOM_WALL_HALF_THICK: f64 = 0.22;
pub const ZOMBOTS_ROOM_CELL: f64 = 0.25;
const PAD_SEED_INSET: f64 = 1.5;
const SEED_SEARCH_CELLS: i32 = 8;

#[derive(Debug, Clone)]
pub struct DoorRooms {
    pub door_id: String,
    pub rooms: Option<(i32, i32)>,
}

#[derive(Debug, Clone)]
pub struct ZombotsRoomGraph {
    pub pad_room: Option<i32>,
    /// Spawn id → room, in `zombie_spawns` order. Missing means the spawn was skipped as a duplicate.
    pub spawn_rooms: Vec<(String, Option<i32>)>,
    pub door_rooms: Vec<DoorRooms>,
    pub room_count: i32,
}

#[derive(Debug, Clone)]
pub struct ZombotsRoomStats {
    pub cells: i32,
    pub centroid: Xz,
    pub min_x: f64,
    pub max_x: f64,
    pub min_z: f64,
    pub max_z: f64,
}

pub struct ZombotsRoomRaster {
    pub graph: ZombotsRoomGraph,
    pub rooms: Vec<ZombotsRoomStats>,
    grid: FloorGrid,
}

impl ZombotsRoomRaster {
    pub fn room_at(&self, p: Xz) -> Option<i32> {
        self.grid.room_at(p)
    }

    pub fn room_near(&self, p: Xz) -> Option<i32> {
        self.grid.room_near(p)
    }
}

pub fn zombots_room_raster(map: &DoorsMap) -> ZombotsRoomRaster {
    let mut grid = FloorGrid::new(map.bounds.min_x, map.bounds.max_x, map.bounds.min_z, map.bounds.max_z);
    let reach = ZOMBOTS_ROOM_WALL_HALF_THICK + MOVE_PLAYER_RADIUS;
    for wall in &map.walls {
        if wall.kind != WallKind::Full {
            continue;
        }
        for span in authored_wall_spans(wall, &[], 0.0, 1.0, &map.doors) {
            grid.block_segment(span.a, span.b, reach);
        }
    }
    let mut blocks: Vec<(String, Vec2, Vec2)> = Vec::new();
    let mut seen_door = Vec::new();
    for door in &map.doors {
        if seen_door.iter().any(|id: &String| id == &door.id) {
            continue;
        }
        seen_door.push(door.id.clone());
        let Some(wall) = map.walls.iter().find(|wall| wall.id == door.wall_id) else {
            continue;
        };
        let Some((a, b)) = sliding_door_block(wall, door.center) else {
            continue;
        };
        grid.block_segment(a, b, reach);
        blocks.push((door.id.clone(), a, b));
    }
    let room_count = grid.label();
    let corner = corner_world(map.bounds, map.spawn_corner.unwrap_or(0));
    let cx = (map.bounds.min_x + map.bounds.max_x) * 0.5;
    let cz = (map.bounds.min_z + map.bounds.max_z) * 0.5;
    let pad_room = grid.room_near(Xz {
        x: corner.x + if cx > corner.x { PAD_SEED_INSET } else { -PAD_SEED_INSET },
        z: corner.z + if cz > corner.z { PAD_SEED_INSET } else { -PAD_SEED_INSET },
    });
    let mut spawn_rooms = Vec::new();
    for spawn in &map.zombie_spawns {
        if spawn_rooms.iter().any(|(id, _): &(String, Option<i32>)| id == &spawn.id) {
            continue;
        }
        spawn_rooms.push((
            spawn.id.clone(),
            grid.room_near(Xz {
                x: spawn.p.x,
                z: spawn.p.z,
            }),
        ));
    }
    let probe = reach + ZOMBOTS_ROOM_CELL * 2.0;
    let mut door_rooms = Vec::new();
    for (door_id, a, b) in &blocks {
        let dx = b.x - a.x;
        let dz = b.z - a.z;
        let len = distance2(dx, dz);
        let mid = Xz {
            x: (a.x + b.x) * 0.5,
            z: (a.z + b.z) * 0.5,
        };
        let inv_len = if len > 1e-6 { 1.0 / len } else { 0.0 };
        let nx = -dz * inv_len;
        let nz = dx * inv_len;
        let left = grid.room_near(Xz {
            x: mid.x + nx * probe,
            z: mid.z + nz * probe,
        });
        let right = grid.room_near(Xz {
            x: mid.x - nx * probe,
            z: mid.z - nz * probe,
        });
        let rooms = match (left, right) {
            (Some(left), Some(right)) if left != right => Some((left, right)),
            _ => None,
        };
        door_rooms.push(DoorRooms {
            door_id: door_id.clone(),
            rooms,
        });
    }
    let rooms = grid.stats(room_count);
    ZombotsRoomRaster {
        graph: ZombotsRoomGraph {
            pad_room,
            spawn_rooms,
            door_rooms,
            room_count,
        },
        rooms,
        grid,
    }
}

struct FloorGrid {
    cols: i32,
    rows: i32,
    origin_x: f64,
    origin_z: f64,
    cells: Vec<i32>,
}

impl FloorGrid {
    fn new(min_x: f64, max_x: f64, min_z: f64, max_z: f64) -> Self {
        let cols = max(1.0, ceil((max_x - min_x) / ZOMBOTS_ROOM_CELL)) as i32;
        let rows = max(1.0, ceil((max_z - min_z) / ZOMBOTS_ROOM_CELL)) as i32;
        let mut grid = Self {
            cols,
            rows,
            origin_x: min_x,
            origin_z: min_z,
            cells: vec![0; (cols * rows) as usize],
        };
        let r = MOVE_PLAYER_RADIUS;
        for row in 0..rows {
            for col in 0..cols {
                let p = grid.center(col, row);
                if p.x < min_x + r || p.x > max_x - r || p.z < min_z + r || p.z > max_z - r {
                    grid.cells[(row * cols + col) as usize] = -1;
                }
            }
        }
        grid
    }

    fn center(&self, col: i32, row: i32) -> Xz {
        Xz {
            x: self.origin_x + (f64::from(col) + 0.5) * ZOMBOTS_ROOM_CELL,
            z: self.origin_z + (f64::from(row) + 0.5) * ZOMBOTS_ROOM_CELL,
        }
    }

    fn col_of(&self, x: f64) -> i32 {
        clamp(
            floor((x - self.origin_x) / ZOMBOTS_ROOM_CELL),
            0.0,
            f64::from(self.cols - 1),
        ) as i32
    }

    fn row_of(&self, z: f64) -> i32 {
        clamp(
            floor((z - self.origin_z) / ZOMBOTS_ROOM_CELL),
            0.0,
            f64::from(self.rows - 1),
        ) as i32
    }

    fn block_segment(&mut self, a: Vec2, b: Vec2, reach: f64) {
        let c0 = self.col_of(min(a.x, b.x) - reach);
        let c1 = self.col_of(max(a.x, b.x) + reach);
        let r0 = self.row_of(min(a.z, b.z) - reach);
        let r1 = self.row_of(max(a.z, b.z) + reach);
        let reach2 = reach * reach;
        for row in r0..=r1 {
            for col in c0..=c1 {
                let p = self.center(col, row);
                if point_segment_distance_squared(p, a, b) < reach2 {
                    self.cells[(row * self.cols + col) as usize] = -1;
                }
            }
        }
    }

    fn label(&mut self) -> i32 {
        let mut next = 0;
        let mut queue = Vec::new();
        for start in 0..self.cells.len() {
            if self.cells[start] != 0 {
                continue;
            }
            next += 1;
            self.cells[start] = next;
            queue.clear();
            queue.push(start);
            let mut head = 0;
            while head < queue.len() {
                let i = queue[head];
                head += 1;
                let col = (i as i32) % self.cols;
                let row = (i as i32) / self.cols;
                if col > 0 {
                    self.visit(i - 1, next, &mut queue);
                }
                if col < self.cols - 1 {
                    self.visit(i + 1, next, &mut queue);
                }
                if row > 0 {
                    self.visit(i - self.cols as usize, next, &mut queue);
                }
                if row < self.rows - 1 {
                    self.visit(i + self.cols as usize, next, &mut queue);
                }
            }
        }
        next
    }

    fn visit(&mut self, i: usize, room: i32, queue: &mut Vec<usize>) {
        if self.cells[i] != 0 {
            return;
        }
        self.cells[i] = room;
        queue.push(i);
    }

    fn room_at(&self, p: Xz) -> Option<i32> {
        if !p.x.is_finite() || !p.z.is_finite() {
            return None;
        }
        let x = (p.x - self.origin_x) / ZOMBOTS_ROOM_CELL;
        let z = (p.z - self.origin_z) / ZOMBOTS_ROOM_CELL;
        if x < 0.0 || z < 0.0 || x >= f64::from(self.cols) || z >= f64::from(self.rows) {
            return None;
        }
        let v = self.cells[(floor(z) as i32 * self.cols + floor(x) as i32) as usize];
        (v > 0).then_some(v - 1)
    }

    fn room_near(&self, p: Xz) -> Option<i32> {
        if !p.x.is_finite() || !p.z.is_finite() {
            return None;
        }
        let col = self.col_of(p.x);
        let row = self.row_of(p.z);
        for ring in 0..=SEED_SEARCH_CELLS {
            for dr in -ring..=ring {
                for dc in -ring..=ring {
                    if max(abs(f64::from(dr)), abs(f64::from(dc))) as i32 != ring {
                        continue;
                    }
                    let r = row + dr;
                    let c = col + dc;
                    if r < 0 || r >= self.rows || c < 0 || c >= self.cols {
                        continue;
                    }
                    let v = self.cells[(r * self.cols + c) as usize];
                    if v > 0 {
                        return Some(v - 1);
                    }
                }
            }
        }
        None
    }

    fn stats(&self, room_count: i32) -> Vec<ZombotsRoomStats> {
        let mut out = Vec::with_capacity(room_count as usize);
        let mut sum_x = vec![0.0; room_count as usize];
        let mut sum_z = vec![0.0; room_count as usize];
        for _ in 0..room_count {
            out.push(ZombotsRoomStats {
                cells: 0,
                centroid: Xz { x: 0.0, z: 0.0 },
                min_x: f64::INFINITY,
                max_x: f64::NEG_INFINITY,
                min_z: f64::INFINITY,
                max_z: f64::NEG_INFINITY,
            });
        }
        for row in 0..self.rows {
            for col in 0..self.cols {
                let v = self.cells[(row * self.cols + col) as usize];
                if v <= 0 {
                    continue;
                }
                let room = &mut out[(v - 1) as usize];
                let p = self.center(col, row);
                room.cells += 1;
                sum_x[(v - 1) as usize] += p.x;
                sum_z[(v - 1) as usize] += p.z;
                room.min_x = min(room.min_x, p.x);
                room.max_x = max(room.max_x, p.x);
                room.min_z = min(room.min_z, p.z);
                room.max_z = max(room.max_z, p.z);
            }
        }
        for (i, room) in out.iter_mut().enumerate() {
            if room.cells > 0 {
                room.centroid = Xz {
                    x: sum_x[i] / f64::from(room.cells),
                    z: sum_z[i] / f64::from(room.cells),
                };
            }
        }
        out
    }
}

fn point_segment_distance_squared(p: Xz, a: Vec2, b: Vec2) -> f64 {
    let dx = b.x - a.x;
    let dz = b.z - a.z;
    let len2 = distance_squared2(dx, dz);
    let t = if len2 < 1e-12 {
        0.0
    } else {
        clamp(((p.x - a.x) * dx + (p.z - a.z) * dz) / len2, 0.0, 1.0)
    };
    distance_squared2(p.x - (a.x + dx * t), p.z - (a.z + dz * t))
}
