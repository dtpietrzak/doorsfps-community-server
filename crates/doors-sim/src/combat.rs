//! Aim spread, shotgun pellet patterns, RTT lag-comp window, and 211-slot pose history ring
//! matching `aimSpread.ts`, `pellets.ts`, `lagComp.ts`, and `Player.ts`.

use crate::constants::{
    LAG_COMP_MAX_REWIND_TICKS, POSE_HISTORY_CAPACITY, SNAPSHOT_EVERY_TICKS, TICK_HZ,
};
use crate::hit_volumes::normalize_vec3;
use crate::weapons::{AimSpreadStance, WeaponDef, aim_spread_deg_for_weapon};
use doors_math::{HALF_PI, RAD_PER_DEG, SimRng, TWO_PI, exact_cos, exact_sin, exact_sqrt};
use doors_world::Vec3;

pub const PELLET_RING_RADIUS_FRAC: f64 = 0.65;
pub const PELLET_JITTER_RADIUS_FRAC: f64 = 0.15;
pub const PELLET_JITTER_SLOT_FRAC: f64 = 0.25;
const UNIFORM_RING_START_RAD: f64 = HALF_PI;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AimMovementState {
    pub on_ground: bool,
    pub crouch: bool,
    pub moving: bool,
    pub sprint: bool,
    pub sliding: bool,
}

#[inline]
pub const fn aim_spread_stance(state: AimMovementState) -> AimSpreadStance {
    if !state.on_ground || state.sliding {
        return AimSpreadStance::Air;
    }
    if state.crouch || !state.moving {
        return AimSpreadStance::Still;
    }
    if state.sprint {
        return AimSpreadStance::Sprint;
    }
    AimSpreadStance::Walk
}

#[inline]
pub fn aim_spread_rad(state: AimMovementState, weapon_id: u8, perfect_accuracy: bool) -> f64 {
    if perfect_accuracy {
        return 0.0;
    }
    aim_spread_deg_for_weapon(weapon_id, aim_spread_stance(state)) * RAD_PER_DEG
}

fn aim_basis(dir: Vec3) -> (Vec3, Vec3) {
    let mut right = Vec3::new(dir.z, 0.0, -dir.x);
    let mut r_len = exact_sqrt(right.x * right.x + right.z * right.z);
    if r_len < 1e-6 {
        right = Vec3::new(1.0, 0.0, 0.0);
        r_len = 1.0;
    }
    let inv_r = 1.0 / r_len;
    right = Vec3::new(right.x * inv_r, 0.0, right.z * inv_r);
    let up = normalize_vec3(Vec3::new(
        right.y * dir.z - right.z * dir.y,
        right.z * dir.x - right.x * dir.z,
        right.x * dir.y - right.y * dir.x,
    ));
    (right, up)
}

pub fn apply_aim_spread(direction: Vec3, max_angle_rad: f64, rng: &mut SimRng) -> Vec3 {
    let dir = normalize_vec3(direction);
    if max_angle_rad <= 0.0 || !max_angle_rad.is_finite() {
        return dir;
    }
    let (right, up) = aim_basis(dir);
    let angle = max_angle_rad * exact_sqrt(rng.next_f64());
    let theta = rng.next_f64() * TWO_PI;
    let sin_a = exact_sin(angle);
    let cos_a = exact_cos(angle);
    let ox = exact_cos(theta) * sin_a;
    let oy = exact_sin(theta) * sin_a;
    normalize_vec3(Vec3::new(
        dir.x * cos_a + right.x * ox + up.x * oy,
        dir.y * cos_a + right.y * ox + up.y * oy,
        dir.z * cos_a + right.z * ox + up.z * oy,
    ))
}

pub fn pellet_directions(
    aim_dir: Vec3,
    weapon: &WeaponDef,
    uniform: bool,
    cone_scale: f64,
    rng: &mut SimRng,
) -> Vec<Vec3> {
    let dir = normalize_vec3(aim_dir);
    let count = weapon.pellets.max(1) as usize;
    if count <= 1 {
        return vec![dir];
    }
    let (right, up) = aim_basis(dir);
    let half_angle = weapon.pellet_spread_deg.max(0.0) * cone_scale.max(0.0) * RAD_PER_DEG;
    let ring = count - 1;
    let slot = TWO_PI / (ring as f64);
    let rotation = if uniform {
        UNIFORM_RING_START_RAD
    } else {
        rng.next_f64() * TWO_PI
    };

    let mut out = Vec::with_capacity(count);
    out.push(dir);
    for i in 0..ring {
        let mut radius_frac = PELLET_RING_RADIUS_FRAC;
        let mut theta = rotation + (i as f64) * slot;
        if !uniform {
            radius_frac += (rng.next_f64() * 2.0 - 1.0) * PELLET_JITTER_RADIUS_FRAC;
            theta += (rng.next_f64() * 2.0 - 1.0) * PELLET_JITTER_SLOT_FRAC * slot;
        }
        let angle = half_angle * radius_frac;
        let sin_a = exact_sin(angle);
        let cos_a = exact_cos(angle);
        let ox = exact_cos(theta) * sin_a;
        let oy = exact_sin(theta) * sin_a;
        out.push(normalize_vec3(Vec3::new(
            dir.x * cos_a + right.x * ox + up.x * oy,
            dir.y * cos_a + right.y * ox + up.y * oy,
            dir.z * cos_a + right.z * ox + up.z * oy,
        )));
    }
    out
}

// ── Lag-Comp RTT Window ──────────────────────────────────────────────────────

pub const LAG_COMP_INTERP_MIN_MS: f64 = 50.0;
pub const LAG_COMP_INTERP_DEFAULT_MS: f64 = 75.0;
pub const LAG_COMP_INTERP_MAX_MS: f64 = 150.0;
pub const LAG_COMP_ONE_WAY_MAX_MS: f64 = 200.0;
pub const LAG_COMP_UNKNOWN_RTT_MS: f64 = 80.0;
pub const LAG_COMP_PAD_BASE_TICKS: i64 = 2;
pub const LAG_COMP_LAST_APPLIED_MAX_SNAPS: i64 = 3;
pub const LAG_COMP_VOLDROP_WIDEN_PCT: f64 = 15.0;
pub const LAG_COMP_VOLDROP_WIDEN_HIGH_PCT: f64 = 40.0;
pub const PING_EWMA_ALPHA: f64 = 0.3;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PingFilter {
    pub sample_count: u32,
    pub ewma_ms: f64,
    pub jitter_ms: f64,
}

impl PingFilter {
    pub fn observe(&mut self, rtt_ms: f64) {
        if !rtt_ms.is_finite() || !(0.0..=15_000.0).contains(&rtt_ms) {
            return;
        }
        self.sample_count += 1;
        if self.sample_count == 1 {
            self.ewma_ms = rtt_ms;
            self.jitter_ms = 0.0;
            return;
        }
        let prev = if self.ewma_ms > 0.0 {
            self.ewma_ms
        } else {
            rtt_ms
        };
        self.ewma_ms = prev * (1.0 - PING_EWMA_ALPHA) + rtt_ms * PING_EWMA_ALPHA;
        let delta = (rtt_ms - self.ewma_ms).abs();
        self.jitter_ms = self.jitter_ms * (1.0 - PING_EWMA_ALPHA) + delta * PING_EWMA_ALPHA;
    }

    #[inline]
    pub const fn is_ready(&self) -> bool {
        self.sample_count >= 2
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LagCompClampDir {
    None,
    Forward,
    Back,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LagCompWindowInput {
    pub sim_tick: u32,
    pub client_tick: Option<u32>,
    pub last_snap_tick: u32,
    pub last_applied_snapshot_tick: Option<u32>,
    pub ping_ewma_ms: f64,
    pub ping_jitter_ms: f64,
    pub ping_ready: bool,
    pub vol_drop_pct: f64,
    pub interp_delay_ms: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LagCompWindow {
    pub tick: u32,
    pub lo: u32,
    pub hi: u32,
    pub expect_tick: u32,
    pub clamped: bool,
    pub clamp_dir: LagCompClampDir,
}

#[inline]
/// TS `msToRewindTicks`: `Math.round(max(0, ms) * TICK_HZ / 1000)`.
pub fn ms_to_rewind_ticks(ms: f64) -> i64 {
    if !ms.is_finite() || ms <= 0.0 {
        return 0;
    }
    ((ms * f64::from(TICK_HZ)) / 1000.0 + 0.5).floor() as i64
}

pub fn resolve_lag_comp_window(input: &LagCompWindowInput) -> LagCompWindow {
    let sim_tick = i64::from(input.sim_tick);
    let snap_every = i64::from(SNAPSHOT_EVERY_TICKS);
    let inferred_snap = sim_tick - (sim_tick % snap_every);
    let last_snap = if input.last_snap_tick > 0 {
        i64::from(input.last_snap_tick).min(sim_tick)
    } else {
        inferred_snap
    };

    let rtt_ms = if input.ping_ready && input.ping_ewma_ms.is_finite() && input.ping_ewma_ms > 0.0 {
        input.ping_ewma_ms
    } else {
        LAG_COMP_UNKNOWN_RTT_MS
    };
    let jitter_ms =
        if input.ping_ready && input.ping_jitter_ms.is_finite() && input.ping_jitter_ms > 0.0 {
            input.ping_jitter_ms
        } else {
            0.0
        };
    let one_way_ms = (rtt_ms * 0.5).clamp(0.0, LAG_COMP_ONE_WAY_MAX_MS);

    let applied = input.last_applied_snapshot_tick.and_then(|t| {
        if t == 0 {
            return None;
        }
        let ti = i64::from(t);
        if ti > last_snap {
            return None;
        }
        if ti % snap_every != 0 && ti != last_snap {
            return None;
        }
        let rtt_age = ms_to_rewind_ticks(rtt_ms + jitter_ms) + snap_every;
        let max_age = (LAG_COMP_LAST_APPLIED_MAX_SNAPS * snap_every).max(rtt_age);
        if last_snap - ti > max_age {
            return None;
        }
        Some(ti)
    });
    let snap_base = applied.unwrap_or(last_snap);

    let vol = if input.vol_drop_pct.is_finite() && input.vol_drop_pct > 0.0 {
        input.vol_drop_pct
    } else {
        0.0
    };
    let mut interp_ms = LAG_COMP_INTERP_DEFAULT_MS;
    if let Some(claimed) = input.interp_delay_ms
        && claimed.is_finite()
    {
        let c = claimed.clamp(LAG_COMP_INTERP_MIN_MS, LAG_COMP_INTERP_MAX_MS);
        if c <= interp_ms || vol >= LAG_COMP_VOLDROP_WIDEN_PCT || jitter_ms > 20.0 {
            interp_ms = c;
        }
    }

    let delay_ms = if applied.is_some() {
        interp_ms
    } else {
        interp_ms + one_way_ms
    };
    let expect_raw = snap_base - ms_to_rewind_ticks(delay_ms);
    let interp_min_ticks = ms_to_rewind_ticks(LAG_COMP_INTERP_MIN_MS);
    let jitter_ticks = ms_to_rewind_ticks(jitter_ms);
    let mut pad_lo = LAG_COMP_PAD_BASE_TICKS + snap_every + jitter_ticks;
    if vol >= LAG_COMP_VOLDROP_WIDEN_HIGH_PCT {
        pad_lo += snap_every * 2;
    } else if vol >= LAG_COMP_VOLDROP_WIDEN_PCT {
        pad_lo += snap_every;
    }

    let min_tick = (sim_tick - i64::from(LAG_COMP_MAX_REWIND_TICKS)).max(0);
    let lo = (expect_raw - pad_lo).max(min_tick);
    let hi = sim_tick
        .min(snap_base - interp_min_ticks)
        .min(expect_raw + LAG_COMP_PAD_BASE_TICKS)
        .min(sim_tick)
        .max(lo);

    let raw = input.client_tick.filter(|&t| t > 0).map(i64::from);
    let source = raw.unwrap_or(expect_raw);
    let tick = source.clamp(lo, hi);
    let clamp_dir = if raw.is_some() && tick != source {
        if source < lo {
            LagCompClampDir::Forward
        } else {
            LagCompClampDir::Back
        }
    } else {
        LagCompClampDir::None
    };

    LagCompWindow {
        tick: tick as u32,
        lo: lo as u32,
        hi: hi as u32,
        expect_tick: expect_raw.clamp(lo, hi) as u32,
        clamped: clamp_dir != LagCompClampDir::None,
        clamp_dir,
    }
}

/// Build the 1..3 newest-first lag-comp ticks (`base+1, base, base-1`) clamped to `[sim-max, sim]`.
pub fn build_lag_comp_ticks(sim_tick: u32, resolved_client_tick: u32) -> ([u32; 3], usize) {
    let min_tick = sim_tick.saturating_sub(LAG_COMP_MAX_REWIND_TICKS);
    let base = resolved_client_tick.clamp(min_tick, sim_tick);
    let mut out = [0u32; 3];
    let mut len = 0usize;
    for candidate in [base.saturating_add(1), base, base.saturating_sub(1)] {
        if candidate < min_tick || candidate > sim_tick {
            continue;
        }
        if out[..len].contains(&candidate) {
            continue;
        }
        out[len] = candidate;
        len += 1;
    }
    (out, len)
}

// ── 211-Slot Pose History Ring (Lag-Comp + Skill E Rewind) ───────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PoseSample {
    pub tick: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub landing_amount: f64,
    pub crouch: bool,
    pub slide: bool,
    pub on_ground: bool,
    pub alive: bool,
}

#[derive(Debug, Clone)]
pub struct PoseHistory {
    slots: [PoseSample; POSE_HISTORY_CAPACITY],
    head: usize,
    len: usize,
}

impl Default for PoseHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl PoseHistory {
    pub const fn new() -> Self {
        Self {
            slots: [PoseSample {
                tick: 0,
                x: 0.0,
                y: 0.0,
                z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
                velocity_x: 0.0,
                velocity_y: 0.0,
                velocity_z: 0.0,
                landing_amount: 0.0,
                crouch: false,
                slide: false,
                on_ground: true,
                alive: false,
            }; POSE_HISTORY_CAPACITY],
            head: 0,
            len: 0,
        }
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    pub fn push(&mut self, sample: PoseSample) {
        self.slots[self.head] = sample;
        self.head = (self.head + 1) % POSE_HISTORY_CAPACITY;
        if self.len < POSE_HISTORY_CAPACITY {
            self.len += 1;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Newest `depth` samples, oldest first. Matches `PoseHistoryRing.tail`.
    pub fn tail(&self, depth: usize) -> Vec<PoseSample> {
        let n = self.len.min(depth);
        let start = self.len - n;
        let mut out = Vec::with_capacity(n);
        for i in start..self.len {
            out.push(self.at(i));
        }
        out
    }

    #[inline]
    fn at(&self, chrono_index: usize) -> PoseSample {
        let oldest = (self.head + POSE_HISTORY_CAPACITY - self.len) % POSE_HISTORY_CAPACITY;
        self.slots[(oldest + chrono_index) % POSE_HISTORY_CAPACITY]
    }

    /// Sample the pose ring at `target_tick`: clamps to oldest/newest outside the stored
    /// range and linearly interpolates across gaps, matching `PoseHistoryRing.poseAt`.
    pub fn sample_at(&self, target_tick: u32) -> Option<PoseSample> {
        if self.len == 0 {
            return None;
        }
        let newest = self.at(self.len - 1);
        if target_tick >= newest.tick {
            return Some(newest);
        }
        let oldest = self.at(0);
        if target_tick <= oldest.tick {
            return Some(oldest);
        }
        for i in 1..self.len {
            let a = self.at(i - 1);
            let b = self.at(i);
            if target_tick > b.tick {
                continue;
            }
            if target_tick == b.tick {
                return Some(b);
            }
            if target_tick == a.tick {
                return Some(a);
            }
            let span = b.tick.saturating_sub(a.tick).max(1) as f64;
            let u = (target_tick.saturating_sub(a.tick) as f64) / span;
            let mut dyaw = (b.yaw - a.yaw) % TWO_PI;
            if dyaw > core::f64::consts::PI {
                dyaw -= TWO_PI;
            } else if dyaw < -core::f64::consts::PI {
                dyaw += TWO_PI;
            }
            return Some(PoseSample {
                tick: target_tick,
                x: a.x + (b.x - a.x) * u,
                y: a.y + (b.y - a.y) * u,
                z: a.z + (b.z - a.z) * u,
                yaw: a.yaw + dyaw * u,
                pitch: a.pitch + (b.pitch - a.pitch) * u,
                velocity_x: a.velocity_x + (b.velocity_x - a.velocity_x) * u,
                velocity_y: a.velocity_y + (b.velocity_y - a.velocity_y) * u,
                velocity_z: a.velocity_z + (b.velocity_z - a.velocity_z) * u,
                landing_amount: a.landing_amount + (b.landing_amount - a.landing_amount) * u,
                crouch: if u < 0.5 { a.crouch } else { b.crouch },
                slide: if u < 0.5 { a.slide } else { b.slide },
                on_ground: if u < 0.5 { a.on_ground } else { b.on_ground },
                alive: if u < 0.5 { a.alive } else { b.alive },
            });
        }
        Some(newest)
    }

    pub fn sample_at_or(&self, target_tick: u32, fallback: PoseSample) -> PoseSample {
        self.sample_at(target_tick).unwrap_or(fallback)
    }
}
