//! Open-match lifecycle rules ported from `server-community`:
//!
//! - post-match map vote (`runtime/mapVote.ts`)
//! - AFK flag, kick countdown and hard kick (`players/Player.ts` `isAfk` /
//!   `afkKickInSeconds` / `shouldKickForAfk`, driven like `raidRuntime.afkTick`)
//! - manual team switch and voted team rebalance (`runtime/teamRebalance.ts` plus
//!   the `PlayerManager` helpers it calls)
//! - community fill-bot team balancing (`PlayerManager.rebalanceBotTeams`)
//!
//! Rules never touch transports: they return [`Out`] frames the room loop fans out.
//! Rust rooms have no parties, pool pawns or balance bot, so every rebalance
//! group is a solo human and "match players" are exactly the humans.

use crate::room::{WirePlayerMode, player_to_wire};
use doors_net::{
    ByteWriter, MapVoteOption, MapVoteStatePayload, RebalanceVoteStatePayload, TeamChangeReason,
    WireTeam, encode_auto_team_rebalance_cancel, encode_auto_team_rebalance_notice,
    encode_change_team_result, encode_team_changed, encode_team_rebalance_vote_result,
    encode_team_rebalance_vote_state,
};
use doors_sim::{EntityRole, PlayerManager, TICK_HZ, Team};
use doors_world::MapCollision;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// `AFK_TIMEOUT_MS` (`shared/sim/game.ts`).
pub const AFK_TIMEOUT_MS: f64 = 10_000.0;
/// `AFK_KICK_MS`: kick this long after the AFK flag starts.
pub const AFK_KICK_MS: f64 = 60_000.0;
/// `AUTO_REBALANCE_DELAY_MS`.
pub const AUTO_REBALANCE_DELAY_MS: u32 = 5_000;
/// `AUTO_REBALANCE_MIN_HUMAN_DIFF`.
pub const AUTO_REBALANCE_MIN_HUMAN_DIFF: usize = 2;
/// `AUTO_REBALANCE_NOTICE_MESSAGE`.
pub const AUTO_REBALANCE_NOTICE_MESSAGE: &str = "Team rebalance — you're swapping teams!";
/// `MATCH_RESTART_SECONDS`: GameOver -> next match.
pub const MATCH_RESTART_SECONDS: u8 = 30;
/// `Player.isMeaningfulInput` look epsilon (radians).
const LOOK_EPS: f64 = 0.0005;

/// One outbound reliable frame.
pub enum Out {
    All(Vec<u8>),
    To(String, Vec<u8>),
}

// ── Shared roster helpers ─────────────────────────────────────────────────────

const fn team_to_wire(t: Team) -> WireTeam {
    match t {
        Team::A => WireTeam::A,
        Team::B => WireTeam::B,
    }
}

/// `PlayerManager.humanCount` (connection-issue humans included).
pub fn human_count(pm: &PlayerManager) -> usize {
    pm.players
        .iter()
        .filter(|p| p.role == EntityRole::Human)
        .count()
}

/// `matchPlayerTeamCounts` (humans only here: no pool pawns).
pub fn human_team_counts(pm: &PlayerManager) -> (usize, usize) {
    let mut a = 0;
    let mut b = 0;
    for p in pm.players.iter().filter(|p| p.role == EntityRole::Human) {
        match p.team {
            Team::A => a += 1,
            Team::B => b += 1,
        }
    }
    (a, b)
}

/// The one temporary filler (`"bot"`) that evens an odd roster.
pub const BALANCE_BOT_ID_PREFIX: &str = "bot:balance-";

pub fn is_balance_bot(p: &doors_sim::Player) -> bool {
    p.id.starts_with(BALANCE_BOT_ID_PREFIX)
}

/// Team for `size` joining humans: the side that leaves match players (humans +
/// pool pawns with an account) closest to even, then fewer of them, then fewer total
/// players, then A. Fill bots can be moved or dropped afterwards, so they only
/// break a tie.
pub fn join_team(pm: &PlayerManager, size: usize) -> Team {
    let (mut a, mut b) = (0usize, 0usize);
    for p in pm.players.iter().filter(|p| p.is_match_player()) {
        match p.team {
            Team::A => a += 1,
            Team::B => b += 1,
        }
    }
    let (total_a, total_b) = team_counts(pm);
    let size = size.max(1);
    let key_a = ((a + size).abs_diff(b), a, total_a);
    let key_b = (a.abs_diff(b + size), b, total_b);
    if key_b < key_a { Team::B } else { Team::A }
}

/// How long a party's side is held while its other members connect
/// (`DEFAULT_OPEN_SEAT_RESERVATION_LEASE_MS`).
const PARTY_TEAM_LOCK_MS: u64 = 30_000;

/// `PlayerManager.pickTeamForJoin` and its `partyTeams` connect-window locks.
#[derive(Debug, Default)]
pub struct PartyTeams {
    /// party id -> (side, expiry in epoch ms).
    locks: HashMap<String, (Team, u64)>,
}

impl PartyTeams {
    /// A seated party member's side (disconnect grace included), else the side
    /// the party is already connecting to, else the best side for the whole party.
    pub fn pick_team(
        &mut self,
        pm: &PlayerManager,
        party_id: Option<&str>,
        party_size: Option<u32>,
        now_ms: u64,
    ) -> Team {
        self.locks.retain(|_, (_, expires_at)| now_ms < *expires_at);
        let Some(party_id) = party_id else {
            return join_team(pm, 1);
        };
        let team = pm
            .players
            .iter()
            .find(|p| p.role == EntityRole::Human && p.party_id.as_deref() == Some(party_id))
            .map(|p| p.team)
            .or_else(|| self.locks.get(party_id).map(|(team, _)| *team))
            .unwrap_or_else(|| join_team(pm, party_size.unwrap_or(1) as usize));
        self.locks
            .insert(party_id.to_owned(), (team, now_ms + PARTY_TEAM_LOCK_MS));
        team
    }
}

/// `teamCounts`: everyone but grey agents and the balance bot. Evenness is
/// judged without the balancer so adding it does not oscillate.
pub fn team_counts(pm: &PlayerManager) -> (usize, usize) {
    let mut a = 0;
    let mut b = 0;
    for p in pm
        .players
        .iter()
        .filter(|p| p.role != EntityRole::Agent && !is_balance_bot(p))
    {
        match p.team {
            Team::A => a += 1,
            Team::B => b += 1,
        }
    }
    (a, b)
}

/// `humanRebalanceSides`: `(heavy, light)` when humans differ by >= 2.
pub fn human_rebalance_sides(pm: &PlayerManager) -> Option<(Team, Team)> {
    let (a, b) = human_team_counts(pm);
    if a.abs_diff(b) < AUTO_REBALANCE_MIN_HUMAN_DIFF {
        return None;
    }
    Some(if a > b {
        (Team::A, Team::B)
    } else {
        (Team::B, Team::A)
    })
}

/// `rebalanceVotesNeeded`: smallest integer strictly above a third of humans.
pub const fn rebalance_votes_needed(humans: usize) -> usize {
    if humans == 0 { 0 } else { humans / 3 + 1 }
}

/// `rebalanceVotePasses`.
pub const fn rebalance_vote_passes(votes: usize, humans: usize) -> bool {
    humans > 0 && votes * 3 > humans
}

/// `PlayerManager.playerRating`.
fn player_rating(kills: i32, score: i32, deaths: i32) -> i32 {
    score + (kills - deaths).max(0)
}

/// Respawn `pid` on `team` at a random corner spawn (`player.respawn(spawnFor(team))`).
pub fn move_to_team(pm: &mut PlayerManager, pid: &str, team: Team, tick: u32) -> bool {
    if pm.get_player(pid).is_none() {
        return false;
    }
    let side = match team {
        Team::A => pm.collision.map.team_a,
        Team::B => pm.collision.map.team_b,
    };
    let pose = pm.collision.random_spawn_with_rng(side, &mut pm.rng.spawn);
    let Some(p) = pm.get_player_mut(pid) else {
        return false;
    };
    p.team = team;
    p.reset_for_spawn(pose.x, pose.z, pose.yaw, tick);
    true
}

pub(crate) fn team_changed_frame(
    pm: &PlayerManager,
    pid: &str,
    reason: TeamChangeReason,
    tick: u32,
) -> Option<Vec<u8>> {
    let p = pm.get_player(pid)?;
    let wire = player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map);
    let mut w = ByteWriter::with_capacity(256);
    encode_team_changed(&mut w, pid, team_to_wire(p.team), reason, &wire);
    Some(w.into_vec())
}

/// `PlayerManager.rebalanceBotTeams`: move fill bots heavy -> light until the
/// totals differ by at most one. Emits a `TeamChanged` (no reason) per move.
pub fn rebalance_bot_teams(pm: &mut PlayerManager, tick: u32, out: &mut Vec<Out>) {
    let max_moves = pm
        .players
        .iter()
        .filter(|p| p.role == EntityRole::Bot)
        .count();
    for _ in 0..max_moves {
        let (a, b) = team_counts(pm);
        if a.abs_diff(b) <= 1 {
            break;
        }
        let (heavy, light) = if a > b {
            (Team::A, Team::B)
        } else {
            (Team::B, Team::A)
        };
        // Highest id first, like TS `p.id > bot.id`. Pool pawns with an
        // account count as real players and are never moved.
        let Some(bot_id) = pm
            .players
            .iter()
            .filter(|p| {
                p.role == EntityRole::Bot
                    && p.team == heavy
                    && !p.is_match_player()
                    && !is_balance_bot(p)
            })
            .map(|p| p.id.clone())
            .max()
        else {
            break;
        };
        move_to_team(pm, &bot_id, light, tick);
        if let Some(f) = team_changed_frame(pm, &bot_id, TeamChangeReason::None, tick) {
            out.push(Out::All(f));
        }
    }
}

// ── Map vote ─────────────────────────────────────────────────────────────────

/// One preloaded map a room can rotate to (`MapCatalogEntry`).
#[derive(Clone)]
pub struct RoomMap {
    pub name: String,
    pub revision: String,
    pub collision: Arc<MapCollision>,
}

impl std::fmt::Debug for RoomMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoomMap")
            .field("name", &self.name)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

/// `MapVote.findEntry` (case-insensitive name; our stem is the name).
pub fn find_map<'a>(catalog: &'a [RoomMap], query: &str) -> Option<&'a RoomMap> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    catalog.iter().find(|m| m.name.to_lowercase() == q)
}

/// `MapVote.state`.
pub fn map_vote_state(
    catalog: &[RoomMap],
    ballots: &HashMap<String, String>,
) -> MapVoteStatePayload {
    MapVoteStatePayload {
        options: catalog
            .iter()
            .map(|m| MapVoteOption {
                name: m.name.clone(),
                votes: ballots.values().filter(|v| **v == m.name).count().min(255) as u8,
            })
            .collect(),
        voter_count: ballots.len().min(255) as u8,
    }
}

/// `MapVote.resolveWinner`: most votes wins, ties random; no votes -> random map.
pub fn resolve_map_winner<'a>(
    catalog: &'a [RoomMap],
    ballots: &HashMap<String, String>,
    random: &mut impl FnMut() -> f64,
) -> Option<&'a RoomMap> {
    if catalog.is_empty() {
        return None;
    }
    let pick = |n: usize, r: f64| ((r * n as f64) as usize).min(n - 1);
    if ballots.is_empty() {
        return catalog.get(pick(catalog.len(), random()));
    }
    let count = |name: &str| ballots.values().filter(|v| v.as_str() == name).count();
    let best = catalog.iter().map(|m| count(&m.name)).max().unwrap_or(0);
    let leaders: Vec<&RoomMap> = catalog.iter().filter(|m| count(&m.name) == best).collect();
    match leaders.len() {
        0 => None,
        1 => Some(leaders[0]),
        n => Some(leaders[pick(n, random())]),
    }
}

// ── AFK ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct AfkEntry {
    last_activity_ms: f64,
    /// Frozen pre-death AFK status (`afkWhileDead`); `None` while alive.
    afk_while_dead: Option<bool>,
    was_alive: bool,
}

/// Non-sim AFK bookkeeping for humans, keyed by roster id. Wall-clock based like
/// TS; never feeds the sim.
#[derive(Default)]
pub struct AfkTracker {
    entries: HashMap<String, AfkEntry>,
}

impl AfkTracker {
    pub fn add(&mut self, pid: &str, now_ms: f64, alive: bool) {
        self.entries.insert(
            pid.to_owned(),
            AfkEntry {
                last_activity_ms: now_ms,
                afk_while_dead: None,
                was_alive: alive,
            },
        );
    }

    pub fn remove(&mut self, pid: &str) {
        self.entries.remove(pid);
    }

    /// `Player.touchActivity`.
    pub fn touch(&mut self, pid: &str, now_ms: f64) {
        if let Some(e) = self.entries.get_mut(pid) {
            e.last_activity_ms = now_ms;
            if !e.was_alive && e.afk_while_dead.is_some() {
                e.afk_while_dead = Some(false);
            }
        }
    }

    /// New match: "fresh AFK clock so sitting through endgame does not carry into kick".
    pub fn touch_all(&mut self, now_ms: f64) {
        let ids: Vec<String> = self.entries.keys().cloned().collect();
        for id in ids {
            self.touch(&id, now_ms);
        }
    }

    fn entry_is_afk(e: &AfkEntry, alive: bool, connection_issue: bool, now_ms: f64) -> bool {
        if connection_issue {
            return false;
        }
        if !alive && let Some(frozen) = e.afk_while_dead {
            return frozen;
        }
        now_ms - e.last_activity_ms >= AFK_TIMEOUT_MS
    }

    /// Per tick: track death / respawn transitions, publish `afk` / `afkKickIn`
    /// on each human, and return the humans due a hard kick (only while the
    /// match is not over, like `raidRuntime.afkTick`).
    pub fn update(&mut self, pm: &mut PlayerManager, now_ms: f64) -> Vec<String> {
        let kicks_enabled = !pm.match_over;
        let mut kicks = Vec::new();
        for p in pm
            .players
            .iter_mut()
            .filter(|p| p.role == EntityRole::Human)
        {
            let Some(e) = self.entries.get_mut(&p.id) else {
                continue;
            };
            if e.was_alive && !p.alive {
                // `becomeDead`: freeze AFK status before flipping alive.
                e.afk_while_dead = Some(Self::entry_is_afk(e, true, p.connection_issue, now_ms));
            } else if !e.was_alive && p.alive {
                // `respawn`: refresh a stale clock unless they were AFK at death.
                if e.afk_while_dead == Some(false) {
                    e.last_activity_ms = now_ms;
                }
                e.afk_while_dead = None;
            }
            e.was_alive = p.alive;

            let afk = Self::entry_is_afk(e, p.alive, p.connection_issue, now_ms);
            p.afk = afk;
            p.afk_kick_in = if afk {
                let started = e.last_activity_ms + AFK_TIMEOUT_MS;
                let remaining = AFK_KICK_MS - (now_ms - started);
                Some((remaining / 1000.0).ceil().clamp(0.0, 255.0) as u8)
            } else {
                None
            };
            if kicks_enabled
                && afk
                && !p.connection_issue
                && now_ms - (e.last_activity_ms + AFK_TIMEOUT_MS) >= AFK_KICK_MS
            {
                kicks.push(p.id.clone());
            }
        }
        kicks
    }
}

/// `Player.isMeaningfulInput`. TS compares look with the signed wrapped
/// `angleDelta(input.yaw, yaw) > eps`; kept exactly for parity.
pub fn is_meaningful_input(keys: u8, yaw: f64, pitch: f64, cur_yaw: f64, cur_pitch: f64) -> bool {
    if keys != 0 {
        return true;
    }
    let mut d = yaw - cur_yaw;
    while d > std::f64::consts::PI {
        d -= std::f64::consts::TAU;
    }
    while d < -std::f64::consts::PI {
        d += std::f64::consts::TAU;
    }
    d > LOOK_EPS || (pitch - cur_pitch).abs() > LOOK_EPS
}

// ── Team switch + voted rebalance ───────────────────────────────────────────────

/// Room flavour for the open-match-only rules.
#[derive(Clone, Copy)]
pub struct MatchRules {
    pub ranked: bool,
    pub raid: bool,
    /// Desired humans + bots fill target (0 = no bot fill).
    pub autofill_bots: usize,
}

struct PendingRebalance {
    player_ids: Vec<String>,
    fire_at_tick: u32,
}

/// `runtime/teamRebalance.ts`.
#[derive(Default)]
pub struct TeamRebalance {
    votes: HashSet<String>,
    pending: Option<PendingRebalance>,
}

fn is_live(pm: &PlayerManager) -> bool {
    !pm.match_over
}

impl TeamRebalance {
    pub fn has_vote(&self, pid: &str) -> bool {
        self.votes.contains(pid)
    }

    /// `voteStateFor` (Welcome trailer).
    pub fn vote_state_for(&self, pm: &PlayerManager, pid: &str) -> RebalanceVoteStatePayload {
        let mut s = self.vote_state(pm);
        s.you_voted = self.votes.contains(pid);
        s
    }

    /// `handleChangeTeam` + `PlayerManager.canChangeTeam` / `changeTeam`.
    /// Returns frames; the caller re-runs bot fill afterwards (`reconcileBots`).
    pub fn handle_change_team(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        pid: &str,
        target: Option<WireTeam>,
        tick: u32,
        out: &mut Vec<Out>,
    ) -> bool {
        let reject = |out: &mut Vec<Out>, msg: &str| {
            let mut w = ByteWriter::with_capacity(96);
            encode_change_team_result(&mut w, false, None, Some(msg));
            out.push(Out::To(pid.to_owned(), w.into_vec()));
            false
        };
        if rules.ranked || rules.raid {
            return reject(
                out,
                if rules.raid {
                    "Team switching is disabled in raids."
                } else {
                    "Team switching is only available in open matches."
                },
            );
        }
        let Some(p) = pm.get_player(pid).filter(|p| p.role == EntityRole::Human) else {
            return reject(out, "Not in match.");
        };
        if p.connection_issue {
            return reject(out, "Reconnect before changing teams.");
        }
        let from = p.team;
        let to = match target {
            Some(WireTeam::A) => Team::A,
            Some(WireTeam::B) => Team::B,
            None => from.opposite(),
        };
        if to == from {
            return reject(out, "Already on that team.");
        }
        let (a, b) = team_counts(pm);
        let (from_count, to_count) = match from {
            Team::A => (a, b),
            Team::B => (b, a),
        };
        let fill_regime = rules.autofill_bots > 0 && human_count(pm) < rules.autofill_bots;
        if to_count >= from_count && !fill_regime {
            return reject(
                out,
                if to_count > from_count {
                    "Join the smaller team, or wait until bots can rebalance."
                } else {
                    "Teams are even — only the smaller team can be joined when full of humans."
                },
            );
        }

        move_to_team(pm, pid, to, tick);
        if self
            .pending
            .as_ref()
            .is_some_and(|r| r.player_ids.iter().any(|i| i == pid))
        {
            self.cancel(pm, Some("manual_switch"), out);
        }
        if let Some(f) = team_changed_frame(pm, pid, TeamChangeReason::Manual, tick) {
            out.push(Out::All(f));
        }
        rebalance_bot_teams(pm, tick, out);
        let mut w = ByteWriter::with_capacity(32);
        encode_change_team_result(&mut w, true, Some(team_to_wire(to)), None);
        out.push(Out::To(pid.to_owned(), w.into_vec()));
        true
    }

    /// `handleVote`.
    pub fn handle_vote(
        &mut self,
        pm: &PlayerManager,
        rules: MatchRules,
        pid: &str,
        want_vote: bool,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        let result = |out: &mut Vec<Out>, ok: bool, voted: bool, err: Option<&str>| {
            let mut w = ByteWriter::with_capacity(96);
            encode_team_rebalance_vote_result(&mut w, ok, voted, err);
            out.push(Out::To(pid.to_owned(), w.into_vec()));
        };
        if rules.ranked {
            return result(
                out,
                false,
                false,
                Some("Team rebalance voting is only available in open matches."),
            );
        }
        if !is_live(pm) {
            return result(
                out,
                false,
                false,
                Some("Team rebalance is only available mid-match."),
            );
        }
        let Some(p) = pm.get_player(pid).filter(|p| p.role == EntityRole::Human) else {
            return result(out, false, false, Some("Not in match."));
        };
        if p.connection_issue {
            return result(out, false, false, Some("Reconnect before voting."));
        }
        self.prune(pm);
        if !want_vote {
            self.votes.remove(pid);
            self.broadcast_vote_state(pm, rules, out);
            return result(out, true, false, None);
        }
        if human_rebalance_sides(pm).is_none() && self.pending.is_none() {
            let voted = self.votes.contains(pid);
            return result(
                out,
                false,
                voted,
                Some("Teams don't need rebalancing right now."),
            );
        }
        self.votes.insert(pid.to_owned());
        self.broadcast_vote_state(pm, rules, out);
        self.maybe_schedule(pm, rules, tick, out);
        result(out, true, true, None);
    }

    /// `syncAfterRosterChange`: after join / leave / manual switch.
    pub fn sync_after_roster_change(
        &mut self,
        pm: &PlayerManager,
        rules: MatchRules,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        if rules.ranked {
            return;
        }
        self.prune(pm);
        if !is_live(pm) || human_rebalance_sides(pm).is_none() {
            self.cancel(pm, Some("balanced"), out);
            self.clear_votes(pm, rules, out);
            return;
        }
        self.broadcast_vote_state(pm, rules, out);
        if !rebalance_vote_passes(self.votes.len(), human_count(pm)) {
            self.cancel(pm, Some("votes_dropped"), out);
            return;
        }
        self.maybe_schedule(pm, rules, tick, out);
    }

    /// `forgetSilently`: a leaver's ballot and any pending group it was in, no packets.
    pub fn forget_silently(&mut self, pid: &str) {
        if self
            .pending
            .as_ref()
            .is_some_and(|r| r.player_ids.iter().any(|i| i == pid))
        {
            self.pending = None;
        }
        self.votes.remove(pid);
    }

    /// `onMatchOver`.
    pub fn on_match_over(&mut self, pm: &PlayerManager, rules: MatchRules, out: &mut Vec<Out>) {
        self.cancel(pm, Some("match_over"), out);
        self.clear_votes(pm, rules, out);
    }

    /// New match: ballots are match-scoped.
    pub fn reset(&mut self) {
        self.votes.clear();
        self.pending = None;
    }

    fn cancel(&mut self, pm: &PlayerManager, reason: Option<&str>, out: &mut Vec<Out>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        for id in pending.player_ids {
            if pm.get_player(&id).is_some_and(|p| !p.connection_issue) {
                let mut w = ByteWriter::with_capacity(32);
                encode_auto_team_rebalance_cancel(&mut w, reason);
                out.push(Out::To(id, w.into_vec()));
            }
        }
    }

    fn clear_votes(&mut self, pm: &PlayerManager, rules: MatchRules, out: &mut Vec<Out>) {
        if self.votes.is_empty() {
            return;
        }
        self.votes.clear();
        self.broadcast_vote_state(pm, rules, out);
    }

    /// `tick`: fire or cancel the pending swap.
    pub fn tick(
        &mut self,
        pm: &mut PlayerManager,
        rules: MatchRules,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        let Some((player_ids, fire_at_tick)) = self
            .pending
            .as_ref()
            .map(|p| (p.player_ids.clone(), p.fire_at_tick))
        else {
            return;
        };
        if rules.ranked || !is_live(pm) {
            self.cancel(pm, Some("not_live"), out);
            self.clear_votes(pm, rules, out);
            return;
        }
        self.prune(pm);
        if !rebalance_vote_passes(self.votes.len(), human_count(pm)) {
            self.cancel(pm, Some("votes_dropped"), out);
            return;
        }
        let gone = player_ids.iter().any(|id| {
            pm.get_player(id)
                .is_none_or(|p| p.role != EntityRole::Human || p.connection_issue)
        });
        if gone {
            self.cancel(pm, Some("victim_gone"), out);
            self.maybe_schedule(pm, rules, tick, out);
            return;
        }
        let sides = human_rebalance_sides(pm);
        let all_on_heavy = sides.is_some_and(|(heavy, _)| {
            player_ids
                .iter()
                .all(|id| pm.get_player(id).is_some_and(|p| p.team == heavy))
        });
        let Some((_, light)) = sides.filter(|_| all_on_heavy) else {
            self.cancel(pm, Some("balanced"), out);
            if sides.is_none() {
                self.clear_votes(pm, rules, out);
            } else {
                self.maybe_schedule(pm, rules, tick, out);
            }
            return;
        };
        if tick < fire_at_tick {
            return;
        }

        self.pending = None;
        for id in &player_ids {
            move_to_team(pm, id, light, tick);
            if let Some(f) = team_changed_frame(pm, id, TeamChangeReason::AutoRebalance, tick) {
                out.push(Out::All(f));
            }
        }
        rebalance_bot_teams(pm, tick, out);
        if human_rebalance_sides(pm).is_none() {
            self.clear_votes(pm, rules, out);
            return;
        }
        self.maybe_schedule(pm, rules, tick, out);
    }

    fn vote_state(&self, pm: &PlayerManager) -> RebalanceVoteStatePayload {
        let humans = human_count(pm);
        let votes = self
            .votes
            .iter()
            .filter(|id| {
                pm.get_player(id)
                    .is_some_and(|p| p.role == EntityRole::Human)
            })
            .count();
        RebalanceVoteStatePayload {
            votes: votes.min(255) as u8,
            needed: rebalance_votes_needed(humans).min(255) as u8,
            humans: humans.min(255) as u8,
            needed_by_balance: human_rebalance_sides(pm).is_some(),
            you_voted: false,
        }
    }

    fn broadcast_vote_state(&mut self, pm: &PlayerManager, rules: MatchRules, out: &mut Vec<Out>) {
        if rules.ranked {
            return;
        }
        self.prune(pm);
        let state = self.vote_state(pm);
        let mut w = ByteWriter::with_capacity(16);
        encode_team_rebalance_vote_state(&mut w, &state);
        out.push(Out::All(w.into_vec()));
    }

    fn prune(&mut self, pm: &PlayerManager) {
        self.votes.retain(|id| {
            pm.get_player(id)
                .is_some_and(|p| p.role == EntityRole::Human)
        });
    }

    /// `maybeSchedule`: after a passing vote, pick a solo or a whole party on
    /// the heavy side (`pickGroupForRebalance`) and notify them.
    fn maybe_schedule(
        &mut self,
        pm: &PlayerManager,
        rules: MatchRules,
        tick: u32,
        out: &mut Vec<Out>,
    ) {
        if rules.ranked || !is_live(pm) || self.pending.is_some() {
            return;
        }
        self.prune(pm);
        if !rebalance_vote_passes(self.votes.len(), human_count(pm)) {
            return;
        }
        let Some((heavy, light)) = human_rebalance_sides(pm) else {
            self.clear_votes(pm, rules, out);
            return;
        };
        let Some(group) = pick_group_for_rebalance(pm, heavy) else {
            self.clear_votes(pm, rules, out);
            return;
        };
        self.pending = Some(PendingRebalance {
            player_ids: group.clone(),
            fire_at_tick: tick.saturating_add(AUTO_REBALANCE_DELAY_MS * TICK_HZ / 1000),
        });
        let mut w = ByteWriter::with_capacity(96);
        encode_auto_team_rebalance_notice(
            &mut w,
            AUTO_REBALANCE_DELAY_MS,
            team_to_wire(heavy),
            team_to_wire(light),
            AUTO_REBALANCE_NOTICE_MESSAGE,
        );
        let frame = w.into_vec();
        out.extend(group.into_iter().map(|id| Out::To(id, frame.clone())));
    }
}

/// `pickGroupForRebalance`: a solo, or a whole party, on the heavy side whose
/// move improves |A-B|. A party is never split. Prefers the smaller group, then
/// its worst member (AFK, then lowest rating), then id.
fn pick_group_for_rebalance(pm: &PlayerManager, heavy: Team) -> Option<Vec<String>> {
    let (a, b) = human_team_counts(pm);
    let (from, to) = match heavy {
        Team::A => (a, b),
        Team::B => (b, a),
    };
    let mut groups: BTreeMap<&str, Vec<&doors_sim::Player>> = BTreeMap::new();
    for p in pm
        .players
        .iter()
        .filter(|p| p.role == EntityRole::Human && p.team == heavy && !p.connection_issue)
    {
        let key = p.party_id.as_deref().unwrap_or(&p.id);
        groups.entry(key).or_default().push(p);
    }
    groups
        .into_values()
        .filter(|members| {
            let size = members.len();
            from.checked_sub(size)
                .is_some_and(|left| left.abs_diff(to + size) < from.abs_diff(to))
        })
        .min_by_key(|members| {
            let worst = members
                .iter()
                .map(|p| (!p.afk, player_rating(p.kills, p.score, p.deaths)))
                .min();
            (members.len(), worst)
        })
        .map(|members| members.iter().map(|p| p.id.clone()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use doors_world::{DoorsMap, WindowBody};

    fn courtyard() -> Arc<MapCollision> {
        let path = doors_test_assets::map("arena/Courtyard");
        let map = DoorsMap::from_json_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        Arc::new(MapCollision::new(map, WindowBody::Human))
    }

    fn room_map(name: &str, col: &Arc<MapCollision>) -> RoomMap {
        RoomMap {
            name: name.to_owned(),
            revision: String::new(),
            collision: Arc::clone(col),
        }
    }

    #[test]
    fn afk_flag_countdown_and_kick_follow_ts_timings() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 0);
        let mut afk = AfkTracker::default();
        afk.add("h", 0.0, true);

        assert!(afk.update(&mut pm, 9_999.0).is_empty());
        assert!(!pm.get_player("h").unwrap().afk);

        assert!(afk.update(&mut pm, 10_000.0).is_empty());
        let p = pm.get_player("h").unwrap();
        assert!(p.afk);
        assert_eq!(p.afk_kick_in, Some(60));

        assert!(afk.update(&mut pm, 69_999.0).is_empty());
        assert_eq!(pm.get_player("h").unwrap().afk_kick_in, Some(1));
        assert_eq!(afk.update(&mut pm, 70_000.0), vec!["h".to_owned()]);

        // Activity clears the flag and restarts the clock.
        afk.touch("h", 70_000.0);
        assert!(afk.update(&mut pm, 75_000.0).is_empty());
        assert!(!pm.get_player("h").unwrap().afk);

        // Never kicked during intermission.
        pm.match_over = true;
        assert!(afk.update(&mut pm, 500_000.0).is_empty());
        assert!(pm.get_player("h").unwrap().afk);
    }

    #[test]
    fn afk_status_freezes_while_dead_and_refreshes_on_respawn() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 0);
        let mut afk = AfkTracker::default();
        afk.add("h", 0.0, true);

        // Dies while active: a long closed-door wait never flips AFK.
        pm.get_player_mut("h").unwrap().alive = false;
        afk.update(&mut pm, 5_000.0);
        assert!(afk.update(&mut pm, 60_000.0).is_empty());
        assert!(!pm.get_player("h").unwrap().afk);

        // Respawn refreshes the stale clock.
        pm.get_player_mut("h").unwrap().alive = true;
        afk.update(&mut pm, 61_000.0);
        assert!(!pm.get_player("h").unwrap().afk);
        afk.update(&mut pm, 71_000.0);
        assert!(pm.get_player("h").unwrap().afk);
    }

    #[test]
    fn connection_issue_players_are_never_afk() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        pm.add_player("h".into(), "H".into(), Team::A, EntityRole::Human, 0);
        pm.get_player_mut("h").unwrap().connection_issue = true;
        let mut afk = AfkTracker::default();
        afk.add("h", 0.0, true);
        assert!(afk.update(&mut pm, 1_000_000.0).is_empty());
        assert!(!pm.get_player("h").unwrap().afk);
    }

    #[test]
    fn map_winner_most_votes_then_random_tie_then_random_map() {
        let col = courtyard();
        let catalog = vec![
            room_map("A", &col),
            room_map("B", &col),
            room_map("C", &col),
        ];
        let mut ballots = HashMap::new();
        let mut r = || 0.99;
        // No votes -> random catalog map.
        assert_eq!(
            resolve_map_winner(&catalog, &ballots, &mut r).unwrap().name,
            "C"
        );
        ballots.insert("p1".to_owned(), "B".to_owned());
        assert_eq!(
            resolve_map_winner(&catalog, &ballots, &mut r).unwrap().name,
            "B"
        );
        ballots.insert("p2".to_owned(), "A".to_owned());
        // Tie A/B (catalog order) broken by the random draw.
        let mut low = || 0.0;
        assert_eq!(
            resolve_map_winner(&catalog, &ballots, &mut low)
                .unwrap()
                .name,
            "A"
        );
        assert_eq!(
            resolve_map_winner(&catalog, &ballots, &mut r).unwrap().name,
            "B"
        );
        let state = map_vote_state(&catalog, &ballots);
        assert_eq!(state.voter_count, 2);
        assert_eq!(
            state.options.iter().map(|o| o.votes).collect::<Vec<_>>(),
            vec![1, 1, 0]
        );
        assert_eq!(find_map(&catalog, " b ").unwrap().name, "B");
        assert!(find_map(&catalog, "nope").is_none());
    }

    fn human(pm: &mut PlayerManager, id: &str, team: Team, party: Option<&str>) {
        let p = pm
            .add_player(id.into(), id.into(), team, EntityRole::Human, 0)
            .unwrap();
        p.party_id = party.map(str::to_owned);
    }

    #[test]
    fn party_members_join_the_same_side() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        let mut parties = PartyTeams::default();
        human(&mut pm, "s1", Team::A, None);
        let first = parties.pick_team(&pm, Some("p"), Some(3), 0);
        assert_eq!(first, Team::B, "the whole party goes opposite the solo");
        human(&mut pm, "m1", first, Some("p"));
        // B is now level with A, and then heavier: members still follow.
        assert_eq!(parties.pick_team(&pm, Some("p"), Some(3), 1), Team::B);
        human(&mut pm, "m2", Team::B, Some("p"));
        assert_eq!(parties.pick_team(&pm, Some("p"), Some(3), 60_000), Team::B);
        // A solo takes the light side.
        assert_eq!(parties.pick_team(&pm, None, None, 60_000), Team::A);
    }

    #[test]
    fn party_side_is_held_while_nobody_is_seated_then_expires() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        let mut parties = PartyTeams::default();
        assert_eq!(parties.pick_team(&pm, Some("p"), Some(2), 0), Team::A);
        human(&mut pm, "s1", Team::A, None);
        assert_eq!(parties.pick_team(&pm, Some("p"), Some(2), 29_999), Team::A);
        assert_eq!(parties.pick_team(&pm, Some("p"), Some(2), 60_000), Team::B);
    }

    #[test]
    fn rebalance_never_splits_a_party() {
        let mut pm = PlayerManager::new(courtyard(), 1);
        for id in ["m1", "m2"] {
            human(&mut pm, id, Team::A, Some("p"));
        }
        human(&mut pm, "s1", Team::A, None);
        human(&mut pm, "s2", Team::A, None);
        // A solo goes before the party, even with a worse-rated party member.
        pm.get_player_mut("m1").unwrap().deaths = 5;
        pm.get_player_mut("s1").unwrap().score = 100;
        assert_eq!(pick_group_for_rebalance(&pm, Team::A).unwrap(), ["s2"]);
        // Only the party can move: both members or nobody.
        pm.remove_player("s1");
        pm.remove_player("s2");
        human(&mut pm, "m3", Team::A, Some("p"));
        assert_eq!(pick_group_for_rebalance(&pm, Team::A), None, "3v0 -> 0v3");
        pm.remove_player("m3");
        human(&mut pm, "x", Team::A, Some("q"));
        human(&mut pm, "y", Team::A, Some("q"));
        assert_eq!(pick_group_for_rebalance(&pm, Team::A).unwrap(), ["m1", "m2"]);
    }

    #[test]
    fn vote_threshold_matches_ts() {
        assert_eq!(rebalance_votes_needed(0), 0);
        assert_eq!(rebalance_votes_needed(1), 1);
        assert_eq!(rebalance_votes_needed(3), 2);
        assert_eq!(rebalance_votes_needed(6), 3);
        assert!(!rebalance_vote_passes(1, 3));
        assert!(rebalance_vote_passes(2, 3));
        assert!(!rebalance_vote_passes(2, 6));
        assert!(rebalance_vote_passes(3, 6));
    }

    #[test]
    fn meaningful_input_mirrors_ts_signed_look_delta() {
        assert!(is_meaningful_input(1, 0.0, 0.0, 0.0, 0.0));
        assert!(!is_meaningful_input(0, 0.0002, 0.0, 0.0, 0.0));
        assert!(is_meaningful_input(0, 0.01, 0.0, 0.0, 0.0));
        // TS `angleDelta(...) > eps` only counts a positive wrapped delta.
        assert!(!is_meaningful_input(0, -0.01, 0.0, 0.0, 0.0));
        assert!(is_meaningful_input(0, 0.0, -0.01, 0.0, 0.0));
    }
}
