//! Co-op raid wave policy.
//!
//! Port of `server-community/raid/RaidMatch.ts` and the constants it reads
//! from `server-community/shared/campaign/raids.ts`. Which raids exist (maps,
//! rounds, encounters) is a [`RaidCatalog`] the host supplies. The room owns
//! bots, maps, and packets. This module only decides waves, win, and fail.

use crate::constants::{RAID_RESPAWN_DELAY_MS, TICK_HZ};
use crate::player::Team;

pub const RAID_MIN_PLAYERS: u32 = 2;
pub const RAID_MAX_PLAYERS: u32 = 4;
pub const RAID_AFK_MAX_MS: f64 = 60_000.0;
pub const RAID_FAIL_RETURN_SECONDS: u32 = 60;
pub const RAID_WIN_RETURN_SECONDS: u32 = 20;
pub const RAID_START_WAIT_SECONDS: u32 = 120;
pub const RAID_LOAD_TIMEOUT_PARTY_BLOCK_MS: u64 = 10 * 60_000;
pub const RAID_DOOR_GOAL: u32 = 10;
pub const RAID_DEFAULT_MAX_TIME_SECONDS: u32 = 4 * 60;
pub const RAID_BREEZEWAY_MAX_TIME_SECONDS: u32 = 4 * 60;
pub const RAID_MIDWAY_MAX_TIME_SECONDS: u32 = 5 * 60;
pub const RAID_TERMINAL_MAX_TIME_SECONDS: u32 = 6 * 60;

/// `RAID_BOT_HEALTH_SCALE` (`BotManager.ts`). Applied when a directed raid bot is seated.
pub const RAID_BOT_HEALTH_SCALE: f64 = 0.75;
/// Raid bots deal 7.5–15% of rolled damage (`scaleRaidBotDamage`, `PlayerManager.ts`).
pub const RAID_BOT_DAMAGE_MIN_SCALE: f64 = 0.075;
pub const RAID_BOT_DAMAGE_SCALE_SPREAD: f64 = 0.075;
pub const RAID_BOTS_PER_SPAWN: u32 = 2;
pub const RAID_BOT_SPAWN_INTERVAL_MS: u32 = 2_000;

pub fn raid_bot_spawn_interval_ticks() -> u32 {
    crate::constants::ms_to_ticks(RAID_BOT_SPAWN_INTERVAL_MS)
}

/// Door-scaled enemy count for a door and a human roster size (`getRaidBotCount`).
pub fn get_raid_bot_count(doors: u32, players: u32) -> u32 {
    let scaled = f64::from(doors) * 0.4 * f64::from(players) * 0.7;
    scaled.ceil() as u32 + 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidFailReason {
    Wipe,
    EnemyCapture,
    Empty,
    Timeout,
}

impl RaidFailReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wipe => "wipe",
            Self::EnemyCapture => "enemy_capture",
            Self::Empty => "empty",
            Self::Timeout => "timeout",
        }
    }

    pub fn parse(label: &str) -> Option<Self> {
        match label {
            "wipe" => Some(Self::Wipe),
            "enemy_capture" => Some(Self::EnemyCapture),
            "empty" => Some(Self::Empty),
            "timeout" => Some(Self::Timeout),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaidAgentEncounter {
    pub count: u32,
    pub delay_seconds: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaidBossEncounter {
    pub count: u32,
    pub max_health: f64,
    pub scale: f64,
    pub move_speed_scale: f64,
    pub count_bonus_at_four_plus: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaidMiniEncounter {
    pub count: u32,
    pub max_health: f64,
    pub scale: f64,
    pub move_speed_scale: f64,
    pub count_bonus_at_four_plus: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaidRound {
    pub map: &'static str,
    /// Explicit normal-bot base count; otherwise the raid's [`RaidNormals`] rule applies.
    pub normal_bots: Option<u32>,
    /// Extra normals when the roster has 3+ humans.
    pub normal_bonus_at_three_plus: u32,
    pub agent: Option<RaidAgentEncounter>,
    pub boss: Option<RaidBossEncounter>,
    pub mini: Option<RaidMiniEncounter>,
}

impl RaidRound {
    /// A round on `map` with no explicit counts and no encounters.
    pub const fn plain(map: &'static str) -> Self {
        Self {
            map,
            normal_bots: None,
            normal_bonus_at_three_plus: 0,
            agent: None,
            boss: None,
            mini: None,
        }
    }

    /// A round with an explicit normal count and its 3+ human bonus.
    pub const fn normals(map: &'static str, count: u32, bonus: u32) -> Self {
        Self {
            normal_bots: Some(count),
            normal_bonus_at_three_plus: bonus,
            ..Self::plain(map)
        }
    }
}

/// Normal-bot base count for a round without `normal_bots`. Boss rounds
/// field zero normals whatever the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidNormals {
    /// [`get_raid_bot_count`] of the door and the roster.
    DoorScaled,
    /// The wave number, plus one per human past two when `party_bonus` is set.
    Wave { party_bonus: bool },
}

/// One raid in a [`RaidCatalog`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaidDef {
    pub id: &'static str,
    pub title: &'static str,
    /// Initial map; `rounds` controls later in-raid map transitions.
    pub map: &'static str,
    pub rounds: &'static [RaidRound],
    pub door_goal: u32,
    pub max_time_seconds: u32,
    pub normals: RaidNormals,
}

/// The raids a server can run. The engine here is public; which raids exist
/// is data the host passes in. The default catalog is empty, and a raid room
/// with an empty catalog stays a plain room.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RaidCatalog {
    pub raids: &'static [RaidDef],
    /// Raid a join without a raid id gets.
    pub first_id: &'static str,
}

impl RaidCatalog {
    pub const EMPTY: Self = Self {
        raids: &[],
        first_id: "",
    };

    pub fn is_empty(&self) -> bool {
        self.raids.is_empty()
    }

    pub fn get(&self, raid_id: &str) -> Option<&'static RaidDef> {
        self.raids.iter().find(|raid| raid.id == raid_id)
    }
}

/// Dynamic half of a live raid, the checkpoint `match.raid` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidProgress {
    pub wave: u32,
    pub started: bool,
    pub ended: bool,
    pub expected_humans: u32,
    pub fail_reason: Option<RaidFailReason>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RaidHud {
    pub door: u32,
    pub goal: u32,
    pub respawn_ms: u32,
    pub title: String,
    pub map: String,
    pub prev_map: Option<String>,
    pub next_map: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RaidWavePlan {
    pub wave: u32,
    pub map: String,
    pub prev_map: Option<String>,
    pub next_map: Option<String>,
    pub bot_count: u32,
    pub agent_encounter: Option<RaidAgentEncounter>,
    pub boss_encounter: Option<RaidBossEncounter>,
    pub mini_encounter: Option<RaidMiniEncounter>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidCapture {
    Wave,
    Win,
}

pub struct RaidMatch {
    pub raid_id: String,
    pub title: String,
    pub human_team: Team,
    pub goal: u32,
    pub max_time_seconds: u32,
    pub respawn_ms: u32,
    pub initial_map: String,
    rounds: Vec<RaidRound>,
    normals: RaidNormals,
    pub expected_humans: u32,
    pub allow_solo: bool,
    pub started: bool,
    pub ended: bool,
    pub fail_reason: Option<RaidFailReason>,
    pub wave: u32,
    activated_at_ms: u64,
    pub start_wait_seconds: u32,
}

pub struct RaidMatchInput {
    pub raid_id: Option<String>,
    pub title: Option<String>,
    pub human_team: Team,
    pub expected_humans: Option<u32>,
    pub allow_solo: bool,
    pub goal: Option<u32>,
    pub max_time_seconds: Option<u32>,
    pub now_ms: u64,
    pub start_wait_seconds: Option<u32>,
}

impl RaidMatch {
    pub fn new(input: RaidMatchInput, raids: &RaidCatalog) -> Self {
        let requested = input
            .raid_id
            .unwrap_or_else(|| raids.first_id.to_owned());
        let catalog = raids.get(&requested);
        let raid_id = catalog.map(|raid| raid.id.to_owned()).unwrap_or(requested);
        let title = input
            .title
            .or_else(|| catalog.map(|raid| raid.title.to_owned()))
            .unwrap_or_else(|| "Crossroads".to_owned());
        let initial_map = catalog
            .map(|raid| raid.map.to_owned())
            .unwrap_or_else(|| "Crossroads".to_owned());
        let rounds = catalog.map(|raid| raid.rounds.to_vec()).unwrap_or_default();
        // A raid id the catalog lacks: the first raid's formula if it is the
        // first id, else the wave number (`RaidMatch.ts` fallbacks).
        let normals = catalog.map(|raid| raid.normals).unwrap_or(
            if !raids.first_id.is_empty() && raid_id == raids.first_id {
                RaidNormals::DoorScaled
            } else {
                RaidNormals::Wave { party_bonus: false }
            },
        );
        let goal = input
            .goal
            .or_else(|| catalog.map(|raid| raid.door_goal))
            .unwrap_or(RAID_DOOR_GOAL);
        let max_time_seconds = input
            .max_time_seconds
            .or_else(|| catalog.map(|raid| raid.max_time_seconds))
            .unwrap_or(RAID_DEFAULT_MAX_TIME_SECONDS)
            .max(1);
        let expected_humans = input
            .expected_humans
            .unwrap_or(RAID_MIN_PLAYERS)
            .max(RAID_MIN_PLAYERS);
        let start_wait_seconds = input
            .start_wait_seconds
            .unwrap_or(RAID_START_WAIT_SECONDS)
            .max(1);
        Self {
            raid_id,
            title,
            human_team: input.human_team,
            goal,
            max_time_seconds,
            respawn_ms: RAID_RESPAWN_DELAY_MS,
            initial_map,
            rounds,
            normals,
            expected_humans,
            allow_solo: input.allow_solo,
            started: false,
            ended: false,
            fail_reason: None,
            wave: 0,
            activated_at_ms: input.now_ms,
            start_wait_seconds,
        }
    }

    pub fn enemy_team(&self) -> Team {
        self.human_team.opposite()
    }

    pub fn start_wait_elapsed(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.activated_at_ms) >= u64::from(self.start_wait_seconds) * 1000
    }

    /// The load gate reads this. Tests backdate it to force the timeout.
    pub fn set_activated_at_ms(&mut self, now_ms: u64) {
        self.activated_at_ms = now_ms;
    }

    pub fn raise_expected_humans(&mut self, count: u32) {
        if self.started || self.ended {
            return;
        }
        let next = count.max(RAID_MIN_PLAYERS);
        if next > self.expected_humans {
            self.expected_humans = next;
        }
    }

    pub fn hud(&self, human_score: i32) -> RaidHud {
        let wave = if self.started {
            self.wave
        } else {
            self.wave_for_score(human_score)
        };
        let plan = self.plan_for_wave(wave);
        let door = human_score.max(0) as u32;
        RaidHud {
            door: door.min(self.goal),
            goal: self.goal,
            respawn_ms: self.respawn_ms,
            title: self.title.clone(),
            map: plan.map,
            prev_map: plan.prev_map,
            next_map: plan.next_map,
        }
    }

    pub fn wave_for_score(&self, human_score: i32) -> u32 {
        let score = human_score.max(0) as u32;
        1.max(self.goal.min(score.saturating_add(1)))
    }

    pub fn map_for_wave(&self, wave: u32) -> String {
        let n = wave.max(1).min(self.goal);
        self.rounds
            .get(n as usize - 1)
            .map(|round| round.map.to_owned())
            .unwrap_or_else(|| self.initial_map.clone())
    }

    fn distinct_prev_map(&self, wave: u32, map: &str) -> Option<String> {
        let mut i = wave.saturating_sub(1);
        while i >= 1 {
            let name = self.map_for_wave(i);
            if name != map {
                return Some(name);
            }
            i -= 1;
        }
        None
    }

    fn distinct_next_map(&self, wave: u32, map: &str) -> Option<String> {
        for i in wave.saturating_add(1)..=self.goal {
            let name = self.map_for_wave(i);
            if name != map {
                return Some(name);
            }
        }
        None
    }

    pub fn plan_for_wave(&self, wave: u32) -> RaidWavePlan {
        let n = wave.max(1).min(self.goal);
        let round = self.rounds.get(n as usize - 1).copied();
        let humans = self.expected_humans;
        let catalog_boss = round.and_then(|row| row.boss);
        // Explicit per-round counts win; otherwise boss-only rounds field zero
        // normals and the raid's rule applies.
        let normal_base =
            round
                .and_then(|row| row.normal_bots)
                .unwrap_or(match (catalog_boss, self.normals) {
                    (Some(_), _) => 0,
                    (None, RaidNormals::DoorScaled) => get_raid_bot_count(n, humans),
                    (None, RaidNormals::Wave { party_bonus }) => {
                        let bonus = if party_bonus {
                            u32::from(humans >= 3) + u32::from(humans >= 4)
                        } else {
                            0
                        };
                        n + bonus
                    }
                });
        let bot_count = normal_base
            + if humans >= 3 {
                round.map(|row| row.normal_bonus_at_three_plus).unwrap_or(0)
            } else {
                0
            };
        let boss = catalog_boss.map(|mut boss| {
            boss.count += if humans >= 4 {
                boss.count_bonus_at_four_plus.unwrap_or(0)
            } else {
                0
            };
            boss
        });
        let mini = round.and_then(|row| row.mini).map(|mut mini| {
            mini.count += if humans >= 4 {
                mini.count_bonus_at_four_plus.unwrap_or(0)
            } else {
                0
            };
            mini
        });
        let map = round
            .map(|row| row.map.to_owned())
            .unwrap_or_else(|| self.initial_map.clone());
        RaidWavePlan {
            wave: n,
            prev_map: self.distinct_prev_map(n, &map),
            next_map: self.distinct_next_map(n, &map),
            map,
            bot_count,
            agent_encounter: round.and_then(|row| row.agent),
            boss_encounter: boss,
            mini_encounter: mini,
        }
    }

    pub fn bot_name(index: u32) -> String {
        if index <= 1 {
            "bot".to_owned()
        } else {
            format!("bot{index}")
        }
    }

    pub fn bot_id(index: u32) -> String {
        format!("bot:raid-{index}")
    }

    /// The reserved party must be loaded before doors open. A solo unlock
    /// starts on the first loaded human and shrinks `expected_humans` to that count.
    pub fn try_start(&mut self, loaded_humans: u32) -> bool {
        if self.started || self.ended || loaded_humans < 1 {
            return false;
        }
        if !self.allow_solo && loaded_humans < self.expected_humans {
            return false;
        }
        self.expected_humans = self.expected_humans.min(loaded_humans);
        self.started = true;
        self.wave = 1;
        true
    }

    pub fn on_human_capture(&mut self, human_score: i32) -> RaidCapture {
        if self.ended {
            return RaidCapture::Win;
        }
        if human_score >= self.goal as i32 {
            self.ended = true;
            return RaidCapture::Win;
        }
        self.wave = self.wave_for_score(human_score);
        RaidCapture::Wave
    }

    pub fn on_enemy_capture(&mut self) -> RaidFailReason {
        self.fail(RaidFailReason::EnemyCapture)
    }

    pub fn on_wipe(&mut self) -> RaidFailReason {
        self.fail(RaidFailReason::Wipe)
    }

    pub fn on_empty(&mut self) -> RaidFailReason {
        self.fail(RaidFailReason::Empty)
    }

    pub fn on_timeout(&mut self) -> RaidFailReason {
        self.fail(RaidFailReason::Timeout)
    }

    fn fail(&mut self, reason: RaidFailReason) -> RaidFailReason {
        self.ended = true;
        self.fail_reason = Some(reason);
        reason
    }

    pub fn all_humans_dead(&self, humans: &[(Team, bool)]) -> bool {
        let ours: Vec<bool> = humans
            .iter()
            .filter(|(team, _)| *team == self.human_team)
            .map(|(_, alive)| *alive)
            .collect();
        !ours.is_empty() && ours.iter().all(|alive| !alive)
    }

    pub fn progress(&self) -> RaidProgress {
        RaidProgress {
            wave: self.wave,
            started: self.started,
            ended: self.ended,
            expected_humans: self.expected_humans,
            fail_reason: self.fail_reason,
        }
    }

    /// Armed raid clock length in ticks (`ceil(seconds * 60)`, at least 1).
    pub fn clock_ticks(seconds: u32) -> u32 {
        let seconds = seconds.max(1);
        (f64::from(seconds) * f64::from(TICK_HZ)).ceil() as u32
    }
}
