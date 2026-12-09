//! Revive presses. No raycast and no clock. Looking away drops the count.

use super::tuning::ZOMBOTS_TUNING;
use super::types::ZombotsIntent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviveRefusal {
    NotDowned,
    NoTarget,
    OutOfReach,
    CantAfford,
    ReviverDown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReviveResult {
    Refused {
        reason: ReviveRefusal,
    },
    Progress {
        presses: i32,
    },
    Revived {
        target_id: String,
        health: f64,
        intent: ZombotsIntent,
    },
}

struct ReviveRow {
    target_id: String,
    presses: i32,
}

pub struct ReviveTracker {
    rows: Vec<(String, ReviveRow)>,
}

impl ReviveTracker {
    pub fn new() -> Self {
        Self { rows: Vec::new() }
    }

    pub fn observe_look(&mut self, reviver_id: &str, target_id: Option<&str>) {
        let Some(target_id) = target_id else {
            self.rows.retain(|(id, _)| id != reviver_id);
            return;
        };
        if let Some((_, row)) = self.rows.iter_mut().find(|(id, _)| id == reviver_id) {
            if row.target_id == target_id {
                return;
            }
            row.target_id = target_id.to_owned();
            row.presses = 0;
            return;
        }
        self.rows.push((
            reviver_id.to_owned(),
            ReviveRow {
                target_id: target_id.to_owned(),
                presses: 0,
            },
        ));
    }

    pub fn press(
        &mut self,
        reviver_id: &str,
        is_downed: &dyn Fn(&str) -> bool,
        is_alive: &dyn Fn(&str) -> bool,
        try_spend: &mut dyn FnMut(i32) -> bool,
        in_reach: bool,
    ) -> ReviveResult {
        if !is_alive(reviver_id) || is_downed(reviver_id) {
            return ReviveResult::Refused {
                reason: ReviveRefusal::ReviverDown,
            };
        }
        let Some(index) = self.rows.iter().position(|(id, _)| id == reviver_id) else {
            return ReviveResult::Refused {
                reason: ReviveRefusal::NoTarget,
            };
        };
        if !in_reach {
            return ReviveResult::Refused {
                reason: ReviveRefusal::OutOfReach,
            };
        }
        let target_id = self.rows[index].1.target_id.clone();
        if !is_alive(&target_id) || !is_downed(&target_id) {
            return ReviveResult::Refused {
                reason: ReviveRefusal::NotDowned,
            };
        }
        if !try_spend(ZOMBOTS_TUNING.revive.cost_per_press) {
            return ReviveResult::Refused {
                reason: ReviveRefusal::CantAfford,
            };
        }
        self.rows[index].1.presses += 1;
        let presses = self.rows[index].1.presses;
        if presses < ZOMBOTS_TUNING.revive.presses {
            return ReviveResult::Progress { presses };
        }
        let health = ZOMBOTS_TUNING.revive.health_fraction;
        self.forget_target(&target_id);
        ReviveResult::Revived {
            target_id: target_id.clone(),
            health,
            intent: ZombotsIntent::PlayerRevived {
                player_id: target_id,
                by: reviver_id.to_owned(),
                health,
            },
        }
    }

    pub fn progress(&self, reviver_id: &str) -> Option<(&str, i32)> {
        self.rows
            .iter()
            .find(|(id, _)| id == reviver_id)
            .map(|(_, row)| (row.target_id.as_str(), row.presses))
    }

    pub fn leave(&mut self, player_id: &str) {
        self.rows.retain(|(id, _)| id != player_id);
        self.forget_target(player_id);
    }

    fn forget_target(&mut self, target_id: &str) {
        self.rows.retain(|(_, row)| row.target_id != target_id);
    }
}

impl Default for ReviveTracker {
    fn default() -> Self {
        Self::new()
    }
}
