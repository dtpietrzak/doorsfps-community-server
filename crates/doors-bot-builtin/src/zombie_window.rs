//! Port of `thoughts/zombie/window.ts`: zombots floor nav for zombies.
//!
//! Windows are the only way out of a zombie closure, so a zombie standing in
//! one walks to the best window into a player closure, climbs it (the sim's
//! window crawl), and then chases on through any opened doors. Routes are
//! walk-distance fields on a coarse floor grid: one per window over its zombie
//! closure, built at map load, and one per chase goal, cached. Rooms and window
//! links come from doors-sim's `zombots_layout`. Latches reuse the half-wall
//! vault slots, which the zombie brain never runs.

use crate::nav::yaw_toward;
use crate::player::Player;
use crate::state::{BotBrainState, UNSET, is_set_number};
use crate::zombie_brain::{ZombieWindowPlan, ZombieWindowPlanner};
use doors_math::{abs, ceil, distance_squared2, distance2, floor, normalize2};
use doors_sim::zombots::{Xz, ZombotsLayout, ZombotsRoomRaster, zombots_layout, zombots_room_raster, zombots_sealed_window_ids};
use doors_world::openings::{SLIDING_DOOR_WIDTH, WINDOW_WIDTH};
use doors_world::{DoorsMap, MapCollision, PLAYER_RADIUS, STAND_COLLISION_HEIGHT, Vec2};

/// Zombie-side stand-off the walk aims for, from the wall line (m).
pub const ZOMBIE_WINDOW_APPROACH: f64 = 1.1;
/// Within this depth of the wall line and lined up, the climb starts (m).
pub const ZOMBIE_WINDOW_CLIMB_DEPTH: f64 = 1.4;
/// Max sideways offset from the window center to climb.
pub const ZOMBIE_WINDOW_LINE_UP: f64 = 0.15;
/// Sideways offset (m) inside which the zombie heads through the window.
pub const ZOMBIE_WINDOW_FUNNEL: f64 = 0.6;
const CROSSED_DEPTH: f64 = 0.75;
const ALIGN_RADIUS: f64 = 2.5;
const ALIGN_RADIUS_SQ: f64 = ALIGN_RADIUS * ALIGN_RADIUS;
const SWITCH_MARGIN: f64 = 3.0;
const SIDE_PROBE: f64 = 1.1;
const NAV_CELL: f64 = 0.5;
const LOOKAHEAD_CELLS: i32 = 5;
const NEAR_CELLS: i32 = 2;
const CHASE_DIRECT_CELLS: i32 = 6;
const CLEAR_MARGIN: f64 = 0.2;
const CHASE_CACHE: usize = 16;

/// One window a zombie may climb, with its zombie-side normal.
pub struct ZombieWindowPortal {
    pub window_id: String,
    pub zombie_room: i32,
    pub player_room: i32,
    pub center: Vec2,
    pub out_x: f64,
    pub out_z: f64,
    /// Walk distance in cells to the approach point; -1 outside the closure.
    field: Vec<i32>,
    /// Floor cell just inside the player closure, -1 if none.
    exit_cell: i64,
}

struct NavGrid {
    min_x: f64,
    min_z: f64,
    nx: i64,
    nz: i64,
    room: Vec<i32>,
    floor: Vec<bool>,
}

/// What the zombie brain knows about a zombots map's windows and rooms.
pub struct ZombieWindowNav {
    portals: Vec<ZombieWindowPortal>,
    grid: NavGrid,
    raster: ZombotsRoomRaster,
    layout: ZombotsLayout,
    phases: [i32; 3],
    door_cells: Vec<(String, Vec<i64>)>,
    open_doors: Vec<String>,
    sealed_windows: Vec<String>,
    chase_cells: Vec<i64>,
    chase_fields: Vec<Vec<i32>>,
}

/// TS `field[n]` with an out-of-range read as `undefined` (every comparison false).
#[inline]
fn fv(field: &[i32], n: i64) -> Option<i32> {
    if n < 0 { None } else { field.get(n as usize).copied() }
}

#[inline]
fn lt0(field: &[i32], n: i64) -> bool {
    fv(field, n).is_some_and(|v| v < 0)
}

fn cell_index(grid: &NavGrid, x: f64, z: f64) -> i64 {
    let ix = floor((x - grid.min_x) / NAV_CELL) as i64;
    let iz = floor((z - grid.min_z) / NAV_CELL) as i64;
    if ix < 0 || iz < 0 || ix >= grid.nx || iz >= grid.nz {
        return -1;
    }
    iz * grid.nx + ix
}

fn cell_center(grid: &NavGrid, index: i64) -> Vec2 {
    let ix = index % grid.nx;
    let iz = (index - ix) / grid.nx;
    Vec2::new(grid.min_x + (ix as f64 + 0.5) * NAV_CELL, grid.min_z + (iz as f64 + 0.5) * NAV_CELL)
}

fn headroom(c: &MapCollision, x: f64, z: f64) -> bool {
    c.has_headroom(x, z, 0.0, STAND_COLLISION_HEIGHT, PLAYER_RADIUS)
}

fn room_of(raster: &ZombotsRoomRaster, p: Vec2) -> Option<i32> {
    raster.room_at(Xz { x: p.x, z: p.z })
}

fn nav_grid(map: &DoorsMap, raster: &ZombotsRoomRaster, collision: &MapCollision) -> NavGrid {
    let b = &map.bounds;
    let nx = ceil((b.max_x - b.min_x) / NAV_CELL) as i64;
    let nz = ceil((b.max_z - b.min_z) / NAV_CELL) as i64;
    let mut grid = NavGrid { min_x: b.min_x, min_z: b.min_z, nx, nz, room: Vec::new(), floor: Vec::new() };
    let total = (nx * nz).max(0);
    for i in 0..total {
        let c = cell_center(&grid, i);
        let r = room_of(raster, c);
        grid.room.push(r.unwrap_or(-1));
        // Half walls split no rooms but a zombie can't vault them.
        grid.floor.push(r.is_some() && headroom(collision, c.x, c.z));
    }
    grid
}

/// Nearest floor cell to `p` within a couple of cells (in `room` if ≥ 0), or -1.
fn nearest_floor(grid: &NavGrid, p: Vec2, room: i32) -> i64 {
    let mut best = -1;
    let mut best_d = 0.0;
    for dz in -NEAR_CELLS..=NEAR_CELLS {
        for dx in -NEAR_CELLS..=NEAR_CELLS {
            let n = cell_index(grid, p.x + dx as f64 * NAV_CELL, p.z + dz as f64 * NAV_CELL);
            if n < 0 || !grid.floor[n as usize] {
                continue;
            }
            if room >= 0 && grid.room[n as usize] != room {
                continue;
            }
            let c = cell_center(grid, n);
            let d = distance_squared2(c.x - p.x, c.z - p.z);
            if best < 0 || d < best_d {
                best = n;
                best_d = d;
            }
        }
    }
    best
}

/// BFS (4-way) over floor cells from `start`, optionally inside one room.
fn walk_field(grid: &NavGrid, start: i64, room: i32) -> Vec<i32> {
    let len = grid.floor.len() as i64;
    let mut field = vec![-1; grid.floor.len()];
    if start < 0 || !grid.floor[start as usize] {
        return field;
    }
    if room >= 0 && grid.room[start as usize] != room {
        return field;
    }
    let mut queue = vec![start];
    field[start as usize] = 0;
    let mut head = 0;
    while head < queue.len() {
        let at = queue[head];
        head += 1;
        let ix = at % grid.nx;
        let next = field[at as usize] + 1;
        for k in 0..4 {
            let n = match k {
                0 => {
                    if ix > 0 { at - 1 } else { -1 }
                }
                1 => {
                    if ix < grid.nx - 1 { at + 1 } else { -1 }
                }
                2 => at - grid.nx,
                _ => at + grid.nx,
            };
            if n < 0 || n >= len || field[n as usize] != -1 {
                continue;
            }
            if !grid.floor[n as usize] || (room >= 0 && grid.room[n as usize] != room) {
                continue;
            }
            field[n as usize] = next;
            queue.push(n);
        }
    }
    field
}

/// Field cell for a body: its own, or the nearest Euclidean covered cell close
/// by (preferring `room` when known).
fn field_cell(grid: &NavGrid, field: &[i32], x: f64, z: f64, room: i32) -> i64 {
    let at = cell_index(grid, x, z);
    if at >= 0 && field[at as usize] >= 0 {
        return at;
    }
    let mut best: i64 = -1;
    let mut best_d = 0.0;
    let mut best_any: i64 = -1;
    let mut best_any_d = 0.0;
    for dz in -NEAR_CELLS..=NEAR_CELLS {
        for dx in -NEAR_CELLS..=NEAR_CELLS {
            let n = cell_index(grid, x + dx as f64 * NAV_CELL, z + dz as f64 * NAV_CELL);
            if n < 0 || field[n as usize] < 0 {
                continue;
            }
            let fnv = field[n as usize];
            let c = cell_center(grid, n);
            let d = distance_squared2(c.x - x, c.z - z);
            if best_any < 0
                || d < best_any_d - 1e-6
                || (abs(d - best_any_d) <= 1e-6 && fnv < field[best_any as usize])
            {
                best_any = n;
                best_any_d = d;
            }
            if room >= 0
                && grid.room[n as usize] == room
                && (best < 0 || d < best_d - 1e-6 || (abs(d - best_d) <= 1e-6 && fnv < field[best as usize]))
            {
                best = n;
                best_d = d;
            }
        }
    }
    if best >= 0 { best } else { best_any }
}

/// Every sample on the segment lands on a covered cell (plus ±margin tracks).
fn clear_run(grid: &NavGrid, field: &[i32], from: Vec2, to: Vec2, end_slack: f64, margin: f64) -> bool {
    let dx = to.x - from.x;
    let dz = to.z - from.z;
    let len = distance2(dx, dz);
    if len <= 1e-6 {
        return true;
    }
    let steps = ceil(len / (NAV_CELL * 0.5)) as i64;
    let inv_len = 1.0 / len;
    let perp_x = if margin > 0.0 { -dz * inv_len * margin } else { 0.0 };
    let perp_z = if margin > 0.0 { dx * inv_len * margin } else { 0.0 };
    for k in 1..=steps {
        let t = k as f64 / steps as f64;
        if (1.0 - t) * len < end_slack {
            break;
        }
        let px = from.x + dx * t;
        let pz = from.z + dz * t;
        let n = cell_index(grid, px, pz);
        if n < 0 || field[n as usize] < 0 {
            return false;
        }
        if margin > 0.0 {
            let nl = cell_index(grid, px + perp_x, pz + perp_z);
            if nl < 0 || field[nl as usize] < 0 {
                return false;
            }
            let nr = cell_index(grid, px - perp_x, pz - perp_z);
            if nr < 0 || field[nr as usize] < 0 {
                return false;
            }
        }
    }
    true
}

/// A point a few cells down the field from `at` that the body can walk to in a
/// straight line over field floor.
fn down_field(grid: &NavGrid, field: &[i32], at: i64, from: Vec2) -> Vec2 {
    let mut cur = at;
    let mut goal = cell_center(grid, at);
    for _ in 0..LOOKAHEAD_CELLS {
        if field[cur as usize] <= 0 {
            break;
        }
        let ix = cur % grid.nx;
        let mut best = cur;
        for dz in -1..=1_i64 {
            for dx in -1..=1_i64 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                if (ix == 0 && dx < 0) || (ix == grid.nx - 1 && dx > 0) {
                    continue;
                }
                let n = cur + dz * grid.nx + dx;
                if n < 0 || n >= field.len() as i64 || field[n as usize] < 0 {
                    continue;
                }
                if dx != 0 && dz != 0 && (lt0(field, cur + dx) || lt0(field, cur + dz * grid.nx)) {
                    continue;
                }
                if field[n as usize] < field[best as usize] {
                    best = n;
                }
            }
        }
        if best == cur {
            break;
        }
        cur = best;
        let next = cell_center(grid, cur);
        if !clear_run(grid, field, from, next, 0.0, CLEAR_MARGIN) {
            break;
        }
        goal = next;
    }
    goal
}

/// Recompute which windows zombies meet as wall and push them onto `collision`
/// (TS MapCollision `sealedZombieWindowIds`, refreshed lazily before moves).
fn refresh_seals(layout: &ZombotsLayout, collision: &mut MapCollision) -> Vec<String> {
    let sealed = zombots_sealed_window_ids(layout, &|id| collision.is_sliding_door_open(id));
    collision.set_sealed_zombie_windows(&sealed);
    sealed
}

impl ZombieWindowNav {
    /// `buildZombieWindowNav`: nav for a zombots map, `None` on any other map
    /// and on a map whose phases don't check out. `collision` is the engine's
    /// zombie copy with every door still shut; its window seals are set here.
    pub fn build(collision: &mut MapCollision) -> Option<Self> {
        if !collision.map.is_zombots() {
            return None;
        }
        let layout = zombots_layout(&collision.map);
        let phases = layout.phases?;
        let sealed_windows = refresh_seals(&layout, collision);
        let raster = zombots_room_raster(&collision.map);
        let collision: &MapCollision = collision;
        let map = &collision.map;
        let grid = nav_grid(map, &raster, collision);
        let mut portals = Vec::new();
        for link in &layout.window_links {
            let Some(win) = map.windows.iter().find(|w| w.id == link.window_id) else { continue };
            let Some(wall) = map.walls.iter().find(|w| w.id == win.wall_id) else { continue };
            let dir = normalize2(wall.b.x - wall.a.x, wall.b.z - wall.a.z);
            if dir.length < 1e-6 {
                continue;
            }
            let mut out_x = -dir.z;
            let mut out_z = dir.x;
            let probe = room_of(&raster, Vec2::new(win.center.x + out_x * SIDE_PROBE, win.center.z + out_z * SIDE_PROBE));
            if probe != Some(link.zombie_room) {
                out_x = -out_x;
                out_z = -out_z;
            }
            let center = Vec2::new(win.center.x, win.center.z);
            let start = nearest_floor(
                &grid,
                Vec2::new(center.x + out_x * ZOMBIE_WINDOW_APPROACH, center.z + out_z * ZOMBIE_WINDOW_APPROACH),
                link.zombie_room,
            );
            let field = walk_field(&grid, start, link.zombie_room);
            let exit_cell = nearest_floor(
                &grid,
                Vec2::new(center.x - out_x * ZOMBIE_WINDOW_APPROACH, center.z - out_z * ZOMBIE_WINDOW_APPROACH),
                link.player_room,
            );
            portals.push(ZombieWindowPortal {
                window_id: link.window_id.clone(),
                zombie_room: link.zombie_room,
                player_room: link.player_room,
                center,
                out_x,
                out_z,
                field,
                exit_cell,
            });
        }

        // Door gaps sit in a wall band, so they're never floor until opened.
        let mut door_cells = Vec::new();
        let reach = SLIDING_DOOR_WIDTH * 0.5 + NAV_CELL;
        let reach_sq = reach * reach;
        let span = ceil(reach / NAV_CELL) as i32;
        for door in &map.doors {
            let mut cells: Vec<i64> = Vec::new();
            for dz in -span..=span {
                for dx in -span..=span {
                    let n = cell_index(&grid, door.center.x + dx as f64 * NAV_CELL, door.center.z + dz as f64 * NAV_CELL);
                    if n < 0 || grid.floor[n as usize] {
                        continue;
                    }
                    let c = cell_center(&grid, n);
                    if distance_squared2(c.x - door.center.x, c.z - door.center.z) > reach_sq {
                        continue;
                    }
                    if !cells.contains(&n) {
                        cells.push(n);
                    }
                }
            }
            door_cells.push((door.id.clone(), cells));
        }

        Some(Self {
            portals,
            grid,
            raster,
            layout,
            phases,
            door_cells,
            open_doors: Vec::new(),
            sealed_windows,
            chase_cells: Vec::new(),
            chase_fields: Vec::new(),
        })
    }

    /// `openZombieNavDoors`: doors opened since the last call become floor where
    /// a body fits. The caller has already opened them on `collision`; window
    /// seals are refreshed first (TS does it lazily before the headroom probe).
    pub fn open_doors(&mut self, open_ids: &[String], collision: &mut MapCollision) {
        if open_ids.iter().all(|id| self.open_doors.contains(id)) {
            return;
        }
        self.sealed_windows = refresh_seals(&self.layout, collision);
        for id in open_ids {
            if self.open_doors.contains(id) {
                continue;
            }
            self.open_doors.push(id.clone());
            for (door_id, cells) in &self.door_cells {
                if door_id != id {
                    continue;
                }
                for &n in cells {
                    let p = cell_center(&self.grid, n);
                    if headroom(collision, p.x, p.z) {
                        self.grid.floor[n as usize] = true;
                    }
                }
            }
            self.chase_cells.clear();
            self.chase_fields.clear();
        }
    }

    fn is_player_room(&self, room: i32) -> bool {
        room == self.phases[0] || room == self.phases[1] || room == self.phases[2]
    }

    fn is_sealed(&self, window_id: &str) -> bool {
        self.sealed_windows.iter().any(|w| w == window_id)
    }

    /// Index into the chase cache for `goal`'s field, building it if needed.
    fn chase_field(&mut self, goal: Vec2) -> Option<usize> {
        let at = cell_index(&self.grid, goal.x, goal.z);
        if at < 0 {
            return None;
        }
        if let Some(i) = self.chase_cells.iter().position(|&c| c == at) {
            return Some(i);
        }
        let goal_room = room_of(&self.raster, goal);
        let mut start = match goal_room {
            Some(r) => nearest_floor(&self.grid, goal, r),
            None => -1,
        };
        if start < 0 {
            start = nearest_floor(&self.grid, goal, -1);
        }
        if start < 0 {
            return None;
        }
        if self.chase_cells.len() >= CHASE_CACHE {
            self.chase_cells.clear();
            self.chase_fields.clear();
        }
        let field = walk_field(&self.grid, start, -1);
        self.chase_cells.push(at);
        self.chase_fields.push(field);
        Some(self.chase_fields.len() - 1)
    }

    fn route_cost(&self, p: &ZombieWindowPortal, me: Vec2, goal: Vec2, goal_field: Option<usize>) -> f64 {
        let at = field_cell(&self.grid, &p.field, me.x, me.z, p.zombie_room);
        if at < 0 {
            return -1.0;
        }
        let to_window = p.field[at as usize] as f64 * NAV_CELL;
        if let Some(g) = goal_field {
            let rest = if p.exit_cell < 0 { -1 } else { self.chase_fields[g][p.exit_cell as usize] };
            return if rest < 0 { -1.0 } else { to_window + rest as f64 * NAV_CELL };
        }
        to_window + distance2(goal.x - p.center.x, goal.z - p.center.z)
    }

    fn best_portal(&self, room: i32, me: Vec2, goal: Vec2, goal_field: Option<usize>) -> (i64, f64) {
        let mut index: i64 = -1;
        let mut cost = 0.0;
        for (i, p) in self.portals.iter().enumerate() {
            if p.zombie_room != room {
                continue;
            }
            // Never into a closure the players haven't opened: it's a dead end.
            if self.is_sealed(&p.window_id) {
                continue;
            }
            let c = self.route_cost(p, me, goal, goal_field);
            if c < 0.0 {
                continue;
            }
            if index < 0 || c < cost {
                index = i as i64;
                cost = c;
            }
        }
        (index, cost)
    }

    fn chase_plan(&mut self, me: Vec2, goal: Vec2, room: Option<i32>) -> ZombieWindowPlan {
        let Some(fi) = self.chase_field(goal) else { return ZombieWindowPlan::None };
        let field = &self.chase_fields[fi];
        let at = field_cell(&self.grid, field, me.x, me.z, room.unwrap_or(-1));
        if at < 0 {
            return ZombieWindowPlan::None;
        }
        // Close and nothing in the way: the plain chase (and its swing) takes over.
        if field[at as usize] <= CHASE_DIRECT_CELLS && clear_run(&self.grid, field, me, goal, NAV_CELL, CLEAR_MARGIN) {
            return ZombieWindowPlan::None;
        }
        ZombieWindowPlan::Walk { goal: down_field(&self.grid, field, at, me) }
    }
}

fn clear_latch(state: &mut BotBrainState) {
    state.half_wall_vault_option = UNSET;
    state.half_wall_vault_ticks_left = UNSET;
}

fn depth_of(p: &ZombieWindowPortal, x: f64, z: f64) -> f64 {
    (x - p.center.x) * p.out_x + (z - p.center.z) * p.out_z
}

fn lateral_of(p: &ZombieWindowPortal, x: f64, z: f64) -> f64 {
    (x - p.center.x) * -p.out_z + (z - p.center.z) * p.out_x
}

fn approach_point(p: &ZombieWindowPortal) -> Vec2 {
    Vec2::new(p.center.x + p.out_x * ZOMBIE_WINDOW_APPROACH, p.center.z + p.out_z * ZOMBIE_WINDOW_APPROACH)
}

impl ZombieWindowPlanner for ZombieWindowNav {
    /// `zombieWindowPlan`.
    fn plan(&mut self, me: &Player, goal: Vec2, state: &mut BotBrainState) -> ZombieWindowPlan {
        let pos = Vec2::new(me.x, me.z);
        let room = room_of(&self.raster, pos);
        let latched: Option<usize> = if is_set_number(state.half_wall_vault_option) {
            let i = state.half_wall_vault_option;
            (i >= 0.0 && (i as usize) < self.portals.len()).then_some(i as usize)
        } else {
            None
        };

        if let Some(r) = room
            && self.is_player_room(r)
        {
            clear_latch(state);
            return self.chase_plan(pos, goal, Some(r));
        }

        let mut portal = latched;
        // Mid-window (on the wall band) the room is unknown: keep the latch.
        if let Some(r) = room {
            if portal.is_some_and(|i| self.portals[i].zombie_room != r) {
                portal = None;
            }
            if portal.is_some_and(|i| self.is_sealed(&self.portals[i].window_id)) {
                portal = None;
            }
            let mut goal_field = self.chase_field(goal);
            let mut best = self.best_portal(r, pos, goal, goal_field);
            if best.0 < 0 && goal_field.is_some() {
                goal_field = None;
                best = self.best_portal(r, pos, goal, None);
            }
            if best.0 < 0 {
                clear_latch(state);
                return ZombieWindowPlan::None;
            }
            let kept_cost = match portal {
                None => -1.0,
                Some(i) => self.route_cost(&self.portals[i], pos, goal, goal_field),
            };
            if portal.is_none() || kept_cost < 0.0 || kept_cost > best.1 + SWITCH_MARGIN {
                state.half_wall_vault_option = best.0 as f64;
                state.half_wall_vault_ticks_left = UNSET;
                portal = Some(best.0 as usize);
            }
        }
        let Some(pi) = portal else { return self.chase_plan(pos, goal, None) };

        let p = &self.portals[pi];
        let depth = depth_of(p, me.x, me.z);
        let lateral = lateral_of(p, me.x, me.z);
        // Only right at the window: a closure can wrap round behind its wall.
        let at_window = abs(lateral) <= WINDOW_WIDTH;
        if at_window && depth < -CROSSED_DEPTH {
            clear_latch(state);
            return self.chase_plan(pos, goal, None);
        }
        let side = abs(lateral);
        if at_window && (-CROSSED_DEPTH..=ZOMBIE_WINDOW_CLIMB_DEPTH).contains(&depth) && side <= ZOMBIE_WINDOW_FUNNEL {
            if side <= ZOMBIE_WINDOW_LINE_UP {
                state.half_wall_vault_ticks_left = 1.0;
            }
            let exit_x = p.center.x - p.out_x * 2.0;
            let exit_z = p.center.z - p.out_z * 2.0;
            return ZombieWindowPlan::Steer { yaw: yaw_toward(me.x, me.z, exit_x, exit_z), jump: false };
        }
        state.half_wall_vault_ticks_left = UNSET;
        let a = approach_point(p);
        if distance_squared2(a.x - me.x, a.z - me.z) <= ALIGN_RADIUS_SQ
            && depth > 0.0
            && clear_run(&self.grid, &p.field, pos, a, NAV_CELL, 0.0)
        {
            return ZombieWindowPlan::Steer { yaw: yaw_toward(me.x, me.z, a.x, a.z), jump: false };
        }
        // Follow the window's field round the closure's walls.
        let at = field_cell(&self.grid, &p.field, me.x, me.z, p.zombie_room);
        ZombieWindowPlan::Walk { goal: if at < 0 { a } else { down_field(&self.grid, &p.field, at, pos) } }
    }
}
