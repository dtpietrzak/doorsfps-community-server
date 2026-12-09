//! Two brains behind one worker, split by bot role, as TS `BotManager`'s
//! brain slots (`brainSlotFor`):
//!
//! - [`RoleRoutedBrain::new`]: a `pool` pawn goes to the pool brain,
//!   everything else to the main one. The official host hands a room this
//!   router with its official brain as main and its pool brain as pool.
//! - [`RoleRoutedBrain::command`]: a `bots.brain` command thinks for `fill`
//!   and `balance` pawns only; grey agents, raid waves and pool pawns stay on
//!   the built-in brain.

use doors_bot_protocol::{BotBrain, BotDefinition, BotRole, ThinkBatchInput, ThinkBatchOutput};
use doors_world::MapCollision;
use std::collections::HashSet;
use std::sync::Arc;

pub struct RoleRoutedBrain {
    main: Box<dyn BotBrain>,
    pool: Box<dyn BotBrain>,
    /// Which roles the second brain (`pool`) owns.
    to_pool: fn(BotRole) -> bool,
    /// Ids of the pawns the pool brain owns (last `synchronize_bots`).
    pool_ids: HashSet<String>,
}

impl RoleRoutedBrain {
    /// `pool` pawns to `pool`, the rest to `main`.
    pub fn new(main: Box<dyn BotBrain>, pool: Box<dyn BotBrain>) -> Self {
        Self { main, pool, to_pool: |r| r == BotRole::Pool, pool_ids: HashSet::new() }
    }

    /// `fill` and `balance` pawns to the operator's `command` brain, the rest
    /// to `builtin`.
    pub fn command(command: Box<dyn BotBrain>, builtin: Box<dyn BotBrain>) -> Self {
        Self {
            main: builtin,
            pool: command,
            to_pool: |r| matches!(r, BotRole::Fill | BotRole::Balance),
            pool_ids: HashSet::new(),
        }
    }
}

impl BotBrain for RoleRoutedBrain {
    fn engine_version(&self) -> &str {
        self.main.engine_version()
    }

    fn load_map(&mut self, revision: &str, collision: Arc<MapCollision>) {
        self.main.load_map(revision, Arc::clone(&collision));
        self.pool.load_map(revision, collision);
    }

    fn synchronize_bots(&mut self, bots: &[BotDefinition]) {
        let (pool, main): (Vec<BotDefinition>, Vec<BotDefinition>) =
            bots.iter().cloned().partition(|b| (self.to_pool)(b.role));
        self.pool_ids = pool.iter().map(|b| b.id.clone()).collect();
        self.main.synchronize_bots(&main);
        self.pool.synchronize_bots(&pool);
    }

    /// Each brain thinks its own share of the shard on the same frame; the
    /// decisions merge into one batch in shard order.
    fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput> {
        let pool_count = input.bots.iter().filter(|b| self.pool_ids.contains(&b.bot_id)).count();
        if pool_count == 0 {
            return self.main.think_batch(input);
        }
        if pool_count == input.bots.len() {
            return self.pool.think_batch(input);
        }
        let split = |pool: bool| ThinkBatchInput {
            frame: input.frame.clone(),
            apply_tick: input.apply_tick,
            bots: input
                .bots
                .iter()
                .filter(|b| self.pool_ids.contains(&b.bot_id) == pool)
                .cloned()
                .collect(),
        };
        let main_in = split(false);
        let pool_in = split(true);
        let main_out = self.main.think_batch(&main_in);
        let pool_out = self.pool.think_batch(&pool_in);
        let mut merged = match (main_out, pool_out) {
            (None, None) => return None,
            (Some(o), None) | (None, Some(o)) => return Some(o),
            (Some(mut a), Some(b)) => {
                a.decisions.extend(b.decisions);
                a
            }
        };
        let order = |id: &str| input.bots.iter().position(|b| b.bot_id == id).unwrap_or(usize::MAX);
        merged.decisions.sort_by_key(|d| order(&d.bot_id));
        Some(merged)
    }

    fn shutdown(&mut self) {
        self.main.shutdown();
        self.pool.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doors_bot_protocol::{BotDecision, BotShardEntry, ThinkFrame};
    use std::sync::Mutex;

    /// Records what it was given and answers one empty decision per bot.
    struct Probe {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl BotBrain for Probe {
        fn engine_version(&self) -> &str {
            self.name
        }
        fn load_map(&mut self, revision: &str, _collision: Arc<MapCollision>) {
            self.log.lock().unwrap().push(format!("{} map {revision}", self.name));
        }
        fn synchronize_bots(&mut self, bots: &[BotDefinition]) {
            let ids: Vec<&str> = bots.iter().map(|b| b.id.as_str()).collect();
            self.log.lock().unwrap().push(format!("{} sync {}", self.name, ids.join(",")));
        }
        fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput> {
            let ids: Vec<&str> = input.bots.iter().map(|b| b.bot_id.as_str()).collect();
            self.log.lock().unwrap().push(format!("{} think {}", self.name, ids.join(",")));
            Some(ThinkBatchOutput {
                tick: input.frame.tick,
                apply_tick: input.apply_tick,
                map_revision: String::new(),
                decisions: input
                    .bots
                    .iter()
                    .map(|b| BotDecision { bot_id: b.bot_id.clone(), spawned_at_tick: 0, action: None })
                    .collect(),
            })
        }
    }

    fn def(id: &str, role: BotRole) -> BotDefinition {
        BotDefinition { id: id.into(), role, profile: "community".into(), random_seed: 1, profile_data: None }
    }

    fn input(ids: &[&str]) -> ThinkBatchInput {
        ThinkBatchInput {
            frame: ThinkFrame {
                tick: 3,
                sim_delta: 3.0,
                map_revision: String::new(),
                doors_open: false,
                door_change_tick: None,
                team_score_a: 0,
                team_score_b: 0,
                players: Vec::new(),
                match_over: false,
                open_sliding_door_ids: None,
                zombie_lure: None,
                combat_delay_ms_a: None,
                combat_delay_ms_b: None,
                door_push_a: None,
                door_push_b: None,
            },
            apply_tick: 9,
            bots: ids
                .iter()
                .map(|id| BotShardEntry { bot_id: (*id).into(), spawned_at_tick: 0 })
                .collect(),
        }
    }

    #[test]
    fn pool_pawns_go_to_the_pool_brain_and_decisions_keep_shard_order() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut brain = RoleRoutedBrain::new(
            Box::new(Probe { name: "main", log: Arc::clone(&log) }),
            Box::new(Probe { name: "pool", log: Arc::clone(&log) }),
        );
        brain.synchronize_bots(&[
            def("bot:1", BotRole::Fill),
            def("bot:2", BotRole::Pool),
            def("agent:1", BotRole::Agent),
            def("bot:3", BotRole::Pool),
        ]);
        let out = brain.think_batch(&input(&["bot:3", "bot:1", "bot:2"])).unwrap();
        let ids: Vec<&str> = out.decisions.iter().map(|d| d.bot_id.as_str()).collect();
        assert_eq!(ids, ["bot:3", "bot:1", "bot:2"]);
        assert_eq!(out.apply_tick, 9);
        brain.think_batch(&input(&["bot:1"]));
        brain.think_batch(&input(&["bot:2"]));
        assert_eq!(
            *log.lock().unwrap(),
            [
                "main sync bot:1,agent:1",
                "pool sync bot:2,bot:3",
                "main think bot:1",
                "pool think bot:3,bot:2",
                "main think bot:1",
                "pool think bot:2",
            ]
        );
    }

    #[test]
    fn a_command_brain_thinks_only_for_fill_and_balance_pawns() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut brain = RoleRoutedBrain::command(
            Box::new(Probe { name: "command", log: Arc::clone(&log) }),
            Box::new(Probe { name: "builtin", log: Arc::clone(&log) }),
        );
        brain.synchronize_bots(&[
            def("bot1", BotRole::Fill),
            def("agent:1", BotRole::Agent),
            def("bot", BotRole::Balance),
            def("raid:1", BotRole::Raid),
            def("pool:1", BotRole::Pool),
        ]);
        let out = brain.think_batch(&input(&["agent:1", "bot1", "raid:1", "bot"])).unwrap();
        let ids: Vec<&str> = out.decisions.iter().map(|d| d.bot_id.as_str()).collect();
        assert_eq!(ids, ["agent:1", "bot1", "raid:1", "bot"]);
        assert_eq!(
            *log.lock().unwrap(),
            [
                "builtin sync agent:1,raid:1,pool:1",
                "command sync bot1,bot",
                "builtin think agent:1,raid:1",
                "command think bot1,bot",
            ]
        );
    }
}
