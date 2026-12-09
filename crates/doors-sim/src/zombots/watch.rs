//! Stuck-zombie watch. The glue teleports or despawns what this returns.

use doors_math::distance_squared2;

use super::tuning::ZOMBOTS_TUNING;
use super::types::{Xz, ZombotsSpawnPoint};

#[derive(Debug, Clone)]
pub struct ZombieWatchBody {
    pub id: String,
    pub x: f64,
    pub z: f64,
    pub health: f64,
}

#[derive(Debug, Clone)]
pub struct ZombieWatchStats {
    pub age_ms: f64,
    pub no_progress_ms: f64,
    pub relocates: i32,
}

#[derive(Debug, Clone)]
pub enum ZombieWatchDecision {
    Kill {
        id: String,
        reason: &'static str,
        stats: ZombieWatchStats,
    },
    Relocate {
        id: String,
        from: Xz,
        spawn: ZombotsSpawnPoint,
        stats: ZombieWatchStats,
    },
}

struct Row {
    spawned_at_tick: u32,
    anchor_x: f64,
    anchor_z: f64,
    last_progress_tick: u32,
    stagnant_since_tick: u32,
    last_health: f64,
    relocates: i32,
}

pub struct ZombieWatch {
    rows: Vec<(String, Row)>,
}

impl ZombieWatch {
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    pub fn track(&mut self, id: &str, at: Xz, health: f64, tick: u32) {
        self.rows.push((
            id.to_owned(),
            Row {
                spawned_at_tick: tick,
                anchor_x: at.x,
                anchor_z: at.z,
                last_progress_tick: tick,
                stagnant_since_tick: tick,
                last_health: health,
                relocates: 0,
            },
        ));
    }

    pub fn forget(&mut self, id: &str) {
        self.rows.retain(|(row_id, _)| row_id != id);
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    pub fn mark_progress(&mut self, id: &str, tick: u32, health: f64) {
        let Some((_, row)) = self.rows.iter_mut().find(|(row_id, _)| row_id == id) else {
            return;
        };
        row.last_progress_tick = tick;
        row.stagnant_since_tick = tick;
        row.last_health = health;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        tick: u32,
        tick_ms: f64,
        zombies: &[ZombieWatchBody],
        humans: &[Xz],
        lure: Option<Xz>,
        spawns: &[ZombotsSpawnPoint],
        spawn_gate: &dyn Fn(&str) -> bool,
        seq: u32,
    ) -> Vec<ZombieWatchDecision> {
        let mut out = Vec::new();
        if zombies.is_empty() {
            return out;
        }
        let t = &ZOMBOTS_TUNING.stuck;
        let progress2 = t.progress_radius * t.progress_radius;
        let lure2 = t.lure_hold_radius * t.lure_hold_radius;
        let mut bodies = zombies.to_vec();
        for zi in 0..bodies.len() {
            let z_id = bodies[zi].id.clone();
            let z_x = bodies[zi].x;
            let z_z = bodies[zi].z;
            let z_health = bodies[zi].health;
            let Some(index) = self.rows.iter().position(|(id, _)| id == &z_id) else {
                self.track(&z_id, Xz { x: z_x, z: z_z }, z_health, tick);
                continue;
            };
            if let Some(lure) = lure
                && distance_squared2(z_x - lure.x, z_z - lure.z) <= lure2
            {
                let row = &mut self.rows[index].1;
                row.last_progress_tick = tick;
                row.stagnant_since_tick = tick;
                row.last_health = z_health;
                continue;
            }
            let stats_now = |row: &Row| ZombieWatchStats {
                age_ms: f64::from(tick.saturating_sub(row.spawned_at_tick)) * tick_ms,
                no_progress_ms: f64::from(tick.saturating_sub(row.last_progress_tick)) * tick_ms,
                relocates: row.relocates,
            };
            if f64::from(tick.saturating_sub(self.rows[index].1.spawned_at_tick)) * tick_ms
                >= t.max_lifetime_ms
            {
                let stats = stats_now(&self.rows[index].1);
                self.rows.retain(|(row_id, _)| row_id != &z_id);
                out.push(ZombieWatchDecision::Kill {
                    id: z_id,
                    reason: "lifetime",
                    stats,
                });
                continue;
            }
            {
                let row = &mut self.rows[index].1;
                if distance_squared2(z_x - row.anchor_x, z_z - row.anchor_z) >= progress2 {
                    row.anchor_x = z_x;
                    row.anchor_z = z_z;
                    row.last_progress_tick = tick;
                    row.stagnant_since_tick = tick;
                } else if z_health < row.last_health {
                    row.last_progress_tick = tick;
                    row.stagnant_since_tick = tick;
                }
                row.last_health = z_health;
            }
            if f64::from(tick.saturating_sub(self.rows[index].1.last_progress_tick)) * tick_ms
                >= t.kill_after_ms
            {
                let stats = stats_now(&self.rows[index].1);
                self.rows.retain(|(row_id, _)| row_id != &z_id);
                out.push(ZombieWatchDecision::Kill {
                    id: z_id,
                    reason: "stagnant",
                    stats,
                });
                continue;
            }
            let stagnant_ms =
                f64::from(tick.saturating_sub(self.rows[index].1.stagnant_since_tick)) * tick_ms;
            if stagnant_ms < t.relocate_after_ms || self.rows[index].1.relocates >= t.max_relocates
            {
                continue;
            }
            let relocates = self.rows[index].1.relocates;
            let Some(spawn) = pick_relocate_spawn(
                spawns,
                spawn_gate,
                &bodies,
                humans,
                &z_id,
                z_x,
                z_z,
                relocates,
                seq,
                progress2,
            ) else {
                continue;
            };
            bodies[zi].x = spawn.p.x;
            bodies[zi].z = spawn.p.z;
            let row = &mut self.rows[index].1;
            row.anchor_x = spawn.p.x;
            row.anchor_z = spawn.p.z;
            row.stagnant_since_tick = tick;
            row.relocates += 1;
            out.push(ZombieWatchDecision::Relocate {
                id: z_id,
                from: Xz { x: z_x, z: z_z },
                spawn,
                stats: stats_now(row),
            });
        }
        out
    }
}

impl Default for ZombieWatch {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::too_many_arguments)]
fn pick_relocate_spawn(
    spawns: &[ZombotsSpawnPoint],
    spawn_gate: &dyn Fn(&str) -> bool,
    bodies: &[ZombieWatchBody],
    humans: &[Xz],
    self_id: &str,
    self_x: f64,
    self_z: f64,
    relocates: i32,
    seq: u32,
    min_dist2: f64,
) -> Option<ZombotsSpawnPoint> {
    if spawns.is_empty() {
        return None;
    }
    let open: Vec<&ZombotsSpawnPoint> = spawns.iter().filter(|spawn| spawn_gate(&spawn.id)).collect();
    let pool: Vec<&ZombotsSpawnPoint> = if open.is_empty() { spawns.iter().collect() } else { open };
    let far: Vec<&ZombotsSpawnPoint> = pool
        .iter()
        .copied()
        .filter(|spawn| distance_squared2(spawn.p.x - self_x, spawn.p.z - self_z) >= min_dist2)
        .collect();
    let base: Vec<&ZombotsSpawnPoint> = if far.is_empty() { pool } else { far };
    let clear2 = ZOMBOTS_TUNING.stuck.relocate_clear_radius * ZOMBOTS_TUNING.stuck.relocate_clear_radius;
    let clear: Vec<&ZombotsSpawnPoint> = base
        .iter()
        .copied()
        .filter(|spawn| {
            bodies.iter().all(|other| {
                other.id == self_id
                    || distance_squared2(spawn.p.x - other.x, spawn.p.z - other.z) >= clear2
            }) && humans.iter().all(|human| {
                distance_squared2(spawn.p.x - human.x, spawn.p.z - human.z) >= clear2
            })
        })
        .collect();
    let candidates = if clear.is_empty() { base } else { clear };
    let index = (seq as i32 + relocates).rem_euclid(candidates.len() as i32) as usize;
    Some(candidates[index].clone())
}
