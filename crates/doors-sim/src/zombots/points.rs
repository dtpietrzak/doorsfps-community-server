//! Per-player zompoints. A second join does not wipe a purse.

use super::tuning::ZOMBOTS_TUNING;
use super::types::{ZombotsIntent, ZombotsPointsReason};

#[derive(Debug, Clone, PartialEq)]
pub struct ZompointsSpend {
    pub ok: bool,
    pub points: i32,
    pub intent: Option<ZombotsIntent>,
}

/// Spend `cost` when the purse covers it. The balance is unchanged on failure.
pub fn try_spend_zompoints(points: i32, cost: i32) -> (bool, i32) {
    if cost < 0 || points < cost {
        return (false, points);
    }
    (true, points - cost)
}

pub struct ZompointsLedger {
    purses: Vec<(String, i32)>,
    totals: Vec<(String, i32)>,
}

impl ZompointsLedger {
    pub fn new() -> Self {
        Self {
            purses: Vec::new(),
            totals: Vec::new(),
        }
    }

    pub fn join(&mut self, player_id: &str) -> Option<ZombotsIntent> {
        if self.purse_index(player_id).is_some() {
            return None;
        }
        let start = ZOMBOTS_TUNING.points.start;
        self.purses.push((player_id.to_owned(), start));
        self.totals.push((player_id.to_owned(), start));
        Some(points_intent(player_id, start, start, ZombotsPointsReason::Start))
    }

    pub fn leave(&mut self, player_id: &str) {
        self.purses.retain(|(id, _)| id != player_id);
        self.totals.retain(|(id, _)| id != player_id);
    }

    pub fn get(&self, player_id: &str) -> i32 {
        self.purse_index(player_id).map(|i| self.purses[i].1).unwrap_or(0)
    }

    pub fn total(&self, player_id: &str) -> i32 {
        self.totals
            .iter()
            .find(|(id, _)| id == player_id)
            .map(|(_, n)| *n)
            .unwrap_or(0)
    }

    pub fn award_hit(&mut self, player_id: &str, head: bool) -> ZombotsIntent {
        let points = &ZOMBOTS_TUNING.points;
        self.credit(
            player_id,
            if head { points.head_hit } else { points.hit },
            ZombotsPointsReason::Hit,
        )
    }

    pub fn award_kill(&mut self, player_id: &str) -> ZombotsIntent {
        self.credit(player_id, ZOMBOTS_TUNING.points.kill, ZombotsPointsReason::Kill)
    }

    pub fn award_wave_survived(&mut self, living_ids: &[String]) -> Vec<ZombotsIntent> {
        let mut intents = Vec::new();
        let mut seen = Vec::new();
        for player_id in living_ids {
            if seen.iter().any(|id: &String| id == player_id) {
                continue;
            }
            seen.push(player_id.clone());
            if self.purse_index(player_id).is_none() {
                continue;
            }
            intents.push(self.credit(
                player_id,
                ZOMBOTS_TUNING.points.wave_survived,
                ZombotsPointsReason::WaveSurvived,
            ));
        }
        intents
    }

    pub fn try_spend(&mut self, player_id: &str, cost: i32, reason: ZombotsPointsReason) -> ZompointsSpend {
        let Some(index) = self.purse_index(player_id) else {
            return ZompointsSpend {
                ok: false,
                points: 0,
                intent: None,
            };
        };
        let current = self.purses[index].1;
        let (ok, next) = try_spend_zompoints(current, cost);
        if !ok {
            return ZompointsSpend {
                ok: false,
                points: current,
                intent: None,
            };
        }
        self.purses[index].1 = next;
        ZompointsSpend {
            ok: true,
            points: next,
            intent: Some(points_intent(player_id, next, next - current, reason)),
        }
    }

    fn credit(&mut self, player_id: &str, delta: i32, reason: ZombotsPointsReason) -> ZombotsIntent {
        let Some(index) = self.purse_index(player_id) else {
            return points_intent(player_id, 0, 0, reason);
        };
        let points = self.purses[index].1 + delta;
        self.purses[index].1 = points;
        if delta > 0
            && let Some(total) = self.totals.iter_mut().find(|(id, _)| id == player_id)
        {
            total.1 += delta;
        }
        points_intent(player_id, points, delta, reason)
    }

    fn purse_index(&self, player_id: &str) -> Option<usize> {
        self.purses.iter().position(|(id, _)| id == player_id)
    }
}

impl Default for ZompointsLedger {
    fn default() -> Self {
        Self::new()
    }
}

fn points_intent(player_id: &str, points: i32, delta: i32, reason: ZombotsPointsReason) -> ZombotsIntent {
    ZombotsIntent::PointsChanged {
        player_id: player_id.to_owned(),
        points,
        delta,
        reason,
    }
}

/// Living humans in join order who are not downed.
pub fn pay_wave_survived(
    humans: &[String],
    is_downed: &dyn Fn(&str) -> bool,
    ledger: &mut ZompointsLedger,
) -> Vec<ZombotsIntent> {
    let living: Vec<String> = humans
        .iter()
        .filter(|id| !is_downed(id))
        .cloned()
        .collect();
    ledger.award_wave_survived(&living)
}
