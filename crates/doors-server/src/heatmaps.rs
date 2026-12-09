//! In-match heatmap sampling on the game server (authoritative `Player` state).
//!
//! Ported from `server-community/heatmaps/HeatmapTracker.ts`.
//! Humans are always sampled; bots only when `bot_tracking_engaged` is true;
//! agents and synthetic sims never. Cells are split by door phase (`open` /
//! `closed`) and stored as sparse `(cell_x, cell_z) -> count` maps so memory
//! per room stays bounded by visited cells rather than sample count.

use crate::authority::{
    HeatmapAction, HeatmapActorKind, HeatmapCellsJson, HeatmapDoorPhase, HeatmapIngestBody,
    HeatmapPhasedCellsJson, HeatmapSessionPayload,
};
use crate::match_reports::is_synthetic_user_id;
use doors_sim::{EntityRole, Player};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

/// Default grid size (world units) — matches `HEATMAP_CELL_SIZE` in TS.
pub const HEATMAP_CELL_SIZE: f64 = 1.0;

/// Sample every N sim ticks (~10 Hz at 60 Hz) — matches `HEATMAP_SAMPLE_EVERY_TICKS`.
pub const HEATMAP_SAMPLE_EVERY_TICKS: u32 = 6;

/// Rough per-entry cost for status `estBytes` (key + count + map overhead).
const BYTES_PER_CELL_ENTRY: usize = 28;
const BYTES_PER_ACTOR: usize = 192;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeatmapRuntimeStats {
    pub bot_tracking_engaged: bool,
    pub active: bool,
    pub actor_count: usize,
    pub human_actor_count: usize,
    pub bot_actor_count: usize,
    pub cell_entry_count: usize,
    pub est_bytes: usize,
    pub last_sample_ms: f64,
    pub avg_sample_ms: f64,
}

type PhaseCells = BTreeMap<HeatmapAction, HashMap<(i64, i64), u32>>;

struct ActorBucket {
    actor_kind: HeatmapActorKind,
    actor_key: String,
    actor_name: String,
    kills: u32,
    deaths: u32,
    doors: u32,
    open: PhaseCells,
    closed: PhaseCells,
}

pub struct HeatmapTracker {
    bot_tracking_engaged: bool,
    buckets: BTreeMap<String, ActorBucket>,
    sample_counter: u32,
    cell_size: f64,
    last_sample_ms: f64,
    /// Last `doors_open` passed to `tick` or `record_shoot` (default `true`).
    doors_open: bool,
    /// Ring of recent sample-pass durations for RMS avg.
    sample_ms_ring: Vec<f64>,
    sample_ms_write: usize,
    sample_ms_count: usize,
    sample_ms_window: usize,
}

impl Default for HeatmapTracker {
    fn default() -> Self {
        Self::new(HEATMAP_CELL_SIZE, 60)
    }
}

impl HeatmapTracker {
    pub fn new(cell_size: f64, tick_hz: u32) -> Self {
        let cell_size = if cell_size.is_finite() && cell_size > 0.0 {
            cell_size
        } else {
            HEATMAP_CELL_SIZE
        };
        let window = (tick_hz.max(1)) as usize;
        Self {
            bot_tracking_engaged: false,
            buckets: BTreeMap::new(),
            sample_counter: 0,
            cell_size,
            last_sample_ms: 0.0,
            doors_open: true,
            sample_ms_ring: Vec::with_capacity(window),
            sample_ms_write: 0,
            sample_ms_count: 0,
            sample_ms_window: window,
        }
    }

    pub fn bot_tracking_engaged(&self) -> bool {
        self.bot_tracking_engaged
    }

    /// Clear match buffers for the next match.
    /// Does **not** change `bot_tracking_engaged` — once an admin turns bot
    /// tracking on, it stays on across match restarts until toggled off.
    pub fn reset_for_new_match(&mut self) {
        self.buckets.clear();
        self.sample_counter = 0;
        self.last_sample_ms = 0.0;
        self.doors_open = true;
    }

    pub fn set_bot_tracking(&mut self, on: bool) {
        self.bot_tracking_engaged = on;
    }

    pub fn toggle_bot_tracking(&mut self) -> bool {
        self.bot_tracking_engaged = !self.bot_tracking_engaged;
        self.bot_tracking_engaged
    }

    /// Sample eligible players. Call after sim each tick.
    /// Only runs work every `HEATMAP_SAMPLE_EVERY_TICKS` during `"live"` phase.
    pub fn tick(
        &mut self,
        players: &[Player],
        synthetic_players: &HashSet<String>,
        phase: &str,
        _tick: u32,
        doors_open: bool,
    ) {
        self.doors_open = doors_open;
        if phase != "live" {
            self.last_sample_ms = 0.0;
            return;
        }
        self.sample_counter = self.sample_counter.wrapping_add(1);
        if !self.sample_counter.is_multiple_of(HEATMAP_SAMPLE_EVERY_TICKS) {
            self.last_sample_ms = 0.0;
            return;
        }

        let t0 = Instant::now();
        for p in players {
            let synthetic = is_player_synthetic(p, synthetic_players);
            self.sample_player(p, synthetic);
        }
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        self.last_sample_ms = dt;
        self.record_sample_ms(dt);
    }

    /// Event: shot at shooter XZ (humans + bots when allowed).
    /// Uses last `doors_open` from [`Self::tick`], or explicit `doors_open` if given.
    pub fn record_shoot(&mut self, player: &Player, synthetic: bool, doors_open: Option<bool>) {
        if !self.is_eligible(player, synthetic) {
            return;
        }
        if let Some(open) = doors_open {
            self.doors_open = open;
        }
        let open = self.doors_open;
        let cell_size = self.cell_size;
        let bucket = self.ensure_bucket(player);
        inc_cell(
            bucket,
            open,
            cell_size,
            HeatmapAction::Shoot,
            player.move_state.x,
            player.move_state.z,
        );
    }

    /// Preserve final scoreboard totals before a player leaves the live roster.
    pub fn record_player_departure(&mut self, player: &Player) {
        if let Some(bucket) = self.buckets.get_mut(&player.id) {
            sync_player_stats(bucket, player);
        }
    }

    /// Build authority ingest body. Pulls final kills/deaths/doors from live
    /// `Player` objects when still present; otherwise uses the departure snapshot.
    pub fn build_ingest_payload(
        &self,
        map_name: &str,
        server_id: &str,
        match_key: Option<String>,
        players: &[Player],
        synthetic_players: &HashSet<String>,
    ) -> Option<HeatmapIngestBody> {
        if self.buckets.is_empty() {
            return None;
        }

        let by_id: HashMap<&str, &Player> = players.iter().map(|p| (p.id.as_str(), p)).collect();

        // A match whose humans are all synthetic contributes nothing, including
        // bot samples collected against those sims.
        if heatmap_roster_is_synthetic_only(&by_id, synthetic_players, &self.buckets) {
            return None;
        }

        let mut sessions = Vec::new();
        for (player_id, bucket) in &self.buckets {
            let live = by_id.get(player_id.as_str()).copied();
            if live.is_some_and(|p| is_player_synthetic(p, synthetic_players))
                || is_synthetic_user_id(&bucket.actor_key)
            {
                continue;
            }
            let cells = bucket_to_phased_json(bucket);
            if cells.is_empty() {
                continue;
            }
            sessions.push(HeatmapSessionPayload {
                actor_kind: bucket.actor_kind,
                actor_key: bucket.actor_key.clone(),
                actor_name: live
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| bucket.actor_name.clone()),
                kills: live
                    .map(|p| p.kills.max(0) as u32)
                    .unwrap_or(bucket.kills),
                deaths: live
                    .map(|p| p.deaths.max(0) as u32)
                    .unwrap_or(bucket.deaths),
                doors: live
                    .map(|p| p.score.max(0) as u32)
                    .unwrap_or(bucket.doors),
                cells,
            });
        }
        if sessions.is_empty() {
            return None;
        }

        Some(HeatmapIngestBody {
            host_id: None,
            runtime_id: None,
            batch_id: None,
            server_id: server_id.to_owned(),
            map_name: map_name.to_owned(),
            match_key,
            cell_size: Some(self.cell_size),
            sessions,
        })
    }

    pub fn get_runtime_stats(&self, phase: Option<&str>) -> HeatmapRuntimeStats {
        let mut human_actor_count = 0usize;
        let mut bot_actor_count = 0usize;
        let mut cell_entry_count = 0usize;
        for b in self.buckets.values() {
            match b.actor_kind {
                HeatmapActorKind::Human => human_actor_count += 1,
                HeatmapActorKind::Bot => bot_actor_count += 1,
            }
            cell_entry_count += count_phase_entries(&b.open) + count_phase_entries(&b.closed);
        }
        let actor_count = self.buckets.len();
        HeatmapRuntimeStats {
            bot_tracking_engaged: self.bot_tracking_engaged,
            active: phase == Some("live"),
            actor_count,
            human_actor_count,
            bot_actor_count,
            cell_entry_count,
            est_bytes: actor_count * BYTES_PER_ACTOR + cell_entry_count * BYTES_PER_CELL_ENTRY,
            last_sample_ms: self.last_sample_ms,
            avg_sample_ms: self.avg_sample_ms(),
        }
    }

    // ─── Internals ──────────────────────────────────────────────────────────

    fn is_eligible(&self, p: &Player, synthetic: bool) -> bool {
        if !p.alive {
            return false;
        }
        // Synthetic sims must not poison human or bot priors.
        if synthetic {
            return false;
        }
        if p.role == EntityRole::Agent {
            return false;
        }
        if p.role != EntityRole::Human {
            return self.bot_tracking_engaged;
        }
        true
    }

    fn sample_player(&mut self, p: &Player, synthetic: bool) {
        if !self.is_eligible(p, synthetic) {
            return;
        }
        let open = self.doors_open;
        let cell_size = self.cell_size;

        // Jump as event: jump intent while grounded (takeoff XZ).
        if is_jump_intent(p) && p.move_state.on_ground {
            let bucket = self.ensure_bucket(p);
            inc_cell(
                bucket,
                open,
                cell_size,
                HeatmapAction::Jump,
                p.move_state.x,
                p.move_state.z,
            );
        }

        let Some(action) = classify_locomotion(p) else {
            return;
        };
        let bucket = self.ensure_bucket(p);
        inc_cell(
            bucket,
            open,
            cell_size,
            action,
            p.move_state.x,
            p.move_state.z,
        );
    }

    fn ensure_bucket(&mut self, p: &Player) -> &mut ActorBucket {
        if self.buckets.contains_key(&p.id) {
            let b = self.buckets.get_mut(&p.id).expect("checked contains_key");
            sync_player_stats(b, p);
            return b;
        }
        let actor_kind = if p.role == EntityRole::Human {
            HeatmapActorKind::Human
        } else {
            HeatmapActorKind::Bot
        };
        let actor_key = resolve_actor_key(p);
        self.buckets.entry(p.id.clone()).or_insert_with(|| ActorBucket {
            actor_kind,
            actor_key,
            actor_name: p.name.clone(),
            kills: p.kills.max(0) as u32,
            deaths: p.deaths.max(0) as u32,
            doors: p.score.max(0) as u32,
            open: BTreeMap::new(),
            closed: BTreeMap::new(),
        })
    }

    fn record_sample_ms(&mut self, ms: f64) {
        if self.sample_ms_ring.len() < self.sample_ms_window {
            self.sample_ms_ring.push(ms);
            self.sample_ms_count = self.sample_ms_ring.len();
            self.sample_ms_write = self.sample_ms_ring.len() % self.sample_ms_window;
            return;
        }
        self.sample_ms_ring[self.sample_ms_write] = ms;
        self.sample_ms_write = (self.sample_ms_write + 1) % self.sample_ms_window;
        self.sample_ms_count = self.sample_ms_window;
    }

    fn avg_sample_ms(&self) -> f64 {
        if self.sample_ms_count == 0 {
            return 0.0;
        }
        let sum_sq: f64 = self.sample_ms_ring[..self.sample_ms_count]
            .iter()
            .map(|&v| v * v)
            .sum();
        (sum_sq / self.sample_ms_count as f64).sqrt()
    }
}

/// Quantize world XZ to `(cx, cz)` cell coordinates.
pub fn heatmap_cell_coords(x: f64, z: f64, cell_size: f64) -> (i64, i64) {
    let s = if cell_size.is_finite() && cell_size > 0.0 {
        cell_size
    } else {
        1.0
    };
    ((x / s).floor() as i64, (z / s).floor() as i64)
}

/// Quantize world XZ to `"${cx},${cz}"` cell key (matches TS `heatmapCellKey`).
pub fn heatmap_cell_key(x: f64, z: f64, cell_size: f64) -> String {
    let (cx, cz) = heatmap_cell_coords(x, z, cell_size);
    format!("{cx},{cz}")
}

/// Locomotion priority: `slide > crouch > sprint > walk` (matches TS `classifyLocomotion`).
pub fn classify_locomotion(p: &Player) -> Option<HeatmapAction> {
    if p.move_state.slide_remaining > 0.0 {
        return Some(HeatmapAction::Slide);
    }
    if p.move_state.crouch {
        return Some(HeatmapAction::Crouch);
    }
    if is_sprint_intent(p) && is_move_intent(p) {
        return Some(HeatmapAction::Sprint);
    }
    if is_move_intent(p) {
        return Some(HeatmapAction::Walk);
    }
    None
}

/// Actor key: `accountUserId` if present, else `bot:<name>` or `guest:<name>`
/// (matches TS `resolveActorKey`).
pub fn resolve_actor_key(p: &Player) -> String {
    if let Some(ref account) = p.account_user_id
        && !account.is_empty()
    {
        return account.clone();
    }
    if p.role != EntityRole::Human {
        return format!("bot:{}", p.name);
    }
    format!("guest:{}", p.name)
}

pub fn heatmap_phase_from_doors_open(doors_open: bool) -> HeatmapDoorPhase {
    if doors_open {
        HeatmapDoorPhase::Open
    } else {
        HeatmapDoorPhase::Closed
    }
}

fn is_move_intent(p: &Player) -> bool {
    p.last_input
        .is_some_and(|i| i.forward || i.backward || i.left || i.right)
}

fn is_sprint_intent(p: &Player) -> bool {
    if p.move_state.crouch || p.move_state.sprint_stamina <= 0.0 {
        return false;
    }
    p.last_input.is_some_and(|i| i.sprint)
}

fn is_jump_intent(p: &Player) -> bool {
    p.last_input.is_some_and(|i| i.jump)
}

fn is_player_synthetic(p: &Player, synthetic_players: &HashSet<String>) -> bool {
    synthetic_players.contains(&p.id)
        || p.account_user_id
            .as_deref()
            .is_some_and(is_synthetic_user_id)
}

fn sync_player_stats(bucket: &mut ActorBucket, player: &Player) {
    bucket.actor_name.clone_from(&player.name);
    bucket.kills = player.kills.max(0) as u32;
    bucket.deaths = player.deaths.max(0) as u32;
    bucket.doors = player.score.max(0) as u32;
}

fn inc_cell(
    bucket: &mut ActorBucket,
    doors_open: bool,
    cell_size: f64,
    action: HeatmapAction,
    x: f64,
    z: f64,
) {
    if !x.is_finite() || !z.is_finite() {
        return;
    }
    let phase_map = if doors_open {
        &mut bucket.open
    } else {
        &mut bucket.closed
    };
    let coords = heatmap_cell_coords(x, z, cell_size);
    let layer = phase_map.entry(action).or_default();
    let entry = layer.entry(coords).or_insert(0);
    *entry = entry.saturating_add(1);
}

/// True when the match has at least one human and every human is synthetic.
/// Departed humans still count via their heatmap bucket actor key.
fn heatmap_roster_is_synthetic_only(
    players: &HashMap<&str, &Player>,
    synthetic_players: &HashSet<String>,
    buckets: &BTreeMap<String, ActorBucket>,
) -> bool {
    let mut saw_human = false;
    let mut saw_real = false;
    for player in players.values() {
        if player.role != EntityRole::Human {
            continue;
        }
        saw_human = true;
        if !is_player_synthetic(player, synthetic_players) {
            saw_real = true;
        }
    }
    for (player_id, bucket) in buckets {
        if bucket.actor_kind != HeatmapActorKind::Human {
            continue;
        }
        if players.contains_key(player_id.as_str()) {
            continue;
        }
        saw_human = true;
        if !is_synthetic_user_id(&bucket.actor_key) {
            saw_real = true;
        }
    }
    saw_human && !saw_real
}

fn count_phase_entries(phase: &PhaseCells) -> usize {
    phase.values().map(HashMap::len).sum()
}

fn phase_to_json(phase: &PhaseCells) -> HeatmapCellsJson {
    let mut out = HeatmapCellsJson::new();
    for (&action, layer) in phase {
        if layer.is_empty() {
            continue;
        }
        let mut rec = BTreeMap::new();
        for (&(cx, cz), &count) in layer {
            if count > 0 {
                rec.insert(format!("{cx},{cz}"), count);
            }
        }
        if !rec.is_empty() {
            out.insert(action, rec);
        }
    }
    out
}

fn bucket_to_phased_json(bucket: &ActorBucket) -> HeatmapPhasedCellsJson {
    let mut out = HeatmapPhasedCellsJson::new();
    let open = phase_to_json(&bucket.open);
    let closed = phase_to_json(&bucket.closed);
    if !open.is_empty() {
        out.insert(HeatmapDoorPhase::Open, open);
    }
    if !closed.is_empty() {
        out.insert(HeatmapDoorPhase::Closed, closed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use doors_sim::{MoveInput, Team};

    fn fake_player(id: &str, name: &str, role: EntityRole) -> Player {
        let mut p = Player::new(id.to_owned(), name.to_owned(), Team::A, role, 0);
        p.alive = true;
        p.move_state.x = 0.0;
        p.move_state.z = 0.0;
        p.move_state.crouch = false;
        p.move_state.on_ground = true;
        p.move_state.slide_remaining = 0.0;
        p.kills = 0;
        p.deaths = 0;
        p.score = 0;
        p
    }

    fn move_input() -> MoveInput {
        MoveInput {
            forward: true,
            ..MoveInput::default()
        }
    }

    #[test]
    fn heatmap_cell_key_quantizes_world_coords() {
        assert_eq!(heatmap_cell_key(0.1, 0.9, 1.0), "0,0");
        assert_eq!(heatmap_cell_key(1.2, -0.1, 1.0), "1,-1");
        assert_eq!(heatmap_cell_key(5.5, 5.5, 2.0), "2,2");
    }

    #[test]
    fn classify_locomotion_priority_slide_crouch_sprint_walk() {
        let mut slide = fake_player("1", "a", EntityRole::Human);
        slide.move_state.slide_remaining = 0.3;
        slide.move_state.crouch = true;
        slide.last_input = Some(MoveInput {
            forward: true,
            sprint: true,
            ..MoveInput::default()
        });
        assert_eq!(classify_locomotion(&slide), Some(HeatmapAction::Slide));

        let mut crouch = fake_player("1", "a", EntityRole::Human);
        crouch.move_state.crouch = true;
        crouch.last_input = Some(move_input());
        assert_eq!(classify_locomotion(&crouch), Some(HeatmapAction::Crouch));

        let mut sprint = fake_player("1", "a", EntityRole::Human);
        sprint.last_input = Some(MoveInput {
            forward: true,
            sprint: true,
            ..MoveInput::default()
        });
        assert_eq!(classify_locomotion(&sprint), Some(HeatmapAction::Sprint));

        let mut walk = fake_player("1", "a", EntityRole::Human);
        walk.last_input = Some(move_input());
        assert_eq!(classify_locomotion(&walk), Some(HeatmapAction::Walk));

        let idle = fake_player("1", "a", EntityRole::Human);
        assert_eq!(classify_locomotion(&idle), None);
    }

    #[test]
    fn resolve_actor_key_prefers_clerk_then_guest_or_bot() {
        let mut acct = fake_player("1", "Bob", EntityRole::Human);
        acct.account_user_id = Some("user_abc".to_owned());
        assert_eq!(resolve_actor_key(&acct), "user_abc");

        let guest = fake_player("1", "Bob", EntityRole::Human);
        assert_eq!(resolve_actor_key(&guest), "guest:Bob");

        let bot = fake_player("1", "bot3", EntityRole::Bot);
        assert_eq!(resolve_actor_key(&bot), "bot:bot3");
    }

    #[test]
    fn tracker_humans_always_bots_only_when_engaged() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let empty = HashSet::new();

        let mut human = fake_player("h1", "Human", EntityRole::Human);
        human.account_user_id = Some("user_h".to_owned());
        human.move_state.x = 3.2;
        human.move_state.z = 4.8;
        human.last_input = Some(move_input());

        let mut bot = fake_player("b1", "bot1", EntityRole::Bot);
        bot.move_state.x = 1.0;
        bot.move_state.z = 1.0;
        bot.last_input = Some(move_input());

        let players = vec![human.clone(), bot.clone()];
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(&players, &empty, "live", i + 1, true);
        }
        let stats = tracker.get_runtime_stats(Some("live"));
        assert_eq!(stats.human_actor_count, 1);
        assert_eq!(stats.bot_actor_count, 0);

        tracker.set_bot_tracking(true);
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(&players, &empty, "live", 100 + i, true);
        }
        let stats = tracker.get_runtime_stats(Some("live"));
        assert_eq!(stats.bot_actor_count, 1);
        assert!(stats.bot_tracking_engaged);

        tracker.record_shoot(&human, false, Some(true));
        tracker.record_shoot(&bot, false, Some(true));

        let payload = tracker
            .build_ingest_payload("Courtyard", "easy", None, &players, &empty)
            .expect("payload");
        assert!(!payload.sessions.is_empty());
        assert_eq!(payload.map_name, "Courtyard");
        let human_session = payload
            .sessions
            .iter()
            .find(|s| s.actor_kind == HeatmapActorKind::Human)
            .expect("human session");
        assert!(human_session.cells.contains_key(&HeatmapDoorPhase::Open));
        assert!(!human_session.cells.contains_key(&HeatmapDoorPhase::Closed));

        tracker.reset_for_new_match();
        let stats = tracker.get_runtime_stats(Some("live"));
        assert_eq!(stats.actor_count, 0);
        assert!(stats.bot_tracking_engaged);

        tracker.set_bot_tracking(false);
        assert!(!tracker.get_runtime_stats(None).bot_tracking_engaged);
    }

    #[test]
    fn tracker_splits_open_vs_closed_door_phases() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let empty = HashSet::new();

        let mut human = fake_player("h1", "H", EntityRole::Human);
        human.account_user_id = Some("user_h".to_owned());
        human.move_state.x = 1.0;
        human.move_state.z = 2.0;
        human.last_input = Some(move_input());

        let players = vec![human];
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(&players, &empty, "live", i + 1, true);
        }
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(&players, &empty, "live", 100 + i, false);
        }

        let payload = tracker
            .build_ingest_payload("Cornfield", "easy", None, &players, &empty)
            .expect("payload");
        let cells = &payload.sessions[0].cells;
        assert_eq!(
            cells
                .get(&HeatmapDoorPhase::Open)
                .and_then(|m| m.get(&HeatmapAction::Walk))
                .and_then(|m| m.get("1,2")),
            Some(&1)
        );
        assert_eq!(
            cells
                .get(&HeatmapDoorPhase::Closed)
                .and_then(|m| m.get(&HeatmapAction::Walk))
                .and_then(|m| m.get("1,2")),
            Some(&1)
        );
    }

    #[test]
    fn tracker_keeps_departed_player_cells_with_actual_match_stats() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let empty = HashSet::new();

        let mut departed = fake_player("h1", "Departed", EntityRole::Human);
        departed.account_user_id = Some("user_departed".to_owned());
        departed.kills = 1;
        departed.move_state.x = 2.0;
        departed.move_state.z = 5.0;
        departed.last_input = Some(move_input());

        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(std::slice::from_ref(&departed), &empty, "live", i + 1, true);
        }

        departed.kills = 4;
        departed.deaths = 2;
        departed.score = 3;
        tracker.record_player_departure(&departed);

        let payload = tracker
            .build_ingest_payload("Courtyard", "ranked", Some("match-1".into()), &[], &empty)
            .expect("payload");
        assert_eq!(payload.sessions.len(), 1);
        let s = &payload.sessions[0];
        assert_eq!(s.actor_kind, HeatmapActorKind::Human);
        assert_eq!(s.actor_key, "user_departed");
        assert_eq!(s.actor_name, "Departed");
        assert_eq!(s.kills, 4);
        assert_eq!(s.deaths, 2);
        assert_eq!(s.doors, 3);
        assert_eq!(
            s.cells
                .get(&HeatmapDoorPhase::Open)
                .and_then(|m| m.get(&HeatmapAction::Walk))
                .and_then(|m| m.get("2,5")),
            Some(&1)
        );
    }

    #[test]
    fn tracker_skips_non_live_and_agents() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let empty = HashSet::new();

        let mut agent = fake_player("a1", "Agent", EntityRole::Agent);
        agent.last_input = Some(move_input());
        tracker.set_bot_tracking(true);
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(std::slice::from_ref(&agent), &empty, "live", i + 1, true);
        }
        assert_eq!(tracker.get_runtime_stats(None).actor_count, 0);

        let mut human = fake_player("h1", "H", EntityRole::Human);
        human.last_input = Some(move_input());
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(std::slice::from_ref(&human), &empty, "prematch", i + 1, true);
        }
        assert_eq!(tracker.get_runtime_stats(None).actor_count, 0);
    }

    #[test]
    fn tracker_drops_synthetic_subjects_and_sim_only_reports() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let mut synth = HashSet::new();
        synth.insert("h-sim".to_owned());

        let mut real = fake_player("h-real", "Real", EntityRole::Human);
        real.account_user_id = Some("user_real".to_owned());
        real.move_state.x = 1.0;
        real.move_state.z = 2.0;
        real.last_input = Some(move_input());

        let mut sim = fake_player("h-sim", "LL_1", EntityRole::Human);
        sim.account_user_id = Some("itest_alpha_1".to_owned());
        sim.move_state.x = 1.0;
        sim.move_state.z = 2.0;
        sim.last_input = Some(move_input());

        let mut bot = fake_player("b1", "bot1", EntityRole::Bot);
        bot.move_state.x = 4.0;
        bot.move_state.z = 4.0;
        bot.last_input = Some(move_input());

        tracker.set_bot_tracking(true);
        let all = vec![real.clone(), sim.clone(), bot.clone()];
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            tracker.tick(&all, &synth, "live", i + 1, true);
        }
        let mixed = tracker
            .build_ingest_payload("Courtyard", "easy", None, &all, &synth)
            .expect("mixed payload");
        let keys: Vec<&str> = mixed.sessions.iter().map(|s| s.actor_key.as_str()).collect();
        assert!(keys.contains(&"user_real"));
        assert!(!keys.contains(&"itest_alpha_1"));
        assert!(keys.contains(&"bot:bot1"));

        let mut only_sims = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        only_sims.set_bot_tracking(true);
        let sim_and_bot = vec![sim.clone(), bot];
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            only_sims.tick(&sim_and_bot, &synth, "live", i + 1, true);
        }
        assert_eq!(
            only_sims.build_ingest_payload("Courtyard", "easy", None, &sim_and_bot, &synth),
            None
        );

        let mut departed = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let real_and_sim = vec![real.clone(), sim.clone()];
        for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
            departed.tick(&real_and_sim, &synth, "live", i + 1, true);
        }
        departed.record_player_departure(&real);
        let after_leave = departed
            .build_ingest_payload("Courtyard", "easy", None, &[sim], &synth)
            .expect("after leave");
        assert!(after_leave.sessions.iter().any(|s| s.actor_key == "user_real"));
        assert!(!after_leave
            .sessions
            .iter()
            .any(|s| s.actor_key == "itest_alpha_1"));
    }

    #[test]
    fn tracker_records_jump_and_aggregates_repeated_cell_samples() {
        let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
        let empty = HashSet::new();

        let mut human = fake_player("h1", "Jumper", EntityRole::Human);
        human.account_user_id = Some("user_j".to_owned());
        human.move_state.x = 3.5;
        human.move_state.z = -2.2;
        human.move_state.on_ground = true;
        human.last_input = Some(MoveInput {
            forward: true,
            jump: true,
            ..MoveInput::default()
        });

        for i in 0..(HEATMAP_SAMPLE_EVERY_TICKS * 5) {
            tracker.tick(std::slice::from_ref(&human), &empty, "live", i + 1, true);
        }

        // Bounded memory: 5 samples at the same cell produce 2 cell entries (walk + jump),
        // not 10 sample records.
        let stats = tracker.get_runtime_stats(Some("live"));
        assert_eq!(stats.cell_entry_count, 2);

        let payload = tracker
            .build_ingest_payload("Courtyard", "easy", None, &[human], &empty)
            .expect("payload");
        let open = payload.sessions[0]
            .cells
            .get(&HeatmapDoorPhase::Open)
            .expect("open phase");
        assert_eq!(
            open.get(&HeatmapAction::Walk).and_then(|m| m.get("3,-3")),
            Some(&5)
        );
        assert_eq!(
            open.get(&HeatmapAction::Jump).and_then(|m| m.get("3,-3")),
            Some(&5)
        );
    }
}
