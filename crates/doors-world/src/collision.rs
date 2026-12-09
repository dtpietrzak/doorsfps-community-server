//! Spatial-grid wall & perimeter collision matching `server-community/world/MapCollision.ts`.
//!
//! All query methods (`resolve_position`, `raycast_solid`, `classify_probe`, etc.) take `&self`
//! with zero heap allocation using a stack bitset, so one `Arc<MapCollision>` can be shared
//! lock-free across all rooms running the same map.

use crate::map::{DoorsMap, TeamSide, Vec2, Vec3, WallKind, corner_world, door_segment, door_segment_fast};
use crate::openings::{
    WindowBody, WindowPart, collision_wall_spans, sliding_door_block, window_id_at_span,
    window_part_passable,
};
use doors_math::{
    PI, SimRng, abs, ceil, clamp, distance_squared2, distance2, distance3, fast_atan2, fast_cos,
    fast_sin, floor, max, min,
};

pub const PLAYER_RADIUS: f64 = 0.35;
pub const WALL_HALF_THICK: f64 = 0.22;
pub const WALL_HEIGHT: f64 = 3.45;
pub const HALF_WALL_HEIGHT: f64 = 1.2;
pub const JUMPABLE_HALF_WALL_END_INSET: f64 = 1.0;
pub const FLOAT_WALL_Y_MAX: f64 = WALL_HEIGHT;
pub const FLOAT_WALL_Y_MIN: f64 = 1.4;
pub const STAND_COLLISION_HEIGHT: f64 = 1.7;
pub const FLOAT_WALL_CROUCH_CLEARANCE: f64 = 0.1;
pub const CROUCH_COLLISION_HEIGHT: f64 = FLOAT_WALL_Y_MIN - FLOAT_WALL_CROUCH_CLEARANCE;
pub const DOOR_CAPTURE_RADIUS: f64 = 0.85;
pub const DOOR_WALK_IN: f64 = 0.45;
pub const DOOR_POST_WIDTH: f64 = 0.5;
pub const DOOR_CLOSED_STANDOFF: f64 = 1.0;
const DOOR_WALK_IN_NEAR_DEPTH: f64 = PLAYER_RADIUS + 0.55;
const SOLID_GRID_CELL: f64 = 3.0;

pub const RANDOM_SPAWN_ATTEMPTS: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeClass {
    Clear,
    Crouchable,
    Jumpable,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VerticalRange {
    pub y_min: f64,
    pub y_max: f64,
}

#[inline]
pub const fn vertical_range_for_kind(kind: WallKind) -> VerticalRange {
    match kind {
        WallKind::Half => VerticalRange {
            y_min: 0.0,
            y_max: HALF_WALL_HEIGHT,
        },
        WallKind::Float => VerticalRange {
            y_min: FLOAT_WALL_Y_MIN,
            y_max: FLOAT_WALL_Y_MAX,
        },
        WallKind::Full => VerticalRange {
            y_min: 0.0,
            y_max: WALL_HEIGHT,
        },
    }
}

#[inline]
pub const fn collision_height_for_crouch(crouch: bool) -> f64 {
    if crouch {
        CROUCH_COLLISION_HEIGHT
    } else {
        STAND_COLLISION_HEIGHT
    }
}

#[inline]
pub fn body_overlaps_slab(feet_y: f64, head_y: f64, y_min: f64, y_max: f64) -> bool {
    head_y >= y_min && feet_y < y_max
}

#[derive(Debug, Clone)]
struct Segment {
    a: Vec2,
    b: Vec2,
    y_min: f64,
    y_max: f64,
    window_part: WindowPart,
    window_id: Option<String>,
    door_id: Option<String>,
    zombie_sealed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose2D {
    pub x: f64,
    pub z: f64,
    pub yaw: f64,
}

#[derive(Debug, Clone)]
pub struct MapCollision {
    pub map: DoorsMap,
    walls: Vec<Segment>,
    solids: Vec<Segment>,
    solid_grid: Vec<Vec<usize>>,
    grid_cols: usize,
    grid_rows: usize,
    grid_origin_x: f64,
    grid_origin_z: f64,
    open_doors: Vec<String>,
    pub door_walk_in_enabled: bool,
    spawn_rng: SimRng,
    zombie_climb: bool,
    /// The bot engine's TS MapCollision copy normalizes wall pushes with
    /// `n *= 1 / dist`; the sim's divides (`n /= dist`). They differ by an ULP,
    /// so bot brains set this on their own clone for bit-exact parity.
    pub push_by_reciprocal: bool,
    /// The bot engine's TS copy builds door segments with the fast `distance2`
    /// (bots `shared/map.ts`), the sim with `Math.sqrt`; door posts land an ULP
    /// or so apart. Set through [`MapCollision::use_bot_engine_math`].
    bot_door_math: bool,
}

impl MapCollision {
    pub fn new(map: DoorsMap, window_body: WindowBody) -> Self {
        let zombots = map.is_zombots();
        let zombie_climb = zombots && window_body == WindowBody::Zombie;
        let mut walls = Vec::new();

        for w in &map.walls {
            let range = vertical_range_for_kind(w.kind);
            let spans = collision_wall_spans(
                w,
                &map.windows,
                range.y_min,
                range.y_max,
                &map.doors,
                zombots,
            );
            for span in spans {
                let window_id = if span.window_part == WindowPart::Pane {
                    window_id_at_span(&w.id, span.a, span.b, &map.windows).map(str::to_owned)
                } else {
                    None
                };
                walls.push(Segment {
                    a: span.a,
                    b: span.b,
                    y_min: span.y_min,
                    y_max: span.y_max,
                    window_part: span.window_part,
                    window_id,
                    door_id: None,
                    zombie_sealed: false,
                });
            }
        }

        for door in &map.doors {
            let Some(wall) = map.walls.iter().find(|w| w.id == door.wall_id) else {
                continue;
            };
            let Some((a, b)) = sliding_door_block(wall, door.center) else {
                continue;
            };
            walls.push(Segment {
                a,
                b,
                y_min: 0.0,
                y_max: WALL_HEIGHT,
                window_part: WindowPart::None,
                window_id: None,
                door_id: Some(door.id.clone()),
                zombie_sealed: false,
            });
        }

        let perimeter = build_perimeter_with_door_gaps(&map, false);
        let mut solids = Vec::with_capacity(walls.len() + perimeter.len());
        solids.extend(walls.iter().cloned());
        solids.extend(perimeter.iter().cloned());

        let mut mc = Self {
            map,
            walls,
            solids,
            solid_grid: Vec::new(),
            grid_cols: 1,
            grid_rows: 1,
            grid_origin_x: 0.0,
            grid_origin_z: 0.0,
            open_doors: Vec::new(),
            door_walk_in_enabled: true,
            spawn_rng: SimRng::new(0x9e37_79b9),
            zombie_climb,
            push_by_reciprocal: false,
            bot_door_math: false,
        };
        mc.build_solid_grid();
        mc
    }

    /// Switch this copy to the bot engine's TS math (`bots/engine/world/
    /// MapCollision.ts`): reciprocal wall pushes and fast-`distance2` door
    /// segments (perimeter gaps, door zones, walk-in frames). Bot brains call
    /// this on their own clone; the sim never does.
    pub fn use_bot_engine_math(&mut self) {
        self.push_by_reciprocal = true;
        if self.bot_door_math {
            return;
        }
        self.bot_door_math = true;
        let old = build_perimeter_with_door_gaps(&self.map, false);
        let new = build_perimeter_with_door_gaps(&self.map, true);
        self.solids.retain(|s| !old.iter().any(|o| o.a == s.a && o.b == s.b && o.door_id.is_none() && s.door_id.is_none() && s.window_id.is_none()));
        self.solids.extend(new);
        self.build_solid_grid();
    }

    pub fn open_sliding_door(&mut self, door_id: &str) -> bool {
        if self.open_doors.iter().any(|id| id == door_id) {
            return false;
        }
        let before = self.walls.len();
        self.walls
            .retain(|s| s.door_id.as_deref() != Some(door_id));
        if self.walls.len() == before {
            return false;
        }
        self.open_doors.push(door_id.to_owned());
        self.solids
            .retain(|s| s.door_id.as_deref() != Some(door_id));
        self.build_solid_grid();
        true
    }

    pub fn is_sliding_door_open(&self, door_id: &str) -> bool {
        self.open_doors.iter().any(|id| id == door_id)
    }

    pub fn open_sliding_door_ids(&self) -> &[String] {
        &self.open_doors
    }

    pub fn set_sealed_zombie_windows(&mut self, sealed_ids: &[String]) {
        for seg in &mut self.solids {
            if let Some(wid) = &seg.window_id {
                seg.zombie_sealed = sealed_ids.iter().any(|id| id == wid);
            }
        }
    }

    pub fn reseed_spawn_rng(&mut self, seed: u32) {
        self.spawn_rng = SimRng::new(seed);
    }

    pub fn get_spawn_rng_state(&self) -> u32 {
        self.spawn_rng.get_state()
    }

    pub fn set_spawn_rng_state(&mut self, state: u32) {
        self.spawn_rng.set_state(state);
    }

    pub fn raycast_solid(&self, origin: Vec3, direction: Vec3, max_range: f64) -> Option<f64> {
        self.raycast_solids_filtered(origin, direction, max_range, false)
    }

    pub fn raycast_full_solid(&self, origin: Vec3, direction: Vec3, max_range: f64) -> Option<f64> {
        self.raycast_solids_filtered(origin, direction, max_range, true)
    }

    fn raycast_solids_filtered(
        &self,
        origin: Vec3,
        direction: Vec3,
        max_range: f64,
        full_only: bool,
    ) -> Option<f64> {
        let len = distance3(direction.x, direction.y, direction.z);
        if len < 1e-12 || max_range <= 0.0 {
            return None;
        }
        let inv_len = 1.0 / len;
        let dir = Vec3::new(
            direction.x * inv_len,
            direction.y * inv_len,
            direction.z * inv_len,
        );

        let end_x = origin.x + dir.x * max_range;
        let end_z = origin.z + dir.z * max_range;
        let pad = WALL_HALF_THICK + 0.05;
        let min_x = min(origin.x, end_x) - pad;
        let max_x = max(origin.x, end_x) + pad;
        let min_z = min(origin.z, end_z) - pad;
        let max_z = max(origin.z, end_z) + pad;

        let mut best: Option<f64> = None;
        self.for_each_solid_in_aabb(min_x, max_x, min_z, max_z, |seg| {
            if seg.window_part == WindowPart::Pane {
                return;
            }
            if full_only && !is_full_wall_segment(seg) {
                return;
            }
            if let Some(t) = ray_thick_segment(
                origin,
                dir,
                max_range,
                seg.a,
                seg.b,
                WALL_HALF_THICK,
                seg.y_min,
                seg.y_max,
            ) && best.is_none_or(|b| t < b)
            {
                best = Some(t);
            }
        });
        best
    }

    pub fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        feet_y: f64,
        head_y: f64,
        half_wall_end_inset: f64,
    ) -> Vec2 {
        self.resolve_body(
            x,
            z,
            radius,
            feet_y,
            head_y,
            half_wall_end_inset,
            self.zombie_climb,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_position_with_walk_in(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        feet_y: f64,
        head_y: f64,
        half_wall_end_inset: f64,
        door_walk_in_enabled: bool,
    ) -> Vec2 {
        self.resolve_body_with_walk_in(
            x,
            z,
            radius,
            feet_y,
            head_y,
            half_wall_end_inset,
            self.zombie_climb,
            door_walk_in_enabled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_body(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        feet_y: f64,
        head_y: f64,
        half_wall_end_inset: f64,
        zombie_climb: bool,
    ) -> Vec2 {
        self.resolve_body_with_walk_in(
            x,
            z,
            radius,
            feet_y,
            head_y,
            half_wall_end_inset,
            zombie_climb,
            self.door_walk_in_enabled,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn resolve_body_with_walk_in(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        feet_y: f64,
        head_y: f64,
        half_wall_end_inset: f64,
        zombie_climb: bool,
        door_walk_in_enabled: bool,
    ) -> Vec2 {
        let clamped0 = self.clamp_bounds_with_walk_in(x, z, radius, door_walk_in_enabled);
        let mut px = clamped0.x;
        let mut pz = clamped0.z;

        let pad = radius + WALL_HALF_THICK + 0.05;
        self.for_each_solid_in_aabb(px - pad, px + pad, pz - pad, pz + pad, |seg| {
            if seg.window_part != WindowPart::None
                && !seg.zombie_sealed
                && window_part_passable(seg.window_part, zombie_climb)
            {
                return;
            }
            if !body_overlaps_slab(feet_y, head_y, seg.y_min, seg.y_max) {
                return;
            }
            let (a, b) = if half_wall_end_inset > 0.0 && is_half_wall_segment(seg) {
                let Some(core) = segment_with_end_inset(seg.a, seg.b, half_wall_end_inset) else {
                    return;
                };
                core
            } else {
                (seg.a, seg.b)
            };
            let pushed = push_circle_from_segment(px, pz, radius, a, b, WALL_HALF_THICK, self.push_by_reciprocal);
            px = pushed.x;
            pz = pushed.z;
        });

        self.clamp_bounds_with_walk_in(px, pz, radius, door_walk_in_enabled)
    }

    pub fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: f64) -> bool {
        let resolved = self.resolve_position(x, z, radius, feet_y, head_y, 0.0);
        probe_reachable(x, z, resolved.x, resolved.z)
    }

    pub fn classify_probe(&self, x: f64, z: f64, radius: f64) -> ProbeClass {
        let stand_head = STAND_COLLISION_HEIGHT;
        let ground = self.resolve_position(x, z, radius, 0.0, stand_head, 0.0);
        if probe_reachable(x, z, ground.x, ground.z) {
            return ProbeClass::Clear;
        }

        let crouch = self.resolve_position(x, z, radius, 0.0, CROUCH_COLLISION_HEIGHT, 0.0);
        if probe_reachable(x, z, crouch.x, crouch.z) {
            return ProbeClass::Crouchable;
        }

        let air_feet = HALF_WALL_HEIGHT + 0.05;
        let air = self.resolve_position(x, z, radius, air_feet, air_feet + stand_head, 0.0);
        if !probe_reachable(x, z, air.x, air.z) {
            return ProbeClass::Blocked;
        }

        let core_ground = self.resolve_position(
            x,
            z,
            radius,
            0.0,
            stand_head,
            JUMPABLE_HALF_WALL_END_INSET,
        );
        if probe_reachable(x, z, core_ground.x, core_ground.z) {
            return ProbeClass::Blocked;
        }
        ProbeClass::Jumpable
    }

    pub fn classify_forward(
        &self,
        x: f64,
        z: f64,
        yaw: f64,
        distance: f64,
        radius: f64,
    ) -> ProbeClass {
        let tx = x - fast_sin(yaw) * distance;
        let tz = z - fast_cos(yaw) * distance;
        self.classify_probe(tx, tz, radius)
    }

    pub fn is_in_door_zone(&self, x: f64, z: f64, side: TeamSide, radius: f64) -> bool {
        let [d0, d1] = if self.bot_door_math { door_segment_fast(self.map.bounds, side) } else { door_segment(self.map.bounds, side) };
        dist_point_to_segment(Vec2::new(x, z), d0, d1) <= radius
    }

    pub fn home_from_enemy_door(
        &self,
        x: f64,
        z: f64,
        own_side: TeamSide,
        enemy_side: TeamSide,
        yaw: Option<f64>,
    ) -> Pose2D {
        let enemy = door_frame(&self.map, enemy_side, self.bot_door_math);
        let own = door_frame(&self.map, own_side, self.bot_door_math);

        let along = clamp(
            (x - enemy.mid.x) * enemy.along_x + (z - enemy.mid.z) * enemy.along_z,
            -own.half_len,
            own.half_len,
        );
        let depth = clamp(
            -((x - enemy.mid.x) * enemy.inward_x + (z - enemy.mid.z) * enemy.inward_z),
            -DOOR_WALK_IN,
            DOOR_CAPTURE_RADIUS,
        );

        let hx = own.mid.x + along * own.along_x + depth * own.inward_x;
        let hz = own.mid.z + along * own.along_z + depth * own.inward_z;
        let resolved =
            self.resolve_position(hx, hz, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);

        let out_yaw = remap_door_yaw(yaw, &enemy, &own);
        Pose2D {
            x: resolved.x,
            z: resolved.z,
            yaw: out_yaw,
        }
    }

    pub fn portal_from_enemy_door(
        &self,
        from_map: &DoorsMap,
        from_enemy_side: TeamSide,
        from_x: f64,
        from_z: f64,
        from_yaw: Option<f64>,
        own_side: TeamSide,
    ) -> Pose2D {
        let enemy = door_frame(from_map, from_enemy_side, self.bot_door_math);
        let own = door_frame(&self.map, own_side, self.bot_door_math);

        let along = (from_x - enemy.mid.x) * enemy.along_x + (from_z - enemy.mid.z) * enemy.along_z;
        let depth = clamp(
            -((from_x - enemy.mid.x) * enemy.inward_x + (from_z - enemy.mid.z) * enemy.inward_z),
            -DOOR_WALK_IN,
            DOOR_CAPTURE_RADIUS,
        );

        let x = own.mid.x + along * own.along_x + depth * own.inward_x;
        let z = own.mid.z + along * own.along_z + depth * own.inward_z;
        let out_yaw = remap_door_yaw(from_yaw, &enemy, &own);
        Pose2D { x, z, yaw: out_yaw }
    }

    pub fn own_door_entry_pose(&self, side: TeamSide) -> Pose2D {
        let own = door_frame(&self.map, side, self.bot_door_math);
        let depth = (DOOR_CAPTURE_RADIUS * 0.5).min(DOOR_WALK_IN);
        let hx = own.mid.x + depth * own.inward_x;
        let hz = own.mid.z + depth * own.inward_z;
        let resolved =
            self.resolve_position(hx, hz, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
        let yaw = fast_atan2(-own.inward_x, -own.inward_z);
        Pose2D {
            x: resolved.x,
            z: resolved.z,
            yaw,
        }
    }

    pub fn random_spawn(&mut self, side: TeamSide) -> Pose2D {
        let mut rng = self.spawn_rng;
        let pose = self.random_spawn_with_rng(side, &mut rng);
        self.spawn_rng = rng;
        pose
    }

    pub fn random_spawn_with_rng(&self, side: TeamSide, rng: &mut SimRng) -> Pose2D {
        let corner = if rng.next_f64() < 0.5 {
            side.corners[0]
        } else {
            side.corners[1]
        };
        let c = corner_world(self.map.bounds, corner);
        let b = self.map.bounds;
        let cx = (b.min_x + b.max_x) * 0.5;
        let cz = (b.min_z + b.max_z) * 0.5;

        let mut chosen_x = c.x;
        let mut chosen_z = c.z;
        let mut found = false;
        let mut last_x = c.x;
        let mut last_z = c.z;
        let spawn_reach = side.spawn_radius * 1.2;

        for _ in 0..RANDOM_SPAWN_ATTEMPTS {
            let ang = rng.next_f64() * PI * 2.0;
            let r = rng.next_f64() * side.spawn_radius;
            let toward_x = cx - c.x;
            let toward_z = cz - c.z;
            let raw_tlen = distance2(toward_x, toward_z);
            let tlen = if raw_tlen == 0.0 { 1.0 } else { raw_tlen };
            let inv_tlen = 1.0 / tlen;
            let nx = c.x
                + fast_cos(ang) * r * 0.55
                + (toward_x * inv_tlen) * (0.8 + rng.next_f64());
            let nz = c.z
                + fast_sin(ang) * r * 0.55
                + (toward_z * inv_tlen) * (0.8 + rng.next_f64());
            let resolved =
                self.resolve_position(nx, nz, PLAYER_RADIUS, 0.0, STAND_COLLISION_HEIGHT, 0.0);
            last_x = resolved.x;
            last_z = resolved.z;
            if !found
                && spawn_reach > 0.0
                && distance_squared2(last_x - c.x, last_z - c.z) < spawn_reach * spawn_reach
            {
                chosen_x = last_x;
                chosen_z = last_z;
                found = true;
            }
        }
        if !found {
            chosen_x = last_x;
            chosen_z = last_z;
        }

        let dx = cx - chosen_x;
        let dz = cz - chosen_z;
        let yaw = fast_atan2(-dx, -dz);
        Pose2D {
            x: chosen_x,
            z: chosen_z,
            yaw,
        }
    }

    fn clamp_bounds_with_walk_in(
        &self,
        x: f64,
        z: f64,
        radius: f64,
        door_walk_in_enabled: bool,
    ) -> Vec2 {
        if self.map.is_zombots() {
            return clamp_to_arena_bounds(x, z, radius, &self.map);
        }
        if door_walk_in_enabled {
            clamp_to_bounds_with_door_walk_in(x, z, radius, &self.map, self.bot_door_math)
        } else {
            clamp_to_bounds_with_closed_door_standoff(x, z, radius, &self.map, self.bot_door_math)
        }
    }

    fn build_solid_grid(&mut self) {
        let b = self.map.bounds;
        let pad = WALL_HALF_THICK + 1.0;
        self.grid_origin_x = b.min_x - pad;
        self.grid_origin_z = b.min_z - pad;
        let width = max(SOLID_GRID_CELL, b.max_x - b.min_x + pad * 2.0);
        let depth = max(SOLID_GRID_CELL, b.max_z - b.min_z + pad * 2.0);
        self.grid_cols = max(1.0, ceil(width / SOLID_GRID_CELL)) as usize;
        self.grid_rows = max(1.0, ceil(depth / SOLID_GRID_CELL)) as usize;
        let n = self.grid_cols * self.grid_rows;
        self.solid_grid.clear();
        self.solid_grid.resize_with(n, Vec::new);

        for (si, seg) in self.solids.iter().enumerate() {
            let thick = WALL_HALF_THICK + 0.02;
            let s_min_x = min(seg.a.x, seg.b.x) - thick;
            let s_max_x = max(seg.a.x, seg.b.x) + thick;
            let s_min_z = min(seg.a.z, seg.b.z) - thick;
            let s_max_z = max(seg.a.z, seg.b.z) + thick;
            let (c0x, c0z) = self.cell_coord(s_min_x, s_min_z);
            let (c1x, c1z) = self.cell_coord(s_max_x, s_max_z);
            for cz in c0z..=c1z {
                for cx in c0x..=c1x {
                    self.solid_grid[cz * self.grid_cols + cx].push(si);
                }
            }
        }
    }

    #[inline]
    fn cell_coord(&self, x: f64, z: f64) -> (usize, usize) {
        let cx = clamp(
            floor((x - self.grid_origin_x) / SOLID_GRID_CELL),
            0.0,
            (self.grid_cols - 1) as f64,
        ) as usize;
        let cz = clamp(
            floor((z - self.grid_origin_z) / SOLID_GRID_CELL),
            0.0,
            (self.grid_rows - 1) as f64,
        ) as usize;
        (cx, cz)
    }

    fn for_each_solid_in_aabb<F>(&self, min_x: f64, max_x: f64, min_z: f64, max_z: f64, mut f: F)
    where
        F: FnMut(&Segment),
    {
        if self.solids.is_empty() {
            return;
        }
        let (c0x, c0z) = self.cell_coord(min_x, min_z);
        let (c1x, c1z) = self.cell_coord(max_x, max_z);

        // Fast stack-allocated bitset (up to 1024 segments = zero heap allocation).
        if self.solids.len() <= 1024 {
            let mut seen = [0u64; 16];
            for cz in c0z..=c1z {
                let row_off = cz * self.grid_cols;
                for cx in c0x..=c1x {
                    for &si in &self.solid_grid[row_off + cx] {
                        let word = si >> 6;
                        let bit = 1u64 << (si & 63);
                        if (seen[word] & bit) != 0 {
                            continue;
                        }
                        seen[word] |= bit;
                        f(&self.solids[si]);
                    }
                }
            }
        } else {
            let mut seen = vec![0u64; self.solids.len().div_ceil(64)];
            for cz in c0z..=c1z {
                let row_off = cz * self.grid_cols;
                for cx in c0x..=c1x {
                    for &si in &self.solid_grid[row_off + cx] {
                        let word = si >> 6;
                        let bit = 1u64 << (si & 63);
                        if (seen[word] & bit) != 0 {
                            continue;
                        }
                        seen[word] |= bit;
                        f(&self.solids[si]);
                    }
                }
            }
        }
    }
}

struct DoorFrame {
    mid: Vec2,
    along_x: f64,
    along_z: f64,
    inward_x: f64,
    inward_z: f64,
    half_len: f64,
}

fn door_frame(map: &DoorsMap, side: TeamSide, fast: bool) -> DoorFrame {
    let [d0, d1] = if fast { door_segment_fast(map.bounds, side) } else { door_segment(map.bounds, side) };
    let mid = Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5);
    let half_len = distance2(d1.x - d0.x, d1.z - d0.z) * 0.5;
    let (along_x, along_z) = match side.edge {
        crate::map::EdgeId::South | crate::map::EdgeId::North => (1.0, 0.0),
        crate::map::EdgeId::East | crate::map::EdgeId::West => (0.0, 1.0),
    };
    let b = map.bounds;
    let cx = (b.min_x + b.max_x) * 0.5;
    let cz = (b.min_z + b.max_z) * 0.5;
    let mut inward_x = cx - mid.x;
    let mut inward_z = cz - mid.z;
    let raw_ilen = distance2(inward_x, inward_z);
    let ilen = if raw_ilen == 0.0 { 1.0 } else { raw_ilen };
    let inv_ilen = 1.0 / ilen;
    inward_x *= inv_ilen;
    inward_z *= inv_ilen;
    DoorFrame {
        mid,
        along_x,
        along_z,
        inward_x,
        inward_z,
        half_len,
    }
}

fn remap_door_yaw(yaw: Option<f64>, enemy: &DoorFrame, own: &DoorFrame) -> f64 {
    if let Some(y) = yaw {
        let fx = -fast_sin(y);
        let fz = -fast_cos(y);
        let f_along = fx * enemy.along_x + fz * enemy.along_z;
        let f_inward = fx * enemy.inward_x + fz * enemy.inward_z;
        let ox = f_along * own.along_x + (-f_inward) * own.inward_x;
        let oz = f_along * own.along_z + (-f_inward) * own.inward_z;
        fast_atan2(-ox, -oz)
    } else {
        fast_atan2(-own.inward_x, -own.inward_z)
    }
}

fn clamp_to_arena_bounds(x: f64, z: f64, radius: f64, map: &DoorsMap) -> Vec2 {
    let b = map.bounds;
    Vec2::new(
        min(max(x, b.min_x + radius), b.max_x - radius),
        min(max(z, b.min_z + radius), b.max_z - radius),
    )
}

fn clamp_to_bounds_with_closed_door_standoff(x: f64, z: f64, radius: f64, map: &DoorsMap, fast: bool) -> Vec2 {
    let b = map.bounds;
    let mut px = clamp(x, b.min_x + radius, b.max_x - radius);
    let mut pz = clamp(z, b.min_z + radius, b.max_z - radius);
    let min_depth = max(radius, DOOR_CLOSED_STANDOFF);

    for side in [map.team_a, map.team_b] {
        let frame = door_frame(map, side, fast);
        let along = (px - frame.mid.x) * frame.along_x + (pz - frame.mid.z) * frame.along_z;
        let depth = (px - frame.mid.x) * frame.inward_x + (pz - frame.mid.z) * frame.inward_z;
        let lat = door_walk_in_center_half_width(frame.half_len, radius);
        if abs(along) > lat + radius {
            continue;
        }
        if depth >= min_depth || depth < -0.05 {
            continue;
        }
        let push = min_depth - depth;
        px += frame.inward_x * push;
        pz += frame.inward_z * push;
    }

    Vec2::new(
        clamp(px, b.min_x + radius, b.max_x - radius),
        clamp(pz, b.min_z + radius, b.max_z - radius),
    )
}

fn clamp_to_bounds_with_door_walk_in(x: f64, z: f64, radius: f64, map: &DoorsMap, fast: bool) -> Vec2 {
    let b = map.bounds;
    let mut best: Option<(f64, f64, f64, DoorFrame)> = None;
    let mut best_score = f64::INFINITY;

    for side in [map.team_a, map.team_b] {
        let frame = door_frame(map, side, fast);
        let along = (x - frame.mid.x) * frame.along_x + (z - frame.mid.z) * frame.along_z;
        let depth = (x - frame.mid.x) * frame.inward_x + (z - frame.mid.z) * frame.inward_z;
        let lat = door_walk_in_center_half_width(frame.half_len, radius);
        if depth > DOOR_WALK_IN_NEAR_DEPTH || depth < -DOOR_WALK_IN - 0.2 {
            continue;
        }
        if abs(along) > lat + radius {
            continue;
        }
        let score = abs(depth) + max(0.0, abs(along) - lat) * 2.0;
        if score < best_score {
            best_score = score;
            best = Some((along, depth, lat, frame));
        }
    }

    if let Some((best_along, best_depth, half_lat, frame)) = best {
        let along = clamp(best_along, -half_lat, half_lat);
        let depth = clamp(best_depth, -DOOR_WALK_IN, DOOR_WALK_IN_NEAR_DEPTH);
        let mut px = frame.mid.x + along * frame.along_x + depth * frame.inward_x;
        let mut pz = frame.mid.z + along * frame.along_z + depth * frame.inward_z;
        if frame.along_x != 0.0 {
            px = clamp(px, b.min_x + radius, b.max_x - radius);
            if frame.inward_z > 0.0 {
                pz = clamp(pz, b.min_z - DOOR_WALK_IN, b.max_z - radius);
            } else {
                pz = clamp(pz, b.min_z + radius, b.max_z + DOOR_WALK_IN);
            }
        } else {
            pz = clamp(pz, b.min_z + radius, b.max_z - radius);
            if frame.inward_x > 0.0 {
                px = clamp(px, b.min_x - DOOR_WALK_IN, b.max_x - radius);
            } else {
                px = clamp(px, b.min_x + radius, b.max_x + DOOR_WALK_IN);
            }
        }
        return Vec2::new(px, pz);
    }

    Vec2::new(
        clamp(x, b.min_x + radius, b.max_x - radius),
        clamp(z, b.min_z + radius, b.max_z - radius),
    )
}

fn build_perimeter_with_door_gaps(map: &DoorsMap, fast: bool) -> Vec<Segment> {
    let b = map.bounds;
    let seg = if fast { door_segment_fast } else { door_segment };
    let gaps: Vec<[Vec2; 2]> = if map.is_zombots() {
        Vec::new()
    } else {
        vec![seg(b, map.team_a), seg(b, map.team_b)]
    };

    let mut out = Vec::new();
    add_edge_with_gap(
        &mut out,
        Vec2::new(b.min_x, b.min_z),
        Vec2::new(b.max_x, b.min_z),
        &gaps,
    );
    add_edge_with_gap(
        &mut out,
        Vec2::new(b.max_x, b.min_z),
        Vec2::new(b.max_x, b.max_z),
        &gaps,
    );
    add_edge_with_gap(
        &mut out,
        Vec2::new(b.max_x, b.max_z),
        Vec2::new(b.min_x, b.max_z),
        &gaps,
    );
    add_edge_with_gap(
        &mut out,
        Vec2::new(b.min_x, b.max_z),
        Vec2::new(b.min_x, b.min_z),
        &gaps,
    );
    out
}

fn add_edge_with_gap(out: &mut Vec<Segment>, a: Vec2, b: Vec2, doors: &[[Vec2; 2]]) {
    let dx = b.x - a.x;
    let dz = b.z - a.z;
    let len2 = dx * dx + dz * dz;
    if len2 < 1e-8 {
        return;
    }

    let mut gaps: Vec<(f64, f64)> = Vec::new();
    for &[d0, d1] in doors {
        if !point_on_edge(d0, a, b, 0.35) || !point_on_edge(d1, a, b, 0.35) {
            continue;
        }
        let mut t0 = project_t(d0, a, b);
        let mut t1 = project_t(d1, a, b);
        if t0 > t1 {
            core::mem::swap(&mut t0, &mut t1);
        }
        if t1 > t0 {
            gaps.push((t0, t1));
        }
    }

    if gaps.is_empty() {
        out.push(Segment {
            a,
            b,
            y_min: 0.0,
            y_max: WALL_HEIGHT,
            window_part: WindowPart::None,
            window_id: None,
            door_id: None,
            zombie_sealed: false,
        });
        return;
    }

    gaps.sort_by(|g, h| g.0.total_cmp(&h.0));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(gaps.len());
    for (t0, t1) in gaps {
        if let Some(last) = merged.last_mut()
            && t0 <= last.1
        {
            last.1 = max(last.1, t1);
            continue;
        }
        merged.push((t0, t1));
    }

    let mut cursor = 0.0;
    for (t0, t1) in merged {
        if t0 > cursor + 1e-4 {
            out.push(Segment {
                a: Vec2::new(a.x + dx * cursor, a.z + dz * cursor),
                b: Vec2::new(a.x + dx * t0, a.z + dz * t0),
                y_min: 0.0,
                y_max: WALL_HEIGHT,
                window_part: WindowPart::None,
                window_id: None,
                door_id: None,
                zombie_sealed: false,
            });
        }
        cursor = t1;
    }
    if cursor < 1.0 - 1e-4 {
        out.push(Segment {
            a: Vec2::new(a.x + dx * cursor, a.z + dz * cursor),
            b,
            y_min: 0.0,
            y_max: WALL_HEIGHT,
            window_part: WindowPart::None,
            window_id: None,
            door_id: None,
            zombie_sealed: false,
        });
    }
}

#[inline]
fn is_full_wall_segment(seg: &Segment) -> bool {
    seg.y_min <= 1e-6 && abs(seg.y_max - WALL_HEIGHT) <= 1e-6
}

#[inline]
fn is_half_wall_segment(seg: &Segment) -> bool {
    seg.y_min <= 1e-6 && abs(seg.y_max - HALF_WALL_HEIGHT) <= 1e-6
}

fn segment_with_end_inset(a: Vec2, b: Vec2, inset: f64) -> Option<(Vec2, Vec2)> {
    if inset <= 0.0 || !inset.is_finite() {
        return Some((a, b));
    }
    let dx = b.x - a.x;
    let dz = b.z - a.z;
    let len = distance2(dx, dz);
    if len < 2.0 * inset + 1e-6 {
        return None;
    }
    let inv_len = 1.0 / len;
    let ux = dx * inv_len;
    let uz = dz * inv_len;
    Some((
        Vec2::new(a.x + ux * inset, a.z + uz * inset),
        Vec2::new(b.x - ux * inset, b.z - uz * inset),
    ))
}

#[inline]
fn point_on_edge(p: Vec2, a: Vec2, b: Vec2, eps: f64) -> bool {
    dist_point_to_segment(p, a, b) <= eps
}

#[inline]
fn project_t(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let raw = abx * abx + abz * abz;
    let ab2 = if raw == 0.0 { 1.0 } else { raw };
    clamp(((p.x - a.x) * abx + (p.z - a.z) * abz) / ab2, 0.0, 1.0)
}

#[inline]
fn dist_point_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f64 {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let apx = p.x - a.x;
    let apz = p.z - a.z;
    let ab2 = abx * abx + abz * abz;
    if ab2 < 1e-9 {
        return distance2(apx, apz);
    }
    let t = clamp((apx * abx + apz * abz) / ab2, 0.0, 1.0);
    distance2(p.x - (a.x + abx * t), p.z - (a.z + abz * t))
}

fn push_circle_from_segment(
    px: f64,
    pz: f64,
    radius: f64,
    a: Vec2,
    b: Vec2,
    half_thick: f64,
    by_reciprocal: bool,
) -> Vec2 {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let ab2 = abx * abx + abz * abz;
    if ab2 < 1e-9 {
        return Vec2::new(px, pz);
    }

    let t = clamp(((px - a.x) * abx + (pz - a.z) * abz) / ab2, 0.0, 1.0);
    let qx = a.x + abx * t;
    let qz = a.z + abz * t;
    let mut nx = px - qx;
    let mut nz = pz - qz;
    let mut dist = distance2(nx, nz);
    let min_dist = radius + half_thick;

    if dist >= min_dist {
        return Vec2::new(px, pz);
    }

    if dist < 1e-8 {
        let raw_plen = distance2(abx, abz);
        let plen = if raw_plen == 0.0 { 1.0 } else { raw_plen };
        let inv_plen = 1.0 / plen;
        nx = -abz * inv_plen;
        nz = abx * inv_plen;
        dist = 0.0;
    } else if by_reciprocal {
        let inv = 1.0 / dist;
        nx *= inv;
        nz *= inv;
    } else {
        nx /= dist;
        nz /= dist;
    }

    let push = min_dist - dist;
    Vec2::new(px + nx * push, pz + nz * push)
}

#[allow(clippy::too_many_arguments)]
fn ray_thick_segment(
    origin: Vec3,
    dir: Vec3,
    max_range: f64,
    a: Vec2,
    b: Vec2,
    half_thick: f64,
    y_min: f64,
    y_max: f64,
) -> Option<f64> {
    let abx = b.x - a.x;
    let abz = b.z - a.z;
    let seg_len = distance2(abx, abz);
    if seg_len < 1e-8 {
        return None;
    }
    let inv_seg_len = 1.0 / seg_len;
    let ax = abx * inv_seg_len;
    let az = abz * inv_seg_len;
    let px = -az;
    let pz = ax;

    let cx = (a.x + b.x) * 0.5;
    let cy = (y_min + y_max) * 0.5;
    let cz = (a.z + b.z) * 0.5;
    let half_len = seg_len * 0.5;
    let half_h = (y_max - y_min) * 0.5;

    let ox = origin.x - cx;
    let oy = origin.y - cy;
    let oz = origin.z - cz;
    let rox = ox * ax + oz * az;
    let roy = oy;
    let roz = ox * px + oz * pz;
    let rdx = dir.x * ax + dir.z * az;
    let rdy = dir.y;
    let rdz = dir.x * px + dir.z * pz;

    ray_aabb_local(
        rox, roy, roz, rdx, rdy, rdz, half_len, half_h, half_thick, max_range,
    )
}

#[allow(clippy::too_many_arguments)]
fn ray_aabb_local(
    ox: f64,
    oy: f64,
    oz: f64,
    dx: f64,
    dy: f64,
    dz: f64,
    hx: f64,
    hy: f64,
    hz: f64,
    max_range: f64,
) -> Option<f64> {
    let mut tmin = 0.0;
    let mut tmax = max_range;
    let axes = [(ox, dx, hx), (oy, dy, hy), (oz, dz, hz)];

    for (o, d, h) in axes {
        if abs(d) < 1e-12 {
            if o < -h || o > h {
                return None;
            }
            continue;
        }
        let inv_d = 1.0 / d;
        let mut t1 = (-h - o) * inv_d;
        let mut t2 = (h - o) * inv_d;
        if t1 > t2 {
            core::mem::swap(&mut t1, &mut t2);
        }
        if t1 > tmin {
            tmin = t1;
        }
        if t2 < tmax {
            tmax = t2;
        }
        if tmin > tmax {
            return None;
        }
    }

    if tmax < 0.0 {
        return None;
    }
    let t = if tmin < 0.0 { 0.0 } else { tmin };
    if t > max_range { None } else { Some(t) }
}

#[inline]
fn probe_reachable(want_x: f64, want_z: f64, got_x: f64, got_z: f64) -> bool {
    distance2(got_x - want_x, got_z - want_z) <= 0.08
}

#[inline]
fn door_walk_in_center_half_width(door_half_width: f64, player_radius: f64) -> f64 {
    max(0.05, door_half_width - DOOR_POST_WIDTH * 0.5 - player_radius)
}
