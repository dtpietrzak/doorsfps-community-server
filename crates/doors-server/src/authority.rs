//! Runtime → authority adapter boundary.
//!
//! Public `doors-server` defines only the wire contracts, the `AuthorityAdapter`
//! trait, and `NoopAuthorityAdapter` (the community/self-hosted default).
//! Nothing in `engine/crates/` reads authority secrets or performs HTTP I/O;
//! the official build supplies an HTTP adapter of its own.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;

// ─── Match reports ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchOutcome {
    Scored,
    Unranked,
    NoScore,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchPlayerResult {
    Win,
    Loss,
    Draw,
    NoScore,
    Abandon,
    Cancelled,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReportPlayerRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clerk_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_id: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReportPlayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clerk_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kills: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deaths: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<MatchPlayerResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmr_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xp_earned: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coins_earned: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub participation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub synthetic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pawn: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReportBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_match_id: Option<String>,
    pub server_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raid_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zombots_wave_reached: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winning_team: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_a: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_b: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<MatchOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abandoned_by: Option<MatchReportPlayerRef>,
    pub players: Vec<MatchReportPlayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<serde_json::Value>,
}

/// Per-player progression fields returned by authority `/api/ranked/match-report`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReportProgressPlayer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clerk_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmr_before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmr_after: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mmr_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_before: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_delta: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_after: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xp_before: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xp_earned: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xp_after: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coins_before: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coins_earned: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coins_after: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_skill_pot: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_share: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub door_bonus: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_of_pot: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performance_rank: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_size: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReportResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub players: Option<Vec<MatchReportProgressPlayer>>,
}

/// Pair one reported player with an authority progression row.
/// Rows that echo `clerkUserId` are joined on that id; a response with no
/// clerk ids (older authority) stays positional.
pub fn match_report_progress_row<'a>(
    report_players: &[MatchReportPlayer],
    rows: &'a [MatchReportProgressPlayer],
    index: usize,
) -> Option<&'a MatchReportProgressPlayer> {
    let reported = report_players.get(index)?;
    let keyed = rows.iter().any(|r| {
        r.clerk_user_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    });
    if !keyed {
        return rows.get(index);
    }
    let clerk = reported.clerk_user_id.as_deref()?.trim();
    if clerk.is_empty() {
        return None;
    }
    rows.iter()
        .find(|r| r.clerk_user_id.as_deref().map(str::trim) == Some(clerk))
}

// ─── Heatmaps ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeatmapAction {
    Walk,
    Sprint,
    Jump,
    Crouch,
    Slide,
    Shoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeatmapActorKind {
    Human,
    Bot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HeatmapDoorPhase {
    Open,
    Closed,
    Unknown,
}

/// Sparse action cells: `action -> ("cellX,cellZ" -> count)`.
pub type HeatmapCellsJson = BTreeMap<HeatmapAction, BTreeMap<String, u32>>;

/// Per door-phase sparse action cells.
pub type HeatmapPhasedCellsJson = BTreeMap<HeatmapDoorPhase, HeatmapCellsJson>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatmapSessionPayload {
    pub actor_kind: HeatmapActorKind,
    pub actor_key: String,
    pub actor_name: String,
    pub kills: u32,
    pub deaths: u32,
    pub doors: u32,
    pub cells: HeatmapPhasedCellsJson,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatmapIngestBody {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    pub server_id: String,
    pub map_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cell_size: Option<f64>,
    pub sessions: Vec<HeatmapSessionPayload>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatmapReportResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inserted: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ─── Open reservation acks ──────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenReservationAckStatus {
    MemberConnected,
    Completed,
    Released,
    ServerFull,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenReservationAckBody {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub runtime_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server_id: String,
    pub reservation_id: String,
    pub status: OpenReservationAckStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connected_count: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jti: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenReservationAckResponse {
    pub ok: bool,
    pub reservation: Option<serde_json::Value>,
    pub request: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ─── Replay lifecycle trait (implemented in D4) ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplayLifecycleStatus {
    Recording,
    Finalizing,
    Finalized,
    Failed,
    Abandoned,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayCounterPatch {
    pub ticks_observed: u64,
    pub input_ticks: u64,
    pub event_ticks: u64,
    pub error_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayLifecycleRow {
    pub id: u64,
    pub runtime_match_id: String,
    pub status: ReplayLifecycleStatus,
    pub created_at: String,
    pub updated_at: String,
    pub ticks_observed: u64,
    pub input_ticks: u64,
    pub event_ticks: u64,
    pub error_count: u64,
    pub error: Option<String>,
    pub file_path: Option<String>,
    pub file_size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayLifecycleUpdatePatch {
    pub status: ReplayLifecycleStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counters: Option<ReplayCounterPatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayFinalizeResult {
    pub file_size_bytes: u64,
    pub file_path: Option<String>,
}

/// Official-only replay lifecycle persistence interface (HTTP in D4).
/// Community servers return `None` from `AuthorityAdapter::replay_lifecycle`.
pub trait ReplayLifecycleClient: Send + Sync {
    fn insert_recording(
        &self,
        runtime_match_id: String,
    ) -> oneshot::Receiver<Result<ReplayLifecycleRow, String>>;

    fn get_by_runtime_match_id(
        &self,
        runtime_match_id: String,
    ) -> oneshot::Receiver<Result<Option<ReplayLifecycleRow>, String>>;

    fn update(
        &self,
        id: u64,
        patch: ReplayLifecycleUpdatePatch,
    ) -> oneshot::Receiver<Result<(), String>>;

    fn finalize(
        &self,
        row_id: u64,
        runtime_match_id: String,
        bytes: Vec<u8>,
        access_account_ids: Vec<String>,
    ) -> oneshot::Receiver<Result<ReplayFinalizeResult, String>>;
}

// ─── AuthorityAdapter trait & community no-op ───────────────────────────────

/// Non-blocking runtime → authority boundary.
///
/// All methods MUST be safe to call from a 60 Hz synchronous room thread:
/// implementations enqueue work onto a bounded channel and return a
/// `oneshot::Receiver` that the room can poll with `try_recv()` (or async code
/// can `.await`) without ever stalling a tick.
pub trait AuthorityAdapter: Send + Sync {
    /// True when this adapter can reach authority (official authentic mode).
    fn enabled(&self) -> bool;

    /// Durably enqueue a match report for delivery to `/api/ranked/match-report`.
    fn report_match(&self, body: MatchReportBody) -> oneshot::Receiver<MatchReportResponse>;

    /// Durably enqueue a heatmap batch for delivery to `/api/heatmaps/ingest`.
    fn report_heatmaps(&self, body: HeatmapIngestBody) -> oneshot::Receiver<HeatmapReportResponse>;

    /// Best-effort seat reservation progress to `/api/open/reservation-ack` (not outboxed).
    fn report_open_reservation_ack(
        &self,
        body: OpenReservationAckBody,
    ) -> oneshot::Receiver<OpenReservationAckResponse>;

    /// Official-only replay lifecycle client for one room, posting as
    /// `server_id` (the authority requires `runtimeId == serverId`, the same
    /// identity the room's match reports carry). `None` on community / noop
    /// servers, or when no match-report credential covers `server_id`.
    fn replay_lifecycle(&self, _server_id: &str) -> Option<Arc<dyn ReplayLifecycleClient>> {
        None
    }

    /// Stop accepting new work and flush pending deliveries up to `flush`.
    /// Any undelivered durable entries remain on disk for the next boot.
    fn close(&self, flush: Duration) -> oneshot::Receiver<()>;
}

/// Community / self-hosted servers — never writes progression or touches authority.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopAuthorityAdapter;

impl AuthorityAdapter for NoopAuthorityAdapter {
    fn enabled(&self) -> bool {
        false
    }

    fn report_match(&self, _body: MatchReportBody) -> oneshot::Receiver<MatchReportResponse> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(MatchReportResponse {
            ok: true,
            ..Default::default()
        });
        rx
    }

    fn report_heatmaps(
        &self,
        _body: HeatmapIngestBody,
    ) -> oneshot::Receiver<HeatmapReportResponse> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(HeatmapReportResponse {
            ok: true,
            inserted: Some(0),
            error: None,
        });
        rx
    }

    fn report_open_reservation_ack(
        &self,
        _body: OpenReservationAckBody,
    ) -> oneshot::Receiver<OpenReservationAckResponse> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(OpenReservationAckResponse {
            ok: true,
            reservation: None,
            request: None,
            error: None,
        });
        rx
    }

    fn replay_lifecycle(&self, _server_id: &str) -> Option<Arc<dyn ReplayLifecycleClient>> {
        None
    }

    fn close(&self, _flush: Duration) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(());
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progression_rows_join_on_echoed_clerk_id_not_position() {
        let report = vec![
            MatchReportPlayer {
                clerk_user_id: Some("user_a".into()),
                ..Default::default()
            },
            MatchReportPlayer {
                clerk_user_id: Some("user_missing".into()),
                ..Default::default()
            },
            MatchReportPlayer {
                clerk_user_id: Some(" user_c ".into()),
                ..Default::default()
            },
        ];
        let rows = vec![
            MatchReportProgressPlayer {
                clerk_user_id: Some("user_c".into()),
                xp_earned: Some(3),
                ..Default::default()
            },
            MatchReportProgressPlayer {
                clerk_user_id: Some("user_a".into()),
                xp_earned: Some(10),
                ..Default::default()
            },
        ];

        assert_eq!(
            match_report_progress_row(&report, &rows, 0).and_then(|r| r.xp_earned),
            Some(10)
        );
        assert_eq!(match_report_progress_row(&report, &rows, 1), None);
        assert_eq!(
            match_report_progress_row(&report, &rows, 2).and_then(|r| r.xp_earned),
            Some(3)
        );
    }

    #[test]
    fn progression_rows_stay_positional_when_no_clerk_id_echoed() {
        let report = vec![
            MatchReportPlayer {
                clerk_user_id: Some("user_a".into()),
                ..Default::default()
            },
            MatchReportPlayer {
                clerk_user_id: Some("user_b".into()),
                ..Default::default()
            },
        ];
        let rows = vec![
            MatchReportProgressPlayer {
                xp_earned: Some(1),
                ..Default::default()
            },
            MatchReportProgressPlayer {
                xp_earned: Some(2),
                ..Default::default()
            },
        ];

        assert_eq!(
            match_report_progress_row(&report, &rows, 0).and_then(|r| r.xp_earned),
            Some(1)
        );
        assert_eq!(
            match_report_progress_row(&report, &rows, 1).and_then(|r| r.xp_earned),
            Some(2)
        );
    }

    #[test]
    fn noop_adapter_resolves_immediately_without_blocking() {
        let adapter = NoopAuthorityAdapter;
        assert!(!adapter.enabled());
        assert!(adapter.replay_lifecycle("easy").is_none());

        let mut rx_match = adapter.report_match(MatchReportBody {
            server_id: "community".into(),
            ..Default::default()
        });
        assert!(rx_match.try_recv().unwrap().ok);

        let mut rx_heat = adapter.report_heatmaps(HeatmapIngestBody {
            server_id: "community".into(),
            map_name: "Courtyard".into(),
            ..Default::default()
        });
        let heat = rx_heat.try_recv().unwrap();
        assert!(heat.ok);
        assert_eq!(heat.inserted, Some(0));

        let mut rx_ack = adapter.report_open_reservation_ack(OpenReservationAckBody {
            host_id: "local".into(),
            runtime_id: "community".into(),
            server_id: "community".into(),
            reservation_id: "res_1".into(),
            status: OpenReservationAckStatus::MemberConnected,
            connected_count: Some(1),
            jti: None,
        });
        assert!(rx_ack.try_recv().unwrap().ok);

        let mut rx_close = adapter.close(Duration::from_millis(10));
        assert!(rx_close.try_recv().is_ok());
    }
}
