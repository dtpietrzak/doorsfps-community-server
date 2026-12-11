//! Port of `server-community/bots/dynamicArenaDifficulty.ts`: the per-match
//! dynamic difficulty and door-objective allocator for Arena bots.
//!
//! Applies to every team bot (fill, balance, pool) in Arena modes, the same
//! for both teams. Grey agents are left out.
//!
//! - Combat delay (`combatDelayMs`): per-team slowdown, stepped on each team
//!   bot spawn by comparing the team's top-2 bot K/D with the enemy humans'.
//! - Objective directive: per-bot `capture` / `defend` / `slay` from the door
//!   lead, always at least one capturer.
//! - Door push (0..1 per team): tier strength times door deficit.
//! - Capture picks rank alive bots nearest the enemy door, re-ranked on the
//!   doors-open edge.

pub use crate::config::BotDifficulty;
use crate::arena_log::{
    ArenaEvent, ArenaKnobs, ArenaStatus, BIG_GAP, BIG_GAP_STEP_SCALE, EVENTS_CAP, HISTORY_CAP, MatchRecord,
    RoleCounts, TeamSummary, human_result_for, knobs_for, outcome_for, tier_name,
};
use doors_bot_protocol::ObjectiveDirective;
use std::sync::Arc;
use doors_math::distance2;
use doors_net::js_round;
use doors_sim::{EntityRole, Player, Team};
use doors_world::{DoorsMap, TeamSide, Vec2, door_segment};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicArenaTierConfig {
    pub min_combat_delay_ms: f64,
    pub max_combat_delay_ms: f64,
    pub step_up_ms: f64,
    pub step_down_ms: f64,
    pub kd_deadband: f64,
    /// Minimum combined kills + deaths on the benchmarked humans and bots.
    pub min_sample_events: f64,
}

pub const fn dynamic_arena_tier_config(difficulty: BotDifficulty) -> DynamicArenaTierConfig {
    match difficulty {
        BotDifficulty::Easy => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 900.0,
            step_up_ms: 45.0,
            step_down_ms: 25.0,
            kd_deadband: 0.1,
            min_sample_events: 4.0,
        },
        BotDifficulty::Medium => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 600.0,
            step_up_ms: 30.0,
            step_down_ms: 25.0,
            kd_deadband: 0.15,
            min_sample_events: 4.0,
        },
        BotDifficulty::Hard => DynamicArenaTierConfig {
            min_combat_delay_ms: 0.0,
            max_combat_delay_ms: 300.0,
            step_up_ms: 15.0,
            step_down_ms: 20.0,
            kd_deadband: 0.25,
            min_sample_events: 4.0,
        },
    }
}

/// `DOOR_PUSH_TIER_STRENGTH`.
pub const fn door_push_tier_strength(difficulty: BotDifficulty) -> f64 {
    match difficulty {
        BotDifficulty::Easy => 0.3,
        BotDifficulty::Medium => 0.65,
        BotDifficulty::Hard => 1.0,
    }
}

/// Share of tier strength by deficit: -1 door is 0.6, -2 or worse is 1.
pub fn door_push_deficit_factor(door_diff: f64) -> f64 {
    if !door_diff.is_finite() || door_diff >= 0.0 {
        return 0.0;
    }
    if door_diff <= -2.0 { 1.0 } else { 0.6 }
}

/// Trailing door push (0..1) for a team at `door_diff = own - enemy`.
pub fn door_push_for(door_diff: f64, difficulty: BotDifficulty) -> f64 {
    door_push_tier_strength(difficulty) * door_push_deficit_factor(door_diff)
}

/// Final stretch of the match, in seconds, where a trailing team goes all-in.
pub const ALL_IN_WINDOW_SEC: u32 = 20;

/// A team trailing on doors with the live clock inside [`ALL_IN_WINDOW_SEC`]
/// sends every bot at the enemy door and pushes at its tier maximum.
/// `seconds_left` is `None` (or 0) when there is no live clock.
pub fn is_all_in(door_diff: f64, seconds_left: Option<u32>) -> bool {
    door_diff.is_finite()
        && door_diff < 0.0
        && seconds_left.is_some_and(|s| s > 0 && s <= ALL_IN_WINDOW_SEC)
}

/// One roster row (`DynamicArenaPlayerInput`).
#[derive(Debug, Clone, PartialEq)]
pub struct ArenaPlayer {
    pub id: String,
    pub team: Team,
    pub is_bot: bool,
    pub is_agent: bool,
    pub kills: f64,
    pub deaths: f64,
    pub spawned_at_tick: u32,
    /// `None` = no pose (ranked after posed bots).
    pub alive: Option<bool>,
    pub x: Option<f64>,
    pub z: Option<f64>,
}

impl ArenaPlayer {
    pub fn from_player(p: &Player) -> Self {
        Self {
            id: p.id.clone(),
            team: p.team,
            is_bot: p.role != EntityRole::Human,
            is_agent: p.role == EntityRole::Agent,
            kills: f64::from(p.kills),
            deaths: f64::from(p.deaths),
            spawned_at_tick: p.spawned_at_tick,
            alive: Some(p.alive),
            x: Some(p.move_state.x),
            z: Some(p.move_state.z),
        }
    }
}

/// Capture order: alive first, then nearest the enemy door, then id. Bots
/// without a pose sort after posed ones.
pub fn rank_capture_candidates(bots: &[&ArenaPlayer], enemy_door: Option<Vec2>) -> Vec<String> {
    let mut keyed: Vec<(&str, u8, f64)> = bots
        .iter()
        .map(|b| {
            let d2 = match (enemy_door, b.x, b.z) {
                (Some(door), Some(x), Some(z)) if x.is_finite() && z.is_finite() => {
                    (x - door.x).powi(2) + (z - door.z).powi(2)
                }
                _ => f64::INFINITY,
            };
            (b.id.as_str(), u8::from(b.alive == Some(false)), d2)
        })
        .collect();
    // Stable, like `Array.prototype.sort`.
    keyed.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| {
                if a.2 == b.2 {
                    std::cmp::Ordering::Equal
                } else if a.2 < b.2 {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            })
            .then_with(|| a.0.cmp(b.0))
    });
    keyed.into_iter().map(|k| k.0.to_owned()).collect()
}

/// Safe non-negative K/D: negative kills clamp to 0, deaths floor at 1.
pub fn compute_player_kd(kills: f64, deaths: f64) -> f64 {
    let k = if kills.is_finite() && kills > 0.0 { kills } else { 0.0 };
    let d = if deaths.is_finite() && deaths > 1.0 { deaths } else { 1.0 };
    k / d
}

/// Average K/D of the single player, or of the top two. `None` when empty.
pub fn top_two_average_kd(players: &[&ArenaPlayer]) -> Option<f64> {
    if players.is_empty() {
        return None;
    }
    let mut best1 = -1.0;
    let mut best2 = -1.0;
    for p in players {
        let kd = compute_player_kd(p.kills, p.deaths);
        if kd >= best1 {
            best2 = best1;
            best1 = kd;
        } else if kd > best2 {
            best2 = kd;
        }
    }
    Some(if players.len() == 1 { best1 } else { (best1 + best2) * 0.5 })
}

fn clamp_delay(v: f64, tier: &DynamicArenaTierConfig) -> f64 {
    // `Math.min(max, Math.max(min, v))`.
    doors_math::min(tier.max_combat_delay_ms, doors_math::max(tier.min_combat_delay_ms, v))
}

/// Step a team's combat slowdown (ms) on one bot spawn.
pub fn step_combat_delay_ms(
    current_ms: f64,
    bot_top_kd: f64,
    human_top_kd: f64,
    tier: &DynamicArenaTierConfig,
) -> f64 {
    let cur = if current_ms.is_finite() { current_ms } else { 0.0 };
    let gap = bot_top_kd - human_top_kd;
    if gap > tier.kd_deadband {
        let scale = if gap > BIG_GAP { BIG_GAP_STEP_SCALE } else { 1.0 };
        return clamp_delay(cur + js_round(tier.step_up_ms * scale), tier);
    }
    if gap < -tier.kd_deadband {
        return clamp_delay(cur - tier.step_down_ms, tier);
    }
    clamp_delay(cur, tier)
}

/// How many of a team's `bot_count` bots go for the enemy door. At least 1
/// when there is a bot.
pub fn capture_bot_count_for(bot_count: usize, door_diff: f64, difficulty: BotDifficulty) -> usize {
    if bot_count == 0 {
        return 0;
    }
    if bot_count == 1 {
        return 1;
    }
    let n = bot_count as f64;
    let desired = match difficulty {
        BotDifficulty::Easy => {
            if door_diff <= -2.0 {
                (n * 0.75).ceil()
            } else if door_diff == -1.0 {
                (n * 0.5).ceil()
            } else {
                1.0
            }
        }
        BotDifficulty::Medium => {
            if door_diff <= -2.0 {
                n
            } else if door_diff == -1.0 {
                (n * 0.75).ceil()
            } else if door_diff == 0.0 {
                (n * 0.5).floor()
            } else {
                1.0
            }
        }
        BotDifficulty::Hard => {
            if door_diff <= -1.0 {
                n
            } else if door_diff == 0.0 {
                (n * 0.67).ceil()
            } else if door_diff == 1.0 {
                (n * 0.5).floor()
            } else {
                1.0
            }
        }
    };
    (desired as usize).clamp(1, bot_count)
}

/// Allocate `capture` / `defend` / `slay` across a team's bots. Ids sort so
/// roles do not thrash; `capture_order` (when given) picks the capturers.
pub fn compute_team_objective_directives(
    team_bot_ids: &[String],
    door_diff: f64,
    difficulty: BotDifficulty,
    capture_order: Option<&[String]>,
) -> Vec<(String, ObjectiveDirective)> {
    if team_bot_ids.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<String> = team_bot_ids.to_vec();
    sorted.sort();
    if let Some(order) = capture_order.filter(|o| !o.is_empty()) {
        let members: HashSet<&str> = sorted.iter().map(String::as_str).collect();
        let take = capture_bot_count_for(sorted.len(), door_diff, difficulty);
        let mut head: Vec<String> = Vec::new();
        for id in order {
            if head.len() >= take {
                break;
            }
            if members.contains(id.as_str()) && !head.contains(id) {
                head.push(id.clone());
            }
        }
        let rest: Vec<String> = sorted.iter().filter(|id| !head.contains(id)).cloned().collect();
        head.extend(rest);
        sorted = head;
    }
    let n = sorted.len();
    let capture_count = capture_bot_count_for(n, door_diff, difficulty);
    let remaining = n - capture_count;

    let mut defend_count = 0;
    if remaining > 0 {
        if door_diff < 0.0 {
            // Trailing: non-capturers defend home.
            defend_count = remaining;
        } else if (difficulty == BotDifficulty::Easy && door_diff >= 1.0)
            || (difficulty == BotDifficulty::Medium && door_diff >= 2.0)
        {
            // Clear lead: one defender when there are 2+ extras, rest slay.
            defend_count = if remaining >= 2 { 1 } else { 0 };
        } else if difficulty == BotDifficulty::Hard && door_diff == 0.0 {
            // Terminal tied: extras guard home.
            defend_count = remaining;
        } else {
            defend_count = (remaining as f64 * 0.5).ceil() as usize;
        }
    }

    sorted
        .into_iter()
        .enumerate()
        .map(|(i, id)| {
            let dir = if i < capture_count {
                ObjectiveDirective::Capture
            } else if i < capture_count + defend_count {
                ObjectiveDirective::Defend
            } else {
                ObjectiveDirective::Slay
            };
            (id, dir)
        })
        .collect()
}

/// `enemyDoorTarget` from `server-community/bots/helpers/nav.ts` (the server
/// helper: the sim's door segment, `dx / len`).
pub fn enemy_door_target(map: &DoorsMap, team: Team) -> Vec2 {
    let side: TeamSide = match team {
        Team::A => map.team_b,
        Team::B => map.team_a,
    };
    const DOOR_NAV_INSET: f64 = 0.28;
    let [d0, d1] = door_segment(map.bounds, side);
    let mid = Vec2::new((d0.x + d1.x) * 0.5, (d0.z + d1.z) * 0.5);
    let b = map.bounds;
    let center = Vec2::new((b.min_x + b.max_x) * 0.5, (b.min_z + b.max_z) * 0.5);
    let dx = center.x - mid.x;
    let dz = center.z - mid.z;
    let len = distance2(dx, dz);
    let len = if len == 0.0 || len.is_nan() { 1.0 } else { len };
    Vec2::new(mid.x + (dx / len) * DOOR_NAV_INSET, mid.z + (dz / len) * DOOR_NAV_INSET)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PerTeam {
    a: f64,
    b: f64,
}

impl PerTeam {
    fn get(&self, team: Team) -> f64 {
        match team {
            Team::A => self.a,
            Team::B => self.b,
        }
    }

    fn set(&mut self, team: Team, v: f64) {
        match team {
            Team::A => self.a = v,
            Team::B => self.b = v,
        }
    }
}

/// Stateful per-match director (`DynamicArenaDirector`).
#[derive(Debug, Clone)]
pub struct DynamicArenaDirector {
    difficulty: BotDifficulty,
    combat_delay_ms: PerTeam,
    last_spawn_tick_by_bot: HashMap<String, u32>,
    directives_by_bot: HashMap<String, ObjectiveDirective>,
    last_score_a: f64,
    last_score_b: f64,
    last_roster_key: String,
    door_push: PerTeam,
    last_doors_open: bool,
    last_all_in: [bool; 2],
    mode_id: String,
    history: Arc<Vec<MatchRecord>>,
    trace: Option<Trace>,
    pending: Vec<Pending>,
    /// Last logged role split, so a roster shuffle that changes nothing is not an event.
    last_roles_sig: Option<[u32; 10]>,
}

/// Per-tick facts the match log needs (`record_tick`).
pub struct TraceCtx<'a> {
    pub tick: u32,
    pub tick_hz: u32,
    pub match_id: &'a str,
    pub map: &'a str,
    pub now_ms: i64,
    pub voided: bool,
}

/// How often (ticks) the live K/D summary refreshes.
const SUMMARY_EVERY_TICKS: u32 = 30;

#[derive(Debug, Clone)]
enum Pending {
    Delay {
        team: Team,
        before: f64,
        after: f64,
        bot_kd: f64,
        human_kd: f64,
        gap: f64,
        reason: &'static str,
    },
    Roles {
        score_a: f64,
        score_b: f64,
        a: RoleCounts,
        b: RoleCounts,
        push_a: f64,
        push_b: f64,
        all_in_a: bool,
        all_in_b: bool,
    },
}

#[derive(Debug, Clone)]
struct Trace {
    match_id: String,
    map: String,
    started_at_ms: i64,
    start_tick: u32,
    last_tick: u32,
    tick_hz: u32,
    knobs: ArenaKnobs,
    events: Vec<ArenaEvent>,
    truncated: bool,
    humans_seen: bool,
    score_a: f64,
    score_b: f64,
    a: TeamSummary,
    b: TeamSummary,
}

impl Trace {
    fn record(&self, outcome: &'static str, ended_at_ms: Option<i64>) -> MatchRecord {
        let human_result = human_result_for(&self.a, &self.b, outcome);
        MatchRecord {
            match_id: self.match_id.clone(),
            map: self.map.clone(),
            tier: self.knobs.tier,
            started_at_ms: self.started_at_ms,
            ended_at_ms,
            duration_sec: f64::from(self.last_tick.saturating_sub(self.start_tick)) / f64::from(self.tick_hz.max(1)),
            outcome,
            human_result,
            score_a: self.score_a,
            score_b: self.score_b,
            team_a: self.a.clone(),
            team_b: self.b.clone(),
            knobs: self.knobs.clone(),
            events: self.events.clone(),
            events_truncated: self.truncated,
        }
    }

    fn push(&mut self, e: ArenaEvent) {
        if self.events.len() >= EVENTS_CAP {
            self.truncated = true;
        } else {
            self.events.push(e);
        }
    }
}

fn team_label(t: Team) -> &'static str {
    match t {
        Team::A => "A",
        Team::B => "B",
    }
}

fn summarize_team(players: &[ArenaPlayer], team: Team, delay_ms: f64, peak: f64) -> TeamSummary {
    let humans: Vec<&ArenaPlayer> = players.iter().filter(|p| !p.is_bot && p.team == team).collect();
    let bots: Vec<&ArenaPlayer> = players.iter().filter(|p| p.is_bot && !p.is_agent && p.team == team).collect();
    TeamSummary {
        humans: humans.len() as u32,
        bots: bots.len() as u32,
        human_kd: top_two_average_kd(&humans),
        bot_kd: top_two_average_kd(&bots),
        delay_ms,
        peak_delay_ms: peak,
    }
}

impl DynamicArenaDirector {
    pub fn new(difficulty: BotDifficulty) -> Self {
        Self {
            difficulty,
            combat_delay_ms: PerTeam::default(),
            last_spawn_tick_by_bot: HashMap::new(),
            directives_by_bot: HashMap::new(),
            last_score_a: f64::NAN,
            last_score_b: f64::NAN,
            last_roster_key: String::new(),
            door_push: PerTeam::default(),
            last_doors_open: false,
            last_all_in: [false; 2],
            mode_id: String::new(),
            history: Arc::new(Vec::new()),
            trace: None,
            pending: Vec::new(),
            last_roles_sig: None,
        }
    }

    /// The room's mode id, shown beside the knobs as the tier's source.
    pub fn with_mode_id(mut self, mode_id: String) -> Self {
        self.mode_id = mode_id;
        self
    }

    pub fn difficulty(&self) -> BotDifficulty {
        self.difficulty
    }

    pub fn set_difficulty(&mut self, difficulty: BotDifficulty) {
        if self.difficulty == difficulty {
            return;
        }
        self.difficulty = difficulty;
        let tier = dynamic_arena_tier_config(difficulty);
        self.combat_delay_ms.a = clamp_delay(self.combat_delay_ms.a, &tier);
        self.combat_delay_ms.b = clamp_delay(self.combat_delay_ms.b, &tier);
        // Recompute objectives next tick on the new tier curve.
        self.last_roster_key.clear();
    }

    /// Back to baseline: no delay, fresh spawns (every new match).
    pub fn reset(&mut self) {
        // A match cut short (map change, restart) still goes in the log.
        if let Some(tr) = self.trace.take() {
            self.finalize(tr, "interrupted", None);
        }
        let fresh = Self::new(self.difficulty)
            .with_mode_id(std::mem::take(&mut self.mode_id));
        let history = Arc::clone(&self.history);
        *self = fresh;
        self.history = history;
    }

    fn finalize(&mut self, tr: Trace, outcome: &'static str, ended_at_ms: Option<i64>) {
        // Bot-only matches (nobody to adapt to) are not worth a row.
        if !tr.humans_seen {
            return;
        }
        let rec = tr.record(outcome, ended_at_ms);
        let h = Arc::make_mut(&mut self.history);
        h.insert(0, rec);
        h.truncate(HISTORY_CAP);
    }

    /// Feed the match log once per sim tick (after `on_tick`). Cheap on
    /// ticks with nothing to record.
    pub fn record_tick(
        &mut self,
        ctx: &TraceCtx<'_>,
        roster_fn: impl Fn() -> Vec<ArenaPlayer>,
        score_a: f64,
        score_b: f64,
        match_over: bool,
    ) {
        let delay_a = self.combat_delay_ms.a;
        let delay_b = self.combat_delay_ms.b;
        if match_over {
            if let Some(mut tr) = self.trace.take() {
                tr.last_tick = ctx.tick;
                tr.score_a = score_a;
                tr.score_b = score_b;
                let roster = roster_fn();
                tr.a = summarize_team(&roster, Team::A, delay_a, tr.a.peak_delay_ms.max(delay_a));
                tr.b = summarize_team(&roster, Team::B, delay_b, tr.b.peak_delay_ms.max(delay_b));
                tr.humans_seen |= tr.a.humans + tr.b.humans > 0;
                Self::drain_pending(&mut self.pending, &mut tr, ctx);
                let outcome = outcome_for(score_a, score_b, ctx.voided);
                self.finalize(tr, outcome, Some(ctx.now_ms));
            }
            self.pending.clear();
            return;
        }
        let difficulty = self.difficulty;
        let mode_id = &self.mode_id;
        let tr = self.trace.get_or_insert_with(|| Trace {
            match_id: ctx.match_id.to_owned(),
            map: ctx.map.to_owned(),
            started_at_ms: ctx.now_ms,
            start_tick: ctx.tick,
            last_tick: ctx.tick,
            tick_hz: ctx.tick_hz,
            knobs: knobs_for(difficulty, mode_id),
            events: Vec::new(),
            truncated: false,
            humans_seen: false,
            score_a,
            score_b,
            a: TeamSummary::default(),
            b: TeamSummary::default(),
        });
        tr.last_tick = ctx.tick;
        tr.score_a = score_a;
        tr.score_b = score_b;
        tr.a.peak_delay_ms = tr.a.peak_delay_ms.max(delay_a);
        tr.b.peak_delay_ms = tr.b.peak_delay_ms.max(delay_b);
        let refresh = ctx.tick.is_multiple_of(SUMMARY_EVERY_TICKS) || tr.a.humans + tr.b.humans == 0;
        if refresh {
            let roster = roster_fn();
            tr.a = summarize_team(&roster, Team::A, delay_a, tr.a.peak_delay_ms);
            tr.b = summarize_team(&roster, Team::B, delay_b, tr.b.peak_delay_ms);
            tr.humans_seen |= tr.a.humans + tr.b.humans > 0;
        }
        Self::drain_pending(&mut self.pending, tr, ctx);
    }

    fn drain_pending(pending: &mut Vec<Pending>, tr: &mut Trace, ctx: &TraceCtx<'_>) {
        let t_sec = f64::from(ctx.tick.saturating_sub(tr.start_tick)) / f64::from(ctx.tick_hz.max(1));
        for p in pending.drain(..) {
            tr.push(match p {
                Pending::Delay { team, before, after, bot_kd, human_kd, gap, reason } => ArenaEvent::DelayStep {
                    tick: ctx.tick,
                    t_sec,
                    team: team_label(team),
                    before_ms: before,
                    after_ms: after,
                    bot_kd,
                    human_kd,
                    gap,
                    reason,
                },
                Pending::Roles { score_a, score_b, a, b, push_a, push_b, all_in_a, all_in_b } => ArenaEvent::Roles {
                    tick: ctx.tick,
                    t_sec,
                    score_a,
                    score_b,
                    a,
                    b,
                    door_push_a: push_a,
                    door_push_b: push_b,
                    all_in_a,
                    all_in_b,
                },
            });
        }
    }

    /// Snapshot for the admin page: the match in progress and past matches.
    pub fn status(&self) -> ArenaStatus {
        ArenaStatus {
            mode_id: self.mode_id.clone(),
            tier: tier_name(self.difficulty),
            live: self.trace.as_ref().map(|t| t.record("live", None)),
            history: Arc::clone(&self.history),
        }
    }

    pub fn door_push(&self, team: Team) -> f64 {
        self.door_push.get(team)
    }

    pub fn combat_delay_ms(&self, team: Team) -> f64 {
        self.combat_delay_ms.get(team)
    }

    pub fn directive(&self, bot_id: &str) -> Option<ObjectiveDirective> {
        self.directives_by_bot.get(bot_id).copied()
    }

    /// Observe the roster and team scores once per think frame.
    #[allow(clippy::too_many_arguments)]
    pub fn on_tick(
        &mut self,
        players: &[ArenaPlayer],
        score_a: f64,
        score_b: f64,
        match_over: bool,
        doors_open: bool,
        enemy_doors: Option<(Vec2, Vec2)>,
        seconds_left: Option<u32>,
    ) {
        if match_over {
            return;
        }
        let doors_opened = doors_open && !self.last_doors_open;
        self.last_doors_open = doors_open;

        let mut live: HashSet<&str> = HashSet::new();
        let mut team_a: Vec<String> = Vec::new();
        let mut team_b: Vec<String> = Vec::new();
        for p in players {
            if !p.is_bot || p.is_agent {
                continue;
            }
            live.insert(p.id.as_str());
            match p.team {
                Team::A => team_a.push(p.id.clone()),
                Team::B => team_b.push(p.id.clone()),
            }
            let spawned = match self.last_spawn_tick_by_bot.get(&p.id) {
                None => true,
                Some(&prev) => prev != p.spawned_at_tick,
            };
            if spawned {
                self.last_spawn_tick_by_bot.insert(p.id.clone(), p.spawned_at_tick);
                // A join or respawn past tick 0 nudges the team's delay.
                if p.spawned_at_tick > 0 {
                    self.adjust_for_team(p.team, players);
                }
            }
        }
        self.last_spawn_tick_by_bot.retain(|id, _| live.contains(id.as_str()));

        team_a.sort();
        team_b.sort();
        let roster_key = format!("A:{}|B:{}", team_a.join(","), team_b.join(","));
        // `!==` on numbers: NaN (the reset value) never equals.
        #[allow(clippy::float_cmp)]
        let scores_changed = score_a != self.last_score_a || score_b != self.last_score_b;
        let all_in = [
            is_all_in(score_a - score_b, seconds_left),
            is_all_in(score_b - score_a, seconds_left),
        ];
        let all_in_changed = all_in != self.last_all_in;
        if !(doors_opened || roster_key != self.last_roster_key || scores_changed || all_in_changed) {
            return;
        }
        self.last_roster_key = roster_key;
        self.last_score_a = score_a;
        self.last_score_b = score_b;
        self.last_all_in = all_in;
        self.directives_by_bot.clear();
        let max_push = door_push_tier_strength(self.difficulty);
        self.door_push.a =
            if all_in[0] { max_push } else { door_push_for(score_a - score_b, self.difficulty) };
        self.door_push.b =
            if all_in[1] { max_push } else { door_push_for(score_b - score_a, self.difficulty) };
        let bots_of = |team: Team| -> Vec<&ArenaPlayer> {
            players.iter().filter(|p| p.is_bot && !p.is_agent && p.team == team).collect()
        };
        let teams = [
            (&team_a, score_a - score_b, bots_of(Team::A), enemy_doors.map(|d| d.0), all_in[0]),
            (&team_b, score_b - score_a, bots_of(Team::B), enemy_doors.map(|d| d.1), all_in[1]),
        ];
        let mut counts = [RoleCounts::default(); 2];
        for (i, (ids, diff, bots, door, all_in)) in teams.into_iter().enumerate() {
            let order = rank_capture_candidates(&bots, door);
            let directives: Vec<(String, ObjectiveDirective)> = if all_in {
                ids.iter().map(|id| (id.clone(), ObjectiveDirective::Capture)).collect()
            } else {
                compute_team_objective_directives(ids, diff, self.difficulty, Some(&order))
            };
            for (id, dir) in directives {
                match dir {
                    ObjectiveDirective::Capture => counts[i].capture += 1,
                    ObjectiveDirective::Defend => counts[i].defend += 1,
                    ObjectiveDirective::Slay => counts[i].slay += 1,
                }
                self.directives_by_bot.insert(id, dir);
            }
        }
        let sig = [
            score_a as u32,
            score_b as u32,
            counts[0].capture,
            counts[0].defend,
            counts[0].slay,
            counts[1].capture,
            counts[1].defend,
            counts[1].slay,
            u32::from(all_in[0]),
            u32::from(all_in[1]),
        ];
        if self.pending.len() < 64 && self.last_roles_sig != Some(sig) {
            self.last_roles_sig = Some(sig);
            self.pending.push(Pending::Roles {
                score_a,
                score_b,
                a: counts[0],
                b: counts[1],
                push_a: self.door_push.a,
                push_b: self.door_push.b,
                all_in_a: all_in[0],
                all_in_b: all_in[1],
            });
        }
    }

    fn adjust_for_team(&mut self, bot_team: Team, players: &[ArenaPlayer]) {
        let enemy_team = match bot_team {
            Team::A => Team::B,
            Team::B => Team::A,
        };
        let mut enemy_humans: Vec<&ArenaPlayer> = Vec::new();
        let mut team_bots: Vec<&ArenaPlayer> = Vec::new();
        let mut sample_events = 0.0;
        for p in players {
            if p.is_agent {
                continue;
            }
            if !p.is_bot && p.team == enemy_team {
                enemy_humans.push(p);
            } else if p.is_bot && p.team == bot_team {
                team_bots.push(p);
            } else {
                continue;
            }
            sample_events += doors_math::max(0.0, p.kills) + doors_math::max(0.0, p.deaths);
        }
        let (Some(human_kd), Some(bot_kd)) =
            (top_two_average_kd(&enemy_humans), top_two_average_kd(&team_bots))
        else {
            return;
        };
        let tier = dynamic_arena_tier_config(self.difficulty);
        if sample_events < tier.min_sample_events {
            return;
        }
        let before = self.combat_delay_ms.get(bot_team);
        let next = step_combat_delay_ms(before, bot_kd, human_kd, &tier);
        self.combat_delay_ms.set(bot_team, next);
        let gap = bot_kd - human_kd;
        if gap.abs() > tier.kd_deadband && self.pending.len() < 64 {
            self.pending.push(Pending::Delay {
                team: bot_team,
                before,
                after: next,
                bot_kd,
                human_kd,
                gap,
                reason: if gap > 0.0 { "up" } else { "down" },
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, team: Team, is_bot: bool, kills: f64, deaths: f64, spawned: u32) -> ArenaPlayer {
        ArenaPlayer {
            id: id.into(),
            team,
            is_bot,
            is_agent: false,
            kills,
            deaths,
            spawned_at_tick: spawned,
            alive: None,
            x: None,
            z: None,
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn roles(out: &[(String, ObjectiveDirective)]) -> Vec<(&str, ObjectiveDirective)> {
        out.iter().map(|(id, d)| (id.as_str(), *d)).collect()
    }

    use ObjectiveDirective::{Capture, Defend, Slay};

    #[test]
    fn kd_is_safe() {
        assert_eq!(compute_player_kd(5.0, 0.0), 5.0);
        assert_eq!(compute_player_kd(-3.0, 2.0), 0.0);
        assert_eq!(compute_player_kd(6.0, 3.0), 2.0);
        assert_eq!(compute_player_kd(f64::NAN, f64::NAN), 0.0);
    }

    #[test]
    fn top_two_average() {
        let a = row("a", Team::A, true, 4.0, 1.0, 0);
        let b = row("b", Team::A, true, 2.0, 1.0, 0);
        let c = row("c", Team::A, true, 0.0, 1.0, 0);
        assert_eq!(top_two_average_kd(&[]), None);
        assert_eq!(top_two_average_kd(&[&c]), Some(0.0));
        assert_eq!(top_two_average_kd(&[&c, &a, &b]), Some(3.0));
    }

    #[test]
    fn step_delay_up_down_and_clamp() {
        let easy = dynamic_arena_tier_config(BotDifficulty::Easy);
        assert_eq!(step_combat_delay_ms(0.0, 2.0, 1.5, &easy), 45.0);
        // Gap over 1 scales the step by 1.5 (rounded).
        assert_eq!(step_combat_delay_ms(0.0, 3.0, 1.0, &easy), 68.0);
        assert_eq!(step_combat_delay_ms(100.0, 1.0, 2.0, &easy), 75.0);
        assert_eq!(step_combat_delay_ms(10.0, 1.0, 2.0, &easy), 0.0);
        assert_eq!(step_combat_delay_ms(890.0, 3.0, 0.0, &easy), 900.0);
        // Inside the deadband nothing moves.
        assert_eq!(step_combat_delay_ms(50.0, 1.05, 1.0, &easy), 50.0);
        let hard = dynamic_arena_tier_config(BotDifficulty::Hard);
        assert_eq!(step_combat_delay_ms(0.0, 2.0, 1.0, &hard), 15.0);
        assert_eq!(step_combat_delay_ms(f64::NAN, 1.0, 1.0, &hard), 0.0);
    }

    #[test]
    fn capture_counts_by_tier() {
        use BotDifficulty::{Easy, Hard, Medium};
        assert_eq!(capture_bot_count_for(0, 0.0, Hard), 0);
        assert_eq!(capture_bot_count_for(1, 5.0, Easy), 1);
        assert_eq!(capture_bot_count_for(4, -2.0, Easy), 3);
        assert_eq!(capture_bot_count_for(4, -1.0, Easy), 2);
        assert_eq!(capture_bot_count_for(4, 0.0, Easy), 1);
        assert_eq!(capture_bot_count_for(4, -2.0, Medium), 4);
        assert_eq!(capture_bot_count_for(4, -1.0, Medium), 3);
        assert_eq!(capture_bot_count_for(4, 0.0, Medium), 2);
        assert_eq!(capture_bot_count_for(3, 0.0, Medium), 1);
        assert_eq!(capture_bot_count_for(4, 1.0, Medium), 1);
        assert_eq!(capture_bot_count_for(4, -1.0, Hard), 4);
        assert_eq!(capture_bot_count_for(4, 0.0, Hard), 3);
        assert_eq!(capture_bot_count_for(4, 1.0, Hard), 2);
        assert_eq!(capture_bot_count_for(4, 2.0, Hard), 1);
    }

    #[test]
    fn directives_split_capture_defend_slay() {
        let team = ids(&["d", "b", "a", "c"]);
        // Medium tied: 2 capture, then a 50/50 split of the other 2.
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Medium, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Defend), ("d", Slay)]);
        // Trailing: every non-capturer defends.
        let out = compute_team_objective_directives(&team, -1.0, BotDifficulty::Easy, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Defend), ("d", Defend)]);
        // Easy clear lead: one defender, the rest slay.
        let out = compute_team_objective_directives(&team, 1.0, BotDifficulty::Easy, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Defend), ("c", Slay), ("d", Slay)]);
        // Hard tied: extras guard home.
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Hard, None);
        assert_eq!(roles(&out), [("a", Capture), ("b", Capture), ("c", Capture), ("d", Defend)]);
    }

    #[test]
    fn capture_order_picks_the_capturers() {
        let team = ids(&["a", "b", "c", "d"]);
        let order = ids(&["d", "x", "c", "a"]);
        let out = compute_team_objective_directives(&team, 0.0, BotDifficulty::Medium, Some(&order));
        assert_eq!(roles(&out), [("d", Capture), ("c", Capture), ("a", Defend), ("b", Slay)]);
    }

    #[test]
    fn rank_puts_alive_and_near_first() {
        let mut near = row("near", Team::A, true, 0.0, 0.0, 0);
        near.alive = Some(true);
        near.x = Some(1.0);
        near.z = Some(0.0);
        let mut far = near.clone();
        far.id = "far".into();
        far.x = Some(9.0);
        let mut dead = near.clone();
        dead.id = "dead".into();
        dead.alive = Some(false);
        let unposed = row("aaa", Team::A, true, 0.0, 0.0, 0);
        let door = Some(Vec2::new(0.0, 0.0));
        assert_eq!(
            rank_capture_candidates(&[&dead, &unposed, &far, &near], door),
            ids(&["near", "far", "aaa", "dead"])
        );
    }

    #[test]
    fn door_push_by_deficit() {
        assert_eq!(door_push_for(0.0, BotDifficulty::Hard), 0.0);
        assert_eq!(door_push_for(-1.0, BotDifficulty::Hard), 0.6);
        assert_eq!(door_push_for(-3.0, BotDifficulty::Medium), 0.65);
        assert!((door_push_for(-1.0, BotDifficulty::Easy) - 0.18).abs() < 1e-12);
    }

    #[test]
    fn director_steps_on_respawn_and_resets() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        let human = row("h", Team::B, false, 1.0, 4.0, 0);
        let mut bot = row("bot:1", Team::A, true, 4.0, 1.0, 0);
        let mut agent = row("agent1", Team::A, true, 9.0, 0.0, 5);
        agent.is_agent = true;
        d.on_tick(&[bot.clone(), human.clone(), agent.clone()], 0.0, 0.0, false, false, None, None);
        // First sighting at tick 0 is not a spawn nudge.
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
        assert_eq!(d.directive("bot:1"), Some(Capture));
        assert_eq!(d.directive("agent1"), None);

        bot.spawned_at_tick = 300;
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 0.0, false, false, None, None);
        // Bot K/D 4 vs human 0.25: gap > 1 so 45 * 1.5 rounds to 68.
        assert_eq!(d.combat_delay_ms(Team::A), 68.0);
        assert_eq!(d.combat_delay_ms(Team::B), 0.0);

        // Trailing by two doors: team A pushes.
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 2.0, false, false, None, None);
        assert_eq!(d.door_push(Team::A), 0.3);
        assert_eq!(d.door_push(Team::B), 0.0);

        // A finished match freezes everything.
        bot.spawned_at_tick = 600;
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 2.0, true, false, None, None);
        assert_eq!(d.combat_delay_ms(Team::A), 68.0);

        d.reset();
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
        assert_eq!(d.door_push(Team::A), 0.0);
        assert_eq!(d.directive("bot:1"), None);
    }

    #[test]
    fn trailing_team_goes_all_in_at_the_end() {
        assert!(!is_all_in(0.0, Some(10)));
        assert!(!is_all_in(-1.0, Some(21)));
        assert!(!is_all_in(-1.0, Some(0)));
        assert!(!is_all_in(-1.0, None));
        assert!(is_all_in(-1.0, Some(20)));

        let mut d = DynamicArenaDirector::new(BotDifficulty::Hard);
        let human = row("h", Team::B, false, 0.0, 1.0, 0);
        let b1 = row("bot:1", Team::A, true, 0.0, 0.0, 0);
        let b2 = row("bot:2", Team::A, true, 0.0, 0.0, 0);
        let b3 = row("bot:3", Team::A, true, 0.0, 0.0, 0);
        let roster = [b1, b2, b3, human];
        // Down one with time left: Terminal still keeps everyone capturing,
        // so use Easy to see the split change.
        let mut e = DynamicArenaDirector::new(BotDifficulty::Easy);
        e.on_tick(&roster, 0.0, 1.0, false, false, None, Some(60));
        let capturers = |d: &DynamicArenaDirector| {
            ["bot:1", "bot:2", "bot:3"].iter().filter(|id| d.directive(id) == Some(Capture)).count()
        };
        assert_eq!(capturers(&e), 2);
        assert_eq!(e.door_push(Team::A), 0.3 * 0.6);
        e.on_tick(&roster, 0.0, 1.0, false, false, None, Some(15));
        assert_eq!(capturers(&e), 3);
        assert_eq!(e.door_push(Team::A), 0.3);
        assert_eq!(e.door_push(Team::B), 0.0);
        e.reset();
        assert_eq!(e.door_push(Team::A), 0.0);
        d.on_tick(&roster, 0.0, 1.0, false, false, None, Some(15));
        assert_eq!(d.door_push(Team::A), 1.0);
    }

    #[test]
    fn too_few_events_do_not_step() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        let human = row("h", Team::B, false, 0.0, 1.0, 0);
        let bot = row("bot:1", Team::A, true, 2.0, 0.0, 30);
        d.on_tick(&[bot, human], 0.0, 0.0, false, false, None, None);
        assert_eq!(d.combat_delay_ms(Team::A), 0.0);
    }

    #[test]
    fn set_difficulty_clamps_delay() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        d.combat_delay_ms.a = 800.0;
        d.set_difficulty(BotDifficulty::Hard);
        assert_eq!(d.combat_delay_ms(Team::A), 300.0);
    }

    #[test]
    fn tiers_follow_the_official_modes() {
        assert_eq!(BotDifficulty::default().agent_profile(), "agent-easy");
        assert_eq!(BotDifficulty::for_official_mode("medium"), BotDifficulty::Medium);
        assert_eq!(BotDifficulty::for_official_mode("hard").agent_profile(), "agent-hard");
        assert_eq!(BotDifficulty::for_official_mode("ranked"), BotDifficulty::Hard);
        for mode in ["easy", "raid", "zombots", "community", ""] {
            assert_eq!(BotDifficulty::for_official_mode(mode), BotDifficulty::Easy, "{mode}");
        }
    }

    fn ctx(tick: u32) -> TraceCtx<'static> {
        TraceCtx { tick, tick_hz: 30, match_id: "m1", map: "box", now_ms: 1_000 + i64::from(tick), voided: false }
    }

    #[test]
    fn match_log_records_adaptation_and_outcome() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy).with_mode_id("easy".into());
        let human = row("h", Team::B, false, 1.0, 4.0, 0);
        let mut bot = row("bot:1", Team::A, true, 4.0, 1.0, 0);
        let roster = |bot: &ArenaPlayer, human: &ArenaPlayer| {
            let (b, h) = (bot.clone(), human.clone());
            move || vec![b.clone(), h.clone()]
        };
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 0.0, false, false, None, None);
        d.record_tick(&ctx(30), roster(&bot, &human), 0.0, 0.0, false);
        assert!(d.status().live.is_some());

        bot.spawned_at_tick = 300;
        d.on_tick(&[bot.clone(), human.clone()], 0.0, 0.0, false, false, None, None);
        d.record_tick(&ctx(300), roster(&bot, &human), 0.0, 1.0, false);
        let live = d.status().live.unwrap();
        assert_eq!(live.outcome, "live");
        assert!(live.events.iter().any(|e| matches!(e, ArenaEvent::DelayStep { after_ms, .. } if *after_ms == 68.0)));
        assert!(live.events.iter().any(|e| matches!(e, ArenaEvent::Roles { .. })));

        d.record_tick(&ctx(900), roster(&bot, &human), 1.0, 5.0, true);
        let st = d.status();
        assert!(st.live.is_none());
        let rec = &st.history[0];
        assert_eq!(rec.outcome, "B");
        assert_eq!(rec.human_result, Some("humans"));
        assert_eq!(rec.team_a.peak_delay_ms, 68.0);
        assert_eq!(rec.knobs.tier, "easy");
        assert!((rec.duration_sec - 29.0).abs() < 1e-9);

        // Intermission ticks and the next match's reset keep the history.
        d.record_tick(&ctx(950), roster(&bot, &human), 1.0, 5.0, true);
        d.reset();
        assert_eq!(d.status().history.len(), 1);
        assert_eq!(d.status().mode_id, "easy");
    }

    #[test]
    fn bot_only_matches_are_not_logged() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Easy);
        let bot = row("bot:1", Team::A, true, 0.0, 0.0, 0);
        d.record_tick(&ctx(30), || vec![bot.clone()], 0.0, 0.0, false);
        d.record_tick(&ctx(60), || vec![bot.clone()], 1.0, 0.0, true);
        assert!(d.status().history.is_empty());
    }

    #[test]
    fn a_cut_short_match_is_logged_as_interrupted() {
        let mut d = DynamicArenaDirector::new(BotDifficulty::Hard);
        let human = row("h", Team::A, false, 0.0, 0.0, 0);
        d.record_tick(&ctx(30), || vec![human.clone()], 0.0, 0.0, false);
        d.reset();
        assert_eq!(d.status().history[0].outcome, "interrupted");
    }
}
