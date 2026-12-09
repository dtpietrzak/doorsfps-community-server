//! Replay sink fan-out and recording policy (mirrors `server-community/runtime/replayTap.ts`).

use crate::authority::ReplayLifecycleClient;
use crate::replay::buffer::ReplayBufferConfig;
use crate::replay::recorder::{
    CheckpointIntervalConfig, FinalizeReason, ReplayRecorder, checkpoint_interval_from_env,
    is_replay_recording_enabled,
};
use crate::replay::types::{
    AuthoritativeEvent, MatchMetadataIdentity, RaidMatchMetadataState, SimActionEffect,
    build_match_init_event, build_match_metadata,
};
use doors_sim::checkpoint::capture_checkpoint;
use doors_sim::manager::PlayerManager;
use doors_sim::player::{EntityRole, Player, TickSelectedInput};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

/// Request header on the runtime finalize upload (20.4). Not a file field.
pub const REPLAY_ACCESS_HEADER: &str = "x-doors-replay-access";
pub const REPLAY_ACCESS_ACCOUNT_CAP: usize = 64;
pub const REPLAY_ACCESS_ACCOUNT_MAX_CHARS: usize = 128;

pub fn normalize_replay_account_id(raw: Option<&str>) -> Option<String> {
    let id = raw?.trim();
    if id.is_empty() || id.len() > REPLAY_ACCESS_ACCOUNT_MAX_CHARS || id.contains('\0') {
        return None;
    }
    Some(id.to_owned())
}

/// Real human account id eligible for replay access grant (20.4).
/// Bots, agents, synthetics, and guests return `None`.
pub fn replay_access_account_id(
    player: &Player,
    synthetic_players: &HashSet<String>,
) -> Option<String> {
    if player.role != EntityRole::Human || synthetic_players.contains(&player.id) {
        return None;
    }
    normalize_replay_account_id(player.account_user_id.as_deref())
}

pub struct ReplayMetadataContext<'a> {
    pub runtime_match_id: &'a str,
    pub server_name: &'a str,
    pub server_id: Option<&'a str>,
    pub mode_id: Option<&'a str>,
    pub raid_id: Option<&'a str>,
    pub build_sha: Option<&'a str>,
    pub captured_at_iso: String,
    pub raid_match: RaidMatchMetadataState,
}

pub struct ReplayTap {
    pub recorder: Option<ReplayRecorder>,
    pub sink_error_count: u64,
    pub payload_construction_count: u64,
    match_had_human: bool,
    access_account_ids: BTreeSet<String>,
    pending_match_end: Option<FinalizeReason>,
    in_step: bool,
    action_effects: Vec<SimActionEffect>,
    buffered_events: Vec<AuthoritativeEvent>,
}

impl Default for ReplayTap {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayTap {
    pub fn new() -> Self {
        Self {
            recorder: None,
            sink_error_count: 0,
            payload_construction_count: 0,
            match_had_human: false,
            access_account_ids: BTreeSet::new(),
            pending_match_end: None,
            in_step: false,
            action_effects: Vec::new(),
            buffered_events: Vec::new(),
        }
    }

    pub fn is_recording_active(&self) -> bool {
        self.recorder
            .as_ref()
            .is_some_and(ReplayRecorder::is_attached)
    }

    pub fn match_had_human(&self) -> bool {
        self.match_had_human
    }

    /// Start the recorder when `REPLAY_RECORDING_ENABLED` is on and a lifecycle client exists.
    pub fn start_recorder(
        &mut self,
        lifecycle: Option<Arc<dyn ReplayLifecycleClient>>,
    ) -> bool {
        if !is_replay_recording_enabled() {
            return false;
        }
        self.start_recorder_with_config(
            lifecycle,
            ReplayBufferConfig::default(),
            checkpoint_interval_from_env(),
        )
    }

    /// Explicit config entry point (used by tests and custom spill/interval setups).
    pub fn start_recorder_with_config(
        &mut self,
        lifecycle: Option<Arc<dyn ReplayLifecycleClient>>,
        buffer_config: ReplayBufferConfig,
        checkpoint_interval: CheckpointIntervalConfig,
    ) -> bool {
        if let Some(rec) = self.recorder.as_mut() {
            rec.ensure_attached();
            return true;
        }
        let Some(client) = lifecycle else {
            return false;
        };
        self.recorder = Some(ReplayRecorder::new(
            client,
            buffer_config,
            checkpoint_interval,
        ));
        true
    }

    pub fn stop_recorder(&mut self) {
        if let Some(mut rec) = self.recorder.take() {
            rec.shutdown();
        }
        self.action_effects.clear();
        self.buffered_events.clear();
        self.pending_match_end = None;
    }

    pub fn record_action_effect(&mut self, effect: SimActionEffect) {
        if self.is_recording_active() {
            self.action_effects.push(effect);
        }
    }

    pub fn push_event(&mut self, event: AuthoritativeEvent) {
        if self.is_recording_active() {
            self.buffered_events.push(event);
        }
    }

    pub fn enter_step(&mut self) {
        self.in_step = true;
    }

    pub fn exit_step(&mut self) {
        self.in_step = false;
    }

    fn has_recordable_human(
        &mut self,
        pm: &PlayerManager,
        synthetic_players: &HashSet<String>,
    ) -> bool {
        let mut human = false;
        for p in &pm.players {
            if let Some(id) = replay_access_account_id(p, synthetic_players) {
                self.access_account_ids.insert(id);
            }
            if p.role == EntityRole::Human && !synthetic_players.contains(&p.id) {
                human = true;
            }
        }
        human
    }

    fn remember_roster(&mut self, pm: &PlayerManager, synthetic_players: &HashSet<String>) {
        for p in &pm.players {
            if let Some(id) = replay_access_account_id(p, synthetic_players) {
                self.access_account_ids.insert(id);
            }
        }
    }

    fn sorted_capped_access_ids(&self) -> Vec<String> {
        self.access_account_ids
            .iter()
            .take(REPLAY_ACCESS_ACCOUNT_CAP)
            .cloned()
            .collect()
    }

    pub fn on_identity_rotated(
        &mut self,
        pm: &PlayerManager,
        tick: u32,
        synthetic_players: &HashSet<String>,
        ctx: ReplayMetadataContext<'_>,
    ) {
        self.access_account_ids.clear();
        self.action_effects.clear();
        self.buffered_events.clear();
        self.pending_match_end = None;

        if let Some(rec) = self.recorder.as_mut() {
            rec.ensure_attached();
        }
        self.match_had_human = self.has_recordable_human(pm, synthetic_players);
        if !self.match_had_human {
            if let Some(rec) = self.recorder.as_mut() {
                rec.discard_active_without_recording();
            }
            return;
        }
        if !self.is_recording_active() {
            return;
        }
        self.payload_construction_count += 1;
        if let Some(rec) = self.recorder.as_mut() {
            rec.on_match_start(ctx.runtime_match_id, true);
        }
        self.notify_match_init(pm, tick, ctx);
    }

    /// Arm recording when the first real human joins a previously bot-only match.
    /// Starts from this tick onward (no backfill).
    pub fn note_human_presence(
        &mut self,
        pm: &PlayerManager,
        tick: u32,
        synthetic_players: &HashSet<String>,
        ctx: ReplayMetadataContext<'_>,
    ) {
        if self.match_had_human {
            self.remember_roster(pm, synthetic_players);
            return;
        }
        if !self.has_recordable_human(pm, synthetic_players) {
            return;
        }
        self.match_had_human = true;
        if !self.is_recording_active() {
            return;
        }
        let match_id = ctx.runtime_match_id.to_owned();
        self.payload_construction_count += 1;
        if let Some(rec) = self.recorder.as_mut() {
            rec.on_match_start(&match_id, true);
        }
        self.notify_match_init(pm, tick, ctx);
        if !pm.in_prematch && !pm.match_over {
            self.notify_match_start(&match_id, pm);
        }
    }

    fn notify_match_init(
        &mut self,
        pm: &PlayerManager,
        tick: u32,
        ctx: ReplayMetadataContext<'_>,
    ) {
        if !self.is_recording_active() {
            return;
        }
        self.payload_construction_count += 1;
        let init_event = build_match_init_event(pm, tick);
        let metadata = build_match_metadata(
            pm,
            tick,
            MatchMetadataIdentity {
                runtime_match_id: ctx.runtime_match_id,
                server_name: ctx.server_name,
                server_id: ctx.server_id,
                mode_id: ctx.mode_id,
                raid_id: ctx.raid_id,
                build_sha: ctx.build_sha,
                captured_at_iso: ctx.captured_at_iso,
                raid_match: ctx.raid_match,
            },
        );
        let start_cp = capture_checkpoint(pm, tick, ctx.runtime_match_id);
        if let Some(rec) = self.recorder.as_mut()
            && let Err(err) = rec.on_match_init(init_event, metadata, Some(start_cp))
        {
            self.sink_error_count += 1;
            eprintln!("[replay-sink] onMatchInit failed (isolated): {err}");
        }
    }

    pub fn notify_match_start(&mut self, runtime_match_id: &str, pm: &PlayerManager) {
        if !self.is_recording_active() || !self.match_had_human || pm.in_prematch || pm.match_over {
            return;
        }
        self.payload_construction_count += 1;
        if let Some(rec) = self.recorder.as_mut() {
            rec.on_match_start(runtime_match_id, false);
        }
    }

    pub fn defer_match_end(
        &mut self,
        reason: FinalizeReason,
        runtime_match_id: &str,
        tick: u32,
        pm: &PlayerManager,
        synthetic_players: &HashSet<String>,
    ) {
        if self.in_step {
            self.pending_match_end = Some(reason);
        } else {
            self.notify_match_ended(reason, runtime_match_id, tick, pm, synthetic_players);
        }
    }

    pub fn flush_pending_end(
        &mut self,
        runtime_match_id: &str,
        tick: u32,
        pm: &PlayerManager,
        synthetic_players: &HashSet<String>,
    ) {
        let Some(reason) = self.pending_match_end.take() else {
            return;
        };
        self.notify_match_ended(reason, runtime_match_id, tick, pm, synthetic_players);
    }

    pub fn notify_match_ended(
        &mut self,
        reason: FinalizeReason,
        runtime_match_id: &str,
        tick: u32,
        pm: &PlayerManager,
        synthetic_players: &HashSet<String>,
    ) {
        if !self.is_recording_active() {
            return;
        }
        self.remember_roster(pm, synthetic_players);
        let access_ids = self.sorted_capped_access_ids();
        self.payload_construction_count += 1;
        if let Some(rec) = self.recorder.as_mut() {
            if rec.active_runtime_match_id() == Some(runtime_match_id) {
                rec.note_access_accounts(runtime_match_id, access_ids);
            }
            rec.on_match_end(tick, reason, |t, id| capture_checkpoint(pm, t, id));
        }
    }

    pub fn deliver_tick(
        &mut self,
        tick: u32,
        pm: &PlayerManager,
        synthetic_players: &HashSet<String>,
        sim_events: Vec<AuthoritativeEvent>,
    ) {
        if !self.is_recording_active() {
            self.action_effects.clear();
            self.buffered_events.clear();
            return;
        }
        if !self.match_had_human {
            self.action_effects.clear();
            self.buffered_events.clear();
            return;
        }
        self.payload_construction_count += 1;
        let mut movement: Vec<TickSelectedInput> = Vec::with_capacity(pm.players.len());
        for p in &pm.players {
            if let Some(id) = replay_access_account_id(p, synthetic_players) {
                self.access_account_ids.insert(id);
            }
            if let Some(sel) = p.last_tick_input_selection() {
                if sel.tick == tick {
                    movement.push(sel.clone());
                } else {
                    movement.push(TickSelectedInput {
                        tick,
                        player_id: p.id.clone(),
                        selected_input: None,
                        association: if !p.alive {
                            doors_sim::player::TickAssociationKind::Dead
                        } else if p.connection_issue {
                            doors_sim::player::TickAssociationKind::ConnectionIssue
                        } else {
                            doors_sim::player::TickAssociationKind::Neutral
                        },
                        applied_sequence: p.applied_sequence,
                        input_hold_ticks: p.input_hold_ticks,
                        queued_input: None,
                    });
                }
            } else {
                movement.push(TickSelectedInput {
                    tick,
                    player_id: p.id.clone(),
                    selected_input: None,
                    association: if !p.alive {
                        doors_sim::player::TickAssociationKind::Dead
                    } else if p.connection_issue {
                        doors_sim::player::TickAssociationKind::ConnectionIssue
                    } else {
                        doors_sim::player::TickAssociationKind::Neutral
                    },
                    applied_sequence: p.applied_sequence,
                    input_hold_ticks: p.input_hold_ticks,
                    queued_input: None,
                });
            }
        }
        let actions = std::mem::take(&mut self.action_effects);
        let mut events = std::mem::take(&mut self.buffered_events);
        events.extend(sim_events);

        if let Some(rec) = self.recorder.as_mut()
            && let Err(err) =
                rec.on_tick(tick, movement, actions, events, |t, id| {
                    capture_checkpoint(pm, t, id)
                })
        {
            self.sink_error_count += 1;
            eprintln!("[replay-sink] onTick failed (isolated): {err}");
        }
    }

    pub fn flush_persist(&self) {
        if let Some(rec) = self.recorder.as_ref() {
            rec.flush_persist();
        }
    }
}
