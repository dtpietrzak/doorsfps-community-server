//! Sliding-door buys. Collision is opened by the glue when a door intent comes out.

use doors_math::{distance_squared2, max, min};
use doors_world::{DoorsMap, SLIDING_DOOR_COST, ZOMBOTS_DOOR_REACH};

use super::tuning::ZOMBOTS_TUNING;
use super::types::{Xz, ZombotsIntent};

#[derive(Debug, Clone, PartialEq)]
pub struct ZombotsDoor {
    pub id: String,
    pub wall_id: String,
    pub center: Xz,
    pub reach_point: Xz,
    pub cost: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoorRefusal {
    Unknown,
    AlreadyOpen,
    OutOfReach,
    CantAfford,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorPaid {
    pub door_id: String,
    pub paid: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DoorOpenOk {
    pub door_id: String,
    pub cost: i32,
    pub charge: i32,
    pub paid: i32,
    pub points: i32,
    pub intent: Option<ZombotsIntent>,
}

pub fn zombots_door_charge(cost: i32, paid: i32) -> i32 {
    let charge_size = ZOMBOTS_TUNING.doors.charge_size;
    let left = max(0.0, f64::from(cost) - max(0.0, f64::from(paid))) as i32;
    if charge_size > 0 { min(f64::from(charge_size), f64::from(left)) as i32 } else { left }
}

pub fn within_door_reach(door: &ZombotsDoor, eye: Xz) -> bool {
    if !eye.x.is_finite() || !eye.z.is_finite() {
        return false;
    }
    let reach = ZOMBOTS_DOOR_REACH;
    distance_squared2(door.reach_point.x - eye.x, door.reach_point.z - eye.z) <= reach * reach
}

pub struct ZombotsDoorState {
    doors: Vec<ZombotsDoor>,
    open: Vec<String>,
    paid: Vec<(String, i32)>,
}

impl ZombotsDoorState {
    pub fn from_map(map: &DoorsMap) -> Self {
        let mut doors = Vec::new();
        let mut seen = Vec::new();
        for door in &map.doors {
            if seen.iter().any(|id: &String| id == &door.id) {
                continue;
            }
            seen.push(door.id.clone());
            let wall = map.walls.iter().find(|wall| wall.id == door.wall_id);
            let place = wall.and_then(|wall| {
                doors_world::sliding_door_placement(wall.a, wall.b, door.center)
            });
            let cost = door.cost.map(|c| c as i32).unwrap_or(SLIDING_DOOR_COST as i32);
            let reach = place
                .map(|place| Xz {
                    x: place.mid.x,
                    z: place.mid.z,
                })
                .unwrap_or(Xz {
                    x: door.center.x,
                    z: door.center.z,
                });
            doors.push(ZombotsDoor {
                id: door.id.clone(),
                wall_id: door.wall_id.clone(),
                center: Xz {
                    x: door.center.x,
                    z: door.center.z,
                },
                reach_point: reach,
                cost,
            });
        }
        Self {
            doors,
            open: Vec::new(),
            paid: Vec::new(),
        }
    }

    pub fn all(&self) -> &[ZombotsDoor] {
        &self.doors
    }

    pub fn door(&self, door_id: &str) -> Option<&ZombotsDoor> {
        self.doors.iter().find(|door| door.id == door_id)
    }

    pub fn is_open(&self, door_id: &str) -> bool {
        self.open.iter().any(|id| id == door_id)
    }

    /// Open ids in map order.
    pub fn open_ids(&self) -> Vec<String> {
        self.doors
            .iter()
            .filter(|door| self.is_open(&door.id))
            .map(|door| door.id.clone())
            .collect()
    }

    pub fn paid_for(&self, door_id: &str) -> i32 {
        self.paid
            .iter()
            .find(|(id, _)| id == door_id)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    }

    pub fn paid_doors(&self) -> Vec<DoorPaid> {
        self.doors
            .iter()
            .filter_map(|door| {
                let paid = self.paid_for(&door.id);
                (paid > 0).then(|| DoorPaid {
                    door_id: door.id.clone(),
                    paid,
                })
            })
            .collect()
    }

    pub fn try_open_door(
        &mut self,
        player_id: &str,
        door_id: &str,
        eye: Xz,
        spend: &mut dyn FnMut(i32) -> Option<i32>,
    ) -> Result<DoorOpenOk, DoorRefusal> {
        let Some(door) = self.door(door_id).cloned() else {
            return Err(DoorRefusal::Unknown);
        };
        if self.is_open(door_id) {
            return Err(DoorRefusal::AlreadyOpen);
        }
        if !within_door_reach(&door, eye) {
            return Err(DoorRefusal::OutOfReach);
        }
        let before = self.paid_for(door_id);
        let charge = zombots_door_charge(door.cost, before);
        let Some(points) = spend(charge) else {
            return Err(DoorRefusal::CantAfford);
        };
        let paid = before + charge;
        let opened = paid >= door.cost;
        if opened {
            self.paid.retain(|(id, _)| id != door_id);
            self.open.push(door_id.to_owned());
        } else if let Some(slot) = self.paid.iter_mut().find(|(id, _)| id == door_id) {
            slot.1 = paid;
        } else {
            self.paid.push((door_id.to_owned(), paid));
        }
        Ok(DoorOpenOk {
            door_id: door.id,
            cost: door.cost,
            charge,
            paid,
            points,
            intent: opened.then(|| ZombotsIntent::DoorOpened {
                door_id: door_id.to_owned(),
                by: player_id.to_owned(),
            }),
        })
    }

    pub fn mark_open(&mut self, door_id: &str) -> bool {
        if self.door(door_id).is_none() || self.is_open(door_id) {
            return false;
        }
        self.paid.retain(|(id, _)| id != door_id);
        self.open.push(door_id.to_owned());
        true
    }
}
