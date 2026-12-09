//! Out-of-process third-party `SubprocessBrain` over Protocol v5 stdin/stdout pipes.

use crate::model::{
    BOT_THINK_MAX_FRAME_BYTES, BOT_THINK_PROTOCOL_VERSION, BotBrain, BotDefinition,
    ThinkBatchInput, ThinkBatchOutput,
};
use crate::wire::{
    PipelineResponse, decode_response_payload, encode_hello_request, encode_load_map_request,
    encode_shutdown_request, encode_synchronize_bots_request, encode_think_batch_request,
};
use doors_world::MapCollision;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub const DEFAULT_THINK_DEADLINE: Duration = crate::model::THINK_BUFFER;
pub const DEFAULT_CONTROL_TIMEOUT: Duration = Duration::from_millis(2_000);
pub const RESTART_MIN_BACKOFF: Duration = Duration::from_secs(1);
pub const RESTART_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// `a` was sent before `b` (request ids count up and wrap, skipping 0).
fn is_older(a: u32, b: u32) -> bool {
    a != b && b.wrapping_sub(a) < u32::MAX / 2
}

struct ChildSession {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<io::Result<PipelineResponse>>,
}

impl ChildSession {
    fn spawn(program: &str, args: &[String]) -> io::Result<Self> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("failed to open child stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("failed to open child stdout"))?;

        let (tx, rx) = mpsc::sync_channel::<io::Result<PipelineResponse>>(8);
        thread::Builder::new()
            .name("doors-bot-subproc-rx".into())
            .spawn(move || read_stdout_loop(stdout, tx))
            .map_err(io::Error::other)?;

        Ok(Self { child, stdin, rx })
    }

    fn kill_and_reap(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_stdout_loop(
    mut stdout: ChildStdout,
    tx: mpsc::SyncSender<io::Result<PipelineResponse>>,
) {
    loop {
        let mut len_buf = [0u8; 4];
        if let Err(err) = stdout.read_exact(&mut len_buf) {
            let _ = tx.send(Err(err));
            return;
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > BOT_THINK_MAX_FRAME_BYTES {
            let _ = tx.send(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid frame length {len}"),
            )));
            return;
        }
        let mut payload = vec![0u8; len];
        if let Err(err) = stdout.read_exact(&mut payload) {
            let _ = tx.send(Err(err));
            return;
        }
        let res = decode_response_payload(&payload).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "failed to decode Protocol v5 frame")
        });
        let ok = res.is_ok();
        if tx.send(res).is_err() || !ok {
            return;
        }
    }
}

pub struct SubprocessBrain {
    program: String,
    args: Vec<String>,
    client_name: String,
    session: Option<ChildSession>,
    next_request_id: u32,
    engine_version: String,
    think_deadline: Duration,
    control_timeout: Duration,
    last_map: Option<(String, Arc<MapCollision>)>,
    last_bots: Vec<BotDefinition>,
    restart_backoff: Duration,
    next_restart_at: Option<Instant>,
    shutdown_acknowledged: bool,
}

impl SubprocessBrain {
    pub fn spawn(program: &str, args: &[&str], client_name: &str) -> io::Result<Self> {
        let mut brain = Self {
            program: program.to_owned(),
            args: args.iter().map(|s| (*s).to_owned()).collect(),
            client_name: client_name.to_owned(),
            session: None,
            next_request_id: 1,
            engine_version: String::new(),
            think_deadline: DEFAULT_THINK_DEADLINE,
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            last_map: None,
            last_bots: Vec::new(),
            restart_backoff: RESTART_MIN_BACKOFF,
            next_restart_at: None,
            shutdown_acknowledged: false,
        };
        brain.start_session()?;
        Ok(brain)
    }

    pub fn set_think_deadline(&mut self, deadline: Duration) {
        self.think_deadline = deadline;
    }

    pub fn is_alive(&self) -> bool {
        self.session.is_some()
    }

    pub fn shutdown_acked(&self) -> bool {
        self.shutdown_acknowledged
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_request_id;
        self.next_request_id = self.next_request_id.wrapping_add(1).max(1);
        id
    }

    fn start_session(&mut self) -> io::Result<()> {
        let session = ChildSession::spawn(&self.program, &self.args)?;
        self.session = Some(session);

        let req_id = self.alloc_id();
        let frame = encode_hello_request(req_id, &self.client_name);
        match self.round_trip_timeout(&frame, self.control_timeout) {
            Ok(PipelineResponse::Hello {
                request_id,
                protocol_version,
                engine_version,
            }) if request_id == req_id && protocol_version == BOT_THINK_PROTOCOL_VERSION => {
                self.engine_version = engine_version;
                self.restart_backoff = RESTART_MIN_BACKOFF;
                self.next_restart_at = None;
                Ok(())
            }
            Ok(other) => {
                self.mark_down();
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected Protocol v5 hello response: {other:?}"),
                ))
            }
            Err(err) => {
                self.mark_down();
                Err(err)
            }
        }
    }

    fn mark_down(&mut self) {
        if let Some(sess) = self.session.take() {
            sess.kill_and_reap();
        }
        self.next_restart_at = Some(Instant::now() + self.restart_backoff);
        self.restart_backoff = (self.restart_backoff * 2).min(RESTART_MAX_BACKOFF);
    }

    fn maybe_restart_and_replay(&mut self) -> bool {
        if self.session.is_some() {
            return true;
        }
        if let Some(at) = self.next_restart_at
            && Instant::now() < at
        {
            return false;
        }
        if self.start_session().is_err() {
            return false;
        }
        if let Some((rev, coll)) = self.last_map.clone()
            && !self.send_load_map(&rev, &coll)
        {
            return false;
        }
        if !self.last_bots.is_empty() {
            let bots = self.last_bots.clone();
            if !self.send_synchronize_bots(&bots) {
                return false;
            }
        }
        true
    }

    fn round_trip_timeout(
        &mut self,
        frame: &[u8],
        timeout: Duration,
    ) -> io::Result<PipelineResponse> {
        let Some(sess) = self.session.as_mut() else {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "subprocess stopped"));
        };
        sess.stdin.write_all(frame)?;
        sess.stdin.flush()?;
        let sent_id = u32::from_le_bytes([frame[8], frame[9], frame[10], frame[11]]);
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match sess.rx.recv_timeout(left) {
                // The late reply to an earlier think: its batch is already
                // dropped, so skip it and keep waiting for this one.
                Ok(Ok(resp)) if is_older(resp.request_id(), sent_id) => continue,
                Ok(res) => return res,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "subprocess response exceeded deadline",
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "subprocess stdout closed",
                    ));
                }
            }
        }
    }

    fn send_load_map(&mut self, revision: &str, collision: &MapCollision) -> bool {
        let req_id = self.alloc_id();
        let frame = encode_load_map_request(req_id, revision, &collision.map);
        match self.round_trip_timeout(&frame, self.control_timeout) {
            Ok(PipelineResponse::Acknowledgement {
                request_id,
                accepted: true,
            }) if request_id == req_id => true,
            _ => {
                self.mark_down();
                false
            }
        }
    }

    fn send_synchronize_bots(&mut self, bots: &[BotDefinition]) -> bool {
        let req_id = self.alloc_id();
        let frame = encode_synchronize_bots_request(req_id, bots);
        match self.round_trip_timeout(&frame, self.control_timeout) {
            Ok(PipelineResponse::Acknowledgement {
                request_id,
                accepted: true,
            }) if request_id == req_id => true,
            _ => {
                self.mark_down();
                false
            }
        }
    }
}

impl BotBrain for SubprocessBrain {
    fn engine_version(&self) -> &str {
        &self.engine_version
    }

    fn load_map(&mut self, revision: &str, collision: Arc<MapCollision>) {
        self.last_map = Some((revision.to_owned(), Arc::clone(&collision)));
        if self.session.is_none() && !self.maybe_restart_and_replay() {
            return;
        }
        let _ = self.send_load_map(revision, collision.as_ref());
    }

    fn synchronize_bots(&mut self, bots: &[BotDefinition]) {
        self.last_bots = bots.to_vec();
        if self.session.is_none() && !self.maybe_restart_and_replay() {
            return;
        }
        let _ = self.send_synchronize_bots(bots);
    }

    fn think_batch(&mut self, input: &ThinkBatchInput) -> Option<ThinkBatchOutput> {
        if !self.maybe_restart_and_replay() {
            return None;
        }
        let req_id = self.alloc_id();
        let frame = encode_think_batch_request(req_id, input);
        match self.round_trip_timeout(&frame, self.think_deadline) {
            Ok(PipelineResponse::ThinkBatch { request_id, output })
                if request_id == req_id
                    && output.tick == input.frame.tick
                    && output.apply_tick == input.apply_tick
                    && output.map_revision == input.frame.map_revision
                    && output.decisions.len() == input.bots.len()
                    && output
                        .decisions
                        .iter()
                        .zip(input.bots.iter())
                        .all(|(dec, req)| {
                            dec.bot_id == req.bot_id && dec.spawned_at_tick == req.spawned_at_tick
                        }) =>
            {
                Some(output)
            }
            Ok(PipelineResponse::Error {
                recoverable: true, ..
            }) => None,
            // Late: this batch is dropped (its pawns hold their keys) and the
            // brain keeps running; its reply is skipped when it turns up.
            Err(err) if err.kind() == io::ErrorKind::TimedOut => None,
            _ => {
                self.mark_down();
                None
            }
        }
    }

    fn shutdown(&mut self) {
        if self.session.is_none() {
            return;
        }
        let req_id = self.alloc_id();
        let frame = encode_shutdown_request(req_id);
        self.shutdown_acknowledged = matches!(
            self.round_trip_timeout(&frame, self.control_timeout),
            Ok(PipelineResponse::Acknowledgement {
                request_id,
                accepted: true,
            }) if request_id == req_id
        );
        if let Some(mut sess) = self.session.take() {
            let _ = sess.child.kill();
            let _ = sess.child.wait();
        }
    }
}

impl Drop for SubprocessBrain {
    fn drop(&mut self) {
        if self.session.is_some() {
            self.shutdown();
        }
    }
}
