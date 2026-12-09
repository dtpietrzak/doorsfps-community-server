//! Gun racks. First take arms the gun. A later take is an ammo refill.

use doors_math::{ceil, distance_squared2};

use crate::weapons::{get_weapon, spare_clips_for_weapon, WEAPON_ORDER, WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN};

use super::tuning::ZOMBOTS_TUNING;
use super::types::{Xz, ZombotsIntent, ZombotsRackWeapon};

pub const ZOMBOTS_RACK_WEAPON_ID: [(ZombotsRackWeapon, u8); 3] = [
    (ZombotsRackWeapon::Pistol, WEAPON_PISTOL),
    (ZombotsRackWeapon::Rifle, WEAPON_RIFLE),
    (ZombotsRackWeapon::Shotgun, WEAPON_SHOTGUN),
];

#[inline]
pub fn rack_weapon_id(weapon: ZombotsRackWeapon) -> u8 {
    match weapon {
        ZombotsRackWeapon::Pistol => WEAPON_PISTOL,
        ZombotsRackWeapon::Rifle => WEAPON_RIFLE,
        ZombotsRackWeapon::Shotgun => WEAPON_SHOTGUN,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZombotsGunRack {
    pub id: String,
    pub weapon: ZombotsRackWeapon,
    pub center: Xz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RackTakeRefusal {
    OutOfReach,
    Downed,
    Absent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RackBuyRefusal {
    OutOfReach,
    Downed,
    Absent,
    Full,
    NotEnough,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RackTakeOk {
    pub first_take: bool,
    pub weapon_id: u8,
    pub intent: Option<ZombotsIntent>,
    pub cost: i32,
}

pub fn gun_rack_mags(weapon_id: u8, armed: bool, spare_clips: i32) -> i32 {
    let w = get_weapon(weapon_id);
    if !armed {
        return (w.total_clips as i32).max(0);
    }
    let full_spares = spare_clips_for_weapon(weapon_id) as i32;
    let missing = (full_spares - spare_clips.max(0)).max(0);
    if missing <= 0 {
        return 0;
    }
    if w.shell_reload.is_some() {
        ceil(f64::from(missing) / f64::from(w.mag_size)) as i32
    } else {
        missing
    }
}

pub fn gun_rack_cost(weapon_id: u8, armed: bool, spare_clips: i32) -> i32 {
    gun_rack_mags(weapon_id, armed, spare_clips) * ZOMBOTS_TUNING.racks.gun_cost_per_mag
}

pub fn within_rack_reach(center: Xz, eye: Xz) -> bool {
    let reach = ZOMBOTS_TUNING.racks.reach;
    if !eye.x.is_finite()
        || !eye.z.is_finite()
        || !center.x.is_finite()
        || !center.z.is_finite()
        || !reach.is_finite()
    {
        return false;
    }
    distance_squared2(eye.x - center.x, eye.z - center.z) <= reach * reach
}

pub struct Armory {
    armed: Vec<(String, Vec<u8>)>,
}

impl Armory {
    pub fn new() -> Self {
        Self { armed: Vec::new() }
    }

    pub fn join(&mut self, player_id: &str) {
        if self.index(player_id).is_none() {
            self.armed.push((player_id.to_owned(), Vec::new()));
        }
    }

    pub fn leave(&mut self, player_id: &str) {
        self.armed.retain(|(id, _)| id != player_id);
    }

    pub fn has(&self, player_id: &str) -> bool {
        self.index(player_id).is_some()
    }

    pub fn is_armed(&self, player_id: &str, weapon_id: u8) -> bool {
        self.index(player_id)
            .is_some_and(|i| self.armed[i].1.contains(&weapon_id))
    }

    pub fn armed_weapons(&self, player_id: &str) -> Vec<u8> {
        let Some(i) = self.index(player_id) else {
            return Vec::new();
        };
        WEAPON_ORDER
            .into_iter()
            .filter(|id| self.armed[i].1.contains(id))
            .collect()
    }

    pub fn try_take_from_rack(
        &mut self,
        player_id: &str,
        rack: &ZombotsGunRack,
        eye: Xz,
        is_downed: bool,
    ) -> Result<RackTakeOk, RackTakeRefusal> {
        let Some(index) = self.index(player_id) else {
            return Err(RackTakeRefusal::Absent);
        };
        if is_downed {
            return Err(RackTakeRefusal::Downed);
        }
        if !within_rack_reach(rack.center, eye) {
            return Err(RackTakeRefusal::OutOfReach);
        }
        let weapon_id = rack_weapon_id(rack.weapon);
        if self.armed[index].1.contains(&weapon_id) {
            return Ok(RackTakeOk {
                first_take: false,
                weapon_id,
                intent: None,
                cost: 0,
            });
        }
        self.armed[index].1.push(weapon_id);
        Ok(RackTakeOk {
            first_take: true,
            weapon_id,
            intent: Some(ZombotsIntent::WeaponTaken {
                player_id: player_id.to_owned(),
                rack_id: rack.id.clone(),
                weapon: rack.weapon,
            }),
            cost: 0,
        })
    }

    fn index(&self, player_id: &str) -> Option<usize> {
        self.armed.iter().position(|(id, _)| id == player_id)
    }
}

impl Default for Armory {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn try_buy_from_rack(
    armory: &mut Armory,
    player_id: &str,
    rack: &ZombotsGunRack,
    eye: Xz,
    is_downed: bool,
    spare_clips: i32,
    spare_clips_full: bool,
    try_spend: &mut dyn FnMut(i32) -> bool,
) -> Result<RackTakeOk, RackBuyRefusal> {
    if !armory.has(player_id) {
        return Err(RackBuyRefusal::Absent);
    }
    if is_downed {
        return Err(RackBuyRefusal::Downed);
    }
    if !within_rack_reach(rack.center, eye) {
        return Err(RackBuyRefusal::OutOfReach);
    }
    let weapon_id = rack_weapon_id(rack.weapon);
    let armed = armory.is_armed(player_id, weapon_id);
    let cost = gun_rack_cost(weapon_id, armed, spare_clips);
    if (armed && spare_clips_full) || cost <= 0 {
        return Err(RackBuyRefusal::Full);
    }
    if !try_spend(cost) {
        return Err(RackBuyRefusal::NotEnough);
    }
    match armory.try_take_from_rack(player_id, rack, eye, is_downed) {
        Ok(mut taken) => {
            taken.cost = cost;
            Ok(taken)
        }
        Err(RackTakeRefusal::Absent) => Err(RackBuyRefusal::Absent),
        Err(RackTakeRefusal::Downed) => Err(RackBuyRefusal::Downed),
        Err(RackTakeRefusal::OutOfReach) => Err(RackBuyRefusal::OutOfReach),
    }
}
