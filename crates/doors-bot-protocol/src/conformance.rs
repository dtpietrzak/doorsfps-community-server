//! Conformance check for a command brain: plays the server's side of one
//! session and reports every reply the server would drop.
//!
//!   cargo run -p doors-bot-protocol --example check_brain -- python3 my_brain.py
//!
//! What it checks (docs/bot-protocol.md):
//! - hello answers protocol 5; load map and synchronize are acknowledged;
//! - every think result decodes, echoes tick, applyTick and mapRevision, and
//!   has one decision per requested pawn, in request order, with the batch's
//!   spawnedAtTick (a respawn mid-run changes it), and nothing for the human
//!   and grey agent that are only in the world;
//! - actions are legal: finite yaw/pitch, at most one look sample per sim
//!   tick of the bot period, the last sample equal to the input look;
//! - replies arrive inside the 100 ms think buffer (late ones are counted;
//!   more than a tenth late fails, since the server would drop them);
//! - shutdown is acknowledged or the process exits.

use crate::model::{
    BOT_THINK_MAX_FRAME_BYTES, BOT_THINK_PROTOCOL_VERSION, BodyKind, BotDefinition, BotRole,
    BotShardEntry, BotTeam, MoveYaw, PlayerSnapshot, ReadyAction, SIM_TICKS_PER_BOT_TICK,
    THINK_BUFFER, THINK_BUFFER_BOT_TICKS, ThinkBatchInput, ThinkFrame, WeaponSnapshot, default_map_revision,
};
use crate::wire::{
    PipelineResponse, decode_response_payload, encode_hello_request, encode_load_map_request,
    encode_shutdown_request, encode_synchronize_bots_request, encode_think_batch_request,
};
use doors_world::DoorsMap;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

/// The think buffer: a reply this late misses its apply tick.
pub const THINK_BUDGET: Duration = THINK_BUFFER;

#[derive(Debug, Clone)]
pub struct ConformanceOptions {
    /// Bot periods to run. Each pawn is due once per period.
    pub periods: u32,
    /// Wait this long for a reply before calling the brain hung.
    pub reply_timeout: Duration,
}

impl Default for ConformanceOptions {
    fn default() -> Self {
        Self { periods: 40, reply_timeout: Duration::from_secs(5) }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConformanceReport {
    pub failures: Vec<String>,
    pub notes: Vec<String>,
    pub batches: u32,
    pub late_batches: u32,
    pub slowest: Duration,
}

impl ConformanceReport {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
    }
}

struct Pawn {
    id: &'static str,
    role: BotRole,
    team: BotTeam,
}

const PAWNS: [Pawn; 4] = [
    Pawn { id: "bot1", role: BotRole::Fill, team: BotTeam::A },
    Pawn { id: "bot2", role: BotRole::Fill, team: BotTeam::B },
    Pawn { id: "bot3", role: BotRole::Fill, team: BotTeam::B },
    Pawn { id: "bot", role: BotRole::Balance, team: BotTeam::A },
];

fn body(id: &str, kind: BodyKind, team: BotTeam, x: f64, z: f64, spawned_at: u32) -> PlayerSnapshot {
    PlayerSnapshot {
        id: id.into(),
        kind,
        team,
        alive: true,
        crouch: false,
        on_ground: true,
        health: 100.0,
        score: 0,
        spawned_at_tick: spawned_at,
        x,
        y: 0.0,
        z,
        velocity_x: 0.0,
        velocity_y: 0.0,
        velocity_z: 0.0,
        yaw: 0.0,
        pitch: 0.0,
        sprint_stamina: Some(1.0),
        move_yaw: MoveYaw::Null,
        match_player: Some(kind == BodyKind::Human),
        unlimited_ammo: None,
        weapons: None,
        glitch_state: None,
        objective_directive: None,
        weapon: WeaponSnapshot {
            id: 0,
            ammo_in_magazine: 12,
            spare_clips: 3,
            reloading: false,
            last_shot_tick: -1.0,
        },
        skills: Vec::new(),
    }
}

/// Why the server would refuse this action, if it would.
pub fn action_problem(action: Option<&ReadyAction>) -> Option<String> {
    let input = action?.input?;
    let action = action?;
    if !input.yaw.is_finite() || !input.pitch.is_finite() {
        return Some("input yaw/pitch is not finite".into());
    }
    let samples = &action.look_samples;
    if samples.len() > SIM_TICKS_PER_BOT_TICK as usize {
        return Some(format!(
            "{} look samples (at most {SIM_TICKS_PER_BOT_TICK})",
            samples.len()
        ));
    }
    if let Some(last) = samples.last()
        && (last.yaw != input.yaw || last.pitch != input.pitch)
    {
        return Some("last look sample differs from the input look".into());
    }
    None
}

enum Reply {
    Frame(Option<PipelineResponse>),
    Eof,
    Timeout,
}

struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<Option<Vec<u8>>>,
}

impl Session {
    fn spawn(command: &[String]) -> io::Result<Self> {
        let mut child = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child.stdin.take();
        let mut stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let mut len = [0u8; 4];
                if stdout.read_exact(&mut len).is_err() {
                    let _ = tx.send(None);
                    return;
                }
                let len = u32::from_le_bytes(len) as usize;
                if len == 0 || len > BOT_THINK_MAX_FRAME_BYTES {
                    let _ = tx.send(Some(Vec::new())); // undecodable
                    return;
                }
                let mut payload = vec![0u8; len];
                if stdout.read_exact(&mut payload).is_err() {
                    let _ = tx.send(None);
                    return;
                }
                if tx.send(Some(payload)).is_err() {
                    return;
                }
            }
        });
        Ok(Self { child, stdin, rx })
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        let Some(stdin) = self.stdin.as_mut() else { return false };
        stdin.write_all(frame).and_then(|()| stdin.flush()).is_ok()
    }

    fn next(&self, timeout: Duration) -> Reply {
        match self.rx.recv_timeout(timeout) {
            Ok(Some(payload)) => Reply::Frame(decode_response_payload(&payload)),
            Ok(None) | Err(RecvTimeoutError::Disconnected) => Reply::Eof,
            Err(RecvTimeoutError::Timeout) => Reply::Timeout,
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Run {
    session: Session,
    report: ConformanceReport,
    request_id: u32,
    reply_timeout: Duration,
}

impl Run {
    fn next_id(&mut self) -> u32 {
        self.request_id += 1;
        self.request_id
    }

    /// Send one frame and wait for its reply; failures are recorded.
    fn ask(&mut self, what: &str, request_id: u32, frame: &[u8]) -> Option<(PipelineResponse, Duration)> {
        let started = Instant::now();
        if !self.session.send(frame) {
            self.report.failures.push(format!("{what}: brain closed its stdin"));
            return None;
        }
        let reply = self.session.next(self.reply_timeout);
        let took = started.elapsed();
        let response = match reply {
            Reply::Eof => {
                self.report.failures.push(format!("{what}: brain exited"));
                return None;
            }
            Reply::Timeout => {
                self.report
                    .failures
                    .push(format!("{what}: no reply in {} ms", self.reply_timeout.as_millis()));
                return None;
            }
            Reply::Frame(None) => {
                self.report.failures.push(format!(
                    "{what}: reply does not decode (wrong header, a missing field, or trailing bytes)"
                ));
                return None;
            }
            Reply::Frame(Some(r)) => r,
        };
        let got = match &response {
            PipelineResponse::Hello { request_id, .. }
            | PipelineResponse::Acknowledgement { request_id, .. }
            | PipelineResponse::ThinkBatch { request_id, .. }
            | PipelineResponse::Error { request_id, .. } => *request_id,
        };
        if got != request_id {
            self.report
                .failures
                .push(format!("{what}: reply requestId {got}, sent {request_id}"));
        }
        Some((response, took))
    }

    fn expect_ack(&mut self, what: &str, request_id: u32, frame: &[u8]) -> bool {
        match self.ask(what, request_id, frame) {
            Some((PipelineResponse::Acknowledgement { accepted: true, .. }, _)) => true,
            Some((other, _)) => {
                self.report
                    .failures
                    .push(format!("{what}: expected an accepted acknowledgement, got {}", kind(&other)));
                false
            }
            None => false,
        }
    }
}

fn kind(r: &PipelineResponse) -> String {
    match r {
        PipelineResponse::Hello { .. } => "hello".into(),
        PipelineResponse::Acknowledgement { accepted, .. } => format!("acknowledgement (accepted {accepted})"),
        PipelineResponse::ThinkBatch { .. } => "think result".into(),
        PipelineResponse::Error { code, message, .. } => format!("error {code}: {message}"),
    }
}

/// Run one session against `command` (program, then arguments) on `map`.
pub fn run_conformance(command: &[String], map: &DoorsMap, options: &ConformanceOptions) -> ConformanceReport {
    let mut report = ConformanceReport::default();
    if command.is_empty() {
        report.failures.push("no brain command".into());
        return report;
    }
    let session = match Session::spawn(command) {
        Ok(s) => s,
        Err(e) => {
            report.failures.push(format!("could not start {}: {e}", command[0]));
            return report;
        }
    };
    let mut run = Run { session, report, request_id: 0, reply_timeout: options.reply_timeout };
    session_steps(&mut run, map, options.periods);
    run.report
}

fn session_steps(run: &mut Run, map: &DoorsMap, periods: u32) {
    let id = run.next_id();
    match run.ask("hello", id, &encode_hello_request(id, "doors-conformance")) {
        Some((PipelineResponse::Hello { protocol_version, engine_version, .. }, _)) => {
            if protocol_version != BOT_THINK_PROTOCOL_VERSION {
                run.report.failures.push(format!(
                    "hello: brain speaks {protocol_version}, server {BOT_THINK_PROTOCOL_VERSION}"
                ));
                return;
            }
            run.report.notes.push(format!("brain: {engine_version}"));
        }
        Some((other, _)) => {
            run.report.failures.push(format!("hello: got {}", kind(&other)));
            return;
        }
        None => return,
    }

    let revision = default_map_revision(map);
    let id = run.next_id();
    if !run.expect_ack("load map", id, &encode_load_map_request(id, &revision, map)) {
        return;
    }

    let mut spawned = [10u32; PAWNS.len()];
    let definitions = |spawned: &[u32; PAWNS.len()]| -> Vec<BotDefinition> {
        PAWNS
            .iter()
            .enumerate()
            .map(|(i, p)| BotDefinition {
                id: p.id.into(),
                role: p.role,
                profile: if p.role == BotRole::Balance { "balance-bot" } else { "community" }.into(),
                random_seed: 1_000 + i as u32 * 7 + spawned[i],
                profile_data: None,
            })
            .collect()
    };
    let id = run.next_id();
    if !run.expect_ack("synchronize", id, &encode_synchronize_bots_request(id, &definitions(&spawned))) {
        return;
    }

    let per = SIM_TICKS_PER_BOT_TICK;
    let first_tick = 30 * per;
    let respawn_tick = (30 + periods / 2) * per;
    let last_tick = first_tick + periods * per;
    for tick in first_tick..last_tick {
        if tick == respawn_tick {
            // bot2 died and came back: new life, new spawnedAtTick.
            spawned[1] = tick;
            let id = run.next_id();
            if !run.expect_ack("synchronize", id, &encode_synchronize_bots_request(id, &definitions(&spawned))) {
                return;
            }
        }
        // Each pawn is due on one phase of the bot period.
        let due: Vec<usize> = (0..PAWNS.len()).filter(|&i| i as u32 % per == tick % per).collect();
        if due.is_empty() {
            continue;
        }
        let step = f64::from(tick - first_tick) / 30.0;
        let mut players: Vec<PlayerSnapshot> = PAWNS
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let toward = if p.team == BotTeam::A { -8.0 + step } else { 8.0 - step };
                body(p.id, BodyKind::Bot, p.team, (i as f64 - 1.5) * 3.0, toward, spawned[i])
            })
            .collect();
        players.push(body("human", BodyKind::Human, BotTeam::B, 2.0, 4.0, 5));
        players.push(body("agent1", BodyKind::Agent, BotTeam::A, -2.0, 0.0, 5));
        let input = ThinkBatchInput {
            frame: ThinkFrame {
                tick,
                sim_delta: 1.0,
                map_revision: revision.clone(),
                doors_open: (tick / 120) % 2 == 0,
                door_change_tick: Some(((tick / 120) * 120) as i32),
                team_score_a: 0,
                team_score_b: 1,
                players,
                match_over: false,
                open_sliding_door_ids: None,
                zombie_lure: None,
                combat_delay_ms_a: None,
                combat_delay_ms_b: None,
                door_push_a: None,
                door_push_b: None,
            },
            apply_tick: (tick / per + THINK_BUFFER_BOT_TICKS) * per,
            bots: due
                .iter()
                .map(|&i| BotShardEntry { bot_id: PAWNS[i].id.into(), spawned_at_tick: spawned[i] })
                .collect(),
        };
        let id = run.next_id();
        let Some((response, took)) = run.ask("think", id, &encode_think_batch_request(id, &input)) else {
            return;
        };
        run.report.batches += 1;
        run.report.slowest = run.report.slowest.max(took);
        if took >= THINK_BUDGET {
            run.report.late_batches += 1;
        }
        let at = format!("think tick {tick}");
        let output = match response {
            PipelineResponse::ThinkBatch { output, .. } => output,
            other => {
                run.report.failures.push(format!("{at}: got {}", kind(&other)));
                continue;
            }
        };
        if output.tick != input.frame.tick
            || output.apply_tick != input.apply_tick
            || output.map_revision != input.frame.map_revision
        {
            run.report
                .failures
                .push(format!("{at}: result does not echo tick / applyTick / mapRevision"));
            continue;
        }
        if output.decisions.len() != input.bots.len() {
            run.report.failures.push(format!(
                "{at}: {} decisions for {} requested pawns",
                output.decisions.len(),
                input.bots.len()
            ));
            continue;
        }
        for (i, (decision, requested)) in output.decisions.iter().zip(&input.bots).enumerate() {
            if decision.bot_id != requested.bot_id {
                run.report.failures.push(format!(
                    "{at}: decision {i} is {}, expected {}",
                    decision.bot_id, requested.bot_id
                ));
                continue;
            }
            if decision.spawned_at_tick != requested.spawned_at_tick {
                run.report.failures.push(format!(
                    "{at}: {} spawnedAtTick {}, batch says {}",
                    decision.bot_id, decision.spawned_at_tick, requested.spawned_at_tick
                ));
            }
            if let Some(problem) = action_problem(decision.action.as_ref()) {
                run.report.failures.push(format!("{at}: {}: {problem}", decision.bot_id));
            }
        }
    }

    let (late, batches) = (run.report.late_batches, run.report.batches);
    if batches > 0 && late * 10 > batches {
        run.report.failures.push(format!(
            "{late} of {batches} replies took {} ms or more (the server drops those)",
            THINK_BUDGET.as_millis()
        ));
    } else if late > 0 {
        run.report.notes.push(format!("{late} of {batches} replies were late (allowed: a tenth)"));
    }

    let id = run.next_id();
    if run.session.send(&encode_shutdown_request(id))
        && matches!(run.session.next(Duration::from_secs(2)), Reply::Timeout)
    {
        run.report.failures.push("shutdown: no acknowledgement and no exit".into());
    }
}
