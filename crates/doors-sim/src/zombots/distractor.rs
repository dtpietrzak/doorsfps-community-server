//! Dis-rack-tor. Cost rises after each use. Duration comes from tuning.

use doors_math::round;

use crate::constants::DT;

use super::armory::within_rack_reach;
use super::tuning::ZOMBOTS_TUNING;
use super::types::Xz;

pub const DISTRACTOR_LURE_OFFSET: f64 = 1.0;

pub fn distractor_duration_ticks() -> u32 {
    round(ZOMBOTS_TUNING.racks.distractor_duration_ms / (DT * 1000.0)) as u32
}

pub fn distractor_cost_for_uses(uses: i32) -> i32 {
    let n = if uses > 0 { uses } else { 0 };
    ZOMBOTS_TUNING.racks.distractor_base_cost + n * ZOMBOTS_TUNING.racks.distractor_cost_step
}

pub fn distractor_lure_point(center: Xz, facing: Option<Xz>) -> Xz {
    let Some(facing) = facing else {
        return center;
    };
    Xz {
        x: center.x + facing.x * DISTRACTOR_LURE_OFFSET,
        z: center.z + facing.z * DISTRACTOR_LURE_OFFSET,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveDistractor {
    pub rack_id: String,
    pub point: Xz,
    pub ends_at_tick: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistractorRefusal {
    Downed,
    OutOfReach,
    AlreadyActive,
    NotEnough,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DistractorOk {
    pub cost: i32,
    pub rack_id: String,
    pub point: Xz,
    pub ends_at_tick: u32,
    pub uses: i32,
}

pub struct DistractorTracker {
    uses: i32,
    active: Option<ActiveDistractor>,
}

impl DistractorTracker {
    pub fn new() -> Self {
        Self { uses: 0, active: None }
    }

    pub const fn uses(&self) -> i32 {
        self.uses
    }

    pub fn next_cost(&self) -> i32 {
        distractor_cost_for_uses(self.uses)
    }

    pub fn active_at(&self, tick: u32) -> Option<&ActiveDistractor> {
        self.active.as_ref().filter(|active| tick < active.ends_at_tick)
    }

    /// Drop the live lure. Uses stay, so the next buy in this run still costs more.
    pub fn clear(&mut self) {
        self.active = None;
    }

    pub fn expire(&mut self, tick: u32) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        if tick < active.ends_at_tick {
            return false;
        }
        self.active = None;
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn try_activate(
        &mut self,
        rack_id: &str,
        rack_center: Xz,
        lure_point: Xz,
        eye: Xz,
        is_downed: bool,
        tick: u32,
        duration_ticks: u32,
        try_spend: &mut dyn FnMut(i32) -> bool,
    ) -> Result<DistractorOk, DistractorRefusal> {
        if is_downed {
            return Err(DistractorRefusal::Downed);
        }
        if !within_rack_reach(rack_center, eye) {
            return Err(DistractorRefusal::OutOfReach);
        }
        if self.active_at(tick).is_some() {
            return Err(DistractorRefusal::AlreadyActive);
        }
        let cost = self.next_cost();
        if !try_spend(cost) {
            return Err(DistractorRefusal::NotEnough);
        }
        self.uses += 1;
        let ends_at_tick = tick.saturating_add(duration_ticks.max(1));
        self.active = Some(ActiveDistractor {
            rack_id: rack_id.to_owned(),
            point: lure_point,
            ends_at_tick,
        });
        Ok(DistractorOk {
            cost,
            rack_id: rack_id.to_owned(),
            point: lure_point,
            ends_at_tick,
            uses: self.uses,
        })
    }
}

impl Default for DistractorTracker {
    fn default() -> Self {
        Self::new()
    }
}
