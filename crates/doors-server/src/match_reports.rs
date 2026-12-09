//! Match, abandon, heatmap, and open-reservation reports to authority.
//!
//! Port of `server-community/runtime/matchReports.ts`.
//! Pure builders produce wire bodies and dedup keys; `AuthorityReporter` owns
//! the dedup keys and non-blocking submission/polling on the 60 Hz room thread.

use crate::authority::{
    AuthorityAdapter, HeatmapIngestBody, HeatmapReportResponse, MatchOutcome, MatchPlayerResult,
    MatchReportBody, MatchReportPlayer, MatchReportPlayerRef, MatchReportResponse,
    OpenReservationAckBody, OpenReservationAckStatus, match_report_progress_row,
};
use doors_net::{GameOverPayload, GameOverWinner, MatchProgressionPayload};
use doors_sim::Team;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::oneshot;

/// Itest/loadlab user ids are minted as `itest_<label>_<suffix>`.
pub const SYNTHETIC_USER_ID_PREFIX: &str = "itest_";

pub fn is_synthetic_user_id(user_id: &str) -> bool {
    user_id.starts_with(SYNTHETIC_USER_ID_PREFIX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchReportSkipReason {
    Void,
    AuthorityDisabled,
    NoAccounts,
}

/// One game-over roster row, already resolved and AFK-sampled.
#[derive(Debug, Clone)]
pub struct MatchReportActor {
    pub id: String,
    pub account_user_id: Option<String>,
    pub name: String,
    pub team: Team,
    pub kills: u32,
    pub deaths: u32,
    pub score: i64,
    pub is_bot: bool,
    pub pool_account: bool,
    pub synthetic: bool,
    pub afk: bool,
}

/// Account-linked raider kept after they leave, for side credit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaidCreditRow {
    pub clerk_user_id: String,
    pub username: String,
    pub team: Team,
    pub kills: u32,
    pub deaths: u32,
    pub score: i64,
}

#[derive(Debug, Clone)]
pub struct RaidReportContext {
    pub human_team: Team,
    pub raid_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct ParticipationSnapshot {
    pub match_duration_ms: u64,
    pub live_started_at_ms: Option<i64>,
    pub by_player_id: HashMap<String, u64>,
}

#[derive(Debug, Clone)]
pub struct MatchReportBuildInput {
    pub ranked: bool,
    pub authority_enabled: bool,
    /// Live match was already voided by abandon. Do not also score it.
    pub voided: bool,
    pub winner: GameOverWinner,
    pub score_a: i64,
    pub score_b: i64,
    pub actors: Vec<MatchReportActor>,
    pub participation: ParticipationSnapshot,
    pub ended_at_ms: i64,
    pub raid: Option<RaidReportContext>,
    pub raid_credits: Vec<RaidCreditRow>,
    pub raid_prize_ineligible: HashSet<String>,
    pub runtime_match_id: String,
    pub server_id: String,
    pub mode_id: Option<String>,
    pub map_name: String,
    pub zombots_wave_reached: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltMatchReport {
    pub body: MatchReportBody,
    pub report_players: Vec<MatchReportPlayer>,
    pub key: String,
}

fn team_str(team: Team) -> &'static str {
    match team {
        Team::A => "A",
        Team::B => "B",
    }
}

fn winner_str(winner: GameOverWinner) -> &'static str {
    match winner {
        GameOverWinner::A => "A",
        GameOverWinner::B => "B",
        GameOverWinner::Draw => "draw",
    }
}

fn winner_of_team(team: Team) -> GameOverWinner {
    match team {
        Team::A => GameOverWinner::A,
        Team::B => GameOverWinner::B,
    }
}

fn outcome_str(outcome: MatchOutcome) -> &'static str {
    match outcome {
        MatchOutcome::Scored => "scored",
        MatchOutcome::Unranked => "unranked",
        MatchOutcome::NoScore => "no_score",
        MatchOutcome::Cancelled => "cancelled",
    }
}

/// Scored or unranked end report. Raid side credit, the AFK-at-buzzer
/// prize rule, and pawn rows (only beside a human account) live here.
pub fn build_match_report(
    input: MatchReportBuildInput,
) -> Result<BuiltMatchReport, MatchReportSkipReason> {
    if input.voided {
        return Err(MatchReportSkipReason::Void);
    }
    if !input.authority_enabled {
        return Err(MatchReportSkipReason::AuthorityDisabled);
    }

    let match_duration_ms = input.participation.match_duration_ms.max(1) as f64;
    let raid_human_team = input.raid.as_ref().map(|r| r.human_team);
    let raid_won = raid_human_team.is_some_and(|t| input.winner == winner_of_team(t));

    let mut report_players: Vec<MatchReportPlayer> = Vec::new();
    let mut pawn_players: Vec<MatchReportPlayer> = Vec::new();

    for p in &input.actors {
        let Some(acct) = p
            .account_user_id
            .as_deref()
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let result = if raid_human_team.is_some() {
            if raid_won && !p.afk {
                MatchPlayerResult::Win
            } else {
                MatchPlayerResult::Loss
            }
        } else if input.winner == GameOverWinner::Draw {
            MatchPlayerResult::Draw
        } else if input.winner == winner_of_team(p.team) {
            MatchPlayerResult::Win
        } else {
            MatchPlayerResult::Loss
        };

        let active_ms = input
            .participation
            .by_player_id
            .get(&p.id)
            .copied()
            .unwrap_or(0) as f64;
        let factor = if p.is_bot {
            1.0
        } else {
            (active_ms / match_duration_ms).clamp(0.0, 1.0)
        };

        let mut entry = MatchReportPlayer {
            clerk_user_id: Some(acct.to_owned()),
            username: Some(p.name.clone()),
            player_id: None,
            team: Some(team_str(p.team).to_owned()),
            kills: Some(p.kills),
            deaths: Some(p.deaths),
            score: Some(p.score),
            result: Some(result),
            mmr_delta: None,
            xp_earned: None,
            coins_earned: None,
            participation: Some(factor),
            synthetic: p.synthetic.then_some(true),
            pawn: None,
        };

        if p.is_bot {
            if !input.ranked && p.pool_account {
                entry.pawn = Some(true);
                pawn_players.push(entry);
            }
            continue;
        }
        report_players.push(entry);
    }

    if raid_human_team.is_some() {
        let seen: HashSet<String> = report_players
            .iter()
            .filter_map(|row| row.clerk_user_id.clone())
            .collect();
        for credit in &input.raid_credits {
            if seen.contains(&credit.clerk_user_id) {
                continue;
            }
            if input.raid_prize_ineligible.contains(&credit.clerk_user_id) {
                continue;
            }
            report_players.push(MatchReportPlayer {
                clerk_user_id: Some(credit.clerk_user_id.clone()),
                username: Some(credit.username.clone()),
                player_id: None,
                team: Some(team_str(credit.team).to_owned()),
                kills: Some(credit.kills),
                deaths: Some(credit.deaths),
                score: Some(credit.score),
                result: Some(if raid_won {
                    MatchPlayerResult::Win
                } else {
                    MatchPlayerResult::Loss
                }),
                mmr_delta: None,
                xp_earned: None,
                coins_earned: None,
                participation: Some(1.0),
                synthetic: is_synthetic_user_id(&credit.clerk_user_id).then_some(true),
                pawn: None,
            });
        }
    }

    if report_players.is_empty() {
        return Err(MatchReportSkipReason::NoAccounts);
    }
    report_players.extend(pawn_players);

    let outcome = if input.ranked {
        MatchOutcome::Scored
    } else {
        MatchOutcome::Unranked
    };

    let mut sorted_ids: Vec<&str> = report_players
        .iter()
        .map(|p| p.clerk_user_id.as_deref().unwrap_or(""))
        .collect();
    sorted_ids.sort_unstable();

    let mut key_parts = vec![
        outcome_str(outcome).to_owned(),
        winner_str(input.winner).to_owned(),
        input.score_a.to_string(),
        input.score_b.to_string(),
    ];
    key_parts.extend(sorted_ids.into_iter().map(str::to_owned));
    let key = key_parts.join("|");

    let started_at = input
        .participation
        .live_started_at_ms
        .map(epoch_ms_to_iso8601_utc);
    let ended_at = Some(epoch_ms_to_iso8601_utc(input.ended_at_ms));

    let body = MatchReportBody {
        host_id: None,
        runtime_id: None,
        runtime_match_id: Some(input.runtime_match_id),
        server_id: input.server_id,
        mode_id: input.mode_id.filter(|m| !m.is_empty()),
        raid_id: input.raid.map(|r| r.raid_id),
        zombots_wave_reached: input.zombots_wave_reached,
        map_name: Some(input.map_name),
        winning_team: Some(winner_str(input.winner).to_owned()),
        score_a: Some(input.score_a),
        score_b: Some(input.score_b),
        started_at,
        ended_at,
        outcome: Some(outcome),
        abandoned_by: None,
        players: report_players.clone(),
        raw: None,
    };

    Ok(BuiltMatchReport {
        body,
        report_players,
        key,
    })
}

#[derive(Debug, Clone)]
pub struct AbandonHuman {
    pub id: String,
    pub name: String,
    pub team: Team,
    pub kills: u32,
    pub deaths: u32,
    pub score: i64,
    pub account_user_id: Option<String>,
    pub synthetic: bool,
}

#[derive(Debug, Clone)]
pub struct AbandonLeaver {
    pub id: String,
    pub name: String,
    pub account_user_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AbandonReportInput {
    pub leaver: AbandonLeaver,
    pub humans: Vec<AbandonHuman>,
    pub score_a: i64,
    pub score_b: i64,
    pub runtime_match_id: String,
    pub server_id: String,
    pub mode_id: Option<String>,
    pub map_name: String,
    pub ended_at: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuiltAbandonReport {
    pub body: MatchReportBody,
    pub report_players: Vec<MatchReportPlayer>,
    pub key: String,
}

/// Ranked live abandon. Outcome is `no_score`. The leaver is `abandon`.
pub fn build_abandon_report(input: AbandonReportInput) -> BuiltAbandonReport {
    let mut report_players = Vec::with_capacity(input.humans.len());
    for p in &input.humans {
        let is_leaver = p.id == input.leaver.id;
        report_players.push(MatchReportPlayer {
            clerk_user_id: p
                .account_user_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            username: Some(p.name.clone()),
            player_id: None,
            team: Some(team_str(p.team).to_owned()),
            kills: Some(p.kills),
            deaths: Some(p.deaths),
            score: Some(p.score),
            result: Some(if is_leaver {
                MatchPlayerResult::Abandon
            } else {
                MatchPlayerResult::NoScore
            }),
            mmr_delta: None,
            xp_earned: None,
            coins_earned: None,
            participation: None,
            synthetic: p.synthetic.then_some(true),
            pawn: None,
        });
    }

    let abandoned_by = match input
        .leaver
        .account_user_id
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        Some(clerk) => MatchReportPlayerRef {
            clerk_user_id: Some(clerk.to_owned()),
            username: None,
            player_id: None,
        },
        None => MatchReportPlayerRef {
            clerk_user_id: None,
            username: Some(input.leaver.name.clone()),
            player_id: None,
        },
    };

    let leaver_key = input
        .leaver
        .account_user_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&input.leaver.name);
    let mut sorted_keys: Vec<&str> = report_players
        .iter()
        .map(|p| {
            p.clerk_user_id
                .as_deref()
                .or(p.username.as_deref())
                .unwrap_or("")
        })
        .collect();
    sorted_keys.sort_unstable();

    let mut key_parts = vec!["no_score".to_owned(), leaver_key.to_owned()];
    key_parts.extend(sorted_keys.into_iter().map(str::to_owned));
    let key = key_parts.join("|");

    let body = MatchReportBody {
        host_id: None,
        runtime_id: None,
        runtime_match_id: Some(input.runtime_match_id),
        server_id: input.server_id,
        mode_id: input.mode_id.filter(|m| !m.is_empty()),
        raid_id: None,
        zombots_wave_reached: None,
        map_name: Some(input.map_name),
        winning_team: None,
        score_a: Some(input.score_a),
        score_b: Some(input.score_b),
        started_at: None,
        ended_at: Some(input.ended_at),
        outcome: Some(MatchOutcome::NoScore),
        abandoned_by: Some(abandoned_by),
        players: report_players.clone(),
        raw: None,
    };

    BuiltAbandonReport {
        body,
        report_players,
        key,
    }
}

#[derive(Debug, Clone)]
pub struct ProgressionHuman {
    pub id: String,
    pub account_user_id: Option<String>,
    pub socket_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProgressionDelivery {
    pub socket_id: String,
    pub packet: MatchProgressionPayload,
}

fn trunc_f64(v: f64) -> f64 {
    if v.is_finite() { v.trunc() } else { 0.0 }
}

/// One progression packet per reported human still seated, joined to the
/// authority row by clerk id (positional only when the response has no ids).
pub fn build_progression_packets(
    report_players: &[MatchReportPlayer],
    game_over: &GameOverPayload,
    res: &MatchReportResponse,
    humans: &[ProgressionHuman],
) -> Vec<ProgressionDelivery> {
    let Some(rows) = res.players.as_deref() else {
        return Vec::new();
    };
    if rows.is_empty() {
        return Vec::new();
    }

    let mut deliveries = Vec::new();
    for (i, reported) in report_players.iter().enumerate() {
        let Some(row) = match_report_progress_row(report_players, rows, i) else {
            continue;
        };
        let Some(clerk) = reported.clerk_user_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(live) = humans
            .iter()
            .find(|h| h.account_user_id.as_deref() == Some(clerk))
        else {
            continue;
        };
        let Some(socket_id) = live.socket_id.as_deref().filter(|s| !s.is_empty()) else {
            continue;
        };

        let go_score = game_over
            .players
            .iter()
            .find(|p| p.id == live.id)
            .map(|p| i64::from(p.score));
        let doors = go_score.or(reported.score).unwrap_or(0).max(0) as f64;

        let team_share = trunc_f64(row.team_share.unwrap_or(0.0));
        let door_bonus = trunc_f64(row.door_bonus.unwrap_or(doors));
        let skill_delta = trunc_f64(row.skill_delta.unwrap_or(team_share + door_bonus));
        let team_skill_pot = trunc_f64(row.team_skill_pot.unwrap_or(team_share));
        let team_size = f64::from(row.team_size.unwrap_or(1).max(1));
        let share_of_pot = match row.share_of_pot {
            Some(v) if v.is_finite() => v,
            _ => 1.0 / team_size,
        };
        let performance_rank = f64::from(row.performance_rank.unwrap_or(1).max(1));

        let packet = MatchProgressionPayload {
            match_id: res.match_id.and_then(|id| u32::try_from(id).ok()),
            skill_before: trunc_f64(row.skill_before.unwrap_or(0.0)),
            skill_delta,
            skill_after: trunc_f64(row.skill_after.unwrap_or(0.0)),
            mmr_before: trunc_f64(row.mmr_before.unwrap_or(0.0)),
            mmr_delta: trunc_f64(row.mmr_delta.unwrap_or(skill_delta)),
            mmr_after: trunc_f64(row.mmr_after.unwrap_or(0.0)),
            xp_before: row.xp_before.unwrap_or(0) as f64,
            xp_earned: row.xp_earned.unwrap_or(0) as f64,
            xp_after: row.xp_after.unwrap_or(0) as f64,
            coins_before: row.coins_before.unwrap_or(0) as f64,
            coins_earned: row.coins_earned.unwrap_or(0) as f64,
            coins_after: row.coins_after.unwrap_or(0) as f64,
            team_skill_pot,
            team_share,
            door_bonus,
            doors,
            share_of_pot,
            performance_rank,
            team_size,
        };

        deliveries.push(ProgressionDelivery {
            socket_id: socket_id.to_owned(),
            packet,
        });
    }
    deliveries
}

// ─── AuthorityReporter (dedup keys + non-blocking room-thread polling) ──────

struct PendingMatchReport {
    outcome: Option<MatchOutcome>,
    report_players: Vec<MatchReportPlayer>,
    game_over: GameOverPayload,
    rx: oneshot::Receiver<MatchReportResponse>,
}

/// Owns the per-room dedup keys and non-blocking authority reporting state.
pub struct AuthorityReporter {
    authority: Arc<dyn AuthorityAdapter>,
    pub last_reported_match_key: Option<String>,
    pub last_heatmap_report_key: Option<String>,
    pending_match: Vec<PendingMatchReport>,
    pending_abandon: Vec<oneshot::Receiver<MatchReportResponse>>,
    pending_heatmaps: Vec<(usize, oneshot::Receiver<HeatmapReportResponse>)>,
}

impl AuthorityReporter {
    pub fn new(authority: Arc<dyn AuthorityAdapter>) -> Self {
        Self {
            authority,
            last_reported_match_key: None,
            last_heatmap_report_key: None,
            pending_match: Vec::new(),
            pending_abandon: Vec::new(),
            pending_heatmaps: Vec::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.authority.enabled()
    }

    pub fn reset_dedup_keys(&mut self) {
        self.last_reported_match_key = None;
        self.last_heatmap_report_key = None;
    }

    /// Submit a scored or unranked match report once per dedup key.
    /// Progression packets are never emitted optimistically — call
    /// `poll_progression` on subsequent ticks.
    pub fn report_match(&mut self, built: BuiltMatchReport, game_over: GameOverPayload) {
        if self.last_reported_match_key.as_deref() == Some(built.key.as_str()) {
            return;
        }
        self.last_reported_match_key = Some(built.key);
        let outcome = built.body.outcome;
        let rx = self.authority.report_match(built.body);
        self.pending_match.push(PendingMatchReport {
            outcome,
            report_players: built.report_players,
            game_over,
            rx,
        });
    }

    /// Submit a ranked live abandon (`no_score`) once per dedup key.
    pub fn report_abandon(&mut self, built: BuiltAbandonReport) {
        if self.last_reported_match_key.as_deref() == Some(built.key.as_str()) {
            return;
        }
        self.last_reported_match_key = Some(built.key);

        if !self.authority.enabled() {
            eprintln!("[server] Match voided but authority reports disabled — local void only");
            return;
        }
        if built.report_players.is_empty() {
            eprintln!("[server] Abandon with no humans in report list — skip authority");
            return;
        }
        let rx = self.authority.report_match(built.body);
        self.pending_abandon.push(rx);
    }

    /// Submit a heatmap ingest batch once per dedup key.
    pub fn flush_heatmaps(&mut self, mut body: HeatmapIngestBody, batch_id: String) {
        if !self.authority.enabled() || body.sessions.is_empty() {
            return;
        }
        body.batch_id = Some(batch_id);
        let mut keys: Vec<&str> = body.sessions.iter().map(|s| s.actor_key.as_str()).collect();
        keys.sort_unstable();
        let dedup_key = format!(
            "hm|{}|{}|{}",
            body.map_name,
            body.sessions.len(),
            keys.join(",")
        );
        if self.last_heatmap_report_key.as_deref() == Some(dedup_key.as_str()) {
            return;
        }
        self.last_heatmap_report_key = Some(dedup_key);
        let session_count = body.sessions.len();
        let rx = self.authority.report_heatmaps(body);
        self.pending_heatmaps.push((session_count, rx));
    }

    /// Best-effort open seat reservation ack (not outboxed, fire-and-forget).
    pub fn report_open_reservation_ack(
        &self,
        host_id: &str,
        server_id: &str,
        reservation_id: String,
        status: OpenReservationAckStatus,
        jti: Option<String>,
    ) {
        if !self.authority.enabled() {
            return;
        }
        let _rx = self
            .authority
            .report_open_reservation_ack(OpenReservationAckBody {
                host_id: host_id.to_owned(),
                runtime_id: server_id.to_owned(),
                server_id: server_id.to_owned(),
                reservation_id,
                status,
                connected_count: None,
                jti,
            });
    }

    /// Non-blocking poll for completed authority responses (call once per tick).
    /// Returns `MatchProgression` packets ONLY for reports where authority
    /// answered `ok: true` and outcome is `scored` or `unranked`.
    pub fn poll_progression(&mut self, humans: &[ProgressionHuman]) -> Vec<ProgressionDelivery> {
        let mut deliveries = Vec::new();
        let mut i = 0;
        while i < self.pending_match.len() {
            match self.pending_match[i].rx.try_recv() {
                Ok(res) => {
                    let item = self.pending_match.swap_remove(i);
                    if res.ok {
                        if matches!(
                            item.outcome,
                            Some(MatchOutcome::Scored | MatchOutcome::Unranked)
                        ) {
                            deliveries.extend(build_progression_packets(
                                &item.report_players,
                                &item.game_over,
                                &res,
                                humans,
                            ));
                        }
                    } else {
                        eprintln!(
                            "[server] Match report failed: {}",
                            res.error.as_deref().unwrap_or("unknown")
                        );
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    i += 1;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending_match.swap_remove(i);
                }
            }
        }

        // Drain completed abandon/heatmap responses so receivers don't accumulate.
        self.pending_abandon.retain_mut(|rx| match rx.try_recv() {
            Ok(res) => {
                if !res.ok {
                    eprintln!(
                        "[server] no_score match report failed: {}",
                        res.error.as_deref().unwrap_or("unknown")
                    );
                }
                false
            }
            Err(oneshot::error::TryRecvError::Empty) => true,
            Err(oneshot::error::TryRecvError::Closed) => false,
        });

        self.pending_heatmaps
            .retain_mut(|(_count, rx)| match rx.try_recv() {
                Ok(res) => {
                    if !res.ok {
                        eprintln!(
                            "[server] Heatmap report failed: {}",
                            res.error.as_deref().unwrap_or("unknown")
                        );
                    }
                    false
                }
                Err(oneshot::error::TryRecvError::Empty) => true,
                Err(oneshot::error::TryRecvError::Closed) => false,
            });

        deliveries
    }
}

/// Format an epoch-ms timestamp as ISO-8601 UTC (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
pub fn epoch_ms_to_iso8601_utc(epoch_ms: i64) -> String {
    let total_secs = epoch_ms.div_euclid(1_000);
    let millis = epoch_ms.rem_euclid(1_000);
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;

    // Howard Hinnant civil-from-days algorithm
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authority::{
        HeatmapActorKind, HeatmapSessionPayload, MatchReportProgressPlayer,
        OpenReservationAckResponse,
    };
    use doors_net::{GameOverPlayerStat, WireTeam};
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::time::Duration;

    fn actor(id: &str, acct: Option<&str>, name: &str, team: Team) -> MatchReportActor {
        MatchReportActor {
            id: id.into(),
            account_user_id: acct.map(str::to_owned),
            name: name.into(),
            team,
            kills: 2,
            deaths: 1,
            score: 4,
            is_bot: false,
            pool_account: false,
            synthetic: false,
            afk: false,
        }
    }

    fn base_input(actors: Vec<MatchReportActor>) -> MatchReportBuildInput {
        let mut by_player_id = HashMap::new();
        by_player_id.insert("p1".into(), 250);
        MatchReportBuildInput {
            ranked: true,
            authority_enabled: true,
            voided: false,
            winner: GameOverWinner::A,
            score_a: 10,
            score_b: 3,
            actors,
            participation: ParticipationSnapshot {
                match_duration_ms: 1_000,
                live_started_at_ms: Some(1_767_225_600_000), // 2026-01-01T00:00:00.000Z
                by_player_id,
            },
            ended_at_ms: 1_767_225_660_000, // 2026-01-01T00:01:00.000Z
            raid: None,
            raid_credits: Vec::new(),
            raid_prize_ineligible: HashSet::new(),
            runtime_match_id: "match-1".into(),
            server_id: "ranked".into(),
            mode_id: Some("ranked".into()),
            map_name: "Courtyard".into(),
            zombots_wave_reached: None,
        }
    }

    fn game_over(players: &[(&str, i32)]) -> GameOverPayload {
        GameOverPayload {
            winner: GameOverWinner::A,
            score_a: 1,
            score_b: 0,
            restart_in_seconds: 0,
            return_to_menu: false,
            map_vote: None,
            xp_mode: None,
            match_kind: doors_net::MatchKind::Competitive,
            raid: None,
            zombots: None,
            players: players
                .iter()
                .map(|(id, score)| GameOverPlayerStat {
                    id: (*id).to_owned(),
                    name: (*id).to_owned(),
                    team: WireTeam::A,
                    score: *score,
                    kills: 0,
                    deaths: 0,
                    alive: true,
                    xp: 0,
                    mms_rank_id: Some("scrap".into()),
                    founder_badge: false,
                })
                .collect(),
        }
    }

    #[test]
    fn build_match_report_ranked_win_and_loss_sorts_clerk_ids() {
        let mut input = base_input(vec![
            actor("p2", Some("clerk-b"), "Bea", Team::B),
            actor("p1", Some("clerk-a"), "Ada", Team::A),
        ]);
        input.participation.by_player_id.insert("p2".into(), 2_000);
        let built = build_match_report(input).unwrap();

        assert_eq!(built.body.outcome, Some(MatchOutcome::Scored));
        assert_eq!(built.body.winning_team.as_deref(), Some("A"));
        assert_eq!(built.body.score_a, Some(10));
        assert_eq!(built.body.score_b, Some(3));
        assert_eq!(
            built.body.started_at.as_deref(),
            Some("2026-01-01T00:00:00.000Z")
        );
        assert_eq!(
            built.body.ended_at.as_deref(),
            Some("2026-01-01T00:01:00.000Z")
        );
        assert_eq!(built.body.mode_id.as_deref(), Some("ranked"));
        assert_eq!(built.body.raid_id, None);
        assert_eq!(built.report_players[0].clerk_user_id.as_deref(), Some("clerk-b"));
        assert_eq!(built.report_players[0].result, Some(MatchPlayerResult::Loss));
        assert_eq!(built.report_players[0].participation, Some(1.0));
        assert_eq!(built.report_players[1].clerk_user_id.as_deref(), Some("clerk-a"));
        assert_eq!(built.report_players[1].result, Some(MatchPlayerResult::Win));
        assert_eq!(built.report_players[1].participation, Some(0.25));
        assert_eq!(built.key, "scored|A|10|3|clerk-a|clerk-b");
    }

    #[test]
    fn build_match_report_open_draw_pawns_join_only_beside_human() {
        let mut pawn = actor("bot-1", Some("clerk-pawn"), "Pawn", Team::B);
        pawn.is_bot = true;
        pawn.pool_account = true;
        pawn.kills = 0;
        pawn.deaths = 0;
        pawn.score = 0;
        let human = actor("p1", Some("clerk-a"), "Ada", Team::A);

        let mut open = base_input(vec![human.clone(), pawn.clone()]);
        open.ranked = false;
        open.mode_id = Some("tdm".into());
        open.winner = GameOverWinner::Draw;
        open.score_a = 1;
        open.score_b = 1;

        let with_human = build_match_report(open.clone()).unwrap();
        assert_eq!(with_human.body.outcome, Some(MatchOutcome::Unranked));
        assert_eq!(with_human.report_players.len(), 2);
        assert_eq!(with_human.report_players[0].pawn, None);
        assert_eq!(with_human.report_players[0].result, Some(MatchPlayerResult::Draw));
        assert_eq!(with_human.report_players[1].pawn, Some(true));
        assert_eq!(with_human.report_players[1].participation, Some(1.0));
        assert_eq!(with_human.key, "unranked|draw|1|1|clerk-a|clerk-pawn");

        let mut pawn_only = open;
        pawn_only.actors = vec![pawn.clone()];
        assert_eq!(
            build_match_report(pawn_only),
            Err(MatchReportSkipReason::NoAccounts)
        );

        let ranked_pawn = build_match_report(base_input(vec![human, pawn])).unwrap();
        assert_eq!(ranked_pawn.report_players.len(), 1);
        assert_eq!(
            ranked_pawn.report_players[0].clerk_user_id.as_deref(),
            Some("clerk-a")
        );
    }

    #[test]
    fn build_match_report_raid_win_credits_side_and_withholds_afk_prize() {
        let mut a1 = actor("p1", Some("clerk-a"), "Ada", Team::B);
        a1.afk = false;
        let mut a2 = actor("p2", Some("clerk-b"), "Bea", Team::A);
        a2.afk = true;

        let mut input = base_input(vec![a1, a2]);
        input.winner = GameOverWinner::A;
        input.mode_id = Some("raid".into());
        input.raid = Some(RaidReportContext {
            human_team: Team::A,
            raid_id: "maze".into(),
        });
        input.raid_credits = vec![
            RaidCreditRow {
                clerk_user_id: "clerk-a".into(),
                username: "Ada".into(),
                team: Team::A,
                kills: 9,
                deaths: 9,
                score: 9,
            },
            RaidCreditRow {
                clerk_user_id: "clerk-left".into(),
                username: "Left".into(),
                team: Team::A,
                kills: 1,
                deaths: 0,
                score: 2,
            },
            RaidCreditRow {
                clerk_user_id: "itest_loadlab_1".into(),
                username: "Synth".into(),
                team: Team::A,
                kills: 0,
                deaths: 0,
                score: 0,
            },
            RaidCreditRow {
                clerk_user_id: "clerk-afk-kick".into(),
                username: "Kicked".into(),
                team: Team::A,
                kills: 0,
                deaths: 0,
                score: 0,
            },
        ];
        input.raid_prize_ineligible.insert("clerk-afk-kick".into());

        let built = build_match_report(input).unwrap();
        assert_eq!(built.body.raid_id.as_deref(), Some("maze"));
        let summary: Vec<_> = built
            .report_players
            .iter()
            .map(|p| (p.clerk_user_id.as_deref(), p.result, p.synthetic))
            .collect();
        assert_eq!(
            summary,
            vec![
                (Some("clerk-a"), Some(MatchPlayerResult::Win), None),
                (Some("clerk-b"), Some(MatchPlayerResult::Loss), None),
                (Some("clerk-left"), Some(MatchPlayerResult::Win), None),
                (Some("itest_loadlab_1"), Some(MatchPlayerResult::Win), Some(true)),
            ]
        );
        assert_eq!(built.report_players[0].kills, Some(2));
        let left = built
            .report_players
            .iter()
            .find(|p| p.clerk_user_id.as_deref() == Some("clerk-left"))
            .unwrap();
        assert_eq!(left.participation, Some(1.0));
        assert_eq!(left.kills, Some(1));
    }

    #[test]
    fn build_match_report_raid_loss_is_loss_for_all_including_credits() {
        let mut input = base_input(vec![actor("p1", Some("clerk-a"), "Ada", Team::A)]);
        input.winner = GameOverWinner::B;
        input.raid = Some(RaidReportContext {
            human_team: Team::A,
            raid_id: "maze".into(),
        });
        input.raid_credits = vec![RaidCreditRow {
            clerk_user_id: "clerk-left".into(),
            username: "Left".into(),
            team: Team::A,
            kills: 0,
            deaths: 1,
            score: 0,
        }];
        let built = build_match_report(input).unwrap();
        assert_eq!(
            built.report_players.iter().map(|p| p.result).collect::<Vec<_>>(),
            vec![Some(MatchPlayerResult::Loss), Some(MatchPlayerResult::Loss)]
        );
    }

    #[test]
    fn build_match_report_skips_guest_only_void_and_authority_disabled() {
        assert_eq!(
            build_match_report(base_input(vec![actor("p1", None, "Guest", Team::A)])),
            Err(MatchReportSkipReason::NoAccounts)
        );
        let mut unranked_guest = base_input(vec![actor("p1", None, "Guest", Team::A)]);
        unranked_guest.ranked = false;
        assert_eq!(
            build_match_report(unranked_guest),
            Err(MatchReportSkipReason::NoAccounts)
        );

        let mut voided = base_input(vec![actor("p1", Some("clerk-a"), "Ada", Team::A)]);
        voided.voided = true;
        voided.authority_enabled = false;
        assert_eq!(build_match_report(voided), Err(MatchReportSkipReason::Void));

        let mut off = base_input(vec![actor("p1", Some("clerk-a"), "Ada", Team::A)]);
        off.authority_enabled = false;
        assert_eq!(
            build_match_report(off),
            Err(MatchReportSkipReason::AuthorityDisabled)
        );
    }

    #[test]
    fn build_match_report_synthetic_human_and_omitted_mode() {
        let mut a = actor("p1", Some("clerk-a"), "Ada", Team::A);
        a.synthetic = true;
        let mut input = base_input(vec![a]);
        input.ranked = false;
        input.mode_id = None;
        input.participation = ParticipationSnapshot {
            match_duration_ms: 0,
            live_started_at_ms: None,
            by_player_id: HashMap::new(),
        };
        let built = build_match_report(input).unwrap();
        assert_eq!(built.body.mode_id, None);
        assert_eq!(built.body.started_at, None);
        assert_eq!(built.report_players[0].synthetic, Some(true));
        assert_eq!(built.report_players[0].participation, Some(0.0));
    }

    #[test]
    fn build_abandon_report_leaver_abandons_others_no_score() {
        let built = build_abandon_report(AbandonReportInput {
            leaver: AbandonLeaver {
                id: "p1".into(),
                name: "Ada".into(),
                account_user_id: Some("clerk-a".into()),
            },
            humans: vec![
                AbandonHuman {
                    id: "p2".into(),
                    name: "Bea".into(),
                    team: Team::B,
                    kills: 1,
                    deaths: 0,
                    score: 3,
                    account_user_id: Some("clerk-b".into()),
                    synthetic: false,
                },
                AbandonHuman {
                    id: "p1".into(),
                    name: "Ada".into(),
                    team: Team::A,
                    kills: 0,
                    deaths: 1,
                    score: 0,
                    account_user_id: Some("clerk-a".into()),
                    synthetic: true,
                },
                AbandonHuman {
                    id: "p3".into(),
                    name: "Guest".into(),
                    team: Team::A,
                    kills: 0,
                    deaths: 0,
                    score: 0,
                    account_user_id: None,
                    synthetic: false,
                },
            ],
            score_a: 4,
            score_b: 2,
            runtime_match_id: "match-1".into(),
            server_id: "ranked".into(),
            mode_id: Some("ranked".into()),
            map_name: "Courtyard".into(),
            ended_at: "2026-01-01T00:02:00.000Z".into(),
        });

        assert_eq!(built.body.outcome, Some(MatchOutcome::NoScore));
        assert_eq!(built.body.winning_team, None);
        assert_eq!(
            built.body.abandoned_by,
            Some(MatchReportPlayerRef {
                clerk_user_id: Some("clerk-a".into()),
                username: None,
                player_id: None,
            })
        );
        assert_eq!(
            built.body.ended_at.as_deref(),
            Some("2026-01-01T00:02:00.000Z")
        );
        assert_eq!(built.body.score_a, Some(4));
        assert_eq!(built.key, "no_score|clerk-a|Guest|clerk-a|clerk-b");
        assert_eq!(built.report_players[0].result, Some(MatchPlayerResult::NoScore));
        assert_eq!(built.report_players[1].result, Some(MatchPlayerResult::Abandon));
        assert_eq!(built.report_players[1].synthetic, Some(true));
        assert_eq!(built.report_players[2].clerk_user_id, None);
    }

    #[test]
    fn build_abandon_report_guest_leaver_uses_username() {
        let built = build_abandon_report(AbandonReportInput {
            leaver: AbandonLeaver {
                id: "p1".into(),
                name: "Guest".into(),
                account_user_id: None,
            },
            humans: vec![AbandonHuman {
                id: "p1".into(),
                name: "Guest".into(),
                team: Team::A,
                kills: 0,
                deaths: 0,
                score: 0,
                account_user_id: None,
                synthetic: false,
            }],
            score_a: 0,
            score_b: 0,
            runtime_match_id: "match-1".into(),
            server_id: "ranked".into(),
            mode_id: None,
            map_name: "Courtyard".into(),
            ended_at: "2026-01-01T00:02:00.000Z".into(),
        });
        assert_eq!(
            built.body.abandoned_by,
            Some(MatchReportPlayerRef {
                clerk_user_id: None,
                username: Some("Guest".into()),
                player_id: None,
            })
        );
        assert_eq!(built.body.mode_id, None);
        assert_eq!(built.key, "no_score|Guest|Guest");
    }

    #[test]
    fn build_progression_packets_joins_by_clerk_id_and_handles_positional() {
        let humans = vec![
            ProgressionHuman {
                id: "live-a".into(),
                account_user_id: Some("clerk-a".into()),
                socket_id: Some("sock-a".into()),
            },
            ProgressionHuman {
                id: "live-b".into(),
                account_user_id: Some("clerk-b".into()),
                socket_id: Some("sock-b".into()),
            },
        ];
        let deliveries = build_progression_packets(
            &[
                MatchReportPlayer {
                    clerk_user_id: Some("clerk-b".into()),
                    username: Some("Bea".into()),
                    score: Some(1),
                    ..Default::default()
                },
                MatchReportPlayer {
                    clerk_user_id: Some("clerk-a".into()),
                    username: Some("Ada".into()),
                    score: Some(1),
                    ..Default::default()
                },
            ],
            &game_over(&[("live-a", 7), ("live-b", 2)]),
            &MatchReportResponse {
                ok: true,
                match_id: Some(42),
                players: Some(vec![
                    MatchReportProgressPlayer {
                        clerk_user_id: Some("clerk-a".into()),
                        skill_before: Some(9.0),
                        team_share: Some(3.0),
                        door_bonus: Some(7.0),
                        ..Default::default()
                    },
                    MatchReportProgressPlayer {
                        clerk_user_id: Some("clerk-b".into()),
                        skill_before: Some(4.0),
                        skill_delta: Some(11.0),
                        ..Default::default()
                    },
                ]),
                ..Default::default()
            },
            &humans,
        );

        assert_eq!(
            deliveries.iter().map(|d| d.socket_id.as_str()).collect::<Vec<_>>(),
            vec!["sock-b", "sock-a"]
        );
        assert_eq!(deliveries[0].packet.skill_before, 4.0);
        assert_eq!(deliveries[0].packet.skill_delta, 11.0);
        assert_eq!(deliveries[0].packet.doors, 2.0);
        assert_eq!(deliveries[1].packet.skill_before, 9.0);
        assert_eq!(deliveries[1].packet.doors, 7.0);
        assert_eq!(deliveries[1].packet.door_bonus, 7.0);
        assert_eq!(deliveries[1].packet.skill_delta, 10.0);
        assert_eq!(deliveries[1].packet.match_id, Some(42));

        // Positional fallback when no clerk ids are echoed
        let pos = build_progression_packets(
            &[MatchReportPlayer {
                clerk_user_id: Some("clerk-a".into()),
                username: Some("Ada".into()),
                score: Some(5),
                ..Default::default()
            }],
            &game_over(&[]),
            &MatchReportResponse {
                ok: true,
                players: Some(vec![MatchReportProgressPlayer {
                    skill_before: Some(8.0),
                    team_size: Some(2),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            &[ProgressionHuman {
                id: "live-a".into(),
                account_user_id: Some("clerk-a".into()),
                socket_id: Some("sock-a".into()),
            }],
        );
        assert_eq!(pos.len(), 1);
        assert_eq!(pos[0].packet.skill_before, 8.0);
        assert_eq!(pos[0].packet.doors, 5.0);
        assert_eq!(pos[0].packet.share_of_pot, 0.5);

        // Skips missing socket / missing human / empty response
        let empty = build_progression_packets(
            &[
                MatchReportPlayer {
                    clerk_user_id: Some("clerk-gone".into()),
                    ..Default::default()
                },
                MatchReportPlayer {
                    clerk_user_id: Some("clerk-a".into()),
                    ..Default::default()
                },
            ],
            &game_over(&[("live-a", 3)]),
            &MatchReportResponse {
                ok: true,
                players: Some(vec![MatchReportProgressPlayer {
                    clerk_user_id: Some("clerk-a".into()),
                    skill_before: Some(1.0),
                    ..Default::default()
                }]),
                ..Default::default()
            },
            &[ProgressionHuman {
                id: "live-a".into(),
                account_user_id: Some("clerk-a".into()),
                socket_id: None,
            }],
        );
        assert!(empty.is_empty());
    }

    struct FakeAdapter {
        enabled: bool,
        match_resp: MatchReportResponse,
        posted_matches: Mutex<Vec<MatchReportBody>>,
        posted_heatmaps: Mutex<Vec<HeatmapIngestBody>>,
        posted_acks: Mutex<Vec<OpenReservationAckBody>>,
    }

    impl FakeAdapter {
        fn new(enabled: bool, match_resp: MatchReportResponse) -> Arc<Self> {
            Arc::new(Self {
                enabled,
                match_resp,
                posted_matches: Mutex::new(Vec::new()),
                posted_heatmaps: Mutex::new(Vec::new()),
                posted_acks: Mutex::new(Vec::new()),
            })
        }
    }

    impl AuthorityAdapter for FakeAdapter {
        fn enabled(&self) -> bool {
            self.enabled
        }

        fn report_match(&self, body: MatchReportBody) -> oneshot::Receiver<MatchReportResponse> {
            self.posted_matches.lock().unwrap().push(body);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(self.match_resp.clone());
            rx
        }

        fn report_heatmaps(
            &self,
            body: HeatmapIngestBody,
        ) -> oneshot::Receiver<HeatmapReportResponse> {
            self.posted_heatmaps.lock().unwrap().push(body);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(HeatmapReportResponse {
                ok: true,
                inserted: Some(2),
                error: None,
            });
            rx
        }

        fn report_open_reservation_ack(
            &self,
            body: OpenReservationAckBody,
        ) -> oneshot::Receiver<OpenReservationAckResponse> {
            self.posted_acks.lock().unwrap().push(body);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(OpenReservationAckResponse {
                ok: true,
                reservation: None,
                request: None,
                error: None,
            });
            rx
        }

        fn close(&self, _flush: Duration) -> oneshot::Receiver<()> {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(());
            rx
        }
    }

    #[test]
    fn authority_reporter_dedups_match_and_emits_progression_only_on_ok() {
        let adapter = FakeAdapter::new(
            true,
            MatchReportResponse {
                ok: true,
                match_id: Some(7),
                players: Some(vec![MatchReportProgressPlayer {
                    clerk_user_id: Some("clerk-a".into()),
                    skill_before: Some(3.0),
                    skill_delta: Some(1.0),
                    ..Default::default()
                }]),
                ..Default::default()
            },
        );
        let mut reporter = AuthorityReporter::new(adapter.clone());
        let built = build_match_report(base_input(vec![actor(
            "p1",
            Some("clerk-a"),
            "Ada",
            Team::A,
        )]))
        .unwrap();
        let go = game_over(&[("p1", 4)]);
        reporter.report_match(built.clone(), go.clone());
        reporter.report_match(built.clone(), go);
        assert_eq!(adapter.posted_matches.lock().unwrap().len(), 1);
        assert_eq!(reporter.last_reported_match_key.as_deref(), Some(built.key.as_str()));

        let deliveries = reporter.poll_progression(&[ProgressionHuman {
            id: "p1".into(),
            account_user_id: Some("clerk-a".into()),
            socket_id: Some("sock-a".into()),
        }]);
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].socket_id, "sock-a");
        assert_eq!(deliveries[0].packet.skill_before, 3.0);

        // Failed response keeps key and skips progression (Rule 4)
        let fail_adapter = FakeAdapter::new(
            true,
            MatchReportResponse {
                ok: false,
                error: Some("db down".into()),
                players: Some(vec![MatchReportProgressPlayer {
                    clerk_user_id: Some("clerk-a".into()),
                    xp_earned: Some(100),
                    ..Default::default()
                }]),
                ..Default::default()
            },
        );
        let mut fail_rep = AuthorityReporter::new(fail_adapter.clone());
        fail_rep.report_match(built.clone(), game_over(&[("p1", 1)]));
        let no_prog = fail_rep.poll_progression(&[ProgressionHuman {
            id: "p1".into(),
            account_user_id: Some("clerk-a".into()),
            socket_id: Some("sock-a".into()),
        }]);
        assert!(no_prog.is_empty());
        fail_rep.report_match(built, game_over(&[("p1", 1)]));
        assert_eq!(fail_adapter.posted_matches.lock().unwrap().len(), 1);
    }

    #[test]
    fn authority_reporter_dedups_abandon_heatmaps_and_sends_reservation_acks() {
        let adapter = FakeAdapter::new(
            true,
            MatchReportResponse {
                ok: true,
                ..Default::default()
            },
        );
        let mut reporter = AuthorityReporter::new(adapter.clone());

        let abandon = build_abandon_report(AbandonReportInput {
            leaver: AbandonLeaver {
                id: "p1".into(),
                name: "Ada".into(),
                account_user_id: Some("clerk-a".into()),
            },
            humans: vec![AbandonHuman {
                id: "p1".into(),
                name: "Ada".into(),
                team: Team::A,
                kills: 0,
                deaths: 0,
                score: 0,
                account_user_id: Some("clerk-a".into()),
                synthetic: false,
            }],
            score_a: 0,
            score_b: 0,
            runtime_match_id: "match-1".into(),
            server_id: "ranked".into(),
            mode_id: Some("ranked".into()),
            map_name: "Courtyard".into(),
            ended_at: "2026-01-01T00:02:00.000Z".into(),
        });
        reporter.report_abandon(abandon.clone());
        reporter.report_abandon(abandon.clone());
        assert_eq!(adapter.posted_matches.lock().unwrap().len(), 1);

        // Disabled authority still records the dedup key for abandon
        let off_adapter = FakeAdapter::new(false, MatchReportResponse::default());
        let mut off_rep = AuthorityReporter::new(off_adapter.clone());
        off_rep.report_abandon(abandon.clone());
        assert_eq!(off_adapter.posted_matches.lock().unwrap().len(), 0);
        assert_eq!(
            off_rep.last_reported_match_key.as_deref(),
            Some(abandon.key.as_str())
        );

        // Heatmap flush dedup + batch stamp
        let hm = HeatmapIngestBody {
            server_id: "ranked".into(),
            map_name: "Courtyard".into(),
            sessions: vec![
                HeatmapSessionPayload {
                    actor_kind: HeatmapActorKind::Human,
                    actor_key: "b".into(),
                    actor_name: "Bea".into(),
                    kills: 0,
                    deaths: 0,
                    doors: 0,
                    cells: BTreeMap::new(),
                },
                HeatmapSessionPayload {
                    actor_kind: HeatmapActorKind::Human,
                    actor_key: "a".into(),
                    actor_name: "Ada".into(),
                    kills: 0,
                    deaths: 0,
                    doors: 0,
                    cells: BTreeMap::new(),
                },
            ],
            ..Default::default()
        };
        reporter.flush_heatmaps(hm.clone(), "batch-1".into());
        reporter.flush_heatmaps(hm, "batch-1".into());
        assert_eq!(adapter.posted_heatmaps.lock().unwrap().len(), 1);
        assert_eq!(
            adapter.posted_heatmaps.lock().unwrap()[0].batch_id.as_deref(),
            Some("batch-1")
        );
        assert_eq!(
            reporter.last_heatmap_report_key.as_deref(),
            Some("hm|Courtyard|2|a,b")
        );

        // Reservation ack when enabled vs disabled
        reporter.report_open_reservation_ack(
            "g00",
            "g00/0",
            "res-1".into(),
            OpenReservationAckStatus::MemberConnected,
            Some("jti-1".into()),
        );
        assert_eq!(adapter.posted_acks.lock().unwrap().len(), 1);
        assert_eq!(adapter.posted_acks.lock().unwrap()[0].reservation_id, "res-1");

        off_rep.report_open_reservation_ack(
            "g00",
            "g00/0",
            "res-1".into(),
            OpenReservationAckStatus::ServerFull,
            None,
        );
        assert_eq!(off_adapter.posted_acks.lock().unwrap().len(), 0);
    }
}
