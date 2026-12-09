//! Replay v1 container and derived index (mirrors `replayContainer.ts` and `replayIndex.ts`).

use crate::replay::types::{
    AuthoritativeEvent, AuthoritativeMapIdentity, AuthoritativeMatchPhase, MatchMetadata,
    REPLAY_FORMAT_VERSION, REPLAY_INDEX_VERSION, RecordedInitialState, RecordedTickEvents,
    RecordedTickInputs,
};
use doors_sim::checkpoint::Checkpoint;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayContainerHeader {
    pub replay_format_version: u32,
    pub runtime_match_id: String,
    pub capture_tick: u32,
    pub first_tick: u32,
    pub last_tick: u32,
    pub match_seed: u32,
    pub tick_rate: u32,
    pub match_duration_ticks: u32,
    pub match_end_tick: u32,
    pub door_cycle_origin_tick: u32,
    pub map: AuthoritativeMapIdentity,
    pub prematch_enabled: bool,
    pub raid_door_policy: String,
    pub debug_force_doors_open: bool,
    pub phase: AuthoritativeMatchPhase,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayContainerMetadata {
    pub server_name: String,
    pub server_id: Option<String>,
    pub mode_id: Option<String>,
    pub raid_id: Option<String>,
    pub game_proto: u32,
    pub build_sha: Option<String>,
    pub captured_at_iso: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulation_version: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplayMarkerKind {
    Death,
    DoorCapture,
    PhaseChange,
    Roster,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReplayIndexPhase {
    Prematch,
    Live,
    Ended,
    Draw,
    GameOver,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayIndexMarker {
    pub tick: u32,
    pub marker_kind: ReplayMarkerKind,
    pub event_kind: String,
    pub involved_player_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayIndexPhaseSpan {
    pub phase: ReplayIndexPhase,
    pub start_tick: u32,
    pub end_tick: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayIndexPlayerSpan {
    pub player_id: String,
    pub first_tick: u32,
    pub last_tick: u32,
    pub ticks_present: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayIndex {
    pub index_version: u32,
    pub checkpoints: Vec<u32>,
    pub markers: Vec<ReplayIndexMarker>,
    pub phases: Vec<ReplayIndexPhaseSpan>,
    pub player_activity: Vec<ReplayIndexPlayerSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayContainerIntegrity {
    pub schema_note: String,
    pub digest: Option<String>,
}

impl Default for ReplayContainerIntegrity {
    fn default() -> Self {
        Self {
            schema_note: "reserved-for-10.4".to_owned(),
            digest: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayContainer {
    pub header: ReplayContainerHeader,
    pub metadata: ReplayContainerMetadata,
    pub initial_state: RecordedInitialState,
    pub input_stream: Vec<RecordedTickInputs>,
    pub event_stream: Vec<RecordedTickEvents>,
    pub checkpoints: Vec<Checkpoint>,
    pub index: ReplayIndex,
    pub integrity: ReplayContainerIntegrity,
}

fn event_marker_kind(event: &AuthoritativeEvent) -> Option<ReplayMarkerKind> {
    match event {
        AuthoritativeEvent::PlayerDied { .. } => Some(ReplayMarkerKind::Death),
        AuthoritativeEvent::Score { .. } => Some(ReplayMarkerKind::DoorCapture),
        AuthoritativeEvent::MatchStart { .. }
        | AuthoritativeEvent::MatchEnd { .. }
        | AuthoritativeEvent::MatchDraw { .. }
        | AuthoritativeEvent::GameOver { .. } => Some(ReplayMarkerKind::PhaseChange),
        AuthoritativeEvent::HumanJoin { .. }
        | AuthoritativeEvent::BotAdd { .. }
        | AuthoritativeEvent::PlayerRemove { .. }
        | AuthoritativeEvent::PlayerRespawned { .. } => Some(ReplayMarkerKind::Roster),
        AuthoritativeEvent::AgentAdd { .. } | AuthoritativeEvent::AgentRemove { .. } => {
            Some(ReplayMarkerKind::Agent)
        }
        _ => None,
    }
}

fn involved_player_ids(event: &AuthoritativeEvent) -> Vec<String> {
    match event {
        AuthoritativeEvent::PlayerDied {
            victim_id,
            killer_id,
            ..
        } => {
            let mut ids = vec![victim_id.clone()];
            if !killer_id.is_empty() && killer_id != victim_id {
                ids.push(killer_id.clone());
            }
            ids
        }
        AuthoritativeEvent::Score { scorer_id, .. } => vec![scorer_id.clone()],
        AuthoritativeEvent::HumanJoin { player, .. }
        | AuthoritativeEvent::BotAdd { player, .. }
        | AuthoritativeEvent::AgentAdd { player, .. }
        | AuthoritativeEvent::PlayerRespawned { player, .. } => vec![player.id.clone()],
        AuthoritativeEvent::AgentRemove { player_id, .. }
        | AuthoritativeEvent::PlayerRemove { player_id, .. } => vec![player_id.clone()],
        _ => Vec::new(),
    }
}

fn map_initial_phase(phase: AuthoritativeMatchPhase) -> ReplayIndexPhase {
    match phase {
        AuthoritativeMatchPhase::Live => ReplayIndexPhase::Live,
        AuthoritativeMatchPhase::Prematch | AuthoritativeMatchPhase::Intermission => {
            ReplayIndexPhase::Prematch
        }
    }
}

/// Pure builder matching `buildReplayIndex` in `replayIndex.ts`.
pub fn build_replay_index(
    input_rows: &[RecordedTickInputs],
    event_rows: &[RecordedTickEvents],
    checkpoints: &[Checkpoint],
    first_tick: u32,
    last_tick: u32,
    initial_phase: AuthoritativeMatchPhase,
) -> ReplayIndex {
    let mut cp_ticks: Vec<u32> = checkpoints.iter().map(|c| c.tick).collect();
    cp_ticks.sort_unstable();

    let mut markers = Vec::new();
    for row in event_rows {
        for ev in &row.events {
            if let Some(marker_kind) = event_marker_kind(ev) {
                markers.push(ReplayIndexMarker {
                    tick: ev.applied_tick(),
                    marker_kind,
                    event_kind: ev.kind_name().to_owned(),
                    involved_player_ids: involved_player_ids(ev),
                });
            }
        }
    }

    // Gapless phase spans covering [first_tick, last_tick].
    let mut phases = Vec::new();
    let mut phase = map_initial_phase(initial_phase);
    let mut span_start = first_tick;

    let mut commit_transition = |at_tick: u32, next_phase: ReplayIndexPhase| {
        if next_phase == phase {
            return;
        }
        if at_tick > span_start {
            phases.push(ReplayIndexPhaseSpan {
                phase,
                start_tick: span_start,
                end_tick: at_tick - 1,
            });
            phase = next_phase;
            span_start = at_tick;
        } else if at_tick == span_start {
            phase = next_phase;
        }
    };

    for row in event_rows {
        for ev in &row.events {
            let t = ev.applied_tick();
            match ev {
                AuthoritativeEvent::MatchStart { .. } => {
                    commit_transition(t, ReplayIndexPhase::Live)
                }
                AuthoritativeEvent::MatchEnd { .. } => {
                    commit_transition(t, ReplayIndexPhase::Ended)
                }
                AuthoritativeEvent::MatchDraw { .. } => {
                    commit_transition(t, ReplayIndexPhase::Draw)
                }
                AuthoritativeEvent::GameOver { .. } => {
                    commit_transition(t, ReplayIndexPhase::GameOver)
                }
                _ => {}
            }
        }
    }
    phases.push(ReplayIndexPhaseSpan {
        phase,
        start_tick: span_start,
        end_tick: last_tick,
    });

    // Player activity spans sorted by playerId.
    let mut by_id: BTreeMap<String, (u32, u32, u32)> = BTreeMap::new();
    let touch = |map: &mut BTreeMap<String, (u32, u32, u32)>,
                 player_id: &str,
                 tick: u32,
                 count_input: bool| {
        map.entry(player_id.to_owned())
            .and_modify(|(first, last, present)| {
                if tick < *first {
                    *first = tick;
                }
                if tick > *last {
                    *last = tick;
                }
                if count_input {
                    *present += 1;
                }
            })
            .or_insert((tick, tick, u32::from(count_input)));
    };

    for row in input_rows {
        let mut seen = HashSet::new();
        for m in &row.movement {
            if seen.insert(m.player_id.as_str()) {
                touch(&mut by_id, &m.player_id, row.tick, true);
            }
        }
    }
    for row in event_rows {
        for ev in &row.events {
            let mk = event_marker_kind(ev);
            if mk != Some(ReplayMarkerKind::Roster) && mk != Some(ReplayMarkerKind::Agent) {
                continue;
            }
            for id in involved_player_ids(ev) {
                touch(&mut by_id, &id, ev.applied_tick(), false);
            }
        }
    }

    let player_activity = by_id
        .into_iter()
        .map(
            |(player_id, (first_tick, last_tick, ticks_present))| ReplayIndexPlayerSpan {
                player_id,
                first_tick,
                last_tick,
                ticks_present,
            },
        )
        .collect();

    ReplayIndex {
        index_version: REPLAY_INDEX_VERSION,
        checkpoints: cp_ticks,
        markers,
        phases,
        player_activity,
    }
}

fn header_from_metadata(
    md: &MatchMetadata,
    first_tick: u32,
    last_tick: u32,
) -> ReplayContainerHeader {
    ReplayContainerHeader {
        replay_format_version: REPLAY_FORMAT_VERSION,
        runtime_match_id: md.runtime_match_id.clone(),
        capture_tick: md.capture_tick,
        first_tick,
        last_tick,
        match_seed: md.match_seed,
        tick_rate: md.tick_rate,
        match_duration_ticks: md.match_duration_ticks,
        match_end_tick: md.match_end_tick,
        door_cycle_origin_tick: md.door_cycle_origin_tick,
        map: md.map.clone(),
        prematch_enabled: md.prematch_enabled,
        raid_door_policy: md.raid_door_policy.clone(),
        debug_force_doors_open: md.debug_force_doors_open,
        phase: md.phase,
    }
}

fn metadata_section_from(md: &MatchMetadata) -> ReplayContainerMetadata {
    ReplayContainerMetadata {
        server_name: md.server_name.clone(),
        server_id: md.server_id.clone(),
        mode_id: md.mode_id.clone(),
        raid_id: md.raid_id.clone(),
        game_proto: md.game_proto,
        build_sha: md.build_sha.clone(),
        captured_at_iso: md.captured_at_iso.clone(),
        simulation_version: Some(md.simulation_version),
    }
}

/// Assemble and validate a `ReplayContainer` from finalized session streams.
pub fn build_replay_container(
    init: RecordedInitialState,
    input_stream: Vec<RecordedTickInputs>,
    event_stream: Vec<RecordedTickEvents>,
    checkpoints: Vec<Checkpoint>,
) -> Result<ReplayContainer, String> {
    let first_tick = input_stream
        .first()
        .map_or(init.capture_tick, |row| row.tick);
    let mut last_tick = first_tick;
    for row in &input_stream {
        if row.tick > last_tick {
            last_tick = row.tick;
        }
    }
    for row in &event_stream {
        if row.tick > last_tick {
            last_tick = row.tick;
        }
    }
    for cp in &checkpoints {
        if cp.tick > last_tick {
            last_tick = cp.tick;
        }
    }

    let header = header_from_metadata(&init.metadata, first_tick, last_tick);
    let metadata = metadata_section_from(&init.metadata);
    let index = build_replay_index(
        &input_stream,
        &event_stream,
        &checkpoints,
        first_tick,
        last_tick,
        header.phase,
    );
    let container = ReplayContainer {
        header,
        metadata,
        initial_state: init,
        input_stream,
        event_stream,
        checkpoints,
        index,
        integrity: ReplayContainerIntegrity::default(),
    };
    validate_replay_container(&container)?;
    Ok(container)
}

/// Loud structural validation mirroring `validateReplayContainer` in `replayContainer.ts`.
pub fn validate_replay_container(c: &ReplayContainer) -> Result<(), String> {
    if c.header.replay_format_version != REPLAY_FORMAT_VERSION {
        return Err(format!(
            "unsupported replayFormatVersion: {}",
            c.header.replay_format_version
        ));
    }
    if c.header.runtime_match_id.is_empty() {
        return Err("header.runtimeMatchId missing".into());
    }
    if c.header.runtime_match_id != c.initial_state.runtime_match_id
        || c.header.runtime_match_id != c.initial_state.metadata.runtime_match_id
    {
        return Err("header.runtimeMatchId disagrees with initialState".into());
    }
    if c.header.last_tick < c.header.first_tick {
        return Err("header.lastTick < firstTick".into());
    }
    if c.header.tick_rate != doors_sim::TICK_HZ {
        return Err(format!("header.tickRate must be {}", doors_sim::TICK_HZ));
    }
    if c.header.map.name.is_empty() {
        return Err("header.map.name missing".into());
    }
    if c.input_stream.is_empty() && c.header.first_tick != c.header.last_tick {
        return Err("inputStream empty only valid for zero-tick degenerate".into());
    }

    let mut prev_input: Option<u32> = None;
    for row in &c.input_stream {
        if row.tick < c.header.first_tick || row.tick > c.header.last_tick {
            return Err(format!(
                "inputStream tick {} out of range [{}, {}]",
                row.tick, c.header.first_tick, c.header.last_tick
            ));
        }
        if let Some(prev) = prev_input {
            if row.tick <= prev {
                return Err(format!("inputStream ticks not strictly ascending at {}", row.tick));
            }
            if row.tick != prev + 1 {
                return Err(format!(
                    "inputStream gap: expected {}, got {}",
                    prev + 1,
                    row.tick
                ));
            }
        }
        prev_input = Some(row.tick);
    }
    if let (Some(first), Some(last)) = (c.input_stream.first(), c.input_stream.last()) {
        if first.tick != c.header.first_tick {
            return Err(format!(
                "inputStream must start at firstTick {}, got {}",
                c.header.first_tick, first.tick
            ));
        }
        if last.tick != c.header.last_tick {
            return Err(format!(
                "inputStream must cover every tick in [{}, {}]",
                c.header.first_tick, c.header.last_tick
            ));
        }
    }

    let mut prev_event: Option<u32> = None;
    for row in &c.event_stream {
        if row.tick < c.header.first_tick || row.tick > c.header.last_tick {
            return Err(format!("eventStream tick {} out of range", row.tick));
        }
        if let Some(prev) = prev_event
            && row.tick < prev
        {
            return Err(format!("eventStream ticks not ascending at {}", row.tick));
        }
        for ev in &row.events {
            if ev.applied_tick() > c.header.last_tick {
                return Err(format!(
                    "event appliedTick {} > lastTick {}",
                    ev.applied_tick(),
                    c.header.last_tick
                ));
            }
        }
        prev_event = Some(row.tick);
    }

    let mut prev_cp: Option<u32> = None;
    for cp in &c.checkpoints {
        if cp.tick < c.header.first_tick || cp.tick > c.header.last_tick {
            return Err(format!("checkpoint tick {} out of range", cp.tick));
        }
        if let Some(prev) = prev_cp
            && cp.tick <= prev
        {
            return Err(format!("checkpoints not strictly ascending at {}", cp.tick));
        }
        if cp.runtime_match_id != c.header.runtime_match_id {
            return Err("checkpoint runtimeMatchId disagrees with header".into());
        }
        prev_cp = Some(cp.tick);
    }

    Ok(())
}
