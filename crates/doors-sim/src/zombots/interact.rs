//! One interact press: a downed body in sight wins, then the closest door or rack.

use doors_math::distance_squared2;

use super::armory::within_rack_reach;
use super::doors::{within_door_reach, ZombotsDoor};
use super::types::Xz;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZombotsInteractTarget {
    Revive { target_id: String },
    Door { door_id: String },
    Rack { rack_id: String },
}

#[derive(Debug, Clone)]
pub struct ZombotsInteractRack {
    pub id: String,
    pub center: Xz,
    /// Null when the layout could not place the rack. Those are never offered.
    pub facing: Option<Xz>,
}

pub fn resolve_zombots_interact(
    eye: Xz,
    look: Xz,
    downed_in_sight: Option<&str>,
    doors: &[ZombotsDoor],
    is_door_open: &dyn Fn(&str) -> bool,
    racks: &[ZombotsInteractRack],
) -> Option<ZombotsInteractTarget> {
    if let Some(target_id) = downed_in_sight {
        return Some(ZombotsInteractTarget::Revive {
            target_id: target_id.to_owned(),
        });
    }
    let mut best: Option<ZombotsInteractTarget> = None;
    let mut best_score = 0.0_f64;
    for door in doors {
        if is_door_open(&door.id) || !within_door_reach(door, eye) {
            continue;
        }
        let score = facing_score(eye, look, door.reach_point);
        if score > best_score {
            best = Some(ZombotsInteractTarget::Door {
                door_id: door.id.clone(),
            });
            best_score = score;
        }
    }
    for rack in racks {
        let Some(facing) = rack.facing else {
            continue;
        };
        if !within_rack_reach(rack.center, eye) {
            continue;
        }
        let sx = eye.x - rack.center.x;
        let sz = eye.z - rack.center.z;
        if sx * facing.x + sz * facing.z <= 0.0 {
            continue;
        }
        let score = facing_score(eye, look, rack.center);
        if score > best_score {
            best = Some(ZombotsInteractTarget::Rack {
                rack_id: rack.id.clone(),
            });
            best_score = score;
        }
    }
    best
}

fn facing_score(eye: Xz, look: Xz, target: Xz) -> f64 {
    let dx = target.x - eye.x;
    let dz = target.z - eye.z;
    let d2 = distance_squared2(dx, dz);
    let l2 = distance_squared2(look.x, look.z);
    if l2 <= 0.0 {
        return 0.0;
    }
    if d2 <= 1e-12 {
        return 1.0;
    }
    let dot = dx * look.x + dz * look.z;
    if dot <= 0.0 {
        return 0.0;
    }
    (dot * dot) / (d2 * l2)
}
