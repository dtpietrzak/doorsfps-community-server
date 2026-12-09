//! Live raid slot. Port of `server-community/runtime/raidRuntime.ts`.
//!
//! The sim owns door policy, the clock, and scoring. This object owns the
//! wave, the load gate, credits, and the idle reset. The room applies bot
//! spawns, map-change packets, and kicks from [`RaidEffects`].

use crate::profile::JoinProfile;
use doors_net::RaidHudPayload;
use doors_sim::{
    EntityRole, ForcedMatchEnd, Player, PlayerManager, RAID_AFK_MAX_MS, RAID_BOTS_PER_SPAWN,
    RAID_FAIL_RETURN_SECONDS, RAID_LOAD_TIMEOUT_PARTY_BLOCK_MS, RAID_WIN_RETURN_SECONDS,
    RaidCatalog, RaidMatch, RaidMatchInput, ScoreEvent, TICK_HZ, Team,
    raid_bot_spawn_interval_ticks,
};
use doors_world::MapCollision;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq)]
pub struct RaidBotSpawn {
    pub id: String,
    pub name: String,
    pub team: Team,
    pub max_health: Option<f64>,
    pub model_scale: Option<f64>,
    pub move_speed_scale: Option<f64>,
    /// False for bosses: they keep advancing without the random raid pauses.
    pub allow_random_stops: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RaidAgentSpawn {
    pub count: u32,
    pub door: Team,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidStageChange {
    pub emit: bool,
    pub map_name: String,
    pub prev_map: Option<String>,
    pub next_map: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidDismiss {
    pub player_id: String,
    pub reason: &'static str,
    pub message: &'static str,
}

#[derive(Debug, Default)]
pub struct RaidEffects {
    pub spawn_bots: Vec<RaidBotSpawn>,
    pub agents: Option<RaidAgentSpawn>,
    pub removed_bots: Vec<String>,
    pub end: Option<ForcedMatchEnd>,
    pub stage: Option<RaidStageChange>,
    pub dismiss: Vec<RaidDismiss>,
    /// Broadcast `end` first, dismiss next, then [`RaidRuntime::reset_idle`].
    pub then_reset: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidCredit {
    pub clerk_user_id: String,
    pub username: String,
    pub team: Team,
    pub kills: i32,
    pub deaths: i32,
    pub score: i32,
}

#[derive(Clone, Copy)]
struct PendingAgent {
    wave: u32,
    at: u32,
    count: u32,
    door: Team,
}

struct MiniMods {
    max_health: f64,
    scale: f64,
    speed: f64,
}

struct SpawnQueue {
    count: u32,
    spawned: u32,
    team: Team,
    next_tick: u32,
    mini: Option<MiniMods>,
}

enum StageLook {
    Missing,
    Unchanged,
    Switched,
}

/// One raid slot. `enabled` is false on competitive and ranked rooms, and on
/// a raid room whose host supplied no raids.
pub struct RaidRuntime {
    enabled: bool,
    catalog: RaidCatalog,
    pub raid: Option<RaidMatch>,
    /// Increments once per activation. Empty idle resets do not rotate it.
    pub identity: u64,
    pub credits: HashMap<String, RaidCredit>,
    pub prize_ineligible: HashMap<String, ()>,
    loaded: HashMap<String, ()>,
    blocked_parties: HashMap<String, u64>,
    pending: Option<PendingAgent>,
    normals: Option<SpawnQueue>,
    minis: Option<SpawnQueue>,
}

impl RaidRuntime {
    pub fn new(enabled: bool, catalog: RaidCatalog) -> Self {
        Self {
            enabled: enabled && !catalog.is_empty(),
            catalog,
            raid: None,
            identity: 0,
            credits: HashMap::new(),
            prize_ineligible: HashMap::new(),
            loaded: HashMap::new(),
            blocked_parties: HashMap::new(),
            pending: None,
            normals: None,
            minis: None,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn has_match(&self) -> bool {
        self.raid.is_some()
    }

    pub fn human_team(&self) -> Option<Team> {
        self.raid.as_ref().map(|raid| raid.human_team)
    }

    pub fn party_blocked(&mut self, party_id: Option<&str>, now_ms: u64) -> bool {
        let Some(party_id) = party_id else {
            return false;
        };
        match self.blocked_parties.get(party_id).copied() {
            Some(expires) if expires > now_ms => true,
            Some(_) => {
                self.blocked_parties.remove(party_id);
                false
            }
            None => false,
        }
    }

    /// Token team or raid id disagrees with the live instance.
    pub fn conflicts(&self, profile: &JoinProfile) -> bool {
        let Some(raid) = &self.raid else {
            return false;
        };
        if profile
            .raid_team
            .is_some_and(|team| team != raid.human_team)
        {
            return true;
        }
        if profile
            .raid_id
            .as_ref()
            .is_some_and(|id| id != &raid.raid_id)
        {
            return true;
        }
        false
    }

    pub fn note_loaded(&mut self, player_id: &str) {
        if self.enabled {
            self.loaded.insert(player_id.to_owned(), ());
        }
    }

    pub fn activate(
        &mut self,
        pm: &mut PlayerManager,
        profile: &JoinProfile,
        now_ms: u64,
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
    ) -> RaidEffects {
        let mut fx = RaidEffects::default();
        if !self.enabled {
            return fx;
        }
        if self.raid.is_some() {
            if let Some(size) = profile.party_size
                && let Some(raid) = &mut self.raid
            {
                raid.raise_expected_humans(size);
            }
            self.sync(pm);
            return fx;
        }
        if pm.match_over {
            pm.start_new_match(pm_tick(pm));
        }
        self.identity = self.identity.saturating_add(1);
        self.credits.clear();
        self.prize_ineligible.clear();
        self.loaded.clear();
        let team = profile.raid_team.unwrap_or(Team::A);
        let raid = RaidMatch::new(
            RaidMatchInput {
                raid_id: profile.raid_id.clone(),
                title: None,
                human_team: team,
                expected_humans: profile.party_size,
                allow_solo: profile.solo_raid,
                goal: None,
                max_time_seconds: None,
                now_ms,
                start_wait_seconds: None,
            },
            &self.catalog,
        );
        let map = raid.plan_for_wave(1).map;
        self.raid = Some(raid);
        if let Some(raid) = &self.raid
            && !raid.allow_solo
            && raid.expected_humans > 1
        {
            eprintln!(
                "[raid] {} waiting for {} loaded players before doors open",
                raid.raid_id, raid.expected_humans
            );
        }
        // The clock starts when the raid starts, not during the party wait.
        let _ = self.switch_map(pm, &map, false, 0, find, &mut fx);
        self.sync(pm);
        fx
    }

    pub fn maybe_start(
        &mut self,
        pm: &mut PlayerManager,
        tick: u32,
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
    ) -> RaidEffects {
        if !self.enabled {
            return RaidEffects::default();
        }
        let Some(raid) = &self.raid else {
            return RaidEffects::default();
        };
        if raid.started || raid.ended {
            return RaidEffects::default();
        }
        let team = raid.human_team;
        let loaded = pm
            .players
            .iter()
            .filter(|p| {
                p.role == EntityRole::Human && p.team == team && self.loaded.contains_key(&p.id)
            })
            .count() as u32;
        let started = self
            .raid
            .as_mut()
            .is_some_and(|raid| raid.try_start(loaded));
        if !started {
            return RaidEffects::default();
        }
        for player in &mut pm.players {
            if player.role == EntityRole::Human && player.team == team {
                player.raid_afk_accum_ms = 0.0;
            }
        }
        pm.set_raid_door_policy(doors_sim::RaidDoorPolicy::Open, tick);
        let seconds = self
            .raid
            .as_ref()
            .map(|raid| raid.max_time_seconds)
            .unwrap_or(1);
        pm.set_match_clock(tick, seconds);
        let fx = self.begin_wave(pm, 1, tick, find);
        self.sync(pm);
        fx
    }

    /// Agent encounter and staggered raid bots, before weapons.
    /// A win clears the queues so the rest of a wave does not arrive after the end.
    pub fn before_weapons(&mut self, pm: &mut PlayerManager, tick: u32) -> RaidEffects {
        let mut fx = RaidEffects::default();
        if !self.enabled {
            return fx;
        }
        if pm.match_over {
            self.normals = None;
            self.minis = None;
            return fx;
        }
        self.tick_agents(pm, tick, &mut fx);
        self.spawn_due(tick, &mut fx);
        fx
    }

    pub fn handle_scores(
        &mut self,
        pm: &mut PlayerManager,
        tick: u32,
        scores: &[ScoreEvent],
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
    ) -> RaidEffects {
        let mut fx = RaidEffects::default();
        let Some(raid) = &self.raid else {
            return fx;
        };
        if !raid.started || raid.ended {
            return fx;
        }
        let human = raid.human_team;
        if scores.iter().any(|ev| ev.team != human) {
            let enemy = raid.enemy_team();
            if let Some(raid) = &mut self.raid {
                raid.on_enemy_capture();
            }
            fx.end = pm.force_end_match(tick, Some(enemy), true, Some(RAID_FAIL_RETURN_SECONDS));
            self.sync(pm);
            return fx;
        }
        for ev in scores {
            if ev.team != human {
                continue;
            }
            let human_score = match human {
                Team::A => pm.score_a,
                Team::B => pm.score_b,
            };
            let result = self
                .raid
                .as_mut()
                .map(|raid| raid.on_human_capture(human_score));
            if result == Some(doors_sim::RaidCapture::Win) {
                fx.end = pm.force_end_match(tick, Some(human), true, Some(RAID_WIN_RETURN_SECONDS));
                self.sync(pm);
                return fx;
            }
            let wave = self.raid.as_ref().map(|raid| raid.wave).unwrap_or(1);
            let wave_fx = self.begin_wave(pm, wave, tick, find);
            if wave_fx.end.is_some() {
                self.sync(pm);
                return wave_fx;
            }
            fx.spawn_bots.extend(wave_fx.spawn_bots);
            fx.agents = wave_fx.agents.or(fx.agents);
            fx.removed_bots.extend(wave_fx.removed_bots);
            fx.stage = wave_fx.stage.or(fx.stage);
            fx.dismiss.extend(wave_fx.dismiss);
        }
        self.sync(pm);
        fx
    }

    pub fn handle_fail(
        &mut self,
        pm: &mut PlayerManager,
        tick: u32,
        now_ms: u64,
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
    ) -> RaidEffects {
        if !self.enabled || self.raid.as_ref().is_none_or(|raid| raid.ended) {
            return RaidEffects::default();
        }
        if self.raid.as_ref().is_some_and(|raid| !raid.started) {
            let started = self.maybe_start(pm, tick, find);
            if started.end.is_some()
                || self
                    .raid
                    .as_ref()
                    .is_some_and(|raid| raid.started || raid.ended)
            {
                return started;
            }
            let team = self.human_team().unwrap_or(Team::A);
            let waiting = humans_on(pm, team);
            if waiting.is_empty() {
                let enemy = self
                    .raid
                    .as_ref()
                    .map(|raid| raid.enemy_team())
                    .unwrap_or(Team::B);
                if let Some(raid) = &mut self.raid {
                    raid.on_empty();
                }
                let fx = RaidEffects {
                    end: pm.force_end_match(tick, Some(enemy), false, None),
                    then_reset: true,
                    ..RaidEffects::default()
                };
                self.sync(pm);
                return fx;
            }
            if self
                .raid
                .as_ref()
                .is_some_and(|raid| raid.start_wait_elapsed(now_ms))
            {
                return self.kick_party_for_load_timeout(pm, now_ms);
            }
            return RaidEffects::default();
        }
        let team = self.human_team().unwrap_or(Team::A);
        let ours = humans_on(pm, team);
        if ours.is_empty() {
            let enemy = self
                .raid
                .as_ref()
                .map(|raid| raid.enemy_team())
                .unwrap_or(Team::B);
            if let Some(raid) = &mut self.raid {
                raid.on_empty();
            }
            // Field order is evaluation order: end the match, then read it.
            let fx = RaidEffects {
                end: pm.force_end_match(tick, Some(enemy), false, None),
                then_reset: pm.human_count() == 0
                    && self
                        .raid
                        .as_ref()
                        .is_some_and(|raid| raid.fail_reason == Some(doors_sim::RaidFailReason::Empty)),
                ..RaidEffects::default()
            };
            self.sync(pm);
            return fx;
        }
        let alive: Vec<(Team, bool)> = ours.iter().map(|p| (team, p.1)).collect();
        if self
            .raid
            .as_ref()
            .is_some_and(|raid| raid.all_humans_dead(&alive))
        {
            let enemy = self
                .raid
                .as_ref()
                .map(|raid| raid.enemy_team())
                .unwrap_or(Team::B);
            if let Some(raid) = &mut self.raid {
                raid.on_wipe();
            }
            let fx = RaidEffects {
                end: pm.force_end_match(tick, Some(enemy), true, Some(RAID_FAIL_RETURN_SECONDS)),
                ..RaidEffects::default()
            };
            self.sync(pm);
            return fx;
        }
        if pm.is_match_time_expired(tick) {
            let enemy = self
                .raid
                .as_ref()
                .map(|raid| raid.enemy_team())
                .unwrap_or(Team::B);
            if let Some(raid) = &mut self.raid {
                raid.on_timeout();
            }
            let fx = RaidEffects {
                end: pm.force_end_match(tick, Some(enemy), true, Some(RAID_FAIL_RETURN_SECONDS)),
                ..RaidEffects::default()
            };
            self.sync(pm);
            return fx;
        }
        RaidEffects::default()
    }

    /// Last human left. A started raid fails empty, then the slot idles.
    pub fn on_humans_gone(&mut self, pm: &mut PlayerManager, tick: u32) -> RaidEffects {
        let mut fx = RaidEffects::default();
        if !self.enabled {
            return fx;
        }
        let should_end = self
            .raid
            .as_ref()
            .is_some_and(|raid| raid.started && !raid.ended && !pm.match_over);
        if should_end {
            let enemy = self
                .raid
                .as_ref()
                .map(|raid| raid.enemy_team())
                .unwrap_or(Team::B);
            if let Some(raid) = &mut self.raid {
                raid.on_empty();
            }
            fx.end = pm.force_end_match(tick, Some(enemy), false, None);
        }
        fx.then_reset = true;
        self.sync(pm);
        fx
    }

    pub fn close_if_due(&mut self, pm: &PlayerManager, tick: u32) -> RaidEffects {
        let mut fx = RaidEffects::default();
        if !self.enabled || !pm.is_restart_due(tick) {
            return fx;
        }
        for (id, _, _) in humans_on(pm, Team::A)
            .into_iter()
            .chain(humans_on(pm, Team::B))
        {
            fx.dismiss.push(RaidDismiss {
                player_id: id,
                reason: "return_to_menu",
                message: "Returning to main menu.",
            });
        }
        fx.then_reset = true;
        fx
    }

    /// Alive raiders accumulate AFK time. Dead raiders are not on this list.
    /// Prize-ineligible accounts are recorded here.
    pub fn accumulate_afk(&mut self, pm: &mut PlayerManager) -> Vec<String> {
        if !self.enabled || pm.match_over {
            return Vec::new();
        }
        let live = self
            .raid
            .as_ref()
            .is_some_and(|raid| raid.started && !raid.ended);
        let step = 1000.0 / f64::from(TICK_HZ);
        let mut kicks = Vec::new();
        let mut accounts = Vec::new();
        for player in pm
            .players
            .iter_mut()
            .filter(|p| p.role == EntityRole::Human)
        {
            if live && player.alive && !player.connection_issue && player.afk {
                player.raid_afk_accum_ms += step;
                if player.raid_afk_accum_ms >= RAID_AFK_MAX_MS {
                    kicks.push(player.id.clone());
                    if let Some(account) = player.account_user_id.clone() {
                        accounts.push(account);
                    }
                }
            }
        }
        for account in accounts {
            self.prize_ineligible.insert(account, ());
        }
        kicks
    }

    pub fn mark_ineligible(&mut self, account_id: &str) {
        if self.raid.is_some() {
            self.prize_ineligible.insert(account_id.to_owned(), ());
        }
    }

    pub fn snapshot_player(&mut self, player: &Player) {
        if self.raid.is_none() || player.role != EntityRole::Human {
            return;
        }
        let Some(account) = player.account_user_id.clone() else {
            return;
        };
        self.credits.insert(
            account.clone(),
            RaidCredit {
                clerk_user_id: account,
                username: player.name.clone(),
                team: player.team,
                kills: player.kills,
                deaths: player.deaths,
                score: player.score,
            },
        );
    }

    pub fn hud(&self, pm: &PlayerManager) -> Option<RaidHudPayload> {
        let raid = self.raid.as_ref()?;
        let score = match raid.human_team {
            Team::A => pm.score_a,
            Team::B => pm.score_b,
        };
        let hud = raid.hud(score);
        Some(RaidHudPayload {
            door: hud.door.min(255) as u8,
            goal: hud.goal.min(255) as u8,
            respawn_ms: hud.respawn_ms,
            title: hud.title,
            map: Some(hud.map).filter(|name| !name.is_empty()),
            prev_map: hud.prev_map.filter(|name| !name.is_empty()),
            next_map: hud.next_map.filter(|name| !name.is_empty()),
        })
    }

    /// Remaining sit, or the win / fail fallback when the sit was not scheduled.
    pub fn restart_seconds(&self, won: bool, remaining: u32) -> u32 {
        if remaining > 0 {
            remaining
        } else if won {
            RAID_WIN_RETURN_SECONDS
        } else {
            RAID_FAIL_RETURN_SECONDS
        }
    }

    pub fn sync(&self, pm: &mut PlayerManager) {
        pm.set_raid_progress(self.raid.as_ref().map(|raid| raid.progress()));
    }

    pub fn reset_idle(&mut self, pm: &mut PlayerManager, tick: u32) -> Vec<String> {
        if !self.enabled {
            return Vec::new();
        }
        self.raid = None;
        self.pending = None;
        self.normals = None;
        self.minis = None;
        self.credits.clear();
        self.prize_ineligible.clear();
        self.loaded.clear();
        let removed = take_raid_bots(pm);
        pm.set_raid_door_policy(doors_sim::RaidDoorPolicy::Idle, tick);
        pm.clear_scheduled_restart();
        pm.start_new_match(tick);
        self.sync(pm);
        removed
    }

    fn kick_party_for_load_timeout(&mut self, pm: &PlayerManager, now_ms: u64) -> RaidEffects {
        let mut fx = RaidEffects::default();
        let loaded = pm
            .players
            .iter()
            .filter(|p| p.role == EntityRole::Human && self.loaded.contains_key(&p.id))
            .count();
        let expected = self
            .raid
            .as_ref()
            .map(|raid| raid.expected_humans)
            .unwrap_or(0);
        eprintln!("[raid] load timeout: {loaded}/{expected} loaded; kicking party");
        self.blocked_parties.retain(|_, expires| *expires > now_ms);
        for player in pm.players.iter().filter(|p| p.role == EntityRole::Human) {
            if let Some(party) = &player.party_id {
                self.blocked_parties.insert(
                    party.clone(),
                    now_ms.saturating_add(RAID_LOAD_TIMEOUT_PARTY_BLOCK_MS),
                );
            }
            fx.dismiss.push(RaidDismiss {
                player_id: player.id.clone(),
                reason: "raid_load_timeout",
                message: "Raid cancelled: not everyone in your party loaded in time.",
            });
        }
        fx.then_reset = true;
        fx
    }

    fn begin_wave(
        &mut self,
        pm: &mut PlayerManager,
        wave: u32,
        tick: u32,
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
    ) -> RaidEffects {
        let mut fx = RaidEffects::default();
        let Some(raid) = &self.raid else {
            return fx;
        };
        if raid.ended {
            return fx;
        }
        let plan = raid.plan_for_wave(wave);
        let enemy = raid.enemy_team();
        self.pending = None;
        self.normals = None;
        self.minis = None;
        fx.removed_bots = take_raid_bots(pm);
        match self.switch_map(pm, &plan.map, true, tick, find, &mut fx) {
            StageLook::Missing => {
                eprintln!("[raid] required map \"{}\" is not preloaded", plan.map);
                if let Some(raid) = &mut self.raid {
                    raid.on_timeout();
                }
                let enemy = self
                    .raid
                    .as_ref()
                    .map(|raid| raid.enemy_team())
                    .unwrap_or(enemy);
                fx.end =
                    pm.force_end_match(tick, Some(enemy), true, Some(RAID_FAIL_RETURN_SECONDS));
                return fx;
            }
            StageLook::Unchanged | StageLook::Switched => {}
        }
        let boss = plan.boss_encounter;
        let mini = plan.mini_encounter;
        if let Some(mini) = mini {
            self.spawn_bosses(
                enemy,
                boss.map(|b| b.count).unwrap_or(0),
                boss.map(|b| b.max_health),
                boss.map(|b| b.scale),
                boss.map(|b| b.move_speed_scale),
                true,
                &mut fx,
            );
            if plan.bot_count > 0 {
                self.normals = Some(SpawnQueue {
                    count: plan.bot_count,
                    spawned: 0,
                    team: enemy,
                    next_tick: tick,
                    mini: None,
                });
            }
            if mini.count > 0 {
                self.minis = Some(SpawnQueue {
                    count: mini.count,
                    spawned: 0,
                    team: enemy,
                    next_tick: tick,
                    mini: Some(MiniMods {
                        max_health: mini.max_health,
                        scale: mini.scale,
                        speed: mini.move_speed_scale,
                    }),
                });
            }
        } else if let Some(boss) = boss {
            self.spawn_bosses(
                enemy,
                boss.count,
                Some(boss.max_health),
                Some(boss.scale),
                Some(boss.move_speed_scale),
                false,
                &mut fx,
            );
        } else if plan.bot_count > 0 {
            self.normals = Some(SpawnQueue {
                count: plan.bot_count,
                spawned: 0,
                team: enemy,
                next_tick: tick,
                mini: None,
            });
        }
        self.spawn_due(tick, &mut fx);
        if let Some(agent) = plan.agent_encounter {
            self.pending = Some(PendingAgent {
                wave: plan.wave,
                at: tick.saturating_add(delay_ticks(agent.delay_seconds)),
                count: agent.count,
                door: self.human_team().unwrap_or(Team::A),
            });
            if agent.delay_seconds > 0.0 {
                pm.set_raid_door_policy(doors_sim::RaidDoorPolicy::Idle, tick);
            }
            self.tick_agents(pm, tick, &mut fx);
        }
        fx
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_bosses(
        &self,
        team: Team,
        count: u32,
        max_health: Option<f64>,
        scale: Option<f64>,
        speed: Option<f64>,
        boss_names: bool,
        fx: &mut RaidEffects,
    ) {
        for i in 1..=count {
            let name = if boss_names {
                if i <= 1 {
                    "boss".to_owned()
                } else {
                    format!("boss{i}")
                }
            } else {
                RaidMatch::bot_name(i)
            };
            fx.spawn_bots.push(RaidBotSpawn {
                id: format!("bot:raid-boss-{i}"),
                name,
                team,
                max_health: Some(max_health.unwrap_or(200.0)),
                model_scale: Some(scale.unwrap_or(1.3)),
                move_speed_scale: Some(speed.unwrap_or(0.65)),
                allow_random_stops: false,
            });
        }
    }

    fn spawn_due(&mut self, tick: u32, fx: &mut RaidEffects) {
        drain_queue(&mut self.normals, tick, false, fx);
        drain_queue(&mut self.minis, tick, true, fx);
    }

    fn tick_agents(&mut self, pm: &mut PlayerManager, tick: u32, fx: &mut RaidEffects) {
        let Some(encounter) = self.pending else {
            return;
        };
        if tick < encounter.at {
            return;
        }
        self.pending = None;
        let Some(raid) = &self.raid else {
            return;
        };
        if !raid.started || raid.ended || raid.wave != encounter.wave || pm.match_over {
            return;
        }
        fx.agents = Some(RaidAgentSpawn {
            count: encounter.count,
            door: encounter.door,
        });
        pm.set_raid_door_policy(doors_sim::RaidDoorPolicy::Open, tick);
    }

    fn switch_map(
        &mut self,
        pm: &mut PlayerManager,
        map_name: &str,
        emit: bool,
        tick: u32,
        find: &impl Fn(&str) -> Option<Arc<MapCollision>>,
        fx: &mut RaidEffects,
    ) -> StageLook {
        let Some(collision) = find(map_name) else {
            return StageLook::Missing;
        };
        if collision.map.name == pm.collision.map.name {
            return StageLook::Unchanged;
        }
        pm.swap_collision(collision);
        let (prev, next) = self
            .raid
            .as_ref()
            .map(|raid| {
                let plan = raid.plan_for_wave(raid.wave.max(1));
                (plan.prev_map, plan.next_map)
            })
            .unwrap_or((None, None));
        if emit {
            pm.relocate_raid_survivors(tick);
        }
        fx.stage = Some(RaidStageChange {
            emit,
            map_name: map_name.to_owned(),
            prev_map: prev,
            next_map: next,
        });
        StageLook::Switched
    }
}

fn pm_tick(pm: &PlayerManager) -> u32 {
    // Activating during intermission restarts at the room's current tick.
    // The room passes that tick through `start_new_match` itself when it
    // already ended; this fallback is only the sim field's last snap.
    pm.last_snap_tick
}

fn humans_on(pm: &PlayerManager, team: Team) -> Vec<(String, bool, Option<String>)> {
    pm.players
        .iter()
        .filter(|p| p.role == EntityRole::Human && p.team == team)
        .map(|p| (p.id.clone(), p.alive, p.account_user_id.clone()))
        .collect()
}

fn take_raid_bots(pm: &mut PlayerManager) -> Vec<String> {
    let ids: Vec<String> = pm
        .players
        .iter()
        .filter(|p| p.role == EntityRole::RaidBot)
        .map(|p| p.id.clone())
        .collect();
    for id in &ids {
        pm.remove_player(id);
    }
    ids
}

fn delay_ticks(seconds: f64) -> u32 {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    (seconds * f64::from(TICK_HZ)).ceil() as u32
}

fn drain_queue(slot: &mut Option<SpawnQueue>, tick: u32, mini: bool, fx: &mut RaidEffects) {
    let Some(queue) = slot.as_mut() else {
        return;
    };
    if tick < queue.next_tick {
        return;
    }
    let end = queue
        .count
        .min(queue.spawned.saturating_add(RAID_BOTS_PER_SPAWN));
    let team = queue.team;
    let mods = queue
        .mini
        .as_ref()
        .map(|mods| (mods.max_health, mods.scale, mods.speed));
    for i in queue.spawned.saturating_add(1)..=end {
        let (id, name) = if mini {
            let name = if i <= 1 {
                "mini".to_owned()
            } else {
                format!("mini{i}")
            };
            (format!("bot:raid-mini-{i}"), name)
        } else {
            (format!("bot:raid-{i}"), RaidMatch::bot_name(i))
        };
        fx.spawn_bots.push(RaidBotSpawn {
            id,
            name,
            team,
            max_health: mods.map(|m| m.0),
            model_scale: mods.map(|m| m.1),
            move_speed_scale: mods.map(|m| m.2),
            allow_random_stops: true,
        });
    }
    queue.spawned = end;
    if queue.spawned >= queue.count {
        *slot = None;
    } else {
        queue.next_tick = tick.saturating_add(raid_bot_spawn_interval_ticks());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doors_sim::{RaidDef, RaidNormals, RaidRound};
    use doors_world::{DoorsMap, WindowBody};

    const TEST_ROUNDS: [RaidRound; 10] = [RaidRound::plain("Crossroads"); 10];
    const TEST_RAIDS: [RaidDef; 1] = [RaidDef {
        id: "duo",
        title: "Duo",
        map: "Crossroads",
        rounds: &TEST_ROUNDS,
        door_goal: 10,
        max_time_seconds: 4 * 60,
        normals: RaidNormals::DoorScaled,
    }];
    const TEST_CATALOG: RaidCatalog = RaidCatalog {
        raids: &TEST_RAIDS,
        first_id: "duo",
    };

    #[test]
    fn a_raid_room_without_a_catalog_stays_a_plain_room() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, RaidCatalog::EMPTY);
        assert!(!raid.enabled());
        raid.activate(&mut pm, &profile(Team::A, "duo", 2), 0, &find_named("Crossroads"));
        assert!(raid.raid.is_none());
        assert_eq!(pm.collision.map.name, "Holding");
    }

    fn arena(name: &str) -> Arc<MapCollision> {
        let json = format!(
            r#"{{
                "version": 1,
                "name": "{name}",
                "bounds": {{"minX": -20, "maxX": 20, "minZ": -20, "maxZ": 20}},
                "gridSize": 1,
                "walls": [],
                "teamA": {{"corners": [0, 1], "edge": "south", "doorHalfWidth": 2, "spawnRadius": 4}},
                "teamB": {{"corners": [2, 3], "edge": "north", "doorHalfWidth": 2, "spawnRadius": 4}}
            }}"#
        );
        let map = DoorsMap::from_json_str(&json).expect("map");
        Arc::new(MapCollision::new(map, WindowBody::Human))
    }

    fn pm_named(name: &str) -> PlayerManager {
        PlayerManager::new(arena(name), 1)
    }

    fn find_named(name: &str) -> impl Fn(&str) -> Option<Arc<MapCollision>> {
        let wanted = name.to_owned();
        move |query: &str| (query == wanted).then(|| arena(query))
    }

    fn profile(team: Team, raid_id: &str, party: u32) -> JoinProfile {
        JoinProfile {
            raid_team: Some(team),
            raid_id: Some(raid_id.to_owned()),
            party_size: Some(party),
            ..JoinProfile::default()
        }
    }

    #[test]
    fn join_conflict_follows_the_live_match() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        let find = find_named("Crossroads");
        assert!(!raid.conflicts(&profile(Team::B, "other", 2)));
        raid.activate(&mut pm, &profile(Team::A, "duo", 2), 0, &find);
        assert!(!raid.conflicts(&profile(Team::A, "duo", 2)));
        assert!(raid.conflicts(&profile(Team::B, "duo", 2)));
        assert!(raid.conflicts(&JoinProfile {
            raid_id: Some("other".to_owned()),
            ..JoinProfile::default()
        }));
    }

    #[test]
    fn activating_rotates_identity_once_and_a_later_member_only_raises_the_party() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        let find = find_named("Crossroads");
        raid.activate(&mut pm, &profile(Team::A, "duo", 2), 0, &find);
        assert_eq!(raid.identity, 1);
        assert_eq!(raid.raid.as_ref().map(|m| m.expected_humans), Some(2));
        assert_eq!(pm.collision.map.name, "Crossroads");
        raid.activate(&mut pm, &profile(Team::A, "duo", 4), 0, &find);
        assert_eq!(raid.identity, 1);
        assert_eq!(raid.raid.as_ref().map(|m| m.expected_humans), Some(4));
    }

    #[test]
    fn a_non_raid_runtime_ignores_activation() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(false, TEST_CATALOG);
        raid.activate(
            &mut pm,
            &profile(Team::A, "duo", 2),
            0,
            &find_named("Crossroads"),
        );
        assert!(raid.raid.is_none());
        assert_eq!(raid.identity, 0);
    }

    #[test]
    fn switch_misses_skips_the_current_map_and_marks_a_stage_change() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        let mut fx = RaidEffects::default();
        let missing = |_: &str| None;
        assert!(matches!(
            raid.switch_map(&mut pm, "Nowhere", true, 0, &missing, &mut fx),
            StageLook::Missing
        ));

        raid.activate(
            &mut pm,
            &profile(Team::A, "duo", 2),
            0,
            &find_named("Crossroads"),
        );
        assert_eq!(pm.collision.map.name, "Crossroads");
        let mut fx = RaidEffects::default();
        assert!(matches!(
            raid.switch_map(
                &mut pm,
                "Crossroads",
                false,
                0,
                &find_named("Crossroads"),
                &mut fx
            ),
            StageLook::Unchanged
        ));
        assert!(fx.stage.is_none());

        let mut fx = RaidEffects::default();
        // Force a different current name, then switch back.
        pm.swap_collision(arena("Holding"));
        assert!(matches!(
            raid.switch_map(
                &mut pm,
                "Crossroads",
                true,
                1,
                &find_named("Crossroads"),
                &mut fx
            ),
            StageLook::Switched
        ));
        let stage = fx.stage.expect("stage");
        assert!(stage.emit);
        assert_eq!(stage.map_name, "Crossroads");
    }

    #[test]
    fn a_load_timeout_kicks_the_party_and_blocks_that_party_id() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        raid.activate(
            &mut pm,
            &profile(Team::A, "duo", 2),
            1_000,
            &find_named("Crossroads"),
        );
        let player = pm
            .add_player("p1".into(), "Ada".into(), Team::A, EntityRole::Human, 0)
            .expect("add");
        player.party_id = Some("party-1".into());
        player.account_user_id = Some("acct-1".into());
        raid.raid.as_mut().unwrap().set_activated_at_ms(0);
        let fx = raid.handle_fail(&mut pm, 10, 121_000, &find_named("Crossroads"));
        assert!(fx.end.is_none());
        assert!(fx.then_reset);
        assert_eq!(fx.dismiss.len(), 1);
        assert_eq!(fx.dismiss[0].reason, "raid_load_timeout");
        assert_eq!(
            fx.dismiss[0].message,
            "Raid cancelled: not everyone in your party loaded in time."
        );
        assert!(raid.party_blocked(Some("party-1"), 121_000));
        assert!(!raid.party_blocked(Some("party-2"), 121_000));
    }

    #[test]
    fn restart_seconds_follow_the_win_and_the_fail() {
        let raid = RaidRuntime::new(true, TEST_CATALOG);
        assert_eq!(raid.restart_seconds(true, 0), RAID_WIN_RETURN_SECONDS);
        assert_eq!(raid.restart_seconds(false, 0), RAID_FAIL_RETURN_SECONDS);
        assert_eq!(raid.restart_seconds(true, 5), 5);
    }

    #[test]
    fn checkpoint_stays_inactive_until_a_raid_is_activated() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        raid.sync(&mut pm);
        assert!(pm.raid_progress.is_none());
        raid.activate(
            &mut pm,
            &JoinProfile {
                raid_team: Some(Team::B),
                raid_id: Some("duo".into()),
                party_size: Some(2),
                ..JoinProfile::default()
            },
            0,
            &find_named("Crossroads"),
        );
        let progress = pm.raid_progress.as_ref().expect("progress");
        assert!(!progress.started);
        assert_eq!(raid.human_team(), Some(Team::B));
        assert!(raid.hud(&pm).is_some());
    }

    #[test]
    fn reset_idle_drops_the_live_raid() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        raid.activate(
            &mut pm,
            &profile(Team::A, "duo", 2),
            0,
            &find_named("Crossroads"),
        );
        raid.note_loaded("p1");
        raid.reset_idle(&mut pm, 20);
        assert!(raid.raid.is_none());
        assert!(pm.raid_progress.is_none());
        assert_eq!(pm.raid_door_policy, doors_sim::RaidDoorPolicy::Idle);
    }

    #[test]
    fn a_live_raider_who_stays_afk_is_kicked_and_a_dead_raider_is_not() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        raid.activate(
            &mut pm,
            &profile(Team::A, "duo", 2),
            0,
            &find_named("Crossroads"),
        );
        raid.raid.as_mut().unwrap().started = true;
        let alive = pm
            .add_player("p1".into(), "Ada".into(), Team::A, EntityRole::Human, 0)
            .expect("ada");
        alive.account_user_id = Some("acct-1".into());
        alive.afk = true;
        alive.raid_afk_accum_ms = RAID_AFK_MAX_MS - (1000.0 / f64::from(TICK_HZ)) / 2.0;
        let dead = pm
            .add_player("p2".into(), "Bea".into(), Team::A, EntityRole::Human, 0)
            .expect("bea");
        dead.account_user_id = Some("acct-2".into());
        dead.alive = false;
        dead.afk = true;
        let kicks = raid.accumulate_afk(&mut pm);
        assert_eq!(kicks, vec!["p1".to_owned()]);
        assert!(raid.prize_ineligible.contains_key("acct-1"));
        raid.snapshot_player(pm.get_player("p1").unwrap());
        assert_eq!(
            raid.credits.get("acct-1").map(|c| c.username.as_str()),
            Some("Ada")
        );
    }

    #[test]
    fn wave_one_spawns_the_first_pair_immediately() {
        let mut pm = pm_named("Holding");
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        let find = find_named("Crossroads");
        raid.activate(&mut pm, &profile(Team::A, "duo", 2), 0, &find);
        pm.add_player("p1".into(), "Ada".into(), Team::A, EntityRole::Human, 0);
        pm.add_player("p2".into(), "Bea".into(), Team::A, EntityRole::Human, 0);
        raid.note_loaded("p1");
        raid.note_loaded("p2");
        let fx = raid.maybe_start(&mut pm, 10, &find);
        assert!(fx.end.is_none());
        assert_eq!(fx.spawn_bots.len(), 2);
        assert_eq!(fx.spawn_bots[0].id, "bot:raid-1");
        assert_eq!(fx.spawn_bots[0].name, "bot");
        assert_eq!(fx.spawn_bots[1].name, "bot2");
        assert!(raid.raid.as_ref().unwrap().started);
        assert_eq!(pm.match_end_tick, 10 + 240 * TICK_HZ);
    }

    #[test]
    fn a_solo_dev_raid_opens_on_the_first_loaded_human() {
        let mut pm = pm_named("Holding");
        pm.is_raid = true;
        pm.set_match_duration_seconds(7200, 0);
        pm.set_raid_door_policy(doors_sim::RaidDoorPolicy::Idle, 0);
        let mut raid = RaidRuntime::new(true, TEST_CATALOG);
        let find = find_named("Crossroads");
        raid.activate(
            &mut pm,
            &JoinProfile {
                raid_team: Some(Team::A),
                raid_id: Some("duo".into()),
                party_size: Some(1),
                solo_raid: true,
                ..JoinProfile::default()
            },
            0,
            &find,
        );
        pm.add_player("p1".into(), "Ada".into(), Team::A, EntityRole::Human, 0);
        let waiting = raid.maybe_start(&mut pm, 5, &find);
        assert!(waiting.spawn_bots.is_empty());
        assert_eq!(pm.raid_door_policy, doors_sim::RaidDoorPolicy::Idle);
        assert_eq!(pm.match_end_tick, 7200 * TICK_HZ);
        raid.note_loaded("p1");
        let fx = raid.maybe_start(&mut pm, 10, &find);
        assert!(raid.raid.as_ref().unwrap().started);
        assert_eq!(pm.raid_door_policy, doors_sim::RaidDoorPolicy::Open);
        assert_eq!(fx.spawn_bots.len(), 2);
        assert_eq!(pm.match_end_tick, 10 + 4 * 60 * TICK_HZ);
    }

    #[test]
    fn bosses_never_take_random_stops() {
        let mut fx = RaidEffects::default();
        RaidRuntime::new(true, TEST_CATALOG).spawn_bosses(Team::B, 2, None, None, None, true, &mut fx);
        assert_eq!(fx.spawn_bots.len(), 2);
        assert!(fx.spawn_bots.iter().all(|bot| !bot.allow_random_stops));
    }
}
