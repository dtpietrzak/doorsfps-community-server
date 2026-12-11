//! Logical match room runtime: 60 Hz fixed tick with full-tick `catch_unwind` isolation,
//! 20 Hz drop-oldest pose snapshots, InputDg 4-bit edge counter decoder, `Welcome` packet
//! encoding, and asynchronous off-thread bot thinking.

use crate::admin::{AdminActionClaims, AdminArgs, AdminResult, js};
use crate::auth::join_errors;
use crate::authority::{AuthorityAdapter, NoopAuthorityAdapter, OpenReservationAckStatus};
use crate::bot_aim_assist::assisted_shot_aim;
use crate::bot_apply::{BotApplier, TickAction, bot_lag_comp_stamps};
use crate::bot_fill::BotFill;
use crate::host_channel::{DirectorToHost, HostToDirector, PoolIdentity, RoomHostChannel};
use crate::bot_worker::{BotThinkStatus, BotWorkerHandle};
use crate::host_metrics::HostResourceObservation;
use crate::tick_timing::{TickPhaseTimes, TickTiming, TickTimingStatus};
use crate::arena_log::ArenaStatus;
use crate::dynamic_arena::{ArenaPlayer, TraceCtx, BotDifficulty, DynamicArenaDirector, enemy_door_target};
use crate::heatmaps::{HEATMAP_CELL_SIZE, HeatmapRuntimeStats, HeatmapTracker};
use crate::match_reports::{
    AbandonHuman, AbandonLeaver, AbandonReportInput, AuthorityReporter, MatchReportActor,
    MatchReportBuildInput, ParticipationSnapshot, ProgressionHuman, RaidCreditRow,
    RaidReportContext, build_abandon_report, build_match_report, epoch_ms_to_iso8601_utc,
    is_synthetic_user_id,
};
use crate::pose_stream::{
    ClientNetMirror, NetMirrorPlayerHealth, NetMirrorStatus, SessionTransportKind,
    summarize_net_mirrors,
};
use crate::profile::{JoinProfile, apply_profile};
use crate::raid::{RaidEffects, RaidRuntime};
use crate::release_lock::{
    admission_locked, is_runtime_draining, resolve_build_sha, should_hold_match_restart,
};
use crate::replay::{
    AuthoritativeEvent, FinalizeReason, RaidMatchMetadataState, RecordedFireAim, RecordedFireKind,
    ReplayMetadataContext, ReplayTap, SimActionEffect, events_from_sim_tick,
    roster_snapshot_from_player,
};
use crate::zombots::{ZOMBOTS_HUMAN_TEAM, ZombotsEffects, ZombotsRuntime};
use crate::room_rules::{
    self, AfkTracker, MatchRules, Out, RoomMap, TeamRebalance, find_map,
    is_meaningful_input, map_vote_state, resolve_map_winner,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use doors_bot_protocol::{
    BodyKind, BotBrain, BotDecision, BotShardEntry, BotTeam,
    GlitchVisibility, MoveYaw, PlayerSnapshot, ReadyAction, SkillSnapshot,
    SIM_TICKS_PER_BOT_TICK, THINK_BUFFER_SIM_TICKS, ThinkBatchInput, ThinkBatchOutput, ThinkFrame,
    WeaponInventorySnapshot, WeaponSnapshot, default_map_revision,
};
use doors_bot_builtin::combat::bot_work_slot;
use doors_net::{
    AimPacket, ByteWriter, GAME_PROTO, GameOverPayload, GameOverPlayerStat, GameOverWinner,
    InputDgPacket, InputFrame, MapChangePayload, MatchKind, MatchPhase, MatchStartPayload,
    PingNetTelemetry, PingPayload, PingSrvTelemetry, PrematchPayload, RaidHudPayload,
    SNAP_KEY_BACKWARD,
    SNAP_KEY_CROUCH, SNAP_KEY_FORWARD, SNAP_KEY_JUMP, SNAP_KEY_LEFT, SNAP_KEY_MELEE_LUNGE,
    SNAP_KEY_RIGHT, SNAP_KEY_SPRINT, ScorePayload, SharedSnapshot, WelcomePayload,
    WireAbilityEntry, WireCombatOutcome, WireCosmetics, WireDamage, WireDeath, WireGlitchState,
    WireHitZone, WirePlayer, WireShot, WireShotPellet, WireTeam, XpMode, ZombotsHudPayload,
    encode_bot_heatmap_tracking, encode_combat_burst,
    encode_game_over_packet, encode_kicked, encode_map_change, encode_map_vote_state,
    encode_zombots_state,
    SPEC_SKILL_ACTIVE, SPEC_SKILL_DIMMED, SPEC_SKILL_LOCKED, SPEC_SKILL_READY, SPEC_SKILL_SPENT,
    SpectatorSkill, SpectatorSkillsRow, encode_spectator_skills,
    encode_match_progression, encode_match_start, encode_match_voided, encode_ping,
    encode_player_connection_issue,
    encode_player_connection_restored, encode_player_joined, encode_player_left,
    encode_player_respawned, encode_prematch_state, encode_score, encode_session_replaced,
    encode_snapshot_body, encode_snapshot_with_transport, encode_welcome_packet, js_round,
};
use doors_sim::{
    EntityRole, GlitchSnap, HitZone, MoveInput, PREMATCH_MIN_HUMANS, PendingWeapon,
    PendingWeaponKind, Player, PlayerManager, PrematchState,
    RAID_FAIL_RETURN_SECONDS, RAID_WIN_RETURN_SECONDS, RaidCatalog, RaidDoorPolicy, SKILL_ORDER,
    SNAPSHOT_EVERY_TICKS, ScoreEvent, SkillId, TICK_HZ, Team, WEAPON_ORDER,
};
use doors_sim::skills::owns_skill;
use doors_sim::zombots::WINDOW_CRAWL_TICKS;
use doors_world::{DoorsMap, MapCollision, Vec2, Vec3};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot, watch};

const MAX_CATCH_UP_CHAIN: u32 = 3;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebTransportStatus {
    pub listening: bool,
    pub port: u16,
    pub path: String,
}

/// Match duration in seconds matching the official mode configs.
pub fn default_match_duration_seconds(mode_id: &str) -> u32 {
    match mode_id {
        "easy" => 450,
        "medium" => 525,
        "hard" => 600,
        "raid" | "zombots" => 7200,
        _ => doors_sim::MATCH_DURATION_SECONDS,
    }
}

#[derive(Debug, Clone)]
pub struct RoomConfig {
    pub room_id: String,
    pub server_name: String,
    pub mode_id: String,
    pub map_revision: String,
    pub max_humans: usize,
    pub autofill_bots: usize,
    pub match_duration_seconds: u32,
    pub map_rotation: Vec<String>,
    /// Preloaded maps for the intermission vote / rotation (`mapCatalog`). Empty =
    /// the room only ever plays its starting map.
    pub map_catalog: Vec<RoomMap>,
    /// GameOver -> next match delay; 0 = `MATCH_RESTART_SECONDS` (30 s, TS default).
    pub intermission_seconds: u32,
    pub match_seed: u32,
    /// TS `botDifficulty`: the arena director's tier and the grey agents'
    /// brain profile. Official hosts use `BotDifficulty::for_official_mode`;
    /// community servers take `config.json` `bots.difficulty`.
    pub bot_difficulty: BotDifficulty,
    /// Raids a `raid` room can run. Empty (the default) leaves raid off.
    pub raid_catalog: RaidCatalog,
    /// Community join password (`config.json` `password`). `Some` makes every
    /// join prove it and `/api/status` report `passwordRequired: true`.
    /// Official rooms leave it `None` (they verify authority tokens instead).
    pub join_password: Option<String>,
    /// TS `bots.noBotsOnEmptyServer`: with no human connected the room keeps
    /// no bots, and fills to `autofill_bots` again once one joins. Official
    /// rooms run with it off.
    pub no_bots_on_empty_server: bool,
    /// The `serverId` / `runtimeId` this room reports to the authority (match
    /// reports, heatmaps, reservation acks, replay metadata). It must equal
    /// the authority's registry row and scoped credential, e.g. `g00/3` on an
    /// official host. `None` reports `room_id`, which is right for community
    /// servers (they never report) and tests.
    pub authority_server_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct StatusScores {
    #[serde(rename = "A")]
    pub a: i32,
    #[serde(rename = "B")]
    pub b: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusBoardEntry {
    pub name: String,
    pub team: &'static str,
    pub score: i32,
    pub kills: i32,
    pub deaths: i32,
    pub is_bot: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomStatus {
    pub room_id: String,
    pub host_id: String,
    pub runtime_id: String,
    pub instance_id: String,
    pub generation: u64,
    pub build_sha: Option<String>,
    pub server_name: String,
    pub mode_id: String,
    pub map_name: String,
    pub map: String,
    pub maps: Vec<String>,
    pub phase: &'static str,
    pub online: bool,
    pub draining: bool,
    pub joinable: bool,
    pub join_mode: &'static str,
    pub ranked: bool,
    pub password_required: bool,
    pub tick: u32,
    pub tick_rate: u32,
    pub humans: usize,
    pub human_count: usize,
    pub bots: usize,
    pub bot_count: usize,
    pub player_count: usize,
    pub max_humans: usize,
    pub max_players: usize,
    pub max_party_size: usize,
    pub free_slots: usize,
    pub score_a: i32,
    pub score_b: i32,
    pub scores: StatusScores,
    pub match_over: bool,
    pub match_voided: bool,
    pub match_seconds_remaining: u32,
    pub restart_seconds_remaining: Option<u32>,
    pub board: Vec<StatusBoardEntry>,
    pub lobby: Option<serde_json::Value>,
    pub top_player: Option<serde_json::Value>,
    pub doors_open: bool,
    pub avg_tick_us: u64,
    pub peak_tick_us: u64,
    /// p99 tick time over the room's life (50 µs buckets). Not on the wire:
    /// `/api/status` keeps the TS shape; soak tests and the host read it.
    #[serde(skip)]
    pub p99_tick_us: u64,
    pub proto: u8,
    pub protocol_version: u8,
    pub input_datagrams: bool,
    pub net_mirror: NetMirrorStatus,
    /// Open player and spectator transports.
    pub connections: usize,
    /// `None` until the first status update.
    pub tick_timing: Option<TickTimingStatus>,
    /// `None` in a room without a bot brain.
    pub bot_think: Option<BotThinkStatus>,
    pub heatmap: Option<HeatmapRuntimeStats>,
    /// Filled by the HTTP status handlers, not by the room.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<HostResourceObservation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_transport: Option<WebTransportStatus>,
    /// Arena bot adaptation log. Not on `/api/status`; `/api/arena` serves it.
    #[serde(skip)]
    pub arena: Option<Arc<ArenaStatus>>,
}

/// A join's answer: the Welcome packet, or the `JoinErrors` code the room
/// refused it with (TS `admitJoin`'s `{ ok: false, error }`). The transport
/// passes the code to the client.
pub type JoinReply = Result<Vec<u8>, &'static str>;

/// Id prefix of an admin spectator: a session with no roster player.
const SPECTATOR_ID_PREFIX: &str = "spec:";

pub enum RoomCommand {
    /// Admin spectate (TS `onSpectatorConnect`): receives the match, takes no
    /// seat. Only `Ready` and `Leave` are honoured from it afterwards.
    Spectate {
        session_id: String,
        event_tx: mpsc::Sender<Arc<Vec<u8>>>,
        reply: oneshot::Sender<JoinReply>,
    },
    Join {
        session_id: String,
        /// Stable account identity (join-token `sub`). A second join with the same
        /// account reclaims the existing roster player (reconnect / other tab) instead
        /// of creating a new one. `None` never reclaims.
        account_id: Option<String>,
        username: String,
        /// Join-token look + progression (defaults for guests / bots).
        profile: JoinProfile,
        event_tx: Option<mpsc::Sender<Arc<Vec<u8>>>>,
        reply: Option<oneshot::Sender<JoinReply>>,
    },
    Leave {
        session_id: String,
        /// `true` for an explicit `Leave` opcode: the player is removed at once.
        /// `false` for a dropped transport: the player is parked in connection-issue
        /// grace (`CONNECTION_ISSUE_TIMEOUT_MS`) so the same account can reclaim it.
        intentional: bool,
    },
    Input {
        session_id: String,
        frame: InputFrame,
    },
    InputBatch {
        session_id: String,
        frames: Vec<InputFrame>,
    },
    InputDg {
        session_id: String,
        pkt: InputDgPacket,
    },
    Aim {
        session_id: String,
        kind: PendingWeaponKind,
        pkt: AimPacket,
    },
    /// Zombots buy / revive / rack. Yaw is the look used to pick a target.
    /// Pitch is stored and ignored. This is not a weapon enqueue.
    Interact {
        session_id: String,
        yaw: f64,
        pitch: f64,
    },
    Reload {
        session_id: String,
    },
    WeaponSwitch {
        session_id: String,
        weapon_id: u8,
    },
    Pong {
        session_id: String,
        /// Round trip measured at receive time (`Date.now() - ping.t`).
        rtt_ms: f64,
    },
    Ability {
        session_id: String,
        ability: Option<&'static str>,
    },
    SkillLoadout {
        session_id: String,
        slots: Vec<Option<&'static str>>,
    },
    /// Ranked warm-up ready vote. Ignored once the match is live.
    MatchReady {
        session_id: String,
        ready: bool,
    },
    ChangeTeam {
        session_id: String,
        target: Option<WireTeam>,
    },
    TeamRebalanceVote {
        session_id: String,
        vote: bool,
    },
    MapVote {
        session_id: String,
        map_name: String,
    },
    MapLoaded {
        session_id: String,
    },
    /// Admin console command after the network layer's gate (token verify,
    /// account match, jti consume): run it, or relay the gate's rejection.
    AdminCommand {
        session_id: String,
        outcome: Result<AdminActionClaims, AdminResult>,
    },
    RequestPoseHeartbeat {
        reply: oneshot::Sender<Arc<SharedSnapshot>>,
    },
    /// Client catch-up: replies `[Welcome, full Snapshot]` (TS `sessionEvents.ts` Ready).
    Ready {
        session_id: String,
        reply: oneshot::Sender<Vec<Vec<u8>>>,
    },
    /// Triggers a controlled panic inside the room tick loop for panic-isolation tests.
    InjectPanic,
    /// End the live match on this tick through the normal time-limit path
    /// (GameOver, intermission, map vote). Control / test hook.
    ForceMatchEnd,
    /// Forward a best-effort open seat reservation ack (e.g. draining rejection).
    ReservationAck {
        reservation_id: String,
        status: OpenReservationAckStatus,
        jti: Option<String>,
    },
}

impl RoomCommand {
    /// Transport session id of a per-player gameplay command. `None` for `Join` /
    /// `Leave` (handled with their own session bookkeeping) and room-wide commands.
    fn player_session_id_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Input { session_id, .. }
            | Self::InputBatch { session_id, .. }
            | Self::InputDg { session_id, .. }
            | Self::Aim { session_id, .. }
            | Self::Interact { session_id, .. }
            | Self::Reload { session_id }
            | Self::WeaponSwitch { session_id, .. }
            | Self::Pong { session_id, .. }
            | Self::Ability { session_id, .. }
            | Self::SkillLoadout { session_id, .. }
            | Self::MatchReady { session_id, .. }
            | Self::ChangeTeam { session_id, .. }
            | Self::TeamRebalanceVote { session_id, .. }
            | Self::MapVote { session_id, .. }
            | Self::MapLoaded { session_id }
            | Self::AdminCommand { session_id, .. }
            | Self::Ready { session_id, .. } => Some(session_id),
            Self::Join { .. }
            | Self::Spectate { .. }
            | Self::Leave { .. }
            | Self::RequestPoseHeartbeat { .. }
            | Self::InjectPanic
            | Self::ForceMatchEnd
            | Self::ReservationAck { .. } => None,
        }
    }
}

/// `SKILL_LOADOUT_SLOTS` (`shared/sim/skills.ts`): Ability 1–4.
pub const SKILL_LOADOUT_SLOTS: usize = 4;

/// Non-sim xorshift64* for intermission map picks (TS uses `Math.random`;
/// "MATCH-CONFIG / RECORD — do not seed").
struct MapPickRng(u64);

impl MapPickRng {
    fn from_clock() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64);
        Self(nanos | 1)
    }

    fn next_f64(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Room lifecycle state outside the sim: map vote + rotation, AFK, voted
/// rebalance, intermission timer.
pub struct Lifecycle {
    /// Maps this room can rotate to (always at least the current map).
    pub catalog: Vec<RoomMap>,
    /// Intermission map ballots: player id -> catalog map name.
    pub map_votes: HashMap<String, String>,
    pub rebalance: TeamRebalance,
    pub afk: AfkTracker,
    pub rules: MatchRules,
    /// Tick the next match starts (set at GameOver). Raid sits on `pm.restart_at_tick`.
    pub restart_at_tick: Option<u32>,
    pub game_over_winner: GameOverWinner,
    /// Live raid HUD. `None` leaves Welcome flag 1024 and GameOver flag 32 off.
    pub raid_hud: Option<RaidHudPayload>,
    /// Quiet zombots HUD. `None` leaves Welcome flag 4096 and GameOver flag 512 off.
    pub zombots_hud: Option<ZombotsHudPayload>,
    /// Human team of the live raid. Win vs fail for the return countdown.
    pub raid_human_team: Option<Team>,
    pub server_id: String,
    pub server_name: String,
    pub mode_id: String,
    pub build_sha: Option<String>,
    /// Authority coordinated-release lock (`/api/status` state != `ready`).
    pub release_locked: bool,
    pub runtime_match_id: String,
    pub heatmap_batch_id: String,
    pub live_started_at_ms: Option<i64>,
    pub active_ticks: HashMap<String, u32>,
    pub synthetic_players: HashSet<String>,
    pub heatmaps: HeatmapTracker,
    pub reporter: AuthorityReporter,
    pub replay: ReplayTap,
    /// TS `DynamicArenaDirector`: Arena only (not raid, zombots or ranked).
    pub arena: Option<DynamicArenaDirector>,
    /// `RoomConfig::bot_difficulty`.
    pub bot_difficulty: BotDifficulty,
    rng: MapPickRng,
}

static MATCH_ID_SEQ: AtomicU64 = AtomicU64::new(1);
static HEATMAP_BATCH_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_runtime_match_id(room_id: &str) -> String {
    let seq = MATCH_ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = now_epoch_ms() as u64;
    format!("{room_id}-{ms:x}-{seq}")
}

fn next_heatmap_batch_id(room_id: &str) -> String {
    let seq = HEATMAP_BATCH_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = now_epoch_ms() as u64;
    format!("hm-{room_id}-{ms:x}-{seq}")
}

impl Lifecycle {
    pub fn new(config: &RoomConfig, collision: &Arc<MapCollision>, map_rev: &str) -> Self {
        Self::new_with_authority(config, collision, map_rev, Arc::new(NoopAuthorityAdapter))
    }

    pub fn new_with_authority(
        config: &RoomConfig,
        collision: &Arc<MapCollision>,
        map_rev: &str,
        authority: Arc<dyn AuthorityAdapter>,
    ) -> Self {
        let catalog = if config.map_catalog.is_empty() {
            vec![RoomMap {
                name: collision.map.name.clone(),
                revision: map_rev.to_owned(),
                collision: Arc::clone(collision),
            }]
        } else {
            config.map_catalog.clone()
        };
        let server_id = config
            .authority_server_id
            .clone()
            .unwrap_or_else(|| config.room_id.clone());
        let mut replay = ReplayTap::new();
        replay.start_recorder(authority.replay_lifecycle(&server_id));
        // The same identity `reset_match_tracking` uses for every later
        // match, so a room's first match is not the odd one out.
        let runtime_match_id = next_runtime_match_id(&server_id);
        let heatmap_batch_id = next_heatmap_batch_id(&server_id);
        let build_sha = resolve_build_sha();
        Self {
            catalog,
            map_votes: HashMap::new(),
            rebalance: TeamRebalance::default(),
            afk: AfkTracker::default(),
            rules: MatchRules {
                ranked: config.mode_id == "ranked",
                raid: config.mode_id == "raid",
                autofill_bots: config.autofill_bots,
            },
            restart_at_tick: None,
            game_over_winner: GameOverWinner::Draw,
            raid_hud: None,
            zombots_hud: None,
            raid_human_team: None,
            server_id,
            server_name: config.server_name.clone(),
            mode_id: config.mode_id.clone(),
            build_sha,
            release_locked: false,
            runtime_match_id,
            heatmap_batch_id,
            live_started_at_ms: None,
            active_ticks: HashMap::new(),
            synthetic_players: HashSet::new(),
            heatmaps: HeatmapTracker::new(HEATMAP_CELL_SIZE, TICK_HZ),
            reporter: AuthorityReporter::new(authority),
            replay,
            arena: (!matches!(config.mode_id.as_str(), "raid" | "zombots" | "ranked"))
                .then(|| {
                    DynamicArenaDirector::new(config.bot_difficulty).with_mode_id(config.mode_id.clone())
                }),
            bot_difficulty: config.bot_difficulty,
            rng: MapPickRng::from_clock(),
        }
    }

    pub fn flush_heatmaps(&mut self, pm: &PlayerManager) {
        if !self.reporter.enabled() {
            return;
        }
        let Some(body) = self.heatmaps.build_ingest_payload(
            &pm.collision.map.name,
            &self.server_id,
            Some(self.runtime_match_id.clone()),
            &pm.players,
            &self.synthetic_players,
        ) else {
            return;
        };
        let batch_id = self.heatmap_batch_id.clone();
        self.reporter.flush_heatmaps(body, batch_id);
    }

    pub fn reset_match_tracking(&mut self) {
        self.runtime_match_id = next_runtime_match_id(&self.server_id);
        self.heatmap_batch_id = next_heatmap_batch_id(&self.server_id);
        self.live_started_at_ms = None;
        self.active_ticks.clear();
        self.reporter.reset_dedup_keys();
        self.heatmaps.reset_for_new_match();
        // TS `resetDynamicArenaDifficulty` on every new match identity.
        if let Some(arena) = &mut self.arena {
            arena.reset();
        }
    }

    pub fn replay_meta_ctx<'a>(&'a self, raid: &'a RaidRuntime) -> ReplayMetadataContext<'a> {
        let raid_match = if let Some(r) = &raid.raid {
            RaidMatchMetadataState::Active {
                active: true,
                raid_id: r.raid_id.clone(),
                human_team: match r.human_team {
                    Team::A => "A".to_owned(),
                    Team::B => "B".to_owned(),
                },
                goal: r.goal,
                max_time_seconds: r.max_time_seconds,
                respawn_ms: r.respawn_ms,
                initial_map: r.initial_map.clone(),
                expected_humans: r.expected_humans,
                start_wait_seconds: r.start_wait_seconds,
                started: r.started,
                ended: r.ended,
                wave: r.wave,
                fail_reason: r.fail_reason.map(|f| format!("{f:?}").to_ascii_lowercase()),
            }
        } else {
            RaidMatchMetadataState::default()
        };
        ReplayMetadataContext {
            runtime_match_id: &self.runtime_match_id,
            server_name: &self.server_name,
            server_id: Some(&self.server_id),
            mode_id: Some(&self.mode_id),
            raid_id: raid.raid.as_ref().map(|r| r.raid_id.as_str()),
            build_sha: self.build_sha.as_deref(),
            captured_at_iso: epoch_ms_to_iso8601_utc(now_epoch_ms() as i64),
            raid_match,
        }
    }

    pub fn rotate_replay_identity(&mut self, pm: &PlayerManager, raid: &RaidRuntime, tick: u32) {
        let mut replay = std::mem::take(&mut self.replay);
        let ctx = self.replay_meta_ctx(raid);
        replay.on_identity_rotated(pm, tick, &self.synthetic_players, ctx);
        self.replay = replay;
    }

    pub fn note_replay_human_presence(
        &mut self,
        pm: &PlayerManager,
        raid: &RaidRuntime,
        tick: u32,
    ) {
        let mut replay = std::mem::take(&mut self.replay);
        let ctx = self.replay_meta_ctx(raid);
        replay.note_human_presence(pm, tick, &self.synthetic_players, ctx);
        self.replay = replay;
    }
}

/// Per-player reliable outbound queue (WS frames / WT `send_stream`).
struct SessionOut {
    tx: mpsc::Sender<Arc<Vec<u8>>>,
    /// Set when the bounded queue overflowed and a reliable event was lost. The
    /// session then gets no further events until a fresh `Welcome` + full
    /// `Snapshot` resync fits (never a silent permanent gap).
    needs_resync: std::cell::Cell<bool>,
}

type Sessions = HashMap<String, SessionOut>;

/// Outbound reliable queue depth per session (events + resync frames).
pub const SESSION_EVENT_QUEUE: usize = 512;

#[derive(Default)]
struct EdgeCounterState {
    last_seq: u32,
    jump_count: u8,
    lunge_count: u8,
    /// False until the session's first datagram. That one only primes the
    /// counters: a client keeps its counters across reconnects, so a fresh
    /// session must not read "5 vs 0" as a jump.
    primed: bool,
}

impl EdgeCounterState {
    /// Accept one datagram: `None` when it is older than the last one seen,
    /// else whether the jump / lunge edges fired.
    fn accept(&mut self, pkt: &InputDgPacket) -> Option<(bool, bool)> {
        if pkt.frame.sequence < self.last_seq {
            return None;
        }
        let (jc, lc) = (pkt.jump_counter(), pkt.lunge_counter());
        let edges = if self.primed {
            (
                InputDgPacket::edge_fired(self.jump_count, jc),
                InputDgPacket::edge_fired(self.lunge_count, lc),
            )
        } else {
            (false, false)
        };
        self.primed = true;
        self.last_seq = pkt.frame.sequence;
        self.jump_count = jc;
        self.lunge_count = lc;
        Some(edges)
    }
}

type SessionMirrorEntry = (SessionTransportKind, Arc<Mutex<ClientNetMirror>>);
type SessionMirrorMap = Arc<Mutex<HashMap<String, SessionMirrorEntry>>>;

#[derive(Clone)]
pub struct RoomHandle {
    pub room_id: String,
    pub mode_id: String,
    /// `RoomConfig::join_password`, checked by the transports before a join.
    pub join_password: Option<String>,
    cmd_tx: Sender<RoomCommand>,
    /// Drop-oldest 20 Hz pose snapshot watch channel; callers must drop borrows before `.await`.
    pose_rx: watch::Receiver<Option<Arc<SharedSnapshot>>>,
    status_rx: watch::Receiver<RoomStatus>,
    stop: Arc<AtomicBool>,
    draining: Arc<AtomicBool>,
    release_locked: Arc<AtomicBool>,
    drain_flag_dir: Arc<Mutex<Option<PathBuf>>>,
    build_sha_override: Arc<Mutex<Option<String>>>,
    session_mirrors: SessionMirrorMap,
    identity: Arc<OnceLock<RoomIdentity>>,
}

/// What a fleet room reports in its status. The authority drops a probe whose
/// ids or generation differ from its registry row and the host heartbeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomIdentity {
    pub host_id: String,
    pub runtime_id: String,
    pub instance_id: String,
    pub generation: u64,
}

impl RoomHandle {
    pub fn send_command(&self, cmd: RoomCommand) -> bool {
        self.cmd_tx.try_send(cmd).is_ok()
    }

    /// For `Join` / `Leave`, which must never be dropped on a momentarily full
    /// command queue (a lost `Leave` leaves a ghost holding a slot). Waits up to
    /// one second for space; fails at once if the room has exited.
    pub fn send_command_reliable(&self, cmd: RoomCommand) -> bool {
        self.cmd_tx
            .send_timeout(cmd, Duration::from_secs(1))
            .is_ok()
    }

    pub fn subscribe_poses(&self) -> watch::Receiver<Option<Arc<SharedSnapshot>>> {
        self.pose_rx.clone()
    }

    pub fn status(&self) -> RoomStatus {
        let mut status = self.status_rx.borrow().clone();
        if let Some(identity) = self.identity.get() {
            status.host_id.clone_from(&identity.host_id);
            status.runtime_id.clone_from(&identity.runtime_id);
            status.instance_id.clone_from(&identity.instance_id);
            status.generation = identity.generation;
        }
        status
    }

    /// Set once by a fleet host before the room is reachable.
    pub fn set_identity(&self, identity: RoomIdentity) {
        let _ = self.identity.set(identity);
    }

    pub fn set_draining(&self, draining: bool) {
        self.draining.store(draining, Ordering::Release);
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    pub fn set_release_locked(&self, locked: bool) {
        self.release_locked.store(locked, Ordering::Release);
    }

    pub fn is_release_locked(&self) -> bool {
        self.release_locked.load(Ordering::Acquire)
    }

    pub fn set_drain_flag_dir(&self, dir: Option<PathBuf>) {
        *self
            .drain_flag_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = dir;
    }

    pub fn is_runtime_draining(&self) -> bool {
        if self.draining.load(Ordering::Acquire) {
            return true;
        }
        let dir = self
            .drain_flag_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        is_runtime_draining(dir.as_deref())
    }

    pub fn is_admission_locked(&self) -> bool {
        admission_locked(self.is_runtime_draining(), self.is_release_locked())
    }

    pub fn set_build_sha(&self, sha: Option<String>) {
        *self
            .build_sha_override
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = sha;
    }

    pub fn register_session_mirror(
        &self,
        session_id: impl Into<String>,
        kind: SessionTransportKind,
        mirror: Arc<Mutex<ClientNetMirror>>,
    ) {
        self.session_mirrors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id.into(), (kind, mirror));
    }

    pub fn unregister_session_mirror(&self, session_id: &str) {
        self.session_mirrors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub type RoomExitCallback = Arc<dyn Fn(&str, bool) + Send + Sync>;

pub struct RunningRoom {
    pub handle: RoomHandle,
    thread: Option<JoinHandle<()>>,
}

impl RunningRoom {
    pub fn spawn(
        config: RoomConfig,
        collision: Arc<MapCollision>,
        brain: Option<Box<dyn BotBrain>>,
    ) -> Self {
        Self::spawn_with_exit_hook(config, collision, brain, None)
    }

    pub fn spawn_with_exit_hook(
        config: RoomConfig,
        collision: Arc<MapCollision>,
        brain: Option<Box<dyn BotBrain>>,
        on_exit: Option<RoomExitCallback>,
    ) -> Self {
        Self::spawn_with_authority(
            config,
            collision,
            brain,
            on_exit,
            Arc::new(NoopAuthorityAdapter),
        )
    }

    pub fn spawn_with_authority(
        config: RoomConfig,
        collision: Arc<MapCollision>,
        brain: Option<Box<dyn BotBrain>>,
        on_exit: Option<RoomExitCallback>,
        authority: Arc<dyn AuthorityAdapter>,
    ) -> Self {
        Self::spawn_with_authority_and_release_lock(
            config,
            collision,
            brain,
            on_exit,
            authority,
            Arc::new(AtomicBool::new(false)),
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_authority_and_release_lock(
        config: RoomConfig,
        collision: Arc<MapCollision>,
        brain: Option<Box<dyn BotBrain>>,
        on_exit: Option<RoomExitCallback>,
        authority: Arc<dyn AuthorityAdapter>,
        release_locked: Arc<AtomicBool>,
        drain_flag_dir: Option<PathBuf>,
        build_sha: Option<String>,
    ) -> Self {
        Self::spawn_with_host_channel(
            config,
            collision,
            brain,
            on_exit,
            authority,
            release_locked,
            drain_flag_dir,
            build_sha,
            None,
        )
    }

    /// As [`Self::spawn_with_authority_and_release_lock`], plus the room's end
    /// of a population director channel (official open rooms only).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_host_channel(
        config: RoomConfig,
        collision: Arc<MapCollision>,
        brain: Option<Box<dyn BotBrain>>,
        on_exit: Option<RoomExitCallback>,
        authority: Arc<dyn AuthorityAdapter>,
        release_locked: Arc<AtomicBool>,
        drain_flag_dir: Option<PathBuf>,
        build_sha: Option<String>,
        host_channel: Option<RoomHostChannel>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = bounded::<RoomCommand>(1024);
        let (pose_tx, pose_rx) = watch::channel(None);
        let initial_duration = if config.match_duration_seconds > 0 {
            config.match_duration_seconds
        } else {
            default_match_duration_seconds(&config.mode_id)
        };
        // An empty room under noBotsOnEmptyServer starts with no fill.
        let initial_bots = if config.no_bots_on_empty_server { 0 } else { config.autofill_bots };
        let initial_maps = if config.map_rotation.is_empty() {
            vec![collision.map.name.clone()]
        } else {
            config.map_rotation.clone()
        };
        let is_ranked = config.mode_id == "ranked";
        let resolved_build_sha = build_sha.clone().or_else(resolve_build_sha);
        let init_locked = admission_locked(
            is_runtime_draining(drain_flag_dir.as_deref()),
            release_locked.load(Ordering::Acquire),
        );
        let init_status = RoomStatus {
            room_id: config.room_id.clone(),
            host_id: "local".to_owned(),
            runtime_id: config.mode_id.clone(),
            instance_id: "0".to_owned(),
            generation: 0,
            build_sha: resolved_build_sha,
            server_name: if config.server_name.is_empty() {
                config.room_id.clone()
            } else {
                config.server_name.clone()
            },
            mode_id: config.mode_id.clone(),
            map_name: collision.map.name.clone(),
            map: collision.map.name.clone(),
            maps: initial_maps,
            phase: if is_ranked { "prematch" } else { "live" },
            online: true,
            draining: init_locked,
            joinable: !init_locked && config.max_humans > 0,
            join_mode: if is_ranked { "ranked" } else { "open" },
            ranked: is_ranked,
            password_required: config.join_password.is_some(),
            tick: 0,
            tick_rate: TICK_HZ,
            humans: 0,
            human_count: 0,
            bots: initial_bots,
            bot_count: initial_bots,
            player_count: initial_bots,
            max_humans: config.max_humans,
            max_players: config.max_humans,
            max_party_size: config.max_humans.min(4),
            free_slots: config.max_humans,
            score_a: 0,
            score_b: 0,
            scores: StatusScores { a: 0, b: 0 },
            match_over: false,
            match_voided: false,
            match_seconds_remaining: if is_ranked { 0 } else { initial_duration },
            restart_seconds_remaining: None,
            board: Vec::new(),
            lobby: is_ranked.then(empty_prematch_lobby),
            top_player: None,
            doors_open: !is_ranked,
            avg_tick_us: 0,
            peak_tick_us: 0,
            p99_tick_us: 0,
            proto: GAME_PROTO,
            protocol_version: GAME_PROTO,
            input_datagrams: true,
            net_mirror: NetMirrorStatus::default(),
            connections: 0,
            tick_timing: None,
            bot_think: None,
            heatmap: None,
            host: None,
            web_transport: None,
            arena: None,
        };
        let (status_tx, status_rx) = watch::channel(init_status);
        let stop = Arc::new(AtomicBool::new(false));
        let draining = Arc::new(AtomicBool::new(false));
        let drain_flag_dir_cell = Arc::new(Mutex::new(drain_flag_dir));
        let build_sha_override = Arc::new(Mutex::new(build_sha));
        let session_mirrors: SessionMirrorMap = Arc::new(Mutex::new(HashMap::new()));
        let stop_flag = Arc::clone(&stop);
        let draining_flag = Arc::clone(&draining);
        let release_locked_flag = Arc::clone(&release_locked);
        let drain_flag_dir_loop = Arc::clone(&drain_flag_dir_cell);
        let build_sha_loop = Arc::clone(&build_sha_override);
        let session_mirrors_loop = Arc::clone(&session_mirrors);
        let room_id = config.room_id.clone();
        let mode_id = config.mode_id.clone();
        let join_password = config.join_password.clone();

        let thread = thread::Builder::new()
            .name(format!("doors-room-{room_id}"))
            .spawn(move || {
                run_room_loop(
                    config,
                    collision,
                    brain,
                    cmd_rx,
                    pose_tx,
                    status_tx,
                    stop_flag,
                    draining_flag,
                    release_locked_flag,
                    drain_flag_dir_loop,
                    build_sha_loop,
                    session_mirrors_loop,
                    on_exit,
                    authority,
                    host_channel,
                );
            })
            .expect("spawn doors-room thread");

        Self {
            handle: RoomHandle {
                room_id,
                mode_id,
                join_password,
                cmd_tx,
                pose_rx,
                status_rx,
                stop,
                draining,
                release_locked,
                drain_flag_dir: drain_flag_dir_cell,
                build_sha_override,
                session_mirrors,
                identity: Arc::default(),
            },
            thread: Some(thread),
        }
    }
}

impl Drop for RunningRoom {
    fn drop(&mut self) {
        self.handle.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn decode_move_input(
    keys: u8,
    yaw: f64,
    jump_override: Option<bool>,
    lunge_override: Option<bool>,
) -> MoveInput {
    MoveInput {
        forward: (keys & SNAP_KEY_FORWARD) != 0,
        backward: (keys & SNAP_KEY_BACKWARD) != 0,
        left: (keys & SNAP_KEY_LEFT) != 0,
        right: (keys & SNAP_KEY_RIGHT) != 0,
        jump: jump_override.unwrap_or((keys & SNAP_KEY_JUMP) != 0),
        sprint: (keys & SNAP_KEY_SPRINT) != 0,
        crouch: (keys & SNAP_KEY_CROUCH) != 0,
        melee_lunge: lunge_override.unwrap_or((keys & SNAP_KEY_MELEE_LUNGE) != 0),
        yaw,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_room_loop(
    config: RoomConfig,
    collision: Arc<MapCollision>,
    brain: Option<Box<dyn BotBrain>>,
    cmd_rx: Receiver<RoomCommand>,
    pose_tx: watch::Sender<Option<Arc<SharedSnapshot>>>,
    status_tx: watch::Sender<RoomStatus>,
    stop: Arc<AtomicBool>,
    draining: Arc<AtomicBool>,
    release_locked_flag: Arc<AtomicBool>,
    drain_flag_dir: Arc<Mutex<Option<PathBuf>>>,
    build_sha_override: Arc<Mutex<Option<String>>>,
    session_mirrors: SessionMirrorMap,
    on_exit: Option<RoomExitCallback>,
    authority: Arc<dyn AuthorityAdapter>,
    host_channel: Option<RoomHostChannel>,
) {
    let mut map_rev = if config.map_revision.is_empty() {
        default_map_revision(&collision.map)
    } else {
        config.map_revision.clone()
    };

    let mut pm = PlayerManager::new(Arc::clone(&collision), config.match_seed);
    pm.is_raid = config.mode_id == "raid";
    // Casual matches only. Ranked, raid, and zombots leave the rules off.
    pm.set_balance_rules(open_balance_rules(&config.mode_id));
    pm.set_intermission_seconds(config.intermission_seconds);
    let duration_s = if config.match_duration_seconds > 0 {
        config.match_duration_seconds
    } else {
        default_match_duration_seconds(&config.mode_id)
    };
    pm.set_match_duration_seconds(duration_s, 0);
    // After the duration setter, which would otherwise arm the live clock.
    if config.mode_id == "ranked" {
        pm.enable_prematch();
    }
    // Raid doors stay shut through the party wait. No competitive clock or win.
    if config.mode_id == "raid" {
        pm.set_raid_door_policy(RaidDoorPolicy::Idle, 0);
    }

    let mut life = Lifecycle::new_with_authority(&config, &collision, &map_rev, authority);
    let mut raid = RaidRuntime::new(config.mode_id == "raid", config.raid_catalog);
    if config.mode_id == "raid" && !raid.enabled() {
        eprintln!("[raid] room {} has no raid catalog; running it as a plain room", config.room_id);
    }
    let mut zombots = ZombotsRuntime::new(config.mode_id == "zombots");
    let worker = brain.map(|b| {
        let w = BotWorkerHandle::spawn(b);
        w.load_map(map_rev.clone(), Arc::clone(&collision));
        w
    });
    let mut bots = BotFill::new(
        worker,
        config.match_seed,
        life.bot_difficulty,
        config.no_bots_on_empty_server,
    );
    bots.set_pool_cap(config.max_humans);
    // Pad the human spawn and arm the wave machine before any fill. The worker
    // loaded the unpadded collision above; hand it the copy the sim walks.
    if zombots.enabled() {
        zombots.activate(&mut pm);
        life.zombots_hud = zombots.welcome_hud();
        map_rev = zombots.map_revision(&pm);
        if let Some(worker) = &bots.worker {
            worker.load_map(map_rev.clone(), Arc::clone(&pm.collision));
        }
    }
    // Initial community fill (humans + bots = autofill target). Raid pawns
    // and zombies come from their own plans, not this fill.
    let mut boot_out = Vec::new();
    if !pm.is_raid && !zombots.enabled() {
        bots.reconcile(&mut pm, life.rules, config.max_humans, 0, &mut boot_out);
    }
    // Official open population: greet the director (TS `HostChannel` hello).
    // It answers with the policy and the first identities.
    let mut director_map = collision.map.name.clone();
    send_to_director(
        host_channel.as_ref(),
        HostToDirector::Hello {
            runtime_id: config.mode_id.clone(),
            map: director_map.clone(),
            max_players: config.max_humans as i64,
        },
    );

    // Reliable outbound queues, keyed by roster player id.
    let mut sessions: Sessions = HashMap::new();
    // Transport session id -> roster player id (a reclaim maps a new session to an old id).
    let mut session_player: HashMap<String, String> = HashMap::new();
    // Roster player id -> its live transport session id.
    let mut player_session: HashMap<String, String> = HashMap::new();
    // Account (`sub`) -> roster player id, kept through connection-issue grace.
    let mut account_player: HashMap<String, String> = HashMap::new();
    // Reservation seats this room has already acked, by `jti` (`seat_acks.rs`).
    let mut seat_acked = crate::seat_acks::SeatAckLedger::new();
    let mut party_teams = room_rules::PartyTeams::default();
    // Roster player id -> tick at which connection-issue grace expires.
    let mut conn_issue_deadline: HashMap<String, u32> = HashMap::new();
    let mut edge_states: HashMap<String, EdgeCounterState> = HashMap::new();
    let mut due_bot_batches: VecDeque<ThinkBatchOutput> = VecDeque::new();
    // Skills fired since the last pose snapshot (spectator HUD).
    let mut skill_uses: Vec<(String, SkillId)> = Vec::new();
    let mut ready_scratch: Vec<ThinkBatchOutput> = Vec::new();
    let mut snap_writer = ByteWriter::with_capacity(1024);

    let tick_dur = Duration::from_secs_f64(1.0 / f64::from(TICK_HZ));
    let mut next_tick_at = Instant::now();
    let mut tick: u32 = 0;
    let mut total_us: u64 = 0;
    let mut peak_us: u64 = 0;
    let mut tick_hist = crate::tick_timing::TickHistogram::default();
    let mut tick_timing = TickTiming::new(TICK_HZ);
    let mut panicked = false;
    let mut cached_flag_draining = false;

    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now < next_tick_at {
            thread::sleep((next_tick_at - now).min(Duration::from_millis(2)));
            continue;
        }

        let mut steps = 0u32;
        while next_tick_at <= Instant::now() && steps < MAX_CATCH_UP_CHAIN {
            tick = tick.wrapping_add(1);
            let t0 = Instant::now();
            let mut phase_times = TickPhaseTimes::default();
            let mut last_apply = Duration::ZERO;
            let slot_draining = draining.load(Ordering::Acquire);
            if tick == 1 || tick.is_multiple_of(30) {
                let dir = drain_flag_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                cached_flag_draining = is_runtime_draining(dir.as_deref());
            }
            let release_locked = release_locked_flag.load(Ordering::Acquire);
            life.release_locked = release_locked;
            let is_draining = admission_locked(slot_draining || cached_flag_draining, release_locked);

            let tick_outcome = catch_unwind(AssertUnwindSafe(|| {
                // 1. Drain incoming commands non-blocking
                while let Ok(mut cmd) = cmd_rx.try_recv() {
                    // Per-player commands arrive keyed by transport session; rewrite to
                    // the roster player id. Commands from a replaced / dropped session
                    // no longer map and are discarded.
                    if let Some(sid) = cmd.player_session_id_mut() {
                        match session_player.get(sid.as_str()) {
                            Some(pid) => *sid = pid.clone(),
                            None => continue,
                        }
                        if sid.starts_with(SPECTATOR_ID_PREFIX)
                            && !matches!(cmd, RoomCommand::Ready { .. })
                        {
                            continue;
                        }
                    }
                    match cmd {
                        RoomCommand::InjectPanic => {
                            panic!("injected room panic for isolation test");
                        }
                        RoomCommand::ForceMatchEnd => {
                            if !pm.match_over {
                                pm.match_end_tick = tick;
                            }
                        }
                        RoomCommand::ReservationAck {
                            reservation_id,
                            status,
                            jti,
                        } => {
                            life.reporter.report_open_reservation_ack(
                                "",
                                &life.server_id,
                                reservation_id,
                                status,
                                jti,
                            );
                        }
                        RoomCommand::Join {
                            session_id,
                            account_id,
                            username,
                            profile,
                            event_tx,
                            reply,
                        } => {
                            // Raid gates first, before party cap and reclaim: TS runs them in
                            // `verifyJoinIdentity` (timed-out party -> ASSIGNMENT_INVALID, team or
                            // raid id disagreeing with the live raid -> AUTH_INVALID). That is a
                            // token refusal, not a full server, so no reservation ack is sent.
                            let raid_refusal = if !raid.enabled() {
                                None
                            } else if raid.party_blocked(
                                profile.party_id.as_deref(),
                                now_epoch_ms() as u64,
                            ) {
                                Some(join_errors::ASSIGNMENT_INVALID)
                            } else if raid.conflicts(&profile) {
                                Some(join_errors::AUTH_INVALID)
                            } else {
                                None
                            };
                            if let Some(code) = raid_refusal {
                                if let Some(tx) = reply {
                                    let _ = tx.send(Err(code));
                                }
                                continue;
                            }
                            // Party claim cannot exceed this runtime's supported max (human capacity
                            // and absolute claim ceiling, TS `GameServer.admitJoin`).
                            let supported_party = config.max_humans.clamp(1, 8) as u32;
                            if profile
                                .party_size
                                .is_some_and(|ps| ps > supported_party)
                            {
                                if let Some(tx) = reply {
                                    let _ = tx.send(Err(join_errors::ASSIGNMENT_INVALID));
                                }
                                continue;
                            }

                            // Reconnect / other tab: reclaim the account's roster player.
                            let reclaim_pid = account_id
                                .as_ref()
                                .and_then(|a| account_player.get(a))
                                .filter(|pid| {
                                    pm.get_player(pid)
                                        .is_some_and(|p| p.role == EntityRole::Human)
                                })
                                .cloned();
                            if let Some(pid) = reclaim_pid {
                                if let Some(old_sid) = player_session.remove(&pid) {
                                    session_player.remove(&old_sid);
                                    if let Some(old) = sessions.remove(&pid) {
                                        let mut rw = ByteWriter::with_capacity(160);
                                        encode_session_replaced(
                                            &mut rw,
                                            "joined_elsewhere",
                                            "Your account joined this match from another tab or device. This session was closed.",
                                        );
                                        // Dropping `old` after this closes the old session's
                                        // queue, so its socket loop ends after delivering it.
                                        let _ = old.tx.try_send(Arc::new(rw.into_vec()));
                                    }
                                }
                                conn_issue_deadline.remove(&pid);
                                edge_states.remove(&pid);
                                if let Some(p) = pm.get_player_mut(&pid) {
                                    p.connection_issue = false;
                                    p.input_queue.clear();
                                    p.last_input = None;
                                    // `applyReclaimProfile`: the new token's look wins.
                                    apply_profile(p, &profile);
                                    p.account_user_id = account_id.clone();
                                    p.party_id = profile.party_id.clone();
                                }
                                session_player.insert(session_id.clone(), pid.clone());
                                player_session.insert(pid.clone(), session_id.clone());
                                if let Some(tx) = event_tx {
                                    sessions.insert(
                                        pid.clone(),
                                        SessionOut {
                                            tx,
                                            needs_resync: std::cell::Cell::new(false),
                                        },
                                    );
                                }
                                life.afk.touch(&pid, now_epoch_ms());
                                if let Some(p) = pm.get_player(&pid) {
                                    let wire = player_to_wire(
                                        p,
                                        tick,
                                        WirePlayerMode::Full,
                                        &pm.collision.map,
                                    );
                                    let mut cw = ByteWriter::with_capacity(256);
                                    encode_player_connection_restored(&mut cw, &pid, &wire);
                                    broadcast_event(&sessions, cw.into_vec(), Some(&pid));
                                }
                                // Raise the live raid (no second activation) and try the load gate.
                                if raid.enabled() {
                                    let now_ms = now_epoch_ms() as u64;
                                    let fx =
                                        raid_activate(&mut pm, &mut raid, &life, &profile, now_ms);
                                    apply_raid_effects(
                                        fx,
                                        &mut pm,
                                        &mut raid,
                                        &mut life,
                                        &mut bots,
                                        &mut sessions,
                                        &mut session_player,
                                        &mut player_session,
                                        &mut account_player,
                                        &mut conn_issue_deadline,
                                        &mut edge_states,
                                        &mut due_bot_batches,
                                        &mut map_rev,
                                        &config,
                                        tick,
                                    );
                                    let fx = raid_maybe_start(&mut pm, &mut raid, &life, tick);
                                    apply_raid_effects(
                                        fx,
                                        &mut pm,
                                        &mut raid,
                                        &mut life,
                                        &mut bots,
                                        &mut sessions,
                                        &mut session_player,
                                        &mut player_session,
                                        &mut account_player,
                                        &mut conn_issue_deadline,
                                        &mut edge_states,
                                        &mut due_bot_batches,
                                        &mut map_rev,
                                        &config,
                                        tick,
                                    );
                                }
                                if let Some(tx) = reply {
                                    let _ = tx.send(
                                        encode_welcome(&pm, &config, &life, &pid, tick)
                                            .ok_or(join_errors::SERVER_FULL),
                                    );
                                }
                                continue;
                            }

                            let humans = pm
                                .players
                                .iter()
                                .filter(|p| p.role == EntityRole::Human)
                                .count();
                            let join_flag_draining = {
                                let dir = drain_flag_dir
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone();
                                is_runtime_draining(dir.as_deref())
                            };
                            let join_locked = admission_locked(
                                slot_draining || join_flag_draining,
                                release_locked,
                            );
                            // TS order: draining, then a name already in the match
                            // (a bot, or another account's player), then full.
                            let name_key = username.to_lowercase();
                            let name_taken = pm
                                .players
                                .iter()
                                .any(|p| p.name.to_lowercase() == name_key);
                            if !join_locked && name_taken {
                                if let Some(tx) = reply {
                                    let _ = tx.send(Err(join_errors::NAME_TAKEN));
                                }
                                continue;
                            }
                            if join_locked || humans >= config.max_humans {
                                if let Some(res_id) = profile.assignment_id {
                                    life.reporter.report_open_reservation_ack(
                                        "",
                                        &life.server_id,
                                        res_id,
                                        OpenReservationAckStatus::ServerFull,
                                        profile.jti,
                                    );
                                }
                                if let Some(tx) = reply {
                                    let _ = tx.send(Err(if join_locked {
                                        join_errors::SERVER_DRAINING
                                    } else {
                                        join_errors::SERVER_FULL
                                    }));
                                }
                                continue;
                            }
                            let now_ms = now_epoch_ms() as u64;
                            // Activate before the seat so the human spawns on wave 1's map.
                            // A dev join with no raid claims is crossroads / team A / party 2.
                            if raid.enabled() {
                                let fx = raid_activate(&mut pm, &mut raid, &life, &profile, now_ms);
                                apply_raid_effects(
                                    fx,
                                    &mut pm,
                                    &mut raid,
                                    &mut life,
                                    &mut bots,
                                    &mut sessions,
                                    &mut session_player,
                                    &mut player_session,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut edge_states,
                                    &mut due_bot_batches,
                                    &mut map_rev,
                                    &config,
                                    tick,
                                );
                            }
                            // Raid seats on the raid's human team. Zombots humans are A.
                            // Competitive: see `room_rules::join_team`.
                            let team = if raid.enabled() {
                                raid.human_team().unwrap_or(Team::A)
                            } else if zombots.enabled() {
                                ZOMBOTS_HUMAN_TEAM
                            } else {
                                // A party stays on one side.
                                party_teams.pick_team(
                                    &pm,
                                    profile.party_id.as_deref(),
                                    profile.party_size,
                                    now_ms,
                                )
                            };
                            let added = pm
                                .add_player(
                                    session_id.clone(),
                                    username,
                                    team,
                                    EntityRole::Human,
                                    tick,
                                )
                                .is_some();
                            if added {
                                if let Some(p) = pm.get_player_mut(&session_id) {
                                    apply_profile(p, &profile);
                                    p.account_user_id = account_id.clone();
                                    p.party_id = profile.party_id.clone();
                                }
                                if profile.synthetic {
                                    life.synthetic_players.insert(session_id.clone());
                                }
                                if let Some(p) = pm.get_player(&session_id) {
                                    life.replay.push_event(AuthoritativeEvent::HumanJoin {
                                        applied_tick: tick,
                                        player: roster_snapshot_from_player(p),
                                    });
                                }
                                life.note_replay_human_presence(&pm, &raid, tick);
                                // Ack a reservation seat the first time this room seats the jti,
                                // never again (reconnects must not double-count, TS
                                // `GameServer.admitJoin`). The room decides, not the host-wide
                                // anti-replay result: see `seat_acks.rs`.
                                if let (Some(res_id), Some(jti)) =
                                    (profile.assignment_id.clone(), profile.jti.clone())
                                    && seat_acked.first_seat(
                                        &jti,
                                        profile.admission_exp.unwrap_or(0),
                                        now_epoch_ms() as u64 / 1000,
                                    )
                                {
                                    life.reporter.report_open_reservation_ack(
                                        "",
                                        &life.server_id,
                                        res_id,
                                        OpenReservationAckStatus::MemberConnected,
                                        Some(jti),
                                    );
                                }
                                // A new roster player's id is its first session id.
                                session_player.insert(session_id.clone(), session_id.clone());
                                player_session.insert(session_id.clone(), session_id.clone());
                                if let Some(a) = account_id {
                                    account_player.insert(a, session_id.clone());
                                }
                                if let Some(tx) = event_tx {
                                    sessions.insert(
                                        session_id.clone(),
                                        SessionOut {
                                            tx,
                                            needs_resync: std::cell::Cell::new(false),
                                        },
                                    );
                                }
                                life.afk.add(&session_id, now_epoch_ms(), true);
                                if let Some(joined_p) = pm.get_player(&session_id) {
                                    let wire = player_to_wire(
                                        joined_p,
                                        tick,
                                        WirePlayerMode::Full,
                                        &pm.collision.map,
                                    );
                                    let mut jw = ByteWriter::with_capacity(256);
                                    encode_player_joined(&mut jw, &wire);
                                    broadcast_event(&sessions, jw.into_vec(), Some(&session_id));
                                }
                                if raid.enabled() {
                                    let fx = raid_maybe_start(&mut pm, &mut raid, &life, tick);
                                    apply_raid_effects(
                                        fx,
                                        &mut pm,
                                        &mut raid,
                                        &mut life,
                                        &mut bots,
                                        &mut sessions,
                                        &mut session_player,
                                        &mut player_session,
                                        &mut account_player,
                                        &mut conn_issue_deadline,
                                        &mut edge_states,
                                        &mut due_bot_batches,
                                        &mut map_rev,
                                        &config,
                                        tick,
                                    );
                                }
                                // Fill shrinks by one bot (humans + bots = autofill target),
                                // then rebalance votes re-evaluate. Raid skips the fill.
                                after_roster_change(
                                    &mut pm,
                                    &mut life,
                                    &mut bots,
                                    &mut raid,
                                    &mut sessions,
                                    &mut session_player,
                                    &mut player_session,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut edge_states,
                                    &mut due_bot_batches,
                                    &mut map_rev,
                                    &config,
                                    tick,
                                    RosterChange::Join,
                                );
                            }
                            if let Some(tx) = reply {
                                let welcome = if added {
                                    encode_welcome(&pm, &config, &life, &session_id, tick)
                                } else {
                                    None
                                };
                                let _ = tx.send(welcome.ok_or(join_errors::SERVER_FULL));
                            }
                        }
                        RoomCommand::Spectate {
                            session_id,
                            event_tx,
                            reply,
                        } => {
                            let id = format!("{SPECTATOR_ID_PREFIX}{session_id}");
                            let welcome = encode_welcome(&pm, &config, &life, &id, tick);
                            session_player.insert(session_id, id.clone());
                            sessions.insert(
                                id,
                                SessionOut {
                                    tx: event_tx,
                                    needs_resync: std::cell::Cell::new(false),
                                },
                            );
                            let _ = reply.send(welcome.ok_or(join_errors::SPECTATE_DENIED));
                        }
                        RoomCommand::Leave {
                            session_id,
                            intentional,
                        } => {
                            // A session already replaced by a reclaim no longer maps.
                            let Some(pid) = session_player.remove(&session_id) else {
                                continue;
                            };
                            player_session.remove(&pid);
                            sessions.remove(&pid);
                            edge_states.remove(&pid);
                            if pid.starts_with(SPECTATOR_ID_PREFIX) {
                                continue;
                            }
                            if intentional {
                                drop_player(
                                    &mut pm,
                                    &pid,
                                    &sessions,
                                    &mut life,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut raid,
                                );
                                after_roster_change(
                                    &mut pm,
                                    &mut life,
                                    &mut bots,
                                    &mut raid,
                                    &mut sessions,
                                    &mut session_player,
                                    &mut player_session,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut edge_states,
                                    &mut due_bot_batches,
                                    &mut map_rev,
                                    &config,
                                    tick,
                                    RosterChange::Leave(1),
                                );
                            } else if let Some(p) = pm.get_player_mut(&pid) {
                                // TS `Player.markConnectionIssue`: keep the roster slot for
                                // the grace window, stop applying stale input, reset RTT.
                                p.connection_issue = true;
                                p.input_queue.clear();
                                p.last_input = None;
                                p.ping_filter = doors_sim::PingFilter::default();
                                p.ping_ms = 0.0;
                                conn_issue_deadline.insert(
                                    pid.clone(),
                                    tick.saturating_add(CONNECTION_ISSUE_TIMEOUT_TICKS),
                                );
                                let mut cw = ByteWriter::with_capacity(32);
                                encode_player_connection_issue(
                                    &mut cw,
                                    &pid,
                                    CONNECTION_ISSUE_TIMEOUT_SECONDS,
                                );
                                broadcast_event(&sessions, cw.into_vec(), None);
                            }
                        }
                        RoomCommand::Input { session_id, frame } => {
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                if is_meaningful_input(
                                    frame.keys,
                                    frame.yaw,
                                    frame.pitch,
                                    p.yaw,
                                    p.pitch,
                                ) {
                                    life.afk.touch(&session_id, now_epoch_ms());
                                }
                                let inp = decode_move_input(frame.keys, frame.yaw, None, None);
                                p.queue_input(frame.sequence, inp, frame.pitch);
                            }
                        }
                        RoomCommand::InputBatch { session_id, frames } => {
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                let mut active = false;
                                for frame in frames {
                                    active |= is_meaningful_input(
                                        frame.keys,
                                        frame.yaw,
                                        frame.pitch,
                                        p.yaw,
                                        p.pitch,
                                    );
                                    let inp = decode_move_input(frame.keys, frame.yaw, None, None);
                                    p.queue_input(frame.sequence, inp, frame.pitch);
                                }
                                if active {
                                    life.afk.touch(&session_id, now_epoch_ms());
                                }
                            }
                        }
                        RoomCommand::InputDg { session_id, pkt } => {
                            let st = edge_states.entry(session_id.clone()).or_default();
                            let Some((jump_edge, lunge_edge)) = st.accept(&pkt) else {
                                continue;
                            };
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                let inp = decode_move_input(
                                    pkt.frame.keys,
                                    pkt.frame.yaw,
                                    Some(jump_edge),
                                    Some(lunge_edge),
                                );
                                if jump_edge
                                    || lunge_edge
                                    || is_meaningful_input(
                                        pkt.frame.keys,
                                        pkt.frame.yaw,
                                        pkt.frame.pitch,
                                        p.yaw,
                                        p.pitch,
                                    )
                                {
                                    life.afk.touch(&session_id, now_epoch_ms());
                                }
                                p.queue_input(pkt.frame.sequence, inp, pkt.frame.pitch);
                            }
                        }
                        RoomCommand::Aim {
                            session_id,
                            kind,
                            pkt,
                        } => {
                            // `markShot` / `markMelee` touch activity.
                            life.afk.touch(&session_id, now_epoch_ms());
                            let fire_kind = match kind {
                                PendingWeaponKind::Shoot => RecordedFireKind::Shoot,
                                PendingWeaponKind::Melee => RecordedFireKind::Melee,
                            };
                            life.replay.record_action_effect(SimActionEffect::Fire {
                                tick,
                                player_id: session_id.clone(),
                                fire_kind,
                                aim: RecordedFireAim {
                                    yaw: f64::from(pkt.yaw),
                                    pitch: f64::from(pkt.pitch),
                                    origin: pkt.origin.map(|[x, y, z]| {
                                        [f64::from(x), f64::from(y), f64::from(z)]
                                    }),
                                    client_tick: pkt.client_tick,
                                    last_applied_snapshot_tick: pkt.last_applied_snapshot_tick,
                                },
                                rewind_stamp: None,
                            });
                            pm.enqueue_weapon(PendingWeapon {
                                kind,
                                shooter_id: session_id,
                                yaw: f64::from(pkt.yaw),
                                pitch: f64::from(pkt.pitch),
                                origin: pkt.origin.map(|[x, y, z]| {
                                    Vec3::new(f64::from(x), f64::from(y), f64::from(z))
                                }),
                                client_tick: pkt.client_tick,
                                last_applied_snapshot_tick: pkt.last_applied_snapshot_tick,
                                vol_drop_pct: 0.0,
                            });
                        }
                        RoomCommand::Interact {
                            session_id,
                            yaw,
                            pitch,
                        } => {
                            // A buy or a revive is not movement, so it does not reset AFK.
                            zombots.queue_interact(&session_id, yaw, pitch);
                        }
                        RoomCommand::Reload { session_id } => {
                            life.afk.touch(&session_id, now_epoch_ms());
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                p.start_reload(tick);
                                life.replay.record_action_effect(SimActionEffect::Reload {
                                    tick,
                                    player_id: session_id,
                                });
                            }
                        }
                        RoomCommand::WeaponSwitch {
                            session_id,
                            weapon_id,
                        } => {
                            life.afk.touch(&session_id, now_epoch_ms());
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                p.start_weapon_switch(weapon_id, tick);
                                life.replay
                                    .record_action_effect(SimActionEffect::WeaponSelect {
                                        tick,
                                        player_id: session_id,
                                        weapon: weapon_id,
                                    });
                            }
                        }
                        RoomCommand::Pong { session_id, rtt_ms } => {
                            // TS sessionEvents Pong: drop stale / clock-skewed samples
                            // (never clamp them into the filter), humans only.
                            if rtt_ms.is_finite()
                                && (0.0..=15_000.0).contains(&rtt_ms)
                                && let Some(p) = pm.get_player_mut(&session_id)
                                && p.role == EntityRole::Human
                            {
                                p.ping_filter.observe(rtt_ms);
                                // TS `Player.observeRtt`: first sample raw, then the EWMA.
                                p.ping_ms = js_round(if p.ping_filter.sample_count == 1 {
                                    rtt_ms
                                } else {
                                    p.ping_filter.ewma_ms
                                });
                            }
                        }
                        RoomCommand::Ability {
                            session_id,
                            ability,
                        } => {
                            life.afk.touch(&session_id, now_epoch_ms());
                            if let Some(ability) = ability {
                                if pm.handle_ability(&session_id, ability, tick)
                                    && let Some(skill) = SkillId::parse(ability)
                                {
                                    skill_uses.push((session_id.clone(), skill));
                                }
                                life.replay.record_action_effect(SimActionEffect::Ability {
                                    tick,
                                    player_id: session_id,
                                    ability: ability.to_owned(),
                                });
                            }
                        }
                        RoomCommand::SkillLoadout { session_id, slots } => {
                            if let Some(p) = pm.get_player_mut(&session_id) {
                                let slots: Vec<Option<String>> = slots
                                    .into_iter()
                                    .map(|slot| slot.map(str::to_owned))
                                    .collect();
                                p.set_skill_loadout(Some(&slots));
                            }
                        }
                        RoomCommand::ChangeTeam { session_id, target } => {
                            let mut out = Vec::new();
                            let rules = life.rules;
                            if life.rebalance.handle_change_team(
                                &mut pm,
                                rules,
                                &session_id,
                                target,
                                tick,
                                &mut out,
                            ) {
                                deliver(&sessions, out);
                                // Under fill: may add a bot on the lighter side after the flip.
                                after_roster_change(
                                    &mut pm,
                                    &mut life,
                                    &mut bots,
                                    &mut raid,
                                    &mut sessions,
                                    &mut session_player,
                                    &mut player_session,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut edge_states,
                                    &mut due_bot_batches,
                                    &mut map_rev,
                                    &config,
                                    tick,
                                    RosterChange::Other,
                                );
                            } else {
                                deliver(&sessions, out);
                            }
                        }
                        RoomCommand::TeamRebalanceVote { session_id, vote } => {
                            let mut out = Vec::new();
                            let rules = life.rules;
                            life.rebalance.handle_vote(
                                &pm,
                                rules,
                                &session_id,
                                vote,
                                tick,
                                &mut out,
                            );
                            deliver(&sessions, out);
                        }
                        RoomCommand::MapVote {
                            session_id,
                            map_name,
                        } => {
                            // `MapVote.cast`: only during intermission, only catalog maps.
                            if pm.match_over
                                && let Some(entry) = find_map(&life.catalog, &map_name)
                            {
                                life.map_votes.insert(session_id, entry.name.clone());
                                let state = map_vote_state(&life.catalog, &life.map_votes);
                                let mut vw = ByteWriter::with_capacity(64);
                                encode_map_vote_state(&mut vw, &state);
                                broadcast_event(&sessions, vw.into_vec(), None);
                            }
                        }
                        RoomCommand::MapLoaded { session_id } => {
                            raid.note_loaded(&session_id);
                            zombots.mark_loaded(&session_id);
                            if raid.enabled() {
                                let fx = raid_maybe_start(&mut pm, &mut raid, &life, tick);
                                apply_raid_effects(
                                    fx,
                                    &mut pm,
                                    &mut raid,
                                    &mut life,
                                    &mut bots,
                                    &mut sessions,
                                    &mut session_player,
                                    &mut player_session,
                                    &mut account_player,
                                    &mut conn_issue_deadline,
                                    &mut edge_states,
                                    &mut due_bot_batches,
                                    &mut map_rev,
                                    &config,
                                    tick,
                                );
                            }
                        }
                        RoomCommand::AdminCommand {
                            session_id,
                            outcome,
                        } => {
                            let (result, emit_bot_tracking) = match outcome {
                                Err(rejected) => (rejected, None),
                                Ok(claims) => {
                                    let is_track_bots =
                                        matches!(claims.args, AdminArgs::TrackBots);
                                    let result = run_admin_command(
                                        &claims,
                                        &mut AdminRoom {
                                            pm: &mut pm,
                                            life: &mut life,
                                            bots: &mut bots,
                                            raid: &mut raid,
                                            sessions: &mut sessions,
                                            session_player: &mut session_player,
                                            player_session: &mut player_session,
                                            account_player: &mut account_player,
                                            conn_issue_deadline: &mut conn_issue_deadline,
                                            edge_states: &mut edge_states,
                                            due_bot_batches: &mut due_bot_batches,
                                            map_rev: &mut map_rev,
                                            config: &config,
                                            tick,
                                        },
                                    );
                                    eprintln!(
                                        "[doors-server] admin cmd={} user={} player={session_id} ok={} {}",
                                        claims.cmd,
                                        claims.sub,
                                        result.ok,
                                        if result.ok {
                                            format!(
                                                "msg={}",
                                                result.message.as_deref().unwrap_or("")
                                            )
                                        } else {
                                            format!("err={}", result.error.as_deref().unwrap_or(""))
                                        }
                                    );
                                    let tracking = (result.ok && is_track_bots)
                                        .then(|| life.heatmaps.bot_tracking_engaged());
                                    (result, tracking)
                                }
                            };
                            unicast_event(&sessions, &session_id, result.encode());
                            if let Some(engaged) = emit_bot_tracking {
                                let mut bw = ByteWriter::with_capacity(8);
                                encode_bot_heatmap_tracking(&mut bw, engaged);
                                unicast_event(&sessions, &session_id, bw.into_vec());
                            }
                        }
                        RoomCommand::MatchReady { session_id, ready } => {
                            // TS `handleMatchReady`: an unchanged vote only
                            // re-broadcasts so the client stays in sync.
                            let changed = pm.set_match_ready(&session_id, ready);
                            broadcast_prematch_if_enabled(&pm, &sessions);
                            if changed && pm.try_start_live_from_ready(tick) {
                                life.reset_match_tracking();
                                life.rotate_replay_identity(&pm, &raid, tick);
                                life.replay.notify_match_start(&life.runtime_match_id, &pm);
                                emit_match_start(&pm, &sessions, tick);
                            }
                        }
                        RoomCommand::RequestPoseHeartbeat { reply } => {
                            let snap = build_shared_snapshot(&pm, tick, Some(wire_phase(&pm)));
                            let _ = reply.send(Arc::new(snap));
                        }
                        RoomCommand::Ready { session_id, reply } => {
                            let _ =
                                reply.send(encode_resync(&pm, &config, &life, &session_id, tick));
                        }
                    }
                }

                // 1a. Raid agent encounter and staggered pawns, before weapons.
                // Competitive door drops no-op while the raid policy is not off.
                if raid.enabled() {
                    let fx = raid.before_weapons(&mut pm, tick);
                    apply_raid_effects(
                        fx,
                        &mut pm,
                        &mut raid,
                        &mut life,
                        &mut bots,
                        &mut sessions,
                        &mut session_player,
                        &mut player_session,
                        &mut account_player,
                        &mut conn_issue_deadline,
                        &mut edge_states,
                        &mut due_bot_batches,
                        &mut map_rev,
                        &config,
                        tick,
                    );
                }

                // 1a-ii. Official population: director messages (TS
                // `HostChannel.dispatch`), then `tickChurn`. Raid and zombots
                // rooms hold directed bots only.
                if !pm.is_raid && !zombots.enabled() {
                    let mut out = Vec::new();
                    if let Some(ch) = &host_channel {
                        while let Ok(msg) = ch.from_director.try_recv() {
                            match msg {
                                DirectorToHost::SetPolicy { churn, seed_map_votes } => {
                                    bots.set_churn_policy(churn);
                                    bots.set_vote_seed_policy(seed_map_votes);
                                }
                                DirectorToHost::PutIdentities(rows) => {
                                    // The line parser drops invalid rows silently.
                                    let rows = rows.into_iter().filter_map(PoolIdentity::sanitized).collect();
                                    let res = bots.put_pool_identities(&mut pm, rows, tick, &mut out);
                                    flush_director_events(&mut bots, Some(ch));
                                    send_to_director(
                                        Some(ch),
                                        HostToDirector::IdentitiesAccepted {
                                            accepted: res.accepted,
                                            dropped: res.dropped,
                                        },
                                    );
                                }
                                DirectorToHost::SetPing { pawn_id, ping_ms } => {
                                    bots.set_pawn_ping(&mut pm, &pawn_id, ping_ms);
                                }
                            }
                        }
                    }
                    bots.tick_churn(&mut pm, life.rules, config.max_humans, now_epoch_ms(), tick, &mut out);
                    if !out.is_empty() {
                        forget_departed_votes(&pm, &mut life);
                        deliver(&sessions, out);
                    }
                    flush_director_events(&mut bots, host_channel.as_ref());
                    if host_channel.is_some() && pm.collision.map.name != director_map {
                        director_map.clone_from(&pm.collision.map.name);
                        send_to_director(
                            host_channel.as_ref(),
                            HostToDirector::MapChanged { map: director_map.clone() },
                        );
                    }
                }

                // 1b. Grey agent door drops (TS `tickHousekeeping`, before bot
                // apply / weapons): open -> closed edge with humans present.
                if !zombots.enabled() {
                    let humans_present = room_rules::human_count(&pm) > 0;
                    let dropped = pm.tick_agent_door_drops(tick, humans_present);
                    if !dropped.is_empty() {
                        let mut out = Vec::new();
                        bots.agents_joined(&pm, &dropped, tick, &mut out);
                        deliver(&sessions, out);
                    }
                }

                // 2. Pull finished bot batches from the worker thread
                let bots_started = Instant::now();
                if let Some(worker) = &bots.worker {
                    ready_scratch.clear();
                    worker.drain_ready(&mut ready_scratch);
                    for batch in ready_scratch.drain(..) {
                        if batch.apply_tick.saturating_add(1) >= tick {
                            due_bot_batches.push_back(batch);
                        }
                    }
                }

                // 3. Release due bot decisions (apply_tick <= tick with 1-tick
                // slack), then run every bot's held segment for this sim tick.
                while let Some(front) = due_bot_batches.front() {
                    if front.apply_tick > tick {
                        break;
                    }
                    let batch = due_bot_batches.pop_front().unwrap();
                    if batch.apply_tick.saturating_add(1) >= tick {
                        for dec in &batch.decisions {
                            release_bot_decision(&mut pm, &mut bots.apply, dec, batch.tick, tick);
                        }
                    }
                }
                apply_bot_ticks(&mut pm, &mut life.replay, &mut bots.apply, &mut skill_uses, tick);
                last_apply = bots_started.elapsed();
                phase_times.bots += last_apply;

                // 4. Weapons, then zombots buys and revives, then movement.
                // One weapon flush. `step_tick` would make a buy a tick late.
                life.replay.enter_step();
                let weapons_doors_open = pm.doors_open;
                let combat = pm.step_weapons(tick);
                let zfx = zombots.step(&mut pm, tick, &combat);
                apply_zombots_effects(
                    zfx,
                    &mut zombots,
                    &mut pm,
                    &mut raid,
                    &mut life,
                    &mut bots,
                    &mut sessions,
                    &mut session_player,
                    &mut player_session,
                    &mut account_player,
                    &mut conn_issue_deadline,
                    &mut edge_states,
                    &mut due_bot_batches,
                    &mut map_rev,
                    &config,
                    tick,
                );
                // Raid: respawns wait for the wave and fail rules below (TS
                // `handleRaidScores` runs before `processRespawns`), so a
                // same-tick respawn lands on the next stage's map.
                let mut tick_res = if pm.is_raid {
                    pm.step_world_rules(tick)
                } else {
                    pm.step_world(tick)
                };
                tick_res.combat_burst = combat;
                // Non-sim heatmap shoot facts (weapons-time door phase) + spatial sample.
                let heatmap_started = Instant::now();
                for oc in &tick_res.combat_burst {
                    if !oc.melee
                        && let Some(shooter) = pm.get_player(&oc.shooter_id)
                    {
                        let synthetic = life.synthetic_players.contains(&shooter.id)
                            || shooter
                                .account_user_id
                                .as_deref()
                                .is_some_and(is_synthetic_user_id);
                        life.heatmaps
                            .record_shoot(shooter, synthetic, Some(weapons_doors_open));
                    }
                }
                life.heatmaps.tick(
                    &pm.players,
                    &life.synthetic_players,
                    pm.match_phase(),
                    tick,
                    pm.doors_open,
                );
                phase_times.heatmap += heatmap_started.elapsed();
                if !sessions.is_empty() {
                    let emit_started = Instant::now();
                    emit_sim_tick_events(&pm, &tick_res, &sessions, tick);
                    phase_times.emit += emit_started.elapsed();
                }
                // Dead agents leave after the kill is broadcast (TS
                // `pruneDeadAgents`); the last one starts the door power-up.
                {
                    let pruned = pm.prune_dead_agents(tick);
                    if !pruned.is_empty() {
                        let mut out = Vec::new();
                        bots.agents_left(&pruned, &mut out);
                        deliver(&sessions, out);
                    }
                }
                let scores_started = Instant::now();
                if pm.is_raid {
                    if !tick_res.scores.is_empty() {
                        let fx = raid_scores(&mut pm, &mut raid, &life, tick, &tick_res.scores);
                        apply_raid_effects(
                            fx,
                            &mut pm,
                            &mut raid,
                            &mut life,
                            &mut bots,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                        );
                    }
                    if !pm.match_over {
                        let fx = raid_fail(&mut pm, &mut raid, &life, tick, now_epoch_ms() as u64);
                        apply_raid_effects(
                            fx,
                            &mut pm,
                            &mut raid,
                            &mut life,
                            &mut bots,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                        );
                    }
                    tick_res.respawns = pm.step_respawns(tick);
                    if !sessions.is_empty() {
                        emit_respawns(&pm, &tick_res.respawns, &sessions, tick);
                    }
                }
                if tick_res.game_over && !pm.is_raid && !zombots.enabled() {
                    // Intermission: open the map vote, drop the rebalance mandate.
                    // The sim scheduled the sit (`set_intermission_seconds`), so a
                    // checkpoint taken during intermission carries `restartAtTick`.
                    life.restart_at_tick = pm.restart_at_tick;
                    life.map_votes.clear();
                    send_to_director(host_channel.as_ref(), HostToDirector::MatchOver);
                    // `mapVote.begin`: pool pawns cast their seeded ballots.
                    if !should_hold_match_restart(life.release_locked) && !life.catalog.is_empty() {
                        let names: Vec<String> = life.catalog.iter().map(|m| m.name.clone()).collect();
                        life.map_votes.extend(bots.seed_map_votes(&names));
                    }
                    life.game_over_winner = match tick_res.game_over_winner {
                        Some(Team::A) => GameOverWinner::A,
                        Some(Team::B) => GameOverWinner::B,
                        None => GameOverWinner::Draw,
                    };
                    let mut out = Vec::new();
                    let rules = life.rules;
                    life.rebalance.on_match_over(&pm, rules, &mut out);
                    deliver(&sessions, out);
                    if let Some(go) = build_game_over(&pm, &config, &life, tick) {
                        let mut gw = ByteWriter::with_capacity(512);
                        encode_game_over_packet(&mut gw, &go);
                        broadcast_event(&sessions, gw.into_vec(), None);
                        report_match_end(&pm, &raid, &mut life, &go, now_epoch_ms() as i64, None, tick);
                    }
                    // Intermission lobby.
                    broadcast_prematch_if_enabled(&pm, &sessions);
                }

                phase_times.scores += scores_started.elapsed();

                // 4a-i-b. Replay tick fan-out + deferred match-end flush.
                life.replay.exit_step();
                {
                    let replay_events = events_from_sim_tick(&pm, &tick_res);
                    life.replay.deliver_tick(
                        tick,
                        &pm,
                        &life.synthetic_players,
                        replay_events,
                    );
                    life.replay.flush_pending_end(
                        &life.runtime_match_id,
                        tick,
                        &pm,
                        &life.synthetic_players,
                    );
                }

                // 4a-ii. Live participation tracking + poll authority progression responses.
                if !pm.match_over && pm.is_live() {
                    if life.live_started_at_ms.is_none() {
                        life.live_started_at_ms = Some(now_epoch_ms() as i64);
                    }
                    for p in &pm.players {
                        if p.role == EntityRole::Human && !p.afk && !p.connection_issue {
                            *life.active_ticks.entry(p.id.clone()).or_insert(0) += 1;
                        }
                    }
                }
                {
                    let prog_humans: Vec<ProgressionHuman> = pm
                        .players
                        .iter()
                        .filter(|p| p.role == EntityRole::Human)
                        .map(|p| ProgressionHuman {
                            id: p.id.clone(),
                            account_user_id: p.account_user_id.clone(),
                            socket_id: sessions.contains_key(&p.id).then(|| p.id.clone()),
                        })
                        .collect();
                    for delivery in life.reporter.poll_progression(&prog_humans) {
                        if let Some(out) = sessions.get(&delivery.socket_id) {
                            let mut pw = ByteWriter::with_capacity(200);
                            encode_match_progression(&mut pw, &delivery.packet);
                            let _ = out.tx.try_send(Arc::new(pw.into_vec()));
                        }
                    }
                }

                // 4b. End of intermission (`finishIntermission`): apply the winning
                // map vote, then start the next match. Raid and zombots dismiss
                // to the menu instead of rotating a map.
                if pm.is_raid {
                    let fx = raid.close_if_due(&pm, tick);
                    apply_raid_effects(
                        fx,
                        &mut pm,
                        &mut raid,
                        &mut life,
                        &mut bots,
                        &mut sessions,
                        &mut session_player,
                        &mut player_session,
                        &mut account_player,
                        &mut conn_issue_deadline,
                        &mut edge_states,
                        &mut due_bot_batches,
                        &mut map_rev,
                        &config,
                        tick,
                    );
                } else if zombots.enabled() {
                    let fx = zombots.close_if_due(&pm, tick);
                    if fx.then_reset {
                        apply_zombots_effects(
                            fx,
                            &mut zombots,
                            &mut pm,
                            &mut raid,
                            &mut life,
                            &mut bots,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                        );
                    }
                } else if life.restart_at_tick.is_some_and(|at| tick >= at) {
                    life.restart_at_tick = None;
                    if should_hold_match_restart(life.release_locked) {
                        // Coordinated release drain: return remaining humans to menu
                        // as a real leave and do not start a rematch.
                        pm.restart_at_tick = None;
                        let human_ids: Vec<String> = pm
                            .players
                            .iter()
                            .filter(|p| p.role == EntityRole::Human)
                            .map(|p| p.id.clone())
                            .collect();
                        let held_leaves = human_ids.len();
                        for pid in human_ids {
                            if let Some(out) = sessions.get(&pid) {
                                let mut kw = ByteWriter::with_capacity(64);
                                encode_kicked(
                                    &mut kw,
                                    "return_to_menu",
                                    "Returning to main menu.",
                                );
                                let _ = out.tx.try_send(Arc::new(kw.into_vec()));
                            }
                            if let Some(sid) = player_session.remove(&pid) {
                                session_player.remove(&sid);
                            }
                            sessions.remove(&pid);
                            edge_states.remove(&pid);
                            drop_player(
                                &mut pm,
                                &pid,
                                &sessions,
                                &mut life,
                                &mut account_player,
                                &mut conn_issue_deadline,
                                &mut raid,
                            );
                        }
                        after_roster_change(
                            &mut pm,
                            &mut life,
                            &mut bots,
                            &mut raid,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                            RosterChange::Leave(held_leaves),
                        );
                    } else {
                        let winner = {
                            let mut random = || life.rng.next_f64();
                            resolve_map_winner(&life.catalog, &life.map_votes, &mut random)
                                .filter(|m| m.name != pm.collision.map.name)
                                .cloned()
                        };
                        life.map_votes.clear();
                        life.rebalance.reset();
                        life.afk.touch_all(now_epoch_ms());
                        // Grey agents are match-scoped (TS `clearAgents` before respawn).
                        {
                            let cleared = pm.clear_agents();
                            let mut out = Vec::new();
                            bots.agents_left(&cleared, &mut out);
                            deliver(&sessions, out);
                        }
                        if let Some(next) = winner {
                            switch_map(
                                &mut pm,
                                &mut bots,
                                &mut due_bot_batches,
                                &mut map_rev,
                                &sessions,
                                &next,
                                None,
                                tick,
                            );
                        } else {
                            pm.reset_match(None, tick);
                            emit_match_start(&pm, &sessions, tick);
                        }
                        life.reset_match_tracking();
                        life.rotate_replay_identity(&pm, &raid, tick);
                        life.replay.notify_match_start(&life.runtime_match_id, &pm);
                    }
                }

                // 4c. ~1 Hz Ping for RTT measurement + server load & net-mirror telemetry
                if tick.is_multiple_of(TICK_HZ) && !sessions.is_empty() {
                    let budget_ms = 1000.0 / (TICK_HZ as f32);
                    let avg_ms = if tick > 0 {
                        (total_us as f32 / tick as f32) / 1000.0
                    } else {
                        0.0
                    };
                    let peak_ms = peak_us as f32 / 1000.0;
                    let srv = Some(PingSrvTelemetry {
                        hz: TICK_HZ as u8,
                        avg: (avg_ms / budget_ms).min(9.99),
                        peak: (peak_ms / budget_ms).min(9.99),
                        budget_ms,
                    });
                    let ping_t = now_epoch_ms();
                    let mirrors_snapshot: HashMap<String, ClientNetMirror> = {
                        let guard = session_mirrors
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        guard
                            .iter()
                            .map(|(sid, (_, m))| {
                                let mut mg = m.lock().unwrap_or_else(|e| e.into_inner());
                                mg.note_ping_interval();
                                (sid.clone(), mg.clone())
                            })
                            .collect()
                    };
                    let host_mirror = summarize_net_mirrors(mirrors_snapshot.values());
                    for (pid, out) in &sessions {
                        let m = player_session
                            .get(pid)
                            .and_then(|sid| mirrors_snapshot.get(sid));
                        let net = Some(PingNetTelemetry {
                            v_sent: m.map_or(0, |x| x.volatile_sent.min(u32::MAX as u64) as u32),
                            v_drop: m.map_or(0, |x| x.volatile_drops.min(u32::MAX as u64) as u32),
                            hb: m.map_or(0, |x| x.reliable_heartbeats.min(u32::MAX as u64) as u32),
                            peak_wb: m.map_or(0, |x| x.peak_write_buffer.min(u32::MAX as usize) as u32),
                            h_sent: host_mirror.volatile_sent.min(u32::MAX as u64) as u32,
                            h_drop: host_mirror.volatile_drops.min(u32::MAX as u64) as u32,
                            h_peak_wb: host_mirror.peak_write_buffer.min(u32::MAX as usize) as u32,
                            h_drop_clients: host_mirror.clients_with_drops.min(u32::MAX as usize) as u32,
                            rw_clamp: None,
                        });
                        let mut pw = ByteWriter::with_capacity(96);
                        encode_ping(
                            &mut pw,
                            &PingPayload {
                                t: ping_t,
                                srv,
                                net,
                            },
                        );
                        let _ = out.tx.try_send(Arc::new(pw.into_vec()));
                    }
                }

                // 4d. Connection-issue grace expiry -> permanent leave.
                if !conn_issue_deadline.is_empty() {
                    let expired: Vec<String> = conn_issue_deadline
                        .iter()
                        .filter(|(_, at)| tick >= **at)
                        .map(|(pid, _)| pid.clone())
                        .collect();
                    let expired_count = expired.len();
                    let any = expired_count > 0;
                    for pid in expired {
                        drop_player(
                            &mut pm,
                            &pid,
                            &sessions,
                            &mut life,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut raid,
                        );
                    }
                    if any {
                        after_roster_change(
                            &mut pm,
                            &mut life,
                            &mut bots,
                            &mut raid,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                            RosterChange::Leave(expired_count),
                        );
                    }
                }

                // 4e. AFK flag / countdown on every human row; hard kick after
                // AFK_KICK_MS of flagged idle (not during intermission).
                // Raid accum runs after the flag is current. Dead raiders skip
                // the shared kick while a raid match exists.
                let mut afk_kicks = life.afk.update(&mut pm, now_epoch_ms());
                if raid.has_match() {
                    afk_kicks.retain(|pid| pm.get_player(pid).is_some_and(|p| p.alive));
                    for pid in &afk_kicks {
                        if let Some(account) =
                            pm.get_player(pid).and_then(|p| p.account_user_id.clone())
                        {
                            raid.mark_ineligible(&account);
                        }
                    }
                }
                for pid in raid.accumulate_afk(&mut pm) {
                    if !afk_kicks.contains(&pid) {
                        afk_kicks.push(pid);
                    }
                }
                // The load gate owns humans who never sent MapLoaded. Downed,
                // dead, and match-over humans are not the shared AFK kick.
                if zombots.enabled() {
                    let late = zombots.load_timeouts(&pm, now_epoch_ms());
                    afk_kicks.retain(|pid| {
                        zombots.is_loaded(pid)
                            && !pm.match_over
                            && pm.get_player(pid).is_some_and(|p| p.alive && !p.downed)
                    });
                    if !late.is_empty() {
                        apply_zombots_effects(
                            ZombotsEffects {
                                dismiss: late,
                                ..ZombotsEffects::default()
                            },
                            &mut zombots,
                            &mut pm,
                            &mut raid,
                            &mut life,
                            &mut bots,
                            &mut sessions,
                            &mut session_player,
                            &mut player_session,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut edge_states,
                            &mut due_bot_batches,
                            &mut map_rev,
                            &config,
                            tick,
                        );
                    }
                }
                if !afk_kicks.is_empty() {
                    for pid in &afk_kicks {
                        if let Some(old_sid) = player_session.remove(pid) {
                            session_player.remove(&old_sid);
                        }
                        edge_states.remove(pid);
                        if let Some(out) = sessions.remove(pid) {
                            let mut kw = ByteWriter::with_capacity(96);
                            encode_kicked(
                                &mut kw,
                                "afk",
                                "You were removed for being away from keyboard too long.",
                            );
                            // Dropping `out` closes the queue after this frame.
                            let _ = out.tx.try_send(Arc::new(kw.into_vec()));
                        }
                        drop_player(
                            &mut pm,
                            pid,
                            &sessions,
                            &mut life,
                            &mut account_player,
                            &mut conn_issue_deadline,
                            &mut raid,
                        );
                    }
                    after_roster_change(
                        &mut pm,
                        &mut life,
                        &mut bots,
                        &mut raid,
                        &mut sessions,
                        &mut session_player,
                        &mut player_session,
                        &mut account_player,
                        &mut conn_issue_deadline,
                        &mut edge_states,
                        &mut due_bot_batches,
                        &mut map_rev,
                        &config,
                        tick,
                        RosterChange::Leave(afk_kicks.len()),
                    );
                }

                // 4f. Voted rebalance: fire or cancel the pending swap.
                {
                    let mut out = Vec::new();
                    let rules = life.rules;
                    life.rebalance.tick(&mut pm, rules, tick, &mut out);
                    if !out.is_empty() {
                        deliver(&sessions, out);
                    }
                }

                // 4g. Resync sessions whose reliable queue overflowed, once a
                // Welcome + full Snapshot fits again.
                for (pid, out) in &sessions {
                    if !out.needs_resync.get() || out.tx.capacity() * 2 < out.tx.max_capacity() {
                        continue;
                    }
                    for frame in encode_resync(&pm, &config, &life, pid, tick) {
                        let _ = out.tx.try_send(Arc::new(frame));
                    }
                    out.needs_resync.set(false);
                }

                // 5. 20 Hz pose snapshot broadcast (drop-oldest via watch channel)
                if tick.is_multiple_of(SNAPSHOT_EVERY_TICKS) {
                    let emit_started = Instant::now();
                    let snap = build_shared_snapshot_into(
                        &mut snap_writer,
                        &pm,
                        tick,
                        Some(wire_phase(&pm)),
                    );
                    let _ = pose_tx.send(Some(Arc::new(snap)));
                    broadcast_spectator_skills(&sessions, &pm, &skill_uses, tick);
                    skill_uses.clear();
                    phase_times.emit += emit_started.elapsed();
                }

                // 6. Async bot-think submission, one phase shard per sim tick
                // (TS `thinkShardIds`): each live bot thinks once per bot
                // tick on its own phase, and every shard of a bot tick
                // applies on the same sim tick.
                let think_started = Instant::now();
                let shard = if bots.worker.is_some() && !bots.defs.is_empty() {
                    think_shard(&pm, tick)
                } else {
                    Vec::new()
                };
                if let Some(worker) = &bots.worker
                    && !shard.is_empty()
                {
                    let open_doors = zombots
                        .enabled()
                        .then(|| pm.collision.open_sliding_door_ids().to_vec());
                    if let Some(arena) = &mut life.arena {
                        let roster: Vec<ArenaPlayer> =
                            pm.players.iter().map(ArenaPlayer::from_player).collect();
                        let doors = (
                            enemy_door_target(&pm.collision.map, Team::A),
                            enemy_door_target(&pm.collision.map, Team::B),
                        );
                        arena.on_tick(
                            &roster,
                            f64::from(pm.score_a),
                            f64::from(pm.score_b),
                            pm.match_over,
                            pm.doors_open,
                            Some(doors),
                            Some(pm.match_seconds_remaining(tick)),
                        );
                    }
                    let input = build_think_batch(
                        &pm,
                        &map_rev,
                        tick,
                        open_doors,
                        zombots.lure(),
                        life.arena.as_ref(),
                        shard,
                    );
                    worker.submit_think(input);
                }
                if let Some(arena) = &mut life.arena {
                    arena.record_tick(
                        &TraceCtx {
                            tick,
                            tick_hz: TICK_HZ,
                            match_id: &life.runtime_match_id,
                            map: &pm.collision.map.name,
                            now_ms: now_epoch_ms() as i64,
                            voided: pm.is_live_match_voided(),
                        },
                        || pm.players.iter().map(ArenaPlayer::from_player).collect(),
                        f64::from(pm.score_a),
                        f64::from(pm.score_b),
                        pm.match_over,
                    );
                }
                phase_times.bots += think_started.elapsed();
            }));

            if tick_outcome.is_err() {
                panicked = true;
                break;
            }

            let elapsed = t0.elapsed();
            tick_timing.record(elapsed, phase_times);
            let elapsed_us = elapsed.as_micros() as u64;
            total_us += elapsed_us;
            peak_us = peak_us.max(elapsed_us);
            tick_hist.record(elapsed_us);

            let humans = pm
                .players
                .iter()
                .filter(|p| p.role == EntityRole::Human)
                .count();
            if slot_draining && humans == 0 {
                stop.store(true, Ordering::Release);
                break;
            }

            // Update `/api/status` snapshot at ~2 Hz
            if tick.is_multiple_of(30) {
                // TS: botCount = team bots only (agents tracked apart);
                // playerCount = whole roster.
                let bot_total = pm
                    .players
                    .iter()
                    .filter(|p| p.role == EntityRole::Bot)
                    .count();
                let free_slots = config.max_humans.saturating_sub(humans);
                let match_seconds_remaining = pm.match_seconds_remaining(tick);
                let restart_seconds_remaining = life
                    .restart_at_tick
                    .map(|at| at.saturating_sub(tick).div_ceil(TICK_HZ));
                let is_ranked = config.mode_id == "ranked";
                let maps_list: Vec<String> = life.catalog.iter().map(|m| m.name.clone()).collect();
                let board: Vec<StatusBoardEntry> = pm
                    .players
                    .iter()
                    .map(|p| StatusBoardEntry {
                        name: p.name.clone(),
                        team: match p.team {
                            Team::A => "A",
                            Team::B => "B",
                        },
                        score: p.score,
                        kills: p.kills,
                        deaths: p.deaths,
                        is_bot: p.role != EntityRole::Human,
                    })
                    .collect();
                let net_mirror = {
                    let guard = session_mirrors
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    let mut websocket_sessions = 0usize;
                    let mut web_transport_sessions = 0usize;
                    let mut snapshots: Vec<ClientNetMirror> = Vec::with_capacity(guard.len());
                    for (kind, m) in guard.values() {
                        match kind {
                            SessionTransportKind::WebSocket => websocket_sessions += 1,
                            SessionTransportKind::WebTransport => web_transport_sessions += 1,
                        }
                        snapshots.push(m.lock().unwrap_or_else(|e| e.into_inner()).clone());
                    }
                    let summary = summarize_net_mirrors(snapshots.iter());
                    let mut players: Vec<NetMirrorPlayerHealth> = pm
                        .players
                        .iter()
                        .filter(|p| p.role == EntityRole::Human)
                        .map(|p| NetMirrorPlayerHealth {
                            id: p.id.clone(),
                            in_overwritten: 0,
                            in_repeat_ticks: 0,
                            in_accepted: 0,
                            input_gap_p95_ms: None,
                            shot_delay_p95_ms: None,
                            alive: p.alive,
                            connection_issue: p.connection_issue,
                        })
                        .collect();
                    players.sort_by(|a, b| a.id.cmp(&b.id));
                    NetMirrorStatus {
                        summary,
                        websocket_sessions,
                        web_transport_sessions,
                        players,
                    }
                };
                let status_build_sha = build_sha_override
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .or_else(|| life.build_sha.clone());
                let _ = status_tx.send(RoomStatus {
                    room_id: config.room_id.clone(),
                    host_id: "local".to_owned(),
                    runtime_id: config.mode_id.clone(),
                    instance_id: "0".to_owned(),
                    generation: 0,
                    build_sha: status_build_sha,
                    server_name: if config.server_name.is_empty() {
                        config.room_id.clone()
                    } else {
                        config.server_name.clone()
                    },
                    mode_id: config.mode_id.clone(),
                    map_name: pm.collision.map.name.clone(),
                    map: pm.collision.map.name.clone(),
                    maps: maps_list,
                    phase: pm.match_phase(),
                    online: true,
                    draining: is_draining,
                    joinable: status_joinable(is_ranked, is_draining, free_slots, pm.match_phase()),
                    join_mode: if is_ranked { "ranked" } else { "open" },
                    ranked: is_ranked,
                    password_required: config.join_password.is_some(),
                    tick,
                    tick_rate: TICK_HZ,
                    humans,
                    human_count: humans,
                    bots: bot_total,
                    bot_count: bot_total,
                    player_count: pm.players.len(),
                    max_humans: config.max_humans,
                    max_players: config.max_humans,
                    max_party_size: config.max_humans.min(4),
                    free_slots,
                    score_a: pm.score_a,
                    score_b: pm.score_b,
                    scores: StatusScores {
                        a: pm.score_a,
                        b: pm.score_b,
                    },
                    match_over: pm.match_over,
                    match_voided: pm.is_live_match_voided(),
                    match_seconds_remaining,
                    restart_seconds_remaining,
                    board,
                    lobby: status_lobby(&pm),
                    top_player: None,
                    doors_open: pm.doors_open,
                    avg_tick_us: total_us / u64::from(tick),
                    peak_tick_us: peak_us,
                    p99_tick_us: tick_hist.quantile_us(0.99),
                    proto: GAME_PROTO,
                    protocol_version: GAME_PROTO,
                    input_datagrams: true,
                    connections: net_mirror.websocket_sessions
                        + net_mirror.web_transport_sessions,
                    net_mirror,
                    tick_timing: Some(tick_timing.snapshot()),
                    bot_think: bots.worker.as_ref().map(|w| {
                        w.think_status(
                            last_apply.as_secs_f64() * 1000.0,
                            phase_times.bots.as_secs_f64() * 1000.0,
                        )
                    }),
                    heatmap: Some(life.heatmaps.get_runtime_stats(Some(pm.match_phase()))),
                    host: None,
                    web_transport: None,
                    arena: life.arena.as_ref().map(|a| Arc::new(a.status())),
                });
            }

            next_tick_at += tick_dur;
            steps += 1;
        }
        if panicked || stop.load(Ordering::Acquire) {
            break;
        }
        // Drop surplus deficit ticks if host stalled
        if next_tick_at < Instant::now() {
            next_tick_at = Instant::now() + tick_dur;
        }
    }

    // Stop replay recorder cleanly (fails any open recording row).
    life.replay.stop_recorder();

    // Mark room offline before exit notification so status probes see it immediately.
    let mut final_status = status_tx.borrow().clone();
    final_status.online = false;
    final_status.joinable = false;
    let _ = status_tx.send(final_status);

    if let Some(cb) = on_exit {
        cb(&config.room_id, panicked);
    }
}

// `BOT_DEC_*` bits from `shared/bots/botDecisions.ts`. The TS apply paths
// encode with `state: {}`, so only the nav default and the ready-action bits
// can light: PATH always, then click / reload / weapon switch / sprint.
const BOT_DEC_PATH: u32 = 1 << 0;
const BOT_DEC_CLICK: u32 = 1 << 18;
const BOT_DEC_SPRINT: u32 = 1 << 22;
const BOT_DEC_WEAPON_SW: u32 = 1 << 23;
const BOT_DEC_RELOAD: u32 = 1 << 24;

/// `encodeBotDecisions({ state: {}, ready })`.
fn encode_bot_decisions(action: &ReadyAction) -> u32 {
    let mut bits = BOT_DEC_PATH;
    if action.shoot == Some(true) {
        bits |= BOT_DEC_CLICK;
    }
    if action.reload == Some(true) {
        bits |= BOT_DEC_RELOAD;
    }
    if action.weapon.is_some() {
        bits |= BOT_DEC_WEAPON_SW;
    }
    if action.input.is_some_and(|i| i.sprint) {
        bits |= BOT_DEC_SPRINT;
    }
    bits
}

/// `applyPackageOutput` + the due-slot half of `sampleTickAction`: a
/// decision for an older life, a dead body or a human is dropped; otherwise
/// it sets `bot_dec` and starts the bot's apply segment. `observed_tick` is
/// the think frame's tick (shot lag-comp).
fn release_bot_decision(
    pm: &mut PlayerManager,
    apply: &mut BotApplier,
    dec: &BotDecision,
    observed_tick: u32,
    tick: u32,
) {
    let Some(p) = pm.get_player_mut(&dec.bot_id) else {
        return;
    };
    if p.role == EntityRole::Human || p.spawned_at_tick != dec.spawned_at_tick || !p.alive {
        return;
    }
    let empty = ReadyAction::default();
    p.bot_dec = encode_bot_decisions(dec.action.as_ref().unwrap_or(&empty));
    apply.release(
        &dec.bot_id,
        dec.action.as_ref(),
        p.spawned_at_tick,
        observed_tick,
        tick,
        doors_bot_protocol::BotLookSample { yaw: p.yaw, pitch: p.pitch },
    );
}

/// `applyReadyActions`: every bot with apply state, ascending id
/// (`collectApplyRoster`), samples this tick's action and runs the apply
/// pipe. Bots that left the roster are forgotten.
fn apply_bot_ticks(
    pm: &mut PlayerManager,
    replay: &mut ReplayTap,
    apply: &mut BotApplier,
    skill_uses: &mut Vec<(String, SkillId)>,
    tick: u32,
) {
    for id in apply.ids() {
        let Some(p) = pm.get_player(&id) else {
            apply.forget(&id);
            continue;
        };
        if p.role == EntityRole::Human {
            apply.forget(&id);
            continue;
        }
        if let Some(action) = apply.sample(&id, p.spawned_at_tick, p.alive, tick)
            && let Some(skill) = apply_bot_tick_action(pm, replay, &id, &action, tick)
        {
            skill_uses.push((id, skill));
        }
    }
}

/// `applySteps.ts` `DEFAULT_APPLY_STEPS`: input, weapon switch, reload,
/// melee then shoot, ability. Shots aim with the sampled look (else the
/// body's) and carry `botLagCompStamps(observedTick)`. Reload, weapon
/// select, fire and ability are noted on the replay tap like a human's: TS
/// notes them at the shared `handle*` seam for bots too.
/// Returns the skill the action actually fired.
fn apply_bot_tick_action(
    pm: &mut PlayerManager,
    replay: &mut ReplayTap,
    id: &str,
    action: &TickAction,
    tick: u32,
) -> Option<SkillId> {
    let p = pm.get_player_mut(id)?;
    if let Some(inp) = action.input {
        // `stampBotInput`: one monotonic sequence per bot, every applied tick.
        let next_seq = p
            .input_queue
            .back()
            .map_or(p.last_processed_input_seq, |(seq, _, _)| *seq)
            .wrapping_add(1);
        p.queue_input(
            next_seq,
            MoveInput {
                forward: inp.forward,
                backward: inp.backward,
                left: inp.left,
                right: inp.right,
                jump: inp.jump,
                sprint: inp.sprint,
                crouch: inp.crouch,
                melee_lunge: false,
                yaw: inp.yaw,
            },
            inp.pitch,
        );
    }
    if let Some(w) = action.weapon {
        let weapon = w as u8;
        p.start_weapon_switch(weapon, tick);
        replay.record_action_effect(SimActionEffect::WeaponSelect {
            tick,
            player_id: id.to_owned(),
            weapon,
        });
    }
    if action.reload {
        p.start_reload(tick);
        replay.record_action_effect(SimActionEffect::Reload {
            tick,
            player_id: id.to_owned(),
        });
    }
    // `buildShootAimSnapshot`: the action's look, else the body's own.
    let (self_yaw, self_pitch) = (p.yaw, p.pitch);
    let finite_or = |v: f64, fallback: f64| if v.is_finite() { v } else { fallback };
    let (yaw, pitch) = match action.input {
        Some(inp) => (finite_or(inp.yaw, self_yaw), finite_or(inp.pitch, self_pitch)),
        None => (self_yaw, self_pitch),
    };
    let (client_tick, last_applied_snapshot_tick) = bot_lag_comp_stamps(action.observed_tick);
    let fires = [
        (action.melee, PendingWeaponKind::Melee, RecordedFireKind::Melee),
        (action.shoot, PendingWeaponKind::Shoot, RecordedFireKind::Shoot),
    ];
    // Like a human's client, a pool pawn sends its shot already assisted.
    let assisted = action
        .shoot
        .then(|| assisted_shot_aim(pm, id, yaw, pitch, action.observed_tick));
    for (wanted, kind, fire_kind) in fires {
        if !wanted {
            continue;
        }
        let (yaw, pitch) = assisted
            .filter(|_| kind == PendingWeaponKind::Shoot)
            .unwrap_or((yaw, pitch));
        replay.record_action_effect(SimActionEffect::Fire {
            tick,
            player_id: id.to_owned(),
            fire_kind,
            aim: RecordedFireAim {
                yaw,
                pitch,
                origin: None,
                client_tick: Some(client_tick),
                last_applied_snapshot_tick: Some(last_applied_snapshot_tick),
            },
            rewind_stamp: None,
        });
        pm.enqueue_weapon(PendingWeapon {
            kind,
            shooter_id: id.to_owned(),
            yaw,
            pitch,
            origin: None,
            client_tick: Some(client_tick),
            last_applied_snapshot_tick: Some(last_applied_snapshot_tick),
            vol_drop_pct: 0.0,
        });
    }
    let ability = action.ability.as_deref()?;
    let skill = SkillId::parse(ability)?;
    replay.record_action_effect(SimActionEffect::Ability {
        tick,
        player_id: id.to_owned(),
        ability: ability.to_owned(),
    });
    pm.handle_ability(id, ability, tick).then_some(skill)
}

/// `Player.moveYawForFov()`: slide direction while sliding, else the wish
/// direction of the latest input keys.
fn snapshot_move_yaw(p: &Player) -> Option<f64> {
    if p.move_state.slide_remaining > 0.0 {
        return doors_world::yaw_pole::yaw_from_world_dir(
            p.move_state.slide_dir_x,
            p.move_state.slide_dir_z,
        );
    }
    let input = p.last_input?;
    doors_world::yaw_pole::wish_move_yaw(
        p.yaw,
        doors_world::yaw_pole::MoveKeys {
            forward: input.forward,
            backward: input.backward,
            left: input.left,
            right: input.right,
        },
    )
}

/// `frame.ts` `snapshotSkills`: the equipped slots (every skill when there is
/// no loadout), charge 0 when spent, the active window, and `canActivate`.
fn snapshot_skills(p: &Player, tick: u32) -> Vec<SkillSnapshot> {
    let equipped: Vec<SkillId> = match &p.skill_loadout {
        None => SKILL_ORDER.to_vec(),
        Some(slots) => slots
            .iter()
            .filter_map(|slot| slot.as_deref().and_then(SkillId::parse))
            .collect(),
    };
    equipped
        .into_iter()
        .map(|skill| SkillSnapshot {
            id: skill.as_str().to_owned(),
            equipped: true,
            charge: if p.is_ability_spent(skill) { 0.0 } else { 1.0 },
            active_until_tick: p.ability_ends_at_tick[skill.index()].map(|t| t as i32),
            can_activate: Some(p.can_activate_ability(skill, tick)),
        })
        .collect()
}

fn build_think_batch(
    pm: &PlayerManager,
    map_rev: &str,
    tick: u32,
    open_sliding_door_ids: Option<Vec<String>>,
    zombie_lure: Option<Vec2>,
    arena: Option<&DynamicArenaDirector>,
    bots: Vec<BotShardEntry>,
) -> ThinkBatchInput {
    let players: Vec<PlayerSnapshot> = pm
        .players
        .iter()
        .map(|p| PlayerSnapshot {
            id: p.id.clone(),
            kind: match p.role {
                EntityRole::Human => BodyKind::Human,
                EntityRole::Agent => BodyKind::Agent,
                _ => BodyKind::Bot,
            },
            team: match p.team {
                Team::A => BotTeam::A,
                Team::B => BotTeam::B,
            },
            alive: p.alive,
            crouch: p.move_state.crouch,
            on_ground: p.move_state.on_ground,
            health: p.health,
            score: p.score,
            spawned_at_tick: p.spawned_at_tick,
            x: p.move_state.x,
            y: p.move_state.y,
            z: p.move_state.z,
            velocity_x: p.velocity_x,
            velocity_y: p.move_state.velocity_y,
            velocity_z: p.velocity_z,
            yaw: p.yaw,
            pitch: p.pitch,
            sprint_stamina: Some(p.move_state.sprint_stamina),
            move_yaw: match snapshot_move_yaw(p) {
                Some(yaw) => MoveYaw::Value(yaw),
                None => MoveYaw::Null,
            },
            // `Player.isMatchPlayer()`: humans, and pool pawns with an account.
            match_player: Some(p.is_match_player()),
            unlimited_ammo: Some(p.unlimited_ammo),
            weapons: Some(
                WEAPON_ORDER
                    .iter()
                    .map(|&id| WeaponInventorySnapshot {
                        id: u16::from(id),
                        ammo_in_magazine: p.ammo[usize::from(id)].in_mag as i32,
                        spare_clips: p.ammo[usize::from(id)].spare_clips as i32,
                    })
                    .collect(),
            ),
            glitch_state: Some(match p.glitch_snap_state(tick, Some(&pm.collision.map)) {
                Some(GlitchSnap::Hidden) => GlitchVisibility::Hidden,
                Some(GlitchSnap::Revealed) => GlitchVisibility::Revealed,
                None => GlitchVisibility::None,
            }),
            objective_directive: arena.and_then(|a| a.directive(&p.id)),
            weapon: WeaponSnapshot {
                id: u16::from(p.active_weapon),
                ammo_in_magazine: p.ammo[usize::from(p.active_weapon)].in_mag as i32,
                spare_clips: p.ammo[usize::from(p.active_weapon)].spare_clips as i32,
                reloading: p.reload_ends_at_tick.is_some(),
                last_shot_tick: f64::from(p.last_shot_tick.unwrap_or(0)),
            },
            skills: snapshot_skills(p, tick),
        })
        .collect();

    // `buildThinkFrame`: both teams' values go out when either is above 0.
    let per_team = |get: fn(&DynamicArenaDirector, Team) -> f64| match arena {
        Some(a) if get(a, Team::A) > 0.0 || get(a, Team::B) > 0.0 => {
            (Some(get(a, Team::A)), Some(get(a, Team::B)))
        }
        _ => (None, None),
    };
    let (combat_delay_ms_a, combat_delay_ms_b) = per_team(DynamicArenaDirector::combat_delay_ms);
    let (door_push_a, door_push_b) = per_team(DynamicArenaDirector::door_push);

    ThinkBatchInput {
        frame: ThinkFrame {
            tick,
            // TS `buildPackageFrame`: sim ticks per think (3), not seconds.
            sim_delta: f64::from(SIM_TICKS_PER_BOT_TICK),
            map_revision: map_rev.to_owned(),
            doors_open: pm.doors_open,
            door_change_tick: Some(pm.door_change_tick as i32),
            team_score_a: pm.score_a,
            team_score_b: pm.score_b,
            players,
            match_over: pm.match_over,
            open_sliding_door_ids,
            zombie_lure,
            combat_delay_ms_a,
            combat_delay_ms_b,
            door_push_a,
            door_push_b,
        },
        apply_tick: think_apply_tick(tick),
        bots,
    }
}

/// TS `thinkShardIds`: live bots whose work slot is this sim tick's phase.
/// Dead bots skip the bot tick, as in TS.
fn think_shard(pm: &PlayerManager, tick: u32) -> Vec<BotShardEntry> {
    let phase = f64::from(tick % SIM_TICKS_PER_BOT_TICK);
    pm.players
        .iter()
        // TS `thinkRosterIds`: bots and agents (grey agents, raid pawns) all
        // think; only humans don't.
        .filter(|p| p.role != EntityRole::Human && p.alive)
        .filter(|p| bot_work_slot(&p.id, f64::from(SIM_TICKS_PER_BOT_TICK)) == phase)
        .map(|p| BotShardEntry {
            bot_id: p.id.clone(),
            spawned_at_tick: p.spawned_at_tick,
        })
        .collect()
}

/// TS `botTickToSimTick(simToBotTick(tick) + THINK_BUFFER_BOT_TICKS)`: every
/// shard of a bot tick applies on the same sim tick, so a later phase sees a
/// fresher world for the same release.
fn think_apply_tick(tick: u32) -> u32 {
    (tick - tick % SIM_TICKS_PER_BOT_TICK).saturating_add(THINK_BUFFER_SIM_TICKS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WirePlayerMode {
    Motion,
    Full,
}

#[inline]
fn encode_move_input_keys(input: Option<&MoveInput>) -> u8 {
    let Some(inp) = input else {
        return 0;
    };
    let mut keys = 0u8;
    if inp.forward {
        keys |= SNAP_KEY_FORWARD;
    }
    if inp.backward {
        keys |= SNAP_KEY_BACKWARD;
    }
    if inp.left {
        keys |= SNAP_KEY_LEFT;
    }
    if inp.right {
        keys |= SNAP_KEY_RIGHT;
    }
    if inp.jump {
        keys |= SNAP_KEY_JUMP;
    }
    if inp.sprint {
        keys |= SNAP_KEY_SPRINT;
    }
    if inp.crouch {
        keys |= SNAP_KEY_CROUCH;
    }
    if inp.melee_lunge {
        keys |= SNAP_KEY_MELEE_LUNGE;
    }
    keys
}

#[inline]
fn quantize_pos(n: f64) -> f64 {
    js_round(n * 1000.0) / 1000.0
}

#[inline]
fn quantize_vel(n: f64) -> f64 {
    js_round(n * 100.0) / 100.0
}

/// Mirror of `Player.toSnapshot(tick, mode)` in `shared/players/Player.ts`.
pub fn player_to_wire(p: &Player, tick: u32, mode: WirePlayerMode, map: &DoorsMap) -> WirePlayer {
    let motion = mode == WirePlayerMode::Motion;
    let q_pos = |n: f64| if motion { quantize_pos(n) } else { n };
    let q_vel = |n: f64| if motion { quantize_vel(n) } else { n };

    let is_human = p.role == EntityRole::Human;
    let is_agent = p.role == EntityRole::Agent;
    let hit_slow_active = p.hit_slow_stacks > 0 && tick < p.hit_slow_ends_at_tick;
    let sliding = p.is_crouch_sliding();
    let active_weapon_idx = usize::from(p.active_weapon).min(p.ammo.len().saturating_sub(1));
    let ammo_slot = p.ammo[active_weapon_idx];

    let mut abilities = Vec::new();
    for skill in SKILL_ORDER {
        let Some(ends) = p.ability_ends_at_tick[skill.index()] else {
            continue;
        };
        if tick >= ends {
            continue;
        }
        abilities.push(WireAbilityEntry {
            id: skill.as_str().to_owned(),
            ends_at_tick: ends,
            cooldown_ends_at_tick: None,
            from_pos: p.ability_fx_origin[skill.index()]
                .map(|[x, y, z]| [x as f32, y as f32, z as f32]),
        });
    }
    let regen_end = p
        .ability_bar_regen_ends_at_tick
        .unwrap_or(0)
        .max(p.ability_door_regen_ends_at_tick.unwrap_or(0));
    let glitch = p
        .glitch_snap_state(tick, Some(map))
        .map(|state| match state {
            GlitchSnap::Hidden => WireGlitchState::Hidden,
            GlitchSnap::Revealed => WireGlitchState::Revealed,
        });

    let ping = if motion {
        if tick.is_multiple_of((TICK_HZ / 2).max(1)) && p.ping_ms > 0.0 {
            Some(js_round(p.ping_ms).clamp(0.0, 65535.0) as u16)
        } else {
            None
        }
    } else if p.ping_ms > 0.0 {
        Some(js_round(p.ping_ms).clamp(0.0, 65535.0) as u16)
    } else {
        None
    };

    WirePlayer {
        id: p.id.clone(),
        name: if !motion || is_agent {
            Some(p.name.clone())
        } else {
            None
        },
        x: q_pos(p.move_state.x),
        y: q_pos(p.move_state.y),
        z: q_pos(p.move_state.z),
        yaw: q_pos(p.yaw),
        pitch: q_pos(p.pitch),
        health: p.health,
        scale: p.scale,
        alive: p.alive,
        team: match p.team {
            Team::A => WireTeam::A,
            Team::B => WireTeam::B,
        },
        is_agent,
        invulnerable: p.alive && p.is_invulnerable(tick),
        crouch: p.move_state.crouch,
        slide: sliding,
        hit_slow_stacks: hit_slow_active.then_some(p.hit_slow_stacks),
        hit_slow_ends_at_tick: hit_slow_active.then_some(p.hit_slow_ends_at_tick),
        overshield: (p.overshield > 0.0).then_some(p.overshield),
        bounty: p.bounty,
        slide_remaining: sliding.then(|| q_vel(p.move_state.slide_remaining)),
        slide_dir_x: sliding.then(|| q_pos(p.move_state.slide_dir_x)),
        slide_dir_z: sliding.then(|| q_pos(p.move_state.slide_dir_z)),
        velocity_x: Some(q_vel(p.velocity_x)),
        velocity_y: Some(q_vel(p.move_state.velocity_y)),
        velocity_z: Some(q_vel(p.velocity_z)),
        weapon: Some(p.active_weapon),
        ammo_in_mag: Some(ammo_slot.in_mag.min(255) as u8),
        spare_clips: Some(ammo_slot.spare_clips.min(255) as u8),
        reloading: p.reload_ends_at_tick.is_some(),
        pumping: p.pumping_ends_at_tick.is_some(),
        switching: p.switch_ends_at_tick.is_some_and(|e| tick < e),
        sprint_stamina: Some(q_vel(p.move_state.sprint_stamina)),
        crouch_held_ticks: Some(p.move_state.crouch_held_ticks.min(255) as u8),
        abilities,
        ability_spent: if motion {
            Vec::new()
        } else {
            p.ability_spent.clone()
        },
        ability_lock_ends_at_tick: if !motion
            && p.ability_global_lock_ends_at_tick
                .is_some_and(|end| tick < end)
        {
            p.ability_global_lock_ends_at_tick
        } else {
            None
        },
        ability_regen_ends_at_tick: if !motion && regen_end > tick {
            Some(regen_end)
        } else {
            None
        },
        glitch,
        last_processed_input_seq: if is_human && p.applied_sequence > 0 {
            Some(p.applied_sequence)
        } else {
            None
        },
        input_hold_ticks: if is_human && p.applied_sequence > 0 {
            Some(p.input_hold_ticks)
        } else {
            None
        },
        keys: Some(encode_move_input_keys(p.last_input.as_ref())),
        bot_dec: (!is_human).then_some(p.bot_dec),
        score: (!motion).then_some(p.score),
        kills: (!motion).then_some(p.kills),
        deaths: (!motion).then_some(p.deaths),
        xp: (!motion).then_some(p.xp),
        mms_rank_id: if motion { None } else { p.mms_rank_id.clone() },
        founder_badge: !motion && p.founder_badge,
        connection_issue: p.connection_issue,
        afk: p.afk,
        afk_kick_in: p.afk_kick_in,
        ping,
        // TS `snapshotLook`: full rows always carry all 15 slots (agents also in motion).
        cosmetics: if motion && !is_agent {
            WireCosmetics::default()
        } else {
            let e = &p.equipment;
            WireCosmetics {
                head: Some(e.head),
                visor: Some(e.visor),
                shoulder: Some(e.shoulder),
                body: Some(e.body),
                leg: Some(e.leg),
                hue: Some(e.hue),
                gun_hue: Some(e.gun_hue),
                pistol: Some(e.pistol),
                rifle: Some(e.rifle),
                shotgun: Some(e.shotgun),
                crosshair: Some(e.crosshair),
                scope: Some(e.scope),
                bullet_hue: Some(e.bullet_hue),
                crosshair_color: Some(e.crosshair_color),
                name_hue: Some(e.name_hue),
            }
        },
        downed: p.downed,
        armed_mask: p.armed_weapons,
        window_crawl_variant: p
            .window_crawl
            .as_ref()
            .map(|crawl| crawl.variant)
            .filter(|variant| (1..=3).contains(variant)),
        window_crawl_progress: p.window_crawl.as_ref().and_then(|crawl| {
            if !(1..=3).contains(&crawl.variant) {
                return None;
            }
            let progress =
                (f64::from(crawl.tick) / f64::from(WINDOW_CRAWL_TICKS)).min(1.0);
            Some(quantize_vel(progress))
        }),
    }
}

/// Encode a `GAME_PROTO = 7` `Welcome` packet matching `shared/net/codec.ts`
/// and TS `GameServer.welcomePayload`.
pub fn encode_welcome(
    pm: &PlayerManager,
    config: &RoomConfig,
    life: &Lifecycle,
    session_id: &str,
    tick: u32,
) -> Option<Vec<u8>> {
    let spectator = session_id.starts_with(SPECTATOR_ID_PREFIX);
    let own = pm.get_player(session_id);
    if own.is_none() && !spectator {
        return None;
    }
    let players_wire: Vec<WirePlayer> = pm
        .players
        .iter()
        .map(|p| player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map))
        .collect();

    // A spectator starts on the first roster player, or over the map's middle.
    let spawn_wire = match own.or_else(|| pm.players.first()) {
        Some(p) => player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map),
        None => {
            let bounds = pm.collision.map.bounds;
            WirePlayer {
                id: session_id.to_owned(),
                name: Some("Spectator".to_owned()),
                x: (bounds.min_x + bounds.max_x) * 0.5,
                y: 1.62,
                z: (bounds.min_z + bounds.max_z) * 0.5,
                health: 100.0,
                scale: 1.0,
                alive: true,
                ..WirePlayer::default()
            }
        }
    };

    let match_kind = match_kind_for(config, pm);

    let server_name = if config.server_name.is_empty() {
        config.room_id.as_str()
    } else {
        config.server_name.as_str()
    };

    // TS always sends both lists so the HUD can lock unowned / empty slots.
    // Unrestricted sim ownership (`None`) still goes out as an empty owned
    // list and four empty slots. B1 fills real claims.
    let empty_loadout: Vec<Option<String>> = vec![None; SKILL_LOADOUT_SLOTS];
    let skill_loadout = match own.and_then(|p| p.skill_loadout.as_deref()) {
        Some(slots) if !slots.is_empty() => slots,
        _ => empty_loadout.as_slice(),
    };
    let owned_for_wire: &[String] = own
        .and_then(|p| p.owned_abilities.as_deref())
        .unwrap_or(&[]);
    let ranked = config.mode_id == "ranked";
    let prematch = pm
        .is_prematch_enabled()
        .then(|| prematch_payload(&pm.prematch_state()));
    // Joining mid-intermission still gets the GameOver card + live map vote.
    let game_over = build_game_over(pm, config, life, tick);
    let rebalance_vote =
        (!ranked && !spectator).then(|| life.rebalance.vote_state_for(pm, session_id));

    let mut w = ByteWriter::with_capacity(2048);
    encode_welcome_packet(
        &mut w,
        &WelcomePayload {
            id: session_id,
            server_name,
            tick_rate: TICK_HZ as u8,
            snapshot_rate: (TICK_HZ / SNAPSHOT_EVERY_TICKS) as u8,
            tick,
            doors_open: pm.doors_open,
            door_change_tick: pm.door_change_tick,
            match_end_tick: pm.match_end_tick,
            team: match own.map(|p| p.team) {
                Some(Team::B) => WireTeam::B,
                _ => WireTeam::A,
            },
            score_a: pm.score_a,
            score_b: pm.score_b,
            spawn: &spawn_wire,
            players: &players_wire,
            map: &pm.collision.map,
            ranked,
            spectator,
            autofill_bots: (!ranked).then_some(config.autofill_bots.min(255) as u8),
            match_kind,
            game_over: game_over.as_ref(),
            prematch: prematch.as_ref(),
            rebalance_vote: rebalance_vote.as_ref(),
            owned_abilities: own.map(|_| owned_for_wire),
            skill_loadout: own.map(|_| skill_loadout),
            raid: life.raid_hud.as_ref(),
            zombots: life.zombots_hud.as_ref(),
        },
    );
    Some(w.into_vec())
}

/// Build a shared motion `SharedSnapshot` reusing a scratch `ByteWriter`.
pub fn build_shared_snapshot_into(
    w: &mut ByteWriter,
    pm: &PlayerManager,
    tick: u32,
    phase: Option<MatchPhase>,
) -> SharedSnapshot {
    w.clear();
    let players: Vec<WirePlayer> = pm
        .players
        .iter()
        .map(|p| player_to_wire(p, tick, WirePlayerMode::Motion, &pm.collision.map))
        .collect();
    encode_snapshot_body(w, &players, &[]);
    SharedSnapshot {
        tick,
        doors_open: pm.doors_open,
        door_change_tick: pm.door_change_tick,
        match_end_tick: pm.match_end_tick,
        score_a: pm.score_a,
        score_b: pm.score_b,
        phase,
        body: Arc::new(w.as_slice().to_vec()),
    }
}

pub fn build_shared_snapshot(
    pm: &PlayerManager,
    tick: u32,
    phase: Option<MatchPhase>,
) -> SharedSnapshot {
    let mut w = ByteWriter::with_capacity(1024);
    build_shared_snapshot_into(&mut w, pm, tick, phase)
}

#[inline]
pub fn now_epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

#[inline]
const fn team_to_wire(t: Team) -> WireTeam {
    match t {
        Team::A => WireTeam::A,
        Team::B => WireTeam::B,
    }
}

#[inline]
const fn hit_zone_to_wire(z: HitZone) -> WireHitZone {
    match z {
        HitZone::Head => WireHitZone::Head,
        HitZone::Body => WireHitZone::Body,
    }
}

/// Queue one reliable frame. On overflow the session is flagged for a full resync
/// and receives nothing more until it has drained (see the tick loop's step 4e).
fn push_event(out: &SessionOut, frame: Arc<Vec<u8>>) {
    if out.needs_resync.get() {
        return;
    }
    if let Err(mpsc::error::TrySendError::Full(_)) = out.tx.try_send(frame) {
        out.needs_resync.set(true);
    }
}

fn broadcast_event(sessions: &Sessions, bytes: Vec<u8>, exclude: Option<&str>) {
    if sessions.is_empty() {
        return;
    }
    let shared = Arc::new(bytes);
    for (id, out) in sessions {
        if exclude == Some(id.as_str()) {
            continue;
        }
        push_event(out, Arc::clone(&shared));
    }
}

fn unicast_event(sessions: &Sessions, player_id: &str, bytes: Vec<u8>) {
    if let Some(out) = sessions.get(player_id) {
        push_event(out, Arc::new(bytes));
    }
}

/// `CONNECTION_ISSUE_TIMEOUT_MS` (`shared/sim/game.ts`).
pub const CONNECTION_ISSUE_TIMEOUT_SECONDS: u8 = 30;
const CONNECTION_ISSUE_TIMEOUT_TICKS: u32 = CONNECTION_ISSUE_TIMEOUT_SECONDS as u32 * TICK_HZ;

/// A player's skill bar as an admin spectator sees it. No loadout means every
/// activatable skill is equipped ([`snapshot_skills`]).
fn spectator_slots(p: &Player, tick: u32) -> Vec<Option<SpectatorSkill<'static>>> {
    let slot = |skill: SkillId| {
        let state = if !owns_skill(skill, p.owned_abilities.as_deref()) {
            SPEC_SKILL_LOCKED
        } else if p.has_active_skill(skill, tick) {
            SPEC_SKILL_ACTIVE
        } else if p.is_ability_spent(skill) {
            SPEC_SKILL_SPENT
        } else if p.is_ability_bar_busy(tick) {
            SPEC_SKILL_DIMMED
        } else {
            SPEC_SKILL_READY
        };
        SpectatorSkill { id: skill.as_str(), state }
    };
    match &p.skill_loadout {
        None => SKILL_ORDER
            .into_iter()
            .filter(|s| s.is_activatable())
            .map(|s| Some(slot(s)))
            .collect(),
        Some(slots) => slots
            .iter()
            .map(|s| s.as_deref().and_then(SkillId::parse).map(slot))
            .collect(),
    }
}

/// Skill bars for admin spectators, alongside each pose snapshot. Nothing is
/// built while nobody is spectating.
fn broadcast_spectator_skills(
    sessions: &Sessions,
    pm: &PlayerManager,
    skill_uses: &[(String, SkillId)],
    tick: u32,
) {
    let mut spectators = sessions
        .iter()
        .filter(|(id, _)| id.starts_with(SPECTATOR_ID_PREFIX))
        .peekable();
    if spectators.peek().is_none() {
        return;
    }
    let rows: Vec<SpectatorSkillsRow<'_>> = pm
        .players
        .iter()
        .map(|p| SpectatorSkillsRow {
            player_id: &p.id,
            slots: spectator_slots(p, tick),
            used: skill_uses
                .iter()
                .rev()
                .find(|(id, _)| *id == p.id)
                .map(|(_, skill)| skill.as_str()),
        })
        .collect();
    let mut w = ByteWriter::with_capacity(1024);
    encode_spectator_skills(&mut w, &rows);
    let frame = Arc::new(w.into_vec());
    for (_, out) in spectators {
        push_event(out, Arc::clone(&frame));
    }
}

fn catalog_collision(catalog: &[RoomMap], name: &str) -> Option<Arc<MapCollision>> {
    find_map(catalog, name).map(|entry| Arc::clone(&entry.collision))
}

/// HUD, identity, GameOver, zombie join/leave, dismiss, then idle reset.
/// The dirty HUD (feed included) goes out before the quiet copy is stored.
#[allow(clippy::too_many_arguments)]
fn apply_zombots_effects(
    fx: ZombotsEffects,
    zombots: &mut ZombotsRuntime,
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &mut Lifecycle,
    bots: &mut BotFill,
    sessions: &mut Sessions,
    session_player: &mut HashMap<String, String>,
    player_session: &mut HashMap<String, String>,
    account_player: &mut HashMap<String, String>,
    conn_issue_deadline: &mut HashMap<String, u32>,
    edge_states: &mut HashMap<String, EdgeCounterState>,
    due_bot_batches: &mut VecDeque<ThinkBatchOutput>,
    map_rev: &mut String,
    config: &RoomConfig,
    tick: u32,
) {
    if !zombots.enabled() {
        return;
    }
    let then_reset = fx.then_reset;
    let ended = fx.end;
    let collision_reset = fx.collision_reset;
    if !fx.joined_bots.is_empty() || !fx.left_bots.is_empty() {
        let mut out = Vec::new();
        bots.note_zombies(pm, &fx.joined_bots, &fx.left_bots, tick, &mut out);
        deliver(sessions, out);
    }
    if let Some(hud) = fx.hud.as_ref() {
        let mut w = ByteWriter::with_capacity(256);
        encode_zombots_state(&mut w, hud);
        broadcast_event(sessions, w.into_vec(), None);
    }
    life.zombots_hud = zombots.welcome_hud();
    if fx.begin_identity {
        life.reset_match_tracking();
        life.rotate_replay_identity(pm, raid, tick);
        life.replay.notify_match_start(&life.runtime_match_id, pm);
        emit_match_start(pm, sessions, tick);
    }
    if ended {
        // Zombies win. The 30s restart is already on the sim clock.
        life.restart_at_tick = pm.restart_at_tick;
        life.game_over_winner = GameOverWinner::B;
        life.map_votes.clear();
        let wave = zombots.wave_reached();
        if let Some(go) = build_game_over(pm, config, life, tick) {
            let mut gw = ByteWriter::with_capacity(512);
            encode_game_over_packet(&mut gw, &go);
            broadcast_event(sessions, gw.into_vec(), None);
            report_match_end(pm, raid, life, &go, now_epoch_ms() as i64, wave, tick);
        }
    }
    for item in fx.dismiss {
        if let Some(old_sid) = player_session.remove(&item.player_id) {
            session_player.remove(&old_sid);
        }
        edge_states.remove(&item.player_id);
        if let Some(out) = sessions.remove(&item.player_id) {
            let mut kw = ByteWriter::with_capacity(160);
            encode_kicked(&mut kw, item.reason, item.message);
            let _ = out.tx.try_send(Arc::new(kw.into_vec()));
        }
        drop_player(
            pm,
            &item.player_id,
            sessions,
            life,
            account_player,
            conn_issue_deadline,
            raid,
        );
    }
    if collision_reset {
        due_bot_batches.clear();
        bots.apply.clear();
        *map_rev = zombots.map_revision(pm);
        if let Some(worker) = &bots.worker {
            worker.load_map(map_rev.clone(), Arc::clone(&pm.collision));
        }
    }
    if then_reset {
        let removed = zombots.reset_idle(pm, tick);
        let mut out = Vec::new();
        bots.note_zombies(pm, &[], &removed, tick, &mut out);
        deliver(sessions, out);
        due_bot_batches.clear();
        bots.apply.clear();
        *map_rev = zombots.map_revision(pm);
        if let Some(worker) = &bots.worker {
            worker.load_map(map_rev.clone(), Arc::clone(&pm.collision));
        }
        life.zombots_hud = zombots.welcome_hud();
        life.game_over_winner = GameOverWinner::Draw;
        life.restart_at_tick = None;
    }
}

/// Stage change, raid pawns, HUD, GameOver, dismiss, then idle reset.
/// Broadcast the end before `then_reset` clears the HUD.
#[allow(clippy::too_many_arguments)]
fn apply_raid_effects(
    mut fx: RaidEffects,
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &mut Lifecycle,
    bots: &mut BotFill,
    sessions: &mut Sessions,
    session_player: &mut HashMap<String, String>,
    player_session: &mut HashMap<String, String>,
    account_player: &mut HashMap<String, String>,
    conn_issue_deadline: &mut HashMap<String, u32>,
    edge_states: &mut HashMap<String, EdgeCounterState>,
    due_bot_batches: &mut VecDeque<ThinkBatchOutput>,
    map_rev: &mut String,
    config: &RoomConfig,
    tick: u32,
) {
    if !raid.enabled() {
        return;
    }
    let then_reset = fx.then_reset;
    if let Some(stage) = fx.stage.take() {
        if let Some(entry) = find_map(&life.catalog, &stage.map_name) {
            map_rev.clone_from(&entry.revision);
            due_bot_batches.clear();
            bots.apply.clear();
            if let Some(worker) = &bots.worker {
                worker.load_map(map_rev.clone(), Arc::clone(&entry.collision));
            }
        }
        if stage.emit {
            let players_wire: Vec<WirePlayer> = pm
                .players
                .iter()
                .map(|p| player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map))
                .collect();
            let mut mw = ByteWriter::with_capacity(8192);
            encode_map_change(
                &mut mw,
                &MapChangePayload {
                    doors_open: pm.doors_open,
                    door_change_tick: pm.door_change_tick,
                    match_end_tick: pm.match_end_tick,
                    score_a: pm.score_a,
                    score_b: pm.score_b,
                    map: &pm.collision.map,
                    players: &players_wire,
                    ended_as_draw: false,
                    previous_scores: None,
                    raid_stage: true,
                    prev_map: stage.prev_map.as_deref(),
                    next_map: stage.next_map.as_deref(),
                },
            );
            broadcast_event(sessions, mw.into_vec(), None);
            broadcast_event(
                sessions,
                encode_plain_snapshot(pm, tick, WirePlayerMode::Motion),
                None,
            );
        }
    }
    if !fx.removed_bots.is_empty() {
        let mut out = Vec::new();
        bots.agents_left(&fx.removed_bots, &mut out);
        deliver(sessions, out);
    }
    if !fx.spawn_bots.is_empty() {
        let mut out = Vec::new();
        bots.add_raid_bots(pm, &fx.spawn_bots, tick, &mut out);
        deliver(sessions, out);
    }
    if let Some(agents) = fx.agents {
        let ids = pm.spawn_agents_at_door(agents.count, agents.door, tick);
        let mut out = Vec::new();
        bots.agents_joined(pm, &ids, tick, &mut out);
        deliver(sessions, out);
        let policy = pm.raid_door_policy;
        pm.set_raid_door_policy(policy, tick);
    }
    life.raid_hud = raid.hud(pm);
    life.raid_human_team = raid.human_team();
    if let Some(end) = fx.end.take() {
        life.game_over_winner = match end.winner {
            Some(Team::A) => GameOverWinner::A,
            Some(Team::B) => GameOverWinner::B,
            None => GameOverWinner::Draw,
        };
        life.map_votes.clear();
        if let Some(go) = build_game_over(pm, config, life, tick) {
            let mut gw = ByteWriter::with_capacity(512);
            encode_game_over_packet(&mut gw, &go);
            broadcast_event(sessions, gw.into_vec(), None);
            report_match_end(pm, raid, life, &go, now_epoch_ms() as i64, None, tick);
        }
    }
    for item in fx.dismiss {
        if let Some(old_sid) = player_session.remove(&item.player_id) {
            session_player.remove(&old_sid);
        }
        edge_states.remove(&item.player_id);
        if let Some(out) = sessions.remove(&item.player_id) {
            let mut kw = ByteWriter::with_capacity(160);
            encode_kicked(&mut kw, item.reason, item.message);
            let _ = out.tx.try_send(Arc::new(kw.into_vec()));
        }
        drop_player(
            pm,
            &item.player_id,
            sessions,
            life,
            account_player,
            conn_issue_deadline,
            raid,
        );
    }
    if then_reset {
        let removed = raid.reset_idle(pm, tick);
        let mut out = Vec::new();
        bots.agents_left(&removed, &mut out);
        deliver(sessions, out);
        due_bot_batches.clear();
        bots.apply.clear();
        life.raid_hud = None;
        life.raid_human_team = None;
        life.game_over_winner = GameOverWinner::Draw;
        life.restart_at_tick = None;
        life.reset_match_tracking();
        life.rotate_replay_identity(pm, raid, tick);
    }
}

/// Activate before the new human is seated so they spawn on wave 1's map.
fn raid_activate(
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &Lifecycle,
    profile: &JoinProfile,
    now_ms: u64,
) -> RaidEffects {
    let find = |name: &str| catalog_collision(&life.catalog, name);
    raid.activate(pm, profile, now_ms, &find)
}

fn raid_maybe_start(
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &Lifecycle,
    tick: u32,
) -> RaidEffects {
    let find = |name: &str| catalog_collision(&life.catalog, name);
    raid.maybe_start(pm, tick, &find)
}

fn raid_scores(
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &Lifecycle,
    tick: u32,
    scores: &[ScoreEvent],
) -> RaidEffects {
    let find = |name: &str| catalog_collision(&life.catalog, name);
    raid.handle_scores(pm, tick, scores, &find)
}

fn raid_fail(
    pm: &mut PlayerManager,
    raid: &mut RaidRuntime,
    life: &Lifecycle,
    tick: u32,
    now_ms: u64,
) -> RaidEffects {
    let find = |name: &str| catalog_collision(&life.catalog, name);
    raid.handle_fail(pm, tick, now_ms, &find)
}

/// Permanently remove a roster player (intentional Leave, expired connection
/// issue, AFK kick) and tell everyone else. Callers follow with
/// [`after_roster_change`].
fn drop_player(
    pm: &mut PlayerManager,
    pid: &str,
    sessions: &Sessions,
    life: &mut Lifecycle,
    account_player: &mut HashMap<String, String>,
    conn_issue_deadline: &mut HashMap<String, u32>,
    raid: &mut RaidRuntime,
) {
    if let Some(player) = pm.get_player(pid) {
        life.heatmaps.record_player_departure(player);
        raid.snapshot_player(player);
    }
    let had_vote = life.map_votes.remove(pid).is_some();
    life.rebalance.forget_silently(pid);
    life.afk.remove(pid);
    conn_issue_deadline.remove(pid);
    account_player.retain(|_, p| p != pid);
    // First live ranked human leave voids the match. The packet goes out
    // before the remove. Prematch and intermission leaves do not void.
    if pm.is_prematch_enabled()
        && pm.is_live()
        && pm
            .get_player(pid)
            .is_some_and(|p| p.role == EntityRole::Human)
    {
        let name = pm
            .get_player(pid)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        if pm.mark_live_match_voided(pid) {
            let mut vw = ByteWriter::with_capacity(128);
            encode_match_voided(&mut vw, pid, &name, MATCH_VOIDED_MESSAGE);
            broadcast_event(sessions, vw.into_vec(), None);
            let leaver_acct = pm.get_player(pid).and_then(|p| p.account_user_id.clone());
            let humans: Vec<AbandonHuman> = pm
                .players
                .iter()
                .filter(|p| p.role == EntityRole::Human)
                .map(|p| AbandonHuman {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    team: p.team,
                    kills: p.kills.max(0) as u32,
                    deaths: p.deaths.max(0) as u32,
                    score: i64::from(p.score),
                    account_user_id: p.account_user_id.clone(),
                    synthetic: life.synthetic_players.contains(&p.id)
                        || p.account_user_id
                            .as_deref()
                            .is_some_and(is_synthetic_user_id),
                })
                .collect();
            let built = build_abandon_report(AbandonReportInput {
                leaver: AbandonLeaver {
                    id: pid.to_owned(),
                    name,
                    account_user_id: leaver_acct,
                },
                humans,
                score_a: i64::from(pm.score_a),
                score_b: i64::from(pm.score_b),
                runtime_match_id: life.runtime_match_id.clone(),
                server_id: life.server_id.clone(),
                mode_id: (!life.mode_id.is_empty()).then(|| life.mode_id.clone()),
                map_name: pm.collision.map.name.clone(),
                ended_at: epoch_ms_to_iso8601_utc(now_epoch_ms() as i64),
            });
            life.reporter.report_abandon(built);
        }
    }
    life.synthetic_players.remove(pid);
    if pm.remove_player(pid) {
        let mut lw = ByteWriter::with_capacity(32);
        encode_player_left(&mut lw, pid);
        broadcast_event(sessions, lw.into_vec(), None);
    }
    if had_vote && pm.match_over {
        let mut vw = ByteWriter::with_capacity(64);
        encode_map_vote_state(&mut vw, &map_vote_state(&life.catalog, &life.map_votes));
        broadcast_event(sessions, vw.into_vec(), None);
    }
}

/// Load `next` and start a fresh match on it, then `MapChange` + motion
/// `Snapshot` (TS `changeMap` / intermission map switch). `previous_scores` is
/// set when a live match was cut short (recorded as a draw).
#[allow(clippy::too_many_arguments)]
fn switch_map(
    pm: &mut PlayerManager,
    bots: &mut BotFill,
    due_bot_batches: &mut VecDeque<ThinkBatchOutput>,
    map_rev: &mut String,
    sessions: &Sessions,
    next: &RoomMap,
    previous_scores: Option<(i32, i32)>,
    tick: u32,
) {
    // Grey agents are match-scoped (no-op when the restart path already cleared).
    let cleared = pm.clear_agents();
    let mut out = Vec::new();
    bots.agents_left(&cleared, &mut out);
    deliver(sessions, out);
    // A live cut is a draw first, so an open restart reseeds. Prematch is not live.
    if previous_scores.is_some() {
        pm.match_over = true;
        pm.in_prematch = false;
    }
    pm.reset_match(Some(Arc::clone(&next.collision)), tick);
    map_rev.clone_from(&next.revision);
    due_bot_batches.clear();
    bots.apply.clear();
    if let Some(worker) = &bots.worker {
        worker.load_map(map_rev.clone(), Arc::clone(&next.collision));
    }
    let players_wire: Vec<WirePlayer> = pm
        .players
        .iter()
        .map(|p| player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map))
        .collect();
    let mut mw = ByteWriter::with_capacity(8192);
    encode_map_change(
        &mut mw,
        &MapChangePayload {
            doors_open: pm.doors_open,
            door_change_tick: pm.door_change_tick,
            match_end_tick: pm.match_end_tick,
            score_a: pm.score_a,
            score_b: pm.score_b,
            map: &pm.collision.map,
            players: &players_wire,
            ended_as_draw: previous_scores.is_some(),
            previous_scores,
            raid_stage: false,
            prev_map: None,
            next_map: None,
        },
    );
    broadcast_event(sessions, mw.into_vec(), None);
    broadcast_event(
        sessions,
        encode_plain_snapshot(pm, tick, WirePlayerMode::Motion),
        None,
    );
    broadcast_prematch_if_enabled(pm, sessions);
}

/// Everything an admin command may touch in the room loop.
struct AdminRoom<'a> {
    pm: &'a mut PlayerManager,
    life: &'a mut Lifecycle,
    bots: &'a mut BotFill,
    raid: &'a mut RaidRuntime,
    sessions: &'a mut Sessions,
    session_player: &'a mut HashMap<String, String>,
    player_session: &'a mut HashMap<String, String>,
    account_player: &'a mut HashMap<String, String>,
    conn_issue_deadline: &'a mut HashMap<String, u32>,
    edge_states: &'a mut HashMap<String, EdgeCounterState>,
    due_bot_batches: &'a mut VecDeque<ThinkBatchOutput>,
    map_rev: &'a mut String,
    config: &'a RoomConfig,
    tick: u32,
}

/// TS `executeAdminCommand` (identity already checked by `admin_gate`).
fn run_admin_command(claims: &AdminActionClaims, r: &mut AdminRoom<'_>) -> AdminResult {
    match &claims.args {
        AdminArgs::ChangeMap { map_name } => admin_change_map(claims, map_name, r),
        AdminArgs::Kick { name } => admin_kick(claims, name, r),
        AdminArgs::ForceDoors { enabled } => {
            let on = enabled.unwrap_or(!r.pm.debug_force_doors_open);
            r.pm.debug_force_doors_open = on;
            AdminResult::ok_for(
                claims,
                if on {
                    "Doors forced open (debug — no closures)."
                } else {
                    "Door cycle restored."
                },
                format!("{{\"enabled\":{on}}}"),
            )
        }
        AdminArgs::TrackBots => {
            let engaged = r.life.heatmaps.toggle_bot_tracking();
            AdminResult::ok_for(
                claims,
                if engaged {
                    "Bot tracking engaged."
                } else {
                    "Bot tracking disengaged."
                },
                format!("{{\"engaged\":{engaged}}}"),
            )
        }
        AdminArgs::Spectate | AdminArgs::Unlock { .. } => AdminResult::err_for(
            claims,
            format!("Unhandled admin command: {}", claims.cmd),
            "admin_unknown_command",
        ),
    }
}

fn admin_change_map(
    claims: &AdminActionClaims,
    map_name: &str,
    r: &mut AdminRoom<'_>,
) -> AdminResult {
    let Some(entry) = find_map(&r.life.catalog, map_name).cloned() else {
        let available = r
            .life
            .catalog
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let error = if available.is_empty() {
            format!("Unknown map \"{map_name}\".")
        } else {
            format!("Unknown map \"{map_name}\". Available: {available}")
        };
        return AdminResult::err_for(claims, error, "admin_unknown_map");
    };
    if entry.name == r.pm.collision.map.name {
        return AdminResult::ok_for(
            claims,
            format!("Already on map \"{}\".", entry.name),
            format!("{{\"mapName\":{}}}", js(&entry.name)),
        );
    }
    // A live match is cut short and recorded as a draw (TS `forceDraw`).
    // Prematch has no scored match to draw.
    let was_live = r.pm.is_live();
    let previous = was_live.then_some((r.pm.score_a, r.pm.score_b));
    if was_live {
        r.life.flush_heatmaps(r.pm);
    }
    r.life.reset_match_tracking();
    r.life.rotate_replay_identity(r.pm, r.raid, r.tick);
    r.life.replay.notify_match_start(&r.life.runtime_match_id, r.pm);
    r.life.map_votes.clear();
    r.life.restart_at_tick = None;
    r.life.afk.touch_all(now_epoch_ms());
    switch_map(
        r.pm,
        r.bots,
        r.due_bot_batches,
        r.map_rev,
        r.sessions,
        &entry,
        previous,
        r.tick,
    );
    let draw_note = if was_live {
        " (previous match recorded as a draw)"
    } else {
        ""
    };
    AdminResult::ok_for(
        claims,
        format!("Changed map to \"{}\"{draw_note}.", entry.name),
        format!(
            "{{\"mapName\":{},\"endedAsDraw\":{was_live}}}",
            js(&entry.name)
        ),
    )
}

fn admin_kick(claims: &AdminActionClaims, name: &str, r: &mut AdminRoom<'_>) -> AdminResult {
    // TS `findByName`: case-insensitive display-name match over the roster.
    let key = name.to_lowercase();
    let Some((id, kicked_name, role)) =
        r.pm.players
            .iter()
            .find(|p| p.name.to_lowercase() == key)
            .map(|p| (p.id.clone(), p.name.clone(), p.role))
    else {
        return AdminResult::err_for(
            claims,
            format!("No player named \"{name}\" on this server."),
            "admin_kick_not_found",
        );
    };

    if role == EntityRole::Human {
        if r.account_player.get(&claims.sub) == Some(&id) {
            return AdminResult::err_for(claims, "You cannot kick yourself.", "admin_kick_self");
        }
        // Permanent leave (TS `removeHuman`): no packet; dropping the session
        // closes its socket.
        if let Some(old_sid) = r.player_session.remove(&id) {
            r.session_player.remove(&old_sid);
        }
        r.edge_states.remove(&id);
        r.sessions.remove(&id);
        drop_player(
            r.pm,
            &id,
            r.sessions,
            r.life,
            r.account_player,
            r.conn_issue_deadline,
            r.raid,
        );
        after_roster_change(
            r.pm,
            r.life,
            r.bots,
            r.raid,
            r.sessions,
            r.session_player,
            r.player_session,
            r.account_player,
            r.conn_issue_deadline,
            r.edge_states,
            r.due_bot_batches,
            r.map_rev,
            r.config,
            r.tick,
            RosterChange::Leave(1),
        );
        eprintln!(
            "[doors-server] admin kick human name={kicked_name} id={id} by={}",
            claims.sub
        );
        return AdminResult::ok_for(
            claims,
            format!("Kicked \"{kicked_name}\"."),
            format!(
                "{{\"name\":{},\"id\":{},\"isBot\":false}}",
                js(&kicked_name),
                js(&id)
            ),
        );
    }

    let is_agent = role == EntityRole::Agent;
    let kind = if is_agent { "agent" } else { "fill bot" };
    let mut out = Vec::new();
    if !r.bots.kick(r.pm, &id, &mut out) {
        return AdminResult::err_for(
            claims,
            format!("Failed to kick {kind} \"{kicked_name}\"."),
            "admin_kick_failed",
        );
    }
    deliver(r.sessions, out);
    // Silent: a bot has no client waiting on the cancel packet.
    r.life.rebalance.forget_silently(&id);
    eprintln!(
        "[doors-server] admin kick {kind} name={kicked_name} id={id} by={}",
        claims.sub
    );
    AdminResult::ok_for(
        claims,
        format!("Kicked {kind} \"{kicked_name}\"."),
        format!(
            "{{\"name\":{},\"id\":{},\"isBot\":true,\"isSeed\":false,\"isAgent\":{is_agent},\"isBalanceBot\":false}}",
            js(&kicked_name),
            js(&id)
        ),
    )
}

/// Best effort: a director that went away just stops hearing.
fn send_to_director(channel: Option<&RoomHostChannel>, message: HostToDirector) {
    if let Some(ch) = channel {
        let _ = ch.to_director.send(message);
    }
}

/// Pool roster events (`setPoolListener`) to the director. Without a director
/// they are dropped: nothing else listens.
fn flush_director_events(bots: &mut BotFill, channel: Option<&RoomHostChannel>) {
    for event in bots.take_events() {
        send_to_director(channel, event);
    }
}

/// What changed the human roster, for the churn mirror (`onHumanJoined` /
/// `onHumanLeft`). `Other` (a team switch) is a plain reconcile.
#[derive(Debug, Clone, Copy)]
enum RosterChange {
    Join,
    Leave(usize),
    Other,
}

/// TS `onBotLeft` -> `mapVote.forget`: a pawn that left takes its vote with it.
fn forget_departed_votes(pm: &PlayerManager, life: &mut Lifecycle) {
    life.map_votes.retain(|pid, _| pm.get_player(pid).is_some());
}

/// After a join / leave / team switch: snap community fill to the autofill
/// target (`bots.onHumanLeft` / `reconcileBots`), then re-evaluate rebalance
/// votes (`teamRebalance.syncAfterRosterChange`).
///
/// An empty raid fails (if the wave had started) and idles. It does not refill
/// competitive bots. Zombots skips the fill too: those bots are the zombies.
/// Ranked empty-reset still runs first.
#[allow(clippy::too_many_arguments)]
fn after_roster_change(
    pm: &mut PlayerManager,
    life: &mut Lifecycle,
    bots: &mut BotFill,
    raid: &mut RaidRuntime,
    sessions: &mut Sessions,
    session_player: &mut HashMap<String, String>,
    player_session: &mut HashMap<String, String>,
    account_player: &mut HashMap<String, String>,
    conn_issue_deadline: &mut HashMap<String, u32>,
    edge_states: &mut HashMap<String, EdgeCounterState>,
    due_bot_batches: &mut VecDeque<ThinkBatchOutput>,
    map_rev: &mut String,
    config: &RoomConfig,
    tick: u32,
    change: RosterChange,
) {
    // Last human left a ranked room: clean prematch for the next party.
    // This clears a void that `drop_player` already broadcast.
    if pm.is_prematch_enabled() && pm.human_count() == 0 {
        if pm.is_live() {
            life.flush_heatmaps(pm);
        }
        life.heatmaps.reset_for_new_match();
        if !life.release_locked {
            life.reporter.reset_dedup_keys();
            pm.enter_prematch(tick);
        }
    }
    if pm.is_raid && pm.human_count() == 0 {
        let fx = raid.on_humans_gone(pm, tick);
        apply_raid_effects(
            fx,
            pm,
            raid,
            life,
            bots,
            sessions,
            session_player,
            player_session,
            account_player,
            conn_issue_deadline,
            edge_states,
            due_bot_batches,
            map_rev,
            config,
            tick,
        );
        return;
    }
    // Zombies are EntityRole::Bot. Reconcile would kick them or pad the room.
    if pm.is_raid || pm.zombots_rules().is_some() {
        return;
    }
    let mut out = Vec::new();
    match change {
        RosterChange::Join => {
            bots.on_human_roster_change(pm, life.rules, config.max_humans, true, 1, tick, &mut out);
        }
        RosterChange::Leave(n) if n > 0 => {
            bots.on_human_roster_change(pm, life.rules, config.max_humans, false, n, tick, &mut out);
        }
        _ => bots.reconcile(pm, life.rules, config.max_humans, tick, &mut out),
    }
    forget_departed_votes(pm, life);
    let rules = life.rules;
    life.rebalance
        .sync_after_roster_change(pm, rules, tick, &mut out);
    deliver(sessions, out);
    // Join and prematch leave only. A live leave is not in prematch, so it
    // does not spam PrematchState (MatchVoided already went out).
    if pm.is_prematch() {
        broadcast_prematch_if_enabled(pm, sessions);
    }
}

fn deliver(sessions: &Sessions, out: Vec<Out>) {
    for o in out {
        match o {
            Out::All(f) => broadcast_event(sessions, f, None),
            Out::To(pid, f) => unicast_event(sessions, &pid, f),
        }
    }
}

/// TS `MatchVoided.message`.
const MATCH_VOIDED_MESSAGE: &str = "Match voided — free to leave";

fn wire_phase(pm: &PlayerManager) -> MatchPhase {
    wire_phase_str(pm.match_phase())
}

fn u8_count(n: u32) -> u8 {
    u8::try_from(n).unwrap_or(u8::MAX)
}

pub fn prematch_payload(state: &PrematchState) -> PrematchPayload {
    PrematchPayload {
        phase: wire_phase_str(state.phase),
        human_count: u8_count(state.human_count),
        humans_ready: u8_count(state.humans_ready),
        min_humans: u8_count(state.min_humans),
        can_vote: state.can_vote,
        ready_player_ids: state.ready_player_ids.clone(),
        team_humans_a: u8_count(state.team_humans_a),
        team_humans_b: u8_count(state.team_humans_b),
        require_even_teams: state.require_even_teams,
    }
}

fn wire_phase_str(phase: &str) -> MatchPhase {
    match phase {
        "prematch" => MatchPhase::Prematch,
        "intermission" => MatchPhase::Intermission,
        _ => MatchPhase::Live,
    }
}

fn broadcast_prematch_if_enabled(pm: &PlayerManager, sessions: &Sessions) {
    if !pm.is_prematch_enabled() {
        return;
    }
    let payload = prematch_payload(&pm.prematch_state());
    let mut w = ByteWriter::with_capacity(128);
    encode_prematch_state(&mut w, &payload);
    broadcast_event(sessions, w.into_vec(), None);
}

/// TS `emitMatchStart`: MatchStart, a motion Snapshot, then PrematchState
/// when the room was constructed ranked.
fn emit_match_start(pm: &PlayerManager, sessions: &Sessions, tick: u32) {
    let players_wire: Vec<WirePlayer> = pm
        .players
        .iter()
        .map(|p| player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map))
        .collect();
    let mut mw = ByteWriter::with_capacity(512);
    encode_match_start(
        &mut mw,
        &MatchStartPayload {
            doors_open: pm.doors_open,
            door_change_tick: pm.door_change_tick,
            match_end_tick: pm.match_end_tick,
            score_a: pm.score_a,
            score_b: pm.score_b,
            phase: Some(wire_phase(pm)),
            players: &players_wire,
        },
    );
    broadcast_event(sessions, mw.into_vec(), None);
    broadcast_event(
        sessions,
        encode_plain_snapshot(pm, tick, WirePlayerMode::Motion),
        None,
    );
    broadcast_prematch_if_enabled(pm, sessions);
}

/// `rankedSessionStatus`: open rooms take anyone while seats remain. Ranked
/// only during prematch. A full roster or a drain is never joinable.
fn status_joinable(ranked: bool, draining: bool, free_slots: usize, phase: &str) -> bool {
    if draining || free_slots == 0 {
        false
    } else if !ranked {
        true
    } else {
        phase == "prematch"
    }
}

fn empty_prematch_lobby() -> serde_json::Value {
    json!({
        "humanCount": 0,
        "humansReady": 0,
        "minHumans": PREMATCH_MIN_HUMANS,
        "canVote": false,
        "teamHumans": { "A": 0, "B": 0 },
        "requireEvenTeams": true,
    })
}

fn status_lobby(pm: &PlayerManager) -> Option<serde_json::Value> {
    if !pm.is_prematch_enabled() {
        return None;
    }
    let state = pm.prematch_state();
    Some(json!({
        "humanCount": state.human_count,
        "humansReady": state.humans_ready,
        "minHumans": state.min_humans,
        "canVote": state.can_vote,
        "teamHumans": { "A": state.team_humans_a, "B": state.team_humans_b },
        "requireEvenTeams": state.require_even_teams,
    }))
}

/// A `Snapshot` with no per-session transport header (MatchStart / MapChange
/// follow-up, resync).
fn encode_plain_snapshot(pm: &PlayerManager, tick: u32, mode: WirePlayerMode) -> Vec<u8> {
    let phase = wire_phase(pm);
    let mut body = ByteWriter::with_capacity(1024);
    let players: Vec<WirePlayer> = pm
        .players
        .iter()
        .map(|p| player_to_wire(p, tick, mode, &pm.collision.map))
        .collect();
    encode_snapshot_body(&mut body, &players, &[]);
    let snap = SharedSnapshot {
        tick,
        doors_open: pm.doors_open,
        door_change_tick: pm.door_change_tick,
        match_end_tick: pm.match_end_tick,
        score_a: pm.score_a,
        score_b: pm.score_b,
        phase: Some(phase),
        body: Arc::new(body.into_vec()),
    };
    let mut sw = ByteWriter::with_capacity(32 + snap.body.len());
    encode_snapshot_with_transport(&mut sw, &snap, None);
    sw.into_vec()
}

/// `Ready` / overflow catch-up: `Welcome` then a full-mode `Snapshot`, matching TS
/// `sessionEvents.ts` (`welcomePayload` + `createSnapshot(tick, "full")`).
pub fn encode_resync(
    pm: &PlayerManager,
    config: &RoomConfig,
    life: &Lifecycle,
    player_id: &str,
    tick: u32,
) -> Vec<Vec<u8>> {
    let Some(welcome) = encode_welcome(pm, config, life, player_id, tick) else {
        return Vec::new();
    };
    vec![
        welcome,
        encode_plain_snapshot(pm, tick, WirePlayerMode::Full),
    ]
}

/// `GameServer` turns balance on for open matches that are not raid or zombots.
fn open_balance_rules(mode_id: &str) -> bool {
    !matches!(mode_id, "ranked" | "raid" | "zombots")
}

fn match_kind_for(config: &RoomConfig, pm: &PlayerManager) -> MatchKind {
    if config.mode_id == "raid" {
        MatchKind::Raid
    } else if config.mode_id == "zombots" || pm.collision.map.is_zombots() {
        MatchKind::Zombots
    } else {
        MatchKind::Competitive
    }
}

/// The intermission `GameOver` (live `Score` totals, current map-vote tally,
/// seconds until the next match). `None` outside intermission.
pub fn build_game_over(
    pm: &PlayerManager,
    config: &RoomConfig,
    life: &Lifecycle,
    tick: u32,
) -> Option<GameOverPayload> {
    if !pm.match_over {
        return None;
    }
    let ranked = config.mode_id == "ranked";
    let raid_mode = config.mode_id == "raid";
    let zombots_mode = config.mode_id == "zombots";
    let restart_in_seconds = if raid_mode {
        let remaining = pm
            .restart_at_tick
            .map_or(0, |at| at.saturating_sub(tick).div_ceil(TICK_HZ));
        let won = matches!(
            (life.game_over_winner, life.raid_human_team),
            (GameOverWinner::A, Some(Team::A)) | (GameOverWinner::B, Some(Team::B))
        );
        let seconds = if remaining > 0 {
            remaining
        } else if won {
            RAID_WIN_RETURN_SECONDS
        } else {
            RAID_FAIL_RETURN_SECONDS
        };
        seconds.min(255) as u8
    } else {
        life.restart_at_tick
            .map_or(0, |at| at.saturating_sub(tick).div_ceil(TICK_HZ))
            .min(255) as u8
    };
    Some(GameOverPayload {
        winner: life.game_over_winner,
        score_a: pm.score_a,
        score_b: pm.score_b,
        players: pm
            .players
            .iter()
            .map(|p| GameOverPlayerStat {
                id: p.id.clone(),
                name: p.name.clone(),
                team: team_to_wire(p.team),
                score: p.score,
                kills: p.kills,
                deaths: p.deaths,
                alive: p.alive,
                xp: p.xp,
                mms_rank_id: p.mms_rank_id.clone(),
                founder_badge: p.founder_badge,
            })
            .collect(),
        restart_in_seconds,
        return_to_menu: ranked
            || raid_mode
            || zombots_mode
            || should_hold_match_restart(life.release_locked),
        map_vote: (!raid_mode
            && !zombots_mode
            && !should_hold_match_restart(life.release_locked)
            && !life.catalog.is_empty())
        .then(|| map_vote_state(&life.catalog, &life.map_votes)),
        xp_mode: Some(if ranked {
            XpMode::Ranked
        } else {
            XpMode::Unranked
        }),
        match_kind: match_kind_for(config, pm),
        raid: raid_mode.then(|| life.raid_hud.clone()).flatten(),
        zombots: zombots_mode.then(|| life.zombots_hud.clone()).flatten(),
    })
}

fn report_match_end(
    pm: &PlayerManager,
    raid: &RaidRuntime,
    life: &mut Lifecycle,
    go: &GameOverPayload,
    ended_at_ms: i64,
    zombots_wave: Option<u32>,
    tick: u32,
) {
    // Flush heatmaps even when progression report is skipped (void / no accounts).
    life.flush_heatmaps(pm);
    let reason = if go.winner == GameOverWinner::Draw {
        FinalizeReason::MatchDraw
    } else {
        FinalizeReason::MatchEnd
    };
    life.replay.defer_match_end(
        reason,
        &life.runtime_match_id,
        tick,
        pm,
        &life.synthetic_players,
    );

    let actors: Vec<MatchReportActor> = pm
        .players
        .iter()
        .filter(|p| p.role != EntityRole::Agent)
        .map(|p| MatchReportActor {
            id: p.id.clone(),
            account_user_id: p.account_user_id.clone(),
            name: p.name.clone(),
            team: p.team,
            kills: p.kills.max(0) as u32,
            deaths: p.deaths.max(0) as u32,
            score: i64::from(p.score),
            is_bot: p.role == EntityRole::Bot,
            pool_account: p.pool_account,
            synthetic: life.synthetic_players.contains(&p.id)
                || p.account_user_id
                    .as_deref()
                    .is_some_and(is_synthetic_user_id),
            afk: p.afk,
        })
        .collect();

    let match_duration_ms = life
        .live_started_at_ms
        .map(|s| (ended_at_ms - s).max(1) as u64)
        .unwrap_or(1);
    let by_player_id: HashMap<String, u64> = life
        .active_ticks
        .iter()
        .map(|(id, &ticks)| (id.clone(), u64::from(ticks) * 1000 / u64::from(TICK_HZ)))
        .collect();

    let raid_ctx = raid.raid.as_ref().map(|r| RaidReportContext {
        human_team: r.human_team,
        raid_id: r.raid_id.clone(),
    });
    let raid_credits: Vec<RaidCreditRow> = raid
        .credits
        .values()
        .map(|c| RaidCreditRow {
            clerk_user_id: c.clerk_user_id.clone(),
            username: c.username.clone(),
            team: c.team,
            kills: c.kills.max(0) as u32,
            deaths: c.deaths.max(0) as u32,
            score: i64::from(c.score),
        })
        .collect();
    let raid_prize_ineligible: HashSet<String> = raid.prize_ineligible.keys().cloned().collect();

    let input = MatchReportBuildInput {
        ranked: life.rules.ranked,
        authority_enabled: life.reporter.enabled(),
        voided: pm.is_live_match_voided(),
        winner: life.game_over_winner,
        score_a: i64::from(pm.score_a),
        score_b: i64::from(pm.score_b),
        actors,
        participation: ParticipationSnapshot {
            match_duration_ms,
            live_started_at_ms: life.live_started_at_ms,
            by_player_id,
        },
        ended_at_ms,
        raid: raid_ctx,
        raid_credits,
        raid_prize_ineligible,
        runtime_match_id: life.runtime_match_id.clone(),
        server_id: life.server_id.clone(),
        mode_id: (!life.mode_id.is_empty()).then(|| life.mode_id.clone()),
        map_name: pm.collision.map.name.clone(),
        zombots_wave_reached: zombots_wave,
    };

    if let Ok(built) = build_match_report(input) {
        life.reporter.report_match(built, go.clone());
    }
}

fn emit_sim_tick_events(
    pm: &PlayerManager,
    tick_res: &doors_sim::SimTickResult,
    sessions: &Sessions,
    tick: u32,
) {
    if !tick_res.combat_burst.is_empty() {
        let outcomes: Vec<WireCombatOutcome> = tick_res
            .combat_burst
            .iter()
            .map(|oc| {
                let damages = oc
                    .damages
                    .iter()
                    .map(|d| {
                        let target = pm.get_player(&d.victim_id);
                        let alive = target.is_some_and(|p| p.alive);
                        let hit_slow_active = target.is_some_and(|p| {
                            p.hit_slow_stacks > 0 && tick < p.hit_slow_ends_at_tick
                        });
                        WireDamage {
                            target_id: d.victim_id.clone(),
                            shooter_id: d.attacker_id.clone(),
                            damage: d.damage.clamp(0, 65535) as u16,
                            health: js_round(d.remaining_health).clamp(0.0, 255.0) as u8,
                            zone: hit_zone_to_wire(d.zone),
                            alive,
                            critical: d.critical,
                            hit_slow_stacks: hit_slow_active
                                .then(|| target.map_or(0, |p| p.hit_slow_stacks)),
                            hit_slow_ends_at_tick: hit_slow_active
                                .then(|| target.map_or(0, |p| p.hit_slow_ends_at_tick)),
                        }
                    })
                    .collect();

                let deaths = oc
                    .deaths
                    .iter()
                    .map(|d| {
                        let killer = pm.get_player(&d.attacker_id);
                        let victim = pm.get_player(&d.victim_id);
                        WireDeath {
                            victim_id: d.victim_id.clone(),
                            killer_id: d.attacker_id.clone(),
                            zone: hit_zone_to_wire(d.zone),
                            weapon: oc.weapon,
                            killer_name: killer.map_or_else(String::new, |p| p.name.clone()),
                            victim_name: victim.map_or_else(String::new, |p| p.name.clone()),
                            killer_team: killer.map_or(WireTeam::A, |p| team_to_wire(p.team)),
                            victim_team: victim.map_or(WireTeam::A, |p| team_to_wire(p.team)),
                            killer_is_agent: killer.is_some_and(|p| p.role == EntityRole::Agent),
                            victim_is_agent: victim.is_some_and(|p| p.role == EntityRole::Agent),
                        }
                    })
                    .collect();

                let pellets = oc
                    .pellets
                    .iter()
                    .map(|p| WireShotPellet {
                        direction: [
                            p.direction.x as f32,
                            p.direction.y as f32,
                            p.direction.z as f32,
                        ],
                        hit_id: p.hit_id.clone(),
                        hit_zone: p.hit_zone.map(hit_zone_to_wire),
                        hit_point: p
                            .hit_point
                            .map(|pt| [pt.x as f32, pt.y as f32, pt.z as f32]),
                    })
                    .collect();

                WireCombatOutcome {
                    shot: WireShot {
                        shooter_id: oc.shooter_id.clone(),
                        origin: [oc.origin.x as f32, oc.origin.y as f32, oc.origin.z as f32],
                        direction: [
                            oc.direction.x as f32,
                            oc.direction.y as f32,
                            oc.direction.z as f32,
                        ],
                        weapon: oc.weapon,
                        hit_id: oc.hit_id.clone(),
                        hit_zone: oc.hit_zone.map(hit_zone_to_wire),
                        hit_point: oc
                            .hit_point
                            .map(|pt| [pt.x as f32, pt.y as f32, pt.z as f32]),
                        melee: oc.melee,
                        pellets,
                    },
                    damages,
                    deaths,
                    leech: oc.leech,
                }
            })
            .collect();
        let mut cw = ByteWriter::with_capacity(256);
        encode_combat_burst(&mut cw, &outcomes);
        broadcast_event(sessions, cw.into_vec(), None);
    }

    for sc in &tick_res.scores {
        if let Some(scorer) = pm.get_player(&sc.scorer_id) {
            let scorer_wire = player_to_wire(scorer, tick, WirePlayerMode::Full, &pm.collision.map);
            // Raid: every living teammate went home. Clients reset from this list.
            let reset_wire: Vec<WirePlayer> = sc
                .reset_player_ids
                .iter()
                .filter_map(|id| pm.get_player(id))
                .map(|p| player_to_wire(p, tick, WirePlayerMode::Full, &pm.collision.map))
                .collect();
            let mut sw = ByteWriter::with_capacity(256);
            encode_score(
                &mut sw,
                &ScorePayload {
                    scorer_id: &sc.scorer_id,
                    team: team_to_wire(sc.team),
                    score_a: sc.score_a,
                    score_b: sc.score_b,
                    player: &scorer_wire,
                    reset_players: &reset_wire,
                },
            );
            broadcast_event(sessions, sw.into_vec(), None);
        }
    }

    emit_respawns(pm, &tick_res.respawns, sessions, tick);
}

fn emit_respawns(
    pm: &PlayerManager,
    respawns: &[doors_sim::RespawnEvent],
    sessions: &Sessions,
    tick: u32,
) {
    for rp in respawns {
        if let Some(player) = pm.get_player(&rp.player_id) {
            let wire = player_to_wire(player, tick, WirePlayerMode::Full, &pm.collision.map);
            let mut rw = ByteWriter::with_capacity(256);
            encode_player_respawned(&mut rw, &wire);
            broadcast_event(sessions, rw.into_vec(), None);
        }
    }
}

#[cfg(test)]
mod bot_apply_tests {
    use super::*;
    use doors_bot_protocol::BotInputIntent;
    use doors_world::WindowBody;

    fn arena() -> Arc<MapCollision> {
        let json = r#"{
            "version": 1,
            "name": "bot-apply-arena",
            "bounds": {"minX": -20, "maxX": 20, "minZ": -20, "maxZ": 20},
            "gridSize": 1,
            "walls": [],
            "teamA": {"corners": [0, 1], "edge": "south", "doorHalfWidth": 2.5, "spawnRadius": 3},
            "teamB": {"corners": [2, 3], "edge": "north", "doorHalfWidth": 2.5, "spawnRadius": 3}
        }"#;
        let map = DoorsMap::from_json_str(json).expect("arena");
        Arc::new(MapCollision::new(map, WindowBody::Human))
    }

    fn room_with_bot() -> PlayerManager {
        let mut pm = PlayerManager::new(arena(), 7);
        pm.add_player("bot:a".into(), "a".into(), Team::A, EntityRole::Bot, 0)
            .expect("bot");
        pm.add_player("human".into(), "h".into(), Team::B, EntityRole::Human, 0)
            .expect("human");
        pm
    }

    fn decision(pm: &PlayerManager, action: ReadyAction) -> BotDecision {
        BotDecision {
            bot_id: "bot:a".into(),
            spawned_at_tick: pm.get_player("bot:a").unwrap().spawned_at_tick,
            action: Some(action),
        }
    }

    fn intent(sprint: bool) -> BotInputIntent {
        BotInputIntent {
            forward: true,
            sprint,
            yaw: 0.25,
            pitch: -0.1,
            ..BotInputIntent::default()
        }
    }

    /// Release on `tick` and run that tick's sample, observed at `tick`.
    fn apply_bot_decision(pm: &mut PlayerManager, tap: &mut ReplayTap, dec: &BotDecision, tick: u32) {
        let mut apply = BotApplier::new();
        release_bot_decision(pm, &mut apply, dec, tick, tick);
        apply_bot_ticks(pm, tap, &mut apply, &mut Vec::new(), tick);
    }

    /// Unrestricted owner (bots), Quick + Self heal equipped, charges back.
    fn give_kit(pm: &mut PlayerManager) {
        let p = pm.get_player_mut("bot:a").unwrap();
        p.set_owned_abilities(None);
        p.set_skill_loadout(Some(&[Some("quick".into()), Some("selfHeal".into())]));
        p.restore_ability_charges();
    }

    #[test]
    fn melee_and_shoot_queue_in_ts_order_with_the_action_look() {
        let mut pm = room_with_bot();
        // Without look samples the first tick lerps a third of the way from
        // the body's look (TS aims the shot there too). Start the body at the
        // action's look so this test pins order and aim source only.
        {
            let p = pm.get_player_mut("bot:a").unwrap();
            p.yaw = 0.25;
            p.pitch = -0.1;
        }
        let mut tap = ReplayTap::new();
        let dec = decision(
            &pm,
            ReadyAction {
                input: Some(intent(false)),
                melee: true,
                shoot: Some(true),
                ..ReadyAction::default()
            },
        );
        apply_bot_decision(&mut pm, &mut tap, &dec, 30);
        let kinds: Vec<_> = pm.pending_weapons.iter().map(|w| w.kind).collect();
        assert_eq!(kinds, [PendingWeaponKind::Melee, PendingWeaponKind::Shoot]);
        for w in &pm.pending_weapons {
            assert_eq!((w.yaw, w.pitch), (0.25, -0.1));
            assert_eq!(w.shooter_id, "bot:a");
        }
    }

    #[test]
    fn shoot_without_input_aims_with_the_body_look() {
        let mut pm = room_with_bot();
        {
            let p = pm.get_player_mut("bot:a").unwrap();
            p.yaw = 1.5;
            p.pitch = 0.2;
        }
        let mut tap = ReplayTap::new();
        let dec = decision(
            &pm,
            ReadyAction {
                shoot: Some(true),
                ..ReadyAction::default()
            },
        );
        apply_bot_decision(&mut pm, &mut tap, &dec, 30);
        assert_eq!(pm.pending_weapons.len(), 1);
        assert_eq!((pm.pending_weapons[0].yaw, pm.pending_weapons[0].pitch), (1.5, 0.2));
    }

    #[test]
    fn bot_dec_carries_the_ready_action_bits() {
        let mut pm = room_with_bot();
        let mut tap = ReplayTap::new();
        let dec = decision(
            &pm,
            ReadyAction {
                input: Some(intent(true)),
                shoot: Some(true),
                reload: Some(true),
                weapon: Some(1),
                ..ReadyAction::default()
            },
        );
        apply_bot_decision(&mut pm, &mut tap, &dec, 30);
        assert_eq!(
            pm.get_player("bot:a").unwrap().bot_dec,
            BOT_DEC_PATH | BOT_DEC_CLICK | BOT_DEC_RELOAD | BOT_DEC_WEAPON_SW | BOT_DEC_SPRINT
        );

        let idle = decision(&pm, ReadyAction { input: Some(intent(false)), ..ReadyAction::default() });
        apply_bot_decision(&mut pm, &mut tap, &idle, 33);
        assert_eq!(pm.get_player("bot:a").unwrap().bot_dec, BOT_DEC_PATH);
    }

    #[test]
    fn spectators_see_a_fired_skill_go_active() {
        let mut pm = PlayerManager::new(arena(), 7);
        pm.add_player("bot:a".into(), "A".into(), Team::A, EntityRole::Bot, 0);
        let p = pm.get_player_mut("bot:a").unwrap();
        p.set_owned_abilities(None);
        p.set_skill_loadout(Some(&[Some("quick".into()), None]));
        p.restore_ability_charges();
        let states = |pm: &PlayerManager| -> Vec<Option<u8>> {
            spectator_slots(pm.get_player("bot:a").unwrap(), 30)
                .iter()
                .map(|slot| slot.as_ref().map(|s| s.state))
                .collect()
        };
        assert_eq!(states(&pm)[..2], [Some(SPEC_SKILL_READY), None]);
        assert!(pm.handle_ability("bot:a", "quick", 30));
        assert_eq!(states(&pm)[..2], [Some(SPEC_SKILL_ACTIVE), None]);
    }

    #[test]
    fn ability_decision_activates_through_handle_ability() {
        let mut pm = room_with_bot();
        give_kit(&mut pm);
        let mut tap = ReplayTap::new();
        let dec = decision(
            &pm,
            ReadyAction {
                input: Some(intent(false)),
                ability: Some("quick".into()),
                ..ReadyAction::default()
            },
        );
        apply_bot_decision(&mut pm, &mut tap, &dec, 30);
        assert!(pm.get_player("bot:a").unwrap().has_active_skill(SkillId::Quick, 31));

        // Unknown ids are dropped, like `isSkillId` in `pipelineReadyAction`.
        let bogus = decision(&pm, ReadyAction { ability: Some("nope".into()), ..ReadyAction::default() });
        apply_bot_decision(&mut pm, &mut tap, &bogus, 33);
    }

    #[test]
    fn stale_life_and_dead_bodies_are_not_applied() {
        let mut pm = room_with_bot();
        let mut tap = ReplayTap::new();
        let mut stale = decision(&pm, ReadyAction { shoot: Some(true), ..ReadyAction::default() });
        stale.spawned_at_tick = stale.spawned_at_tick.wrapping_add(99);
        apply_bot_decision(&mut pm, &mut tap, &stale, 30);
        assert!(pm.pending_weapons.is_empty());
        assert_eq!(pm.get_player("bot:a").unwrap().bot_dec, 0);

        pm.get_player_mut("bot:a").unwrap().alive = false;
        let dead = decision(&pm, ReadyAction { shoot: Some(true), ..ReadyAction::default() });
        apply_bot_decision(&mut pm, &mut tap, &dead, 33);
        assert!(pm.pending_weapons.is_empty());
    }

    #[test]
    fn a_segment_plays_look_samples_per_tick_and_fires_once_with_observed_stamps() {
        let mut pm = room_with_bot();
        let mut tap = ReplayTap::new();
        let mut apply = BotApplier::new();
        let dec = decision(
            &pm,
            ReadyAction {
                input: Some(intent(false)),
                look_samples: vec![
                    doors_bot_protocol::BotLookSample { yaw: 0.05, pitch: 0.0 },
                    doors_bot_protocol::BotLookSample { yaw: 0.15, pitch: -0.05 },
                    doors_bot_protocol::BotLookSample { yaw: 0.25, pitch: -0.1 },
                ],
                shoot: Some(true),
                ..ReadyAction::default()
            },
        );
        // Thought at 30, released at 36 (`apply_tick`).
        release_bot_decision(&mut pm, &mut apply, &dec, 30, 36);
        for tick in 36..39 {
            apply_bot_ticks(&mut pm, &mut tap, &mut apply, &mut Vec::new(), tick);
        }
        let queued: Vec<(f64, f64)> = pm
            .get_player("bot:a")
            .unwrap()
            .input_queue
            .iter()
            .map(|(_, i, pitch)| (i.yaw, *pitch))
            .collect();
        assert_eq!(queued, [(0.05, 0.0), (0.15, -0.05), (0.25, -0.1)]);
        let seqs: Vec<u32> = pm.get_player("bot:a").unwrap().input_queue.iter().map(|q| q.0).collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "{seqs:?}");
        assert_eq!(pm.pending_weapons.len(), 1, "shoot is edge-only");
        let shot = &pm.pending_weapons[0];
        assert_eq!((shot.yaw, shot.pitch), (0.05, 0.0));
        // `botLagCompStamps(30)`: claims the think's tick, snapshot (30 + 5) floored to 3.
        assert_eq!((shot.client_tick, shot.last_applied_snapshot_tick), (Some(30), Some(33)));
    }

    /// Fires one bot shot at a human 8 m ahead, `off` radians to the side of
    /// the chest, and returns the yaw the shot left on.
    fn shot_yaw(pool: bool, off: f64) -> f64 {
        let mut pm = room_with_bot();
        let bot = pm.get_player_mut("bot:a").unwrap();
        bot.pool_account = pool;
        // Already facing `off`, so the look has nothing to ease across.
        bot.reset_for_spawn(0.0, 4.0, off, 0);
        pm.get_player_mut("human").unwrap().reset_for_spawn(0.0, -4.0, 0.0, 0);
        let mut aim = intent(false);
        (aim.yaw, aim.pitch) = (off, -0.05);
        let fire = decision(&pm, ReadyAction { input: Some(aim), shoot: Some(true), ..ReadyAction::default() });
        apply_bot_decision(&mut pm, &mut ReplayTap::new(), &fire, 30);
        pm.pending_weapons[0].yaw
    }

    #[test]
    fn a_player_sim_bots_near_miss_is_assisted_onto_the_target() {
        let off = 8f64.to_radians();
        assert!(shot_yaw(true, off).abs() < 1e-6, "bent onto the chest");
        assert_eq!(shot_yaw(false, off), off, "fill bots get no assist");
        let on = 0.5f64.to_radians();
        assert_eq!(shot_yaw(true, on), on, "already on target: left alone");
        let wide = 60f64.to_radians();
        assert_eq!(shot_yaw(true, wide), wide, "outside the cone");
    }

    #[test]
    fn a_stop_shot_resolves_from_a_standstill() {
        let mut pm = room_with_bot();
        let mut tap = ReplayTap::new();
        let mut apply = BotApplier::new();
        let walk = decision(&pm, ReadyAction { input: Some(intent(true)), ..ReadyAction::default() });
        release_bot_decision(&mut pm, &mut apply, &walk, 30, 36);
        for tick in 36..39 {
            apply_bot_ticks(&mut pm, &mut tap, &mut apply, &mut Vec::new(), tick);
            pm.step_movement(tick);
        }
        let mut stop = intent(true);
        stop.forward = false;
        let fire = decision(&pm, ReadyAction { input: Some(stop), shoot: Some(true), ..ReadyAction::default() });
        release_bot_decision(&mut pm, &mut apply, &fire, 33, 39);
        let mut fired = Vec::new();
        for tick in 39..42 {
            apply_bot_ticks(&mut pm, &mut tap, &mut apply, &mut Vec::new(), tick);
            if !pm.pending_weapons.is_empty() {
                fired.push((tick, pm.get_player("bot:a").unwrap().aim_movement_state().moving));
                pm.pending_weapons.clear();
            }
            pm.step_movement(tick);
        }
        assert_eq!(fired, [(40, false)], "one shot, after the halt has taken effect");
    }

    #[test]
    fn a_respawn_drops_the_held_segment() {
        let mut pm = room_with_bot();
        let mut tap = ReplayTap::new();
        let mut apply = BotApplier::new();
        let dec = decision(&pm, ReadyAction { input: Some(intent(true)), ..ReadyAction::default() });
        release_bot_decision(&mut pm, &mut apply, &dec, 30, 36);
        apply_bot_ticks(&mut pm, &mut tap, &mut apply, &mut Vec::new(), 36);
        let p = pm.get_player_mut("bot:a").unwrap();
        p.input_queue.clear();
        p.spawned_at_tick = 37;
        apply_bot_ticks(&mut pm, &mut tap, &mut apply, &mut Vec::new(), 37);
        assert!(pm.get_player("bot:a").unwrap().input_queue.is_empty());
    }

    #[test]
    fn think_frame_sim_delta_is_sim_ticks_per_think() {
        // TS `buildPackageFrame` sends `SIM_TICKS_PER_BOT_TICK`, a tick count.
        // Seconds (1/60) left the aim motor with no look samples and stalled
        // the brain's per-think timers, so room bots wall-ran and barely shot.
        let pm = room_with_bot();
        let batch = build_think_batch(&pm, "rev", 30, None, None, None, think_shard(&pm, 30));
        assert_eq!(batch.frame.sim_delta, 3.0);
    }

    #[test]
    fn fill_bots_join_with_no_skills() {
        use doors_sim::skills::{SKILL_ORDER, SkillId, is_skill_equipped};
        // TS `spawnCommunityBot`: `ownedAbilities: []`, `emptySkillLoadout()`.
        // `None` would equip everything, and passive Leech healed fill bots
        // on nearly every hit.
        let mut pm = PlayerManager::new(arena(), 7);
        let mut fill = BotFill::new(None, 1, BotDifficulty::for_official_mode("easy"), false);
        let rules = MatchRules { ranked: false, raid: false, autofill_bots: 2 };
        fill.reconcile(&mut pm, rules, 2, 0, &mut Vec::new());
        assert_eq!(pm.players.len(), 2);
        for p in &pm.players {
            assert_eq!(p.owned_abilities.as_deref(), Some(&[][..]));
            assert!(!is_skill_equipped(SkillId::Leech, p.skill_loadout.as_deref()));
            assert!(SKILL_ORDER.iter().all(|&s| !is_skill_equipped(s, p.skill_loadout.as_deref())));
        }
    }

    #[test]
    fn each_live_bot_thinks_once_per_bot_tick_on_its_phase() {
        // TS `thinkShardIds` + `botThinksOnSimPhase`.
        let mut pm = room_with_bot();
        let slot = bot_work_slot("bot:a", 3.0) as u32;
        let thinks: Vec<u32> = (30..36).filter(|&t| !think_shard(&pm, t).is_empty()).collect();
        assert_eq!(thinks, [30 + slot, 33 + slot]);
        pm.get_player_mut("bot:a").unwrap().alive = false;
        assert!((30..36).all(|t| think_shard(&pm, t).is_empty()));
    }

    #[test]
    fn agents_raid_pawns_and_zombies_think_but_humans_do_not() {
        // TS `thinkRosterIds`: bots and agents. Filtering on `Bot` alone left
        // grey agents and raid pawns without decisions: they stood
        // still, never looked around and never shot.
        let mut pm = room_with_bot();
        for (id, role) in [
            ("agent:1", EntityRole::Agent),
            ("raid:1", EntityRole::RaidBot),
            ("zombie:1", EntityRole::Zombie),
            ("human:1", EntityRole::Human),
        ] {
            pm.add_player(id.into(), id.into(), Team::B, role, 0);
        }
        let mut thought: Vec<String> =
            (30..33).flat_map(|t| think_shard(&pm, t)).map(|e| e.bot_id).collect();
        thought.sort();
        assert_eq!(thought, ["agent:1", "bot:a", "raid:1", "zombie:1"]);
    }

    #[test]
    fn every_shard_of_a_bot_tick_applies_together() {
        // TS `botTickToSimTick(botTick + THINK_BUFFER_BOT_TICKS)`.
        assert_eq!([30, 31, 32, 33].map(think_apply_tick), [36, 36, 36, 39]);
        let pm = room_with_bot();
        let batch = build_think_batch(&pm, "rev", 32, None, None, None, think_shard(&pm, 32));
        assert_eq!((batch.frame.tick, batch.apply_tick), (32, 36));
    }

    #[test]
    fn think_batch_snapshots_skills_weapons_and_match_flag() {
        let mut pm = room_with_bot();
        // Fill bots spawn with an empty loadout and spent charges.
        pm.get_player_mut("bot:a").unwrap().skill_loadout = Some(Vec::new());
        let batch = build_think_batch(&pm, "rev", 30, None, None, None, think_shard(&pm, 30));
        let bot = batch.frame.players.iter().find(|p| p.id == "bot:a").unwrap();
        let human = batch.frame.players.iter().find(|p| p.id == "human").unwrap();
        assert!(bot.skills.is_empty());
        assert_eq!(bot.match_player, Some(false));
        assert_eq!(human.match_player, Some(true));
        assert_eq!(bot.glitch_state, Some(GlitchVisibility::None));
        let ids: Vec<u16> = bot.weapons.as_ref().unwrap().iter().map(|w| w.id).collect();
        assert_eq!(ids, [0, 1, 2]);

        give_kit(&mut pm);
        let batch = build_think_batch(&pm, "rev", 30, None, None, None, think_shard(&pm, 30));
        let bot = batch.frame.players.iter().find(|p| p.id == "bot:a").unwrap();
        let skills: Vec<(&str, f64, Option<bool>)> = bot
            .skills
            .iter()
            .map(|s| (s.id.as_str(), s.charge, s.can_activate))
            .collect();
        // Self heal at full health cannot activate (`canActivateAbility`).
        assert_eq!(skills, [("quick", 1.0, Some(true)), ("selfHeal", 1.0, Some(false))]);

        pm.get_player_mut("bot:a").unwrap().lock_ability_charges();
        let batch = build_think_batch(&pm, "rev", 30, None, None, None, think_shard(&pm, 30));
        let bot = batch.frame.players.iter().find(|p| p.id == "bot:a").unwrap();
        assert!(bot.skills.iter().all(|s| s.charge == 0.0 && s.can_activate == Some(false)));
    }

    #[test]
    fn move_yaw_follows_the_latest_keys() {
        let mut pm = room_with_bot();
        assert_eq!(snapshot_move_yaw(pm.get_player("bot:a").unwrap()), None);
        let p = pm.get_player_mut("bot:a").unwrap();
        p.yaw = 0.0;
        p.last_input = Some(MoveInput { forward: true, ..MoveInput::default() });
        let yaw = snapshot_move_yaw(p).expect("moving");
        assert!(yaw.abs() < 1e-9, "forward at yaw 0 moves along yaw 0, got {yaw}");
    }
}

#[cfg(test)]
mod input_dg_edge_tests {
    use super::*;

    fn dg(sequence: u32, jump: u8, lunge: u8) -> InputDgPacket {
        InputDgPacket {
            frame: InputFrame { sequence, keys: 0, yaw: 0.0, pitch: 0.0 },
            edge_counters: InputDgPacket::pack_edge_counters(jump, lunge),
        }
    }

    #[test]
    fn first_datagram_primes_counters_without_an_edge() {
        let mut st = EdgeCounterState::default();
        // A reconnecting client still at jump 5 / lunge 2: no jump on join.
        assert_eq!(st.accept(&dg(40, 5, 2)), Some((false, false)));
        assert_eq!(st.accept(&dg(41, 5, 2)), Some((false, false)));
        assert_eq!(st.accept(&dg(42, 6, 2)), Some((true, false)));
        // A lost datagram's edge still fires on the next one.
        assert_eq!(st.accept(&dg(45, 7, 3)), Some((true, true)));
        // Older than the last one seen: dropped.
        assert_eq!(st.accept(&dg(44, 9, 9)), None);
        // A resent frame (same sequence, same counters) fires nothing.
        assert_eq!(st.accept(&dg(45, 7, 3)), Some((false, false)));
    }
}
