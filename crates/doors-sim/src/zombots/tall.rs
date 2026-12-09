//! Tall zombot pace and body-filter helpers.

use doors_math::max;

use super::tuning::ZOMBOTS_TUNING;

pub const ZOMBOT_ZOMBIE_ID_PREFIX: &str = "bot:zombie-";
pub const ZOMBOT_GRANDPA_ID_PREFIX: &str = "bot:zombie-grandpa-";
pub const ZOMBOT_TALL_ID_PREFIX: &str = "bot:zombie-tall-";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TallPace {
    Walk,
    Sprint,
    Pause,
}

#[inline]
pub fn is_tall_zombot_id(id: &str) -> bool {
    id.starts_with(ZOMBOT_TALL_ID_PREFIX)
}

#[inline]
pub fn is_zombot_zombie_id(id: &str) -> bool {
    id.starts_with(ZOMBOT_ZOMBIE_ID_PREFIX)
}

#[inline]
pub fn is_grandpa_zombot_id(id: &str) -> bool {
    id.starts_with(ZOMBOT_GRANDPA_ID_PREFIX)
}

/// A tall mover ignores other non-tall zombies. Humans and other tall
/// zombots stay solid both ways.
pub fn tall_zombot_ignores_body(mover_id: &str, other_id: &str) -> bool {
    is_tall_zombot_id(mover_id) && is_zombot_zombie_id(other_id) && !is_tall_zombot_id(other_id)
}

pub fn tall_zombot_pace_phase(elapsed_ms: f64) -> TallPace {
    let z = &ZOMBOTS_TUNING.zombie;
    let cycle_ms = z.tall_cycle_ms;
    if cycle_ms <= 0.0 || !elapsed_ms.is_finite() || elapsed_ms < 0.0 {
        return TallPace::Walk;
    }
    let sprint_ms = max(0.0, z.tall_sprint_duration_ms);
    let pause_ms = max(0.0, z.tall_pause_duration_ms);
    let walk_ms = max(0.0, cycle_ms - sprint_ms - pause_ms);
    let t = elapsed_ms % cycle_ms;
    if t < walk_ms {
        TallPace::Walk
    } else if t < walk_ms + sprint_ms {
        TallPace::Sprint
    } else {
        TallPace::Pause
    }
}

/// Multiplier on top of the tall body's base `move_speed_scale`.
/// Pause is 0 and must not be lifted by a speed floor.
pub fn tall_zombot_speed_factor(elapsed_ms: f64) -> f64 {
    let z = &ZOMBOTS_TUNING.zombie;
    match tall_zombot_pace_phase(elapsed_ms) {
        TallPace::Pause => 0.0,
        TallPace::Sprint => {
            if z.tall_walk_speed_multiplier > 0.0 {
                z.tall_sprint_speed_multiplier / z.tall_walk_speed_multiplier
            } else {
                1.0
            }
        }
        TallPace::Walk => 1.0,
    }
}

pub fn zombot_zombie_id(grandpa: bool, tall: bool, seq: u32) -> String {
    if grandpa {
        format!("{ZOMBOT_GRANDPA_ID_PREFIX}{seq}")
    } else if tall {
        format!("{ZOMBOT_TALL_ID_PREFIX}{seq}")
    } else {
        format!("{ZOMBOT_ZOMBIE_ID_PREFIX}{seq}")
    }
}

pub fn zombot_zombie_name(seq: u32) -> String {
    if seq == 1 {
        "zombie".to_owned()
    } else {
        format!("zombie{seq}")
    }
}

/// Player yaw facing the map center. Uses `exact_atan2`, matching `Math.atan2`.
pub fn zombie_arrival_yaw(min_x: f64, max_x: f64, min_z: f64, max_z: f64, x: f64, z: f64) -> f64 {
    let cx = (min_x + max_x) * 0.5;
    let cz = (min_z + max_z) * 0.5;
    doors_math::exact_atan2(-(cx - x), -(cz - z))
}

pub fn zombie_bite_in_reach(ax: f64, az: f64, vx: f64, vz: f64) -> bool {
    let dx = ax - vx;
    let dz = az - vz;
    let reach = ZOMBOTS_TUNING.zombie.melee_range;
    dx * dx + dz * dz <= reach * reach
}
