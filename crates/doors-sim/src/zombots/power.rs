//! Power recharge rack. A refusal does not debit the purse.

use super::armory::within_rack_reach;
use super::tuning::ZOMBOTS_TUNING;
use super::types::Xz;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerRefusal {
    Downed,
    OutOfReach,
    NothingSpent,
    NotEnough,
}

pub fn try_power_recharge(
    rack_center: Xz,
    eye: Xz,
    is_downed: bool,
    can_recharge: bool,
    try_spend: &mut dyn FnMut(i32) -> bool,
) -> Result<i32, PowerRefusal> {
    if is_downed {
        return Err(PowerRefusal::Downed);
    }
    if !within_rack_reach(rack_center, eye) {
        return Err(PowerRefusal::OutOfReach);
    }
    if !can_recharge {
        return Err(PowerRefusal::NothingSpent);
    }
    let cost = ZOMBOTS_TUNING.racks.power_cost;
    if !try_spend(cost) {
        return Err(PowerRefusal::NotEnough);
    }
    Ok(cost)
}
