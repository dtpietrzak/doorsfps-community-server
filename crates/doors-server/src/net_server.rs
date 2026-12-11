//! Native HTTP + Raw Binary WebSocket (`axum`) and HTTP/3 WebTransport (`wtransport` / QUIC UDP).
//!
//! Supports single-room (`/ws`, `/wt`, `/api/status`) and multi-room path-multiplexed
//! (`/ws/r/{slot}`, `/wt/r/{slot}`, `/api/r/{slot}/status`) routes.

use crate::auth::{HandshakeAuth, JoinClaims, JoinRoomContext, JoinVerifier, ServerJoinMode};
use crate::pose_stream::{ClientNetMirror, SessionTransportKind};
use crate::room::{JoinReply, 
    RoomCommand, RoomHandle, RoomStatus, SESSION_EVENT_QUEUE, WebTransportStatus, now_epoch_ms,
};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use doors_net::{
    ByteReader, NetOpcode, SharedSnapshot, SnapshotTransportKind, StreamFrameReader,
    WEBTRANSPORT_MAX_FRAME_BYTES, decode_ability, decode_admin_command, decode_aim,
    decode_change_team, decode_input, decode_input_dg, decode_map_vote, decode_match_ready,
    decode_pong, decode_skill_loadout, decode_team_rebalance_vote, encode_length_prefixed,
    read_header,
};
use doors_sim::PendingWeaponKind;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};
use wtransport::{Endpoint, ServerConfig};

static NEXT_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Sustained `InputDg` datagrams per session per second. The client sends each
/// 60 Hz input frame in two consecutive bundles, so a healthy client sits at
/// about 120/s; this leaves headroom over that.
pub const INGRESS_DATAGRAMS_PER_SEC: f64 = 150.0;
/// Datagram burst: a client that hitched for about a second catches up in one
/// bundle of fresh frames plus its redundant copies.
pub const INGRESS_DATAGRAM_BURST: f64 = 60.0;
/// Sustained reliable packets (WS messages or WT stream frames) per session per
/// second. Normal play is the 20 Hz input bundle plus shots, reloads, pongs and
/// the like, far below this (TS caps movement input alone at 2x the tick rate).
pub const INGRESS_RELIABLE_PER_SEC: f64 = 120.0;
/// Reliable burst: TCP/QUIC stream catch-up after a stall delivers a backlog at once.
pub const INGRESS_RELIABLE_BURST: f64 = 120.0;

/// Per-session token bucket in front of the room's shared command queue.
///
/// Every player in a room shares one bounded queue and a full queue drops the
/// command, so without this one flooding client (or a datagram flood) could make
/// other players' shots, reloads and abilities disappear. Excess packets are
/// dropped silently, as in TS `transport/inputRateLimit.ts`.
pub struct IngressRateLimiter {
    per_sec: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl IngressRateLimiter {
    pub fn new(per_sec: f64, burst: f64) -> Self {
        Self::new_at(per_sec, burst, Instant::now())
    }

    fn new_at(per_sec: f64, burst: f64, now: Instant) -> Self {
        Self {
            per_sec,
            burst,
            tokens: burst,
            last: now,
        }
    }

    pub fn datagrams() -> Self {
        Self::new(INGRESS_DATAGRAMS_PER_SEC, INGRESS_DATAGRAM_BURST)
    }

    #[cfg(test)]
    fn datagrams_at(now: Instant) -> Self {
        Self::new_at(INGRESS_DATAGRAMS_PER_SEC, INGRESS_DATAGRAM_BURST, now)
    }

    pub fn reliable() -> Self {
        Self::new(INGRESS_RELIABLE_PER_SEC, INGRESS_RELIABLE_BURST)
    }

    /// True if this packet may go to the room; false drops it.
    pub fn allow(&mut self) -> bool {
        self.allow_at(Instant::now())
    }

    fn allow_at(&mut self, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + dt * self.per_sec).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

struct MirrorGuard {
    room: RoomHandle,
    session_id: String,
}

impl MirrorGuard {
    fn new(room: RoomHandle, session_id: String) -> Self {
        Self { room, session_id }
    }
}

impl Drop for MirrorGuard {
    fn drop(&mut self) {
        self.room.unregister_session_mirror(&self.session_id);
    }
}

fn alloc_session_id(prefix: &str) -> String {
    let n = NEXT_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{n:08x}")
}

#[derive(Clone)]
pub struct RoomRegistry {
    rooms: Arc<RwLock<HashMap<String, RoomHandle>>>,
    default_room: Arc<RwLock<Option<String>>>,
    wt_port: Arc<RwLock<Option<u16>>>,
    pub verifier: Arc<dyn JoinVerifier>,
}

impl RoomRegistry {
    pub fn new(verifier: Arc<dyn JoinVerifier>) -> Self {
        Self {
            rooms: Arc::new(RwLock::new(HashMap::new())),
            default_room: Arc::new(RwLock::new(None)),
            wt_port: Arc::new(RwLock::new(None)),
            verifier,
        }
    }

    pub fn set_webtransport_port(&self, port: Option<u16>) {
        *self.wt_port.write().unwrap_or_else(|e| e.into_inner()) = port;
    }

    pub fn webtransport_port(&self) -> Option<u16> {
        *self.wt_port.read().unwrap_or_else(|e| e.into_inner())
    }

    pub fn insert(&self, handle: RoomHandle, make_default: bool) {
        let id = handle.room_id.clone();
        self.rooms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), handle);
        if make_default {
            *self.default_room.write().unwrap_or_else(|e| e.into_inner()) = Some(id);
        }
    }

    pub fn remove(&self, room_id: &str) {
        self.rooms
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(room_id);
        let mut def = self.default_room.write().unwrap_or_else(|e| e.into_inner());
        if def.as_deref() == Some(room_id) {
            *def = None;
        }
    }

    pub fn get(&self, room_id: &str) -> Option<RoomHandle> {
        self.rooms
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(room_id)
            .cloned()
    }

    pub fn get_default(&self) -> Option<RoomHandle> {
        let id = self
            .default_room
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        self.get(&id)
    }

    pub fn all_statuses(&self) -> Vec<RoomStatus> {
        let wt_port = self.webtransport_port();
        let guard = self.rooms.read().unwrap_or_else(|e| e.into_inner());
        let mut list: Vec<RoomStatus> = guard
            .values()
            .map(|r| attach_wt_status(r.status(), wt_port, Some(&r.room_id)))
            .collect();
        list.sort_by(|a, b| a.room_id.cmp(&b.room_id));
        list
    }
}

fn attach_wt_status(
    mut status: RoomStatus,
    wt_port: Option<u16>,
    slot: Option<&str>,
) -> RoomStatus {
    status.host = Some(crate::host_metrics::collect_host_resource_observation());
    if let Some(port) = wt_port {
        let path = match slot {
            Some(s) => format!("/wt/r/{s}"),
            None => "/wt".to_owned(),
        };
        status.web_transport = Some(WebTransportStatus {
            listening: true,
            port,
            path,
        });
    }
    status
}

/// Build the Axum router for `/api/status`, `/ws`, and path-multiplexed `/ws/r/{slot}`.
pub fn build_http_ws_router(registry: RoomRegistry) -> Router {
    Router::new()
        .route("/api/status", get(default_status))
        .route("/api/r/{slot}/status", get(slot_status))
        .route("/api/arena", get(default_arena))
        .route("/api/r/{slot}/arena", get(slot_arena))
        .route("/ws", get(default_ws))
        .route("/ws/r/{slot}", get(slot_ws))
        .with_state(registry)
}

/// Build an Axum router pinned to a single room slot (for legacy per-port listeners).
pub fn build_slot_http_ws_router(registry: RoomRegistry, slot: String) -> Router {
    Router::new()
        .route("/api/status", get(pinned_slot_status))
        .route("/api/arena", get(pinned_slot_arena))
        .route("/ws", get(pinned_slot_ws))
        .with_state((registry, slot))
}

fn status_json_response(status: RoomStatus) -> axum::response::Response {
    (
        StatusCode::OK,
        [(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")],
        Json(status),
    )
        .into_response()
}

/// Arena bot knobs, live adaptation and match history (`enabled: false`
/// outside arena modes).
fn arena_json_response(status: RoomStatus) -> axum::response::Response {
    let body = match &status.arena {
        Some(a) => serde_json::json!({ "enabled": true, "arena": &**a }),
        None => serde_json::json!({ "enabled": false }),
    };
    (
        StatusCode::OK,
        [
            (axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
        ],
        Json(body),
    )
        .into_response()
}

async fn default_arena(State(reg): State<RoomRegistry>) -> impl IntoResponse {
    match reg.get_default() {
        Some(room) => arena_json_response(room.status()),
        None => (StatusCode::NOT_FOUND, "no default room").into_response(),
    }
}

async fn slot_arena(State(reg): State<RoomRegistry>, Path(slot): Path<String>) -> impl IntoResponse {
    match reg.get(&slot) {
        Some(room) => arena_json_response(room.status()),
        None => (StatusCode::NOT_FOUND, "room not found").into_response(),
    }
}

async fn pinned_slot_arena(State((reg, slot)): State<(RoomRegistry, String)>) -> impl IntoResponse {
    match reg.get(&slot) {
        Some(room) => arena_json_response(room.status()),
        None => (StatusCode::NOT_FOUND, "room not found").into_response(),
    }
}

async fn default_status(State(reg): State<RoomRegistry>) -> impl IntoResponse {
    match reg.get_default() {
        Some(room) => status_json_response(attach_wt_status(
            room.status(),
            reg.webtransport_port(),
            None,
        )),
        None => (StatusCode::NOT_FOUND, "no default room").into_response(),
    }
}

async fn slot_status(
    State(reg): State<RoomRegistry>,
    Path(slot): Path<String>,
) -> impl IntoResponse {
    match reg.get(&slot) {
        Some(room) => status_json_response(attach_wt_status(
            room.status(),
            reg.webtransport_port(),
            Some(&slot),
        )),
        None => (StatusCode::NOT_FOUND, "room not found").into_response(),
    }
}

async fn pinned_slot_status(
    State((reg, slot)): State<(RoomRegistry, String)>,
) -> impl IntoResponse {
    match reg.get(&slot) {
        Some(room) => status_json_response(attach_wt_status(
            room.status(),
            reg.webtransport_port(),
            None,
        )),
        None => (StatusCode::NOT_FOUND, "room not found").into_response(),
    }
}

async fn pinned_slot_ws(
    State((reg, slot)): State<(RoomRegistry, String)>,
    Query(auth): Query<HandshakeAuth>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let Some(room) = reg.get(&slot) else {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    };
    upgrade_ws(reg, room, auth, ws)
}

async fn default_ws(
    State(reg): State<RoomRegistry>,
    Query(auth): Query<HandshakeAuth>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let Some(room) = reg.get_default() else {
        return (StatusCode::NOT_FOUND, "no default room").into_response();
    };
    upgrade_ws(reg, room, auth, ws)
}

async fn slot_ws(
    State(reg): State<RoomRegistry>,
    Path(slot): Path<String>,
    Query(auth): Query<HandshakeAuth>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let Some(room) = reg.get(&slot) else {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    };
    upgrade_ws(reg, room, auth, ws)
}

fn room_join_context(room: &RoomHandle) -> JoinRoomContext {
    let join_mode = if room.mode_id == "ranked" {
        ServerJoinMode::Ranked
    } else {
        ServerJoinMode::Open
    };
    JoinRoomContext {
        server_id: None,
        mode_id: Some(room.mode_id.clone()),
        join_mode: Some(join_mode),
        open_assignment_required: None,
        is_raid_runtime: room.mode_id == "raid",
        join_password: room.join_password.clone(),
    }
}

fn upgrade_ws(
    reg: RoomRegistry,
    room: RoomHandle,
    auth: HandshakeAuth,
    ws: WebSocketUpgrade,
) -> axum::response::Response {
    let room_ctx = room_join_context(&room);
    let claims = match reg.verifier.verify_for_room(&auth, &room_ctx) {
        Ok(c) => c,
        // Refuse after the upgrade: a browser hides the status of a refused
        // upgrade, but reads a close reason (the client's `joinRefusalReason`).
        Err(msg) => return ws.on_upgrade(move |socket| refuse_join(socket, msg)),
    };
    // No admission-lock check here. While draining or release-locked, the room
    // still lets a player already in the match reclaim their seat (TS
    // `GameServer.admitJoin` checks `findSessionConflict` before the lock), and
    // only the room knows who is in the match. It refuses new admissions itself
    // and sends the server_full reservation ack.
    let auth = SessionAuth {
        verifier: Arc::clone(&reg.verifier),
        account_id: Some(claims.sub.clone()),
    };
    ws.on_upgrade(move |socket| handle_raw_ws_session(socket, room, claims, auth))
}

/// Close code for a refused join; the reason is a `JoinErrors` code such as
/// `PASSWORD_INVALID` (client `JOIN_REFUSED_CLOSE`).
pub const JOIN_REFUSED_CLOSE: u16 = 4401;

async fn refuse_join(mut socket: WebSocket, reason: String) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame { code: JOIN_REFUSED_CLOSE, reason: reason.into() })))
        .await;
}

/// The room command that admits `claims`: a seat, or a seatless spectator.
fn admission_command(
    session_id: String,
    claims: JoinClaims,
    event_tx: mpsc::Sender<Arc<Vec<u8>>>,
    reply: oneshot::Sender<JoinReply>,
) -> RoomCommand {
    if claims.spectator {
        return RoomCommand::Spectate {
            session_id,
            event_tx,
            reply,
        };
    }
    RoomCommand::Join {
        session_id,
        profile: crate::profile::profile_from_join_claims(&claims),
        account_id: Some(claims.sub),
        username: claims.username,
        event_tx: Some(event_tx),
        reply: Some(reply),
    }
}

async fn handle_raw_ws_session(
    mut socket: WebSocket,
    room: RoomHandle,
    claims: JoinClaims,
    auth: SessionAuth,
) {
    let session_id = alloc_session_id("ws");
    let (event_tx, mut event_rx) = mpsc::channel::<Arc<Vec<u8>>>(SESSION_EVENT_QUEUE);
    let (welcome_tx, welcome_rx) = oneshot::channel();
    if !room.send_command_reliable(admission_command(
        session_id.clone(),
        claims,
        event_tx,
        welcome_tx,
    )) {
        return;
    }

    let welcome_bytes = match welcome_rx.await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(code)) => return refuse_join(socket, code.to_owned()).await,
        Err(_) => {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };
    if socket
        .send(Message::Binary(welcome_bytes.into()))
        .await
        .is_err()
    {
        room.send_command_reliable(RoomCommand::Leave {
            session_id,
            intentional: false,
        });
        return;
    }

    let mut pose_rx = room.subscribe_poses();
    let mirror = Arc::new(Mutex::new(ClientNetMirror::new()));
    room.register_session_mirror(
        session_id.clone(),
        SessionTransportKind::WebSocket,
        Arc::clone(&mirror),
    );
    let _mirror_guard = MirrorGuard::new(room.clone(), session_id.clone());
    // Only an explicit `Leave` opcode is an intentional exit; a closed or broken
    // socket parks the player in connection-issue grace (TS `onSessionDisconnect`).
    let mut intentional = false;
    let mut reliable_rate = IngressRateLimiter::reliable();

    loop {
        tokio::select! {
            biased;
            ev = event_rx.recv() => {
                let Some(bytes) = ev else {
                    break;
                };
                if socket.send(Message::Binary((*bytes).clone().into())).await.is_err() {
                    break;
                }
            }
            changed = pose_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let snap = pose_rx.borrow_and_update().clone();
                if let Some(snap) = snap {
                    let bytes = mirror
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .stamp_snapshot(&snap, SnapshotTransportKind::Volatile);
                    let len = bytes.len();
                    let sent = socket.send(Message::Binary(bytes.into())).await.is_ok();
                    mirror
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .record_volatile_attempt(snap.tick, len, false, sent);
                    if !sent {
                        break;
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Binary(data))) => {
                        if !reliable_rate.allow() {
                            continue;
                        }
                        match dispatch_game_packet(&room, &session_id, &data, false, Some(&auth)) {
                            DispatchAction::Continue => {}
                            DispatchAction::Leave => {
                                intentional = true;
                                break;
                            }
                            DispatchAction::Heartbeat(rx) => {
                                if let Ok(snap) = rx.await {
                                    let hb = {
                                        let mut m = mirror.lock().unwrap_or_else(|e| e.into_inner());
                                        m.try_consume_client_heartbeat(snap.tick).then(|| {
                                            m.stamp_snapshot(&snap, SnapshotTransportKind::Heartbeat)
                                        })
                                    };
                                    if let Some(hb) = hb
                                        && socket.send(Message::Binary(hb.into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                            DispatchAction::Resync(rx) => {
                                let mut failed = false;
                                for frame in rx.await.unwrap_or_default() {
                                    if socket.send(Message::Binary(frame.into())).await.is_err() {
                                        failed = true;
                                        break;
                                    }
                                }
                                if failed {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    _ => {}
                }
            }
        }
    }

    room.send_command_reliable(RoomCommand::Leave {
        session_id,
        intentional,
    });
}

pub enum DispatchAction {
    Continue,
    Leave,
    Heartbeat(oneshot::Receiver<Arc<SharedSnapshot>>),
    /// `Ready` catch-up frames (`Welcome` + full `Snapshot`), sent in order.
    Resync(oneshot::Receiver<Vec<Vec<u8>>>),
}

/// Who is on the other end of a session, for packets that need it (admin).
#[derive(Clone)]
pub struct SessionAuth {
    pub verifier: Arc<dyn JoinVerifier>,
    /// Join-token `sub` of the connected account.
    pub account_id: Option<String>,
}

/// Dispatch a single `GAME_PROTO = 7` binary packet into the room's ingress queue.
/// `auth` is `None` where nobody can authorize admin commands (they are then
/// rejected as unavailable, like a TS server without authority keys).
pub fn dispatch_game_packet(
    room: &RoomHandle,
    session_id: &str,
    bytes: &[u8],
    datagram_only: bool,
    auth: Option<&SessionAuth>,
) -> DispatchAction {
    let mut r = ByteReader::new(bytes);
    let Some((opcode, flags)) = read_header(&mut r) else {
        return DispatchAction::Continue;
    };
    if datagram_only {
        // Datagram ingress allowlist: InputDg only (never Shoot/Admin/etc. on unreliable lane).
        if opcode == NetOpcode::InputDg
            && let Some(pkt) = decode_input_dg(&mut r)
        {
            room.send_command(RoomCommand::InputDg {
                session_id: session_id.to_owned(),
                pkt,
            });
        }
        return DispatchAction::Continue;
    }

    match opcode {
        NetOpcode::Input => {
            if let Some(frames) = decode_input(&mut r, flags)
                && !frames.is_empty()
            {
                if frames.len() == 1 {
                    room.send_command(RoomCommand::Input {
                        session_id: session_id.to_owned(),
                        frame: frames[0],
                    });
                } else {
                    room.send_command(RoomCommand::InputBatch {
                        session_id: session_id.to_owned(),
                        frames,
                    });
                }
            }
        }
        NetOpcode::InputDg => {
            if let Some(pkt) = decode_input_dg(&mut r) {
                room.send_command(RoomCommand::InputDg {
                    session_id: session_id.to_owned(),
                    pkt,
                });
            }
        }
        NetOpcode::Shoot => {
            if let Some(pkt) = decode_aim(&mut r, flags) {
                room.send_command(RoomCommand::Aim {
                    session_id: session_id.to_owned(),
                    kind: PendingWeaponKind::Shoot,
                    pkt,
                });
            }
        }
        NetOpcode::Melee => {
            if let Some(pkt) = decode_aim(&mut r, flags) {
                room.send_command(RoomCommand::Aim {
                    session_id: session_id.to_owned(),
                    kind: PendingWeaponKind::Melee,
                    pkt,
                });
            }
        }
        NetOpcode::Interact => {
            if let Some(pkt) = decode_aim(&mut r, flags) {
                room.send_command(RoomCommand::Interact {
                    session_id: session_id.to_owned(),
                    yaw: f64::from(pkt.yaw),
                    pitch: f64::from(pkt.pitch),
                });
            }
        }
        NetOpcode::Reload => {
            room.send_command(RoomCommand::Reload {
                session_id: session_id.to_owned(),
            });
        }
        NetOpcode::WeaponSwitch => {
            let weapon_id = r.u8();
            if r.is_ok() {
                room.send_command(RoomCommand::WeaponSwitch {
                    session_id: session_id.to_owned(),
                    weapon_id,
                });
            }
        }
        NetOpcode::Pong => {
            if let Some(t) = decode_pong(&mut r, flags) {
                // Stamp the RTT at receive time, not when the room next drains commands.
                room.send_command(RoomCommand::Pong {
                    session_id: session_id.to_owned(),
                    rtt_ms: now_epoch_ms() - t,
                });
            }
        }
        NetOpcode::Ability => {
            let ability = decode_ability(&mut r);
            if r.is_ok() {
                room.send_command(RoomCommand::Ability {
                    session_id: session_id.to_owned(),
                    ability,
                });
            }
        }
        NetOpcode::SkillLoadout => {
            if let Some(slots) = decode_skill_loadout(&mut r) {
                room.send_command(RoomCommand::SkillLoadout {
                    session_id: session_id.to_owned(),
                    slots,
                });
            }
        }
        NetOpcode::ChangeTeam => {
            room.send_command(RoomCommand::ChangeTeam {
                session_id: session_id.to_owned(),
                target: decode_change_team(flags),
            });
        }
        NetOpcode::TeamRebalanceVote => {
            room.send_command(RoomCommand::TeamRebalanceVote {
                session_id: session_id.to_owned(),
                vote: decode_team_rebalance_vote(flags),
            });
        }
        NetOpcode::MapVote => {
            if let Some(map_name) = decode_map_vote(&mut r) {
                room.send_command(RoomCommand::MapVote {
                    session_id: session_id.to_owned(),
                    map_name,
                });
            }
        }
        NetOpcode::MapLoaded => {
            room.send_command(RoomCommand::MapLoaded {
                session_id: session_id.to_owned(),
            });
        }
        NetOpcode::AdminCommand => {
            if let Some(token) = decode_admin_command(&mut r) {
                let outcome = match auth {
                    Some(a) => crate::admin::admin_gate(
                        a.verifier.as_ref(),
                        a.account_id.as_deref(),
                        &token,
                    ),
                    None => Err(crate::admin::AdminResult::err(
                        crate::admin::UNAVAILABLE,
                        "admin_unavailable",
                    )),
                };
                room.send_command(RoomCommand::AdminCommand {
                    session_id: session_id.to_owned(),
                    outcome,
                });
            }
        }
        NetOpcode::Leave => {
            return DispatchAction::Leave;
        }
        NetOpcode::RequestPoseHeartbeat => {
            let (tx, rx) = oneshot::channel();
            room.send_command(RoomCommand::RequestPoseHeartbeat { reply: tx });
            return DispatchAction::Heartbeat(rx);
        }
        NetOpcode::Ready => {
            let (tx, rx) = oneshot::channel();
            room.send_command(RoomCommand::Ready {
                session_id: session_id.to_owned(),
                reply: tx,
            });
            return DispatchAction::Resync(rx);
        }
        NetOpcode::MatchReady => {
            room.send_command(RoomCommand::MatchReady {
                session_id: session_id.to_owned(),
                ready: decode_match_ready(flags),
            });
        }
        _ => {}
    }
    DispatchAction::Continue
}

/// Bind and serve native HTTP/3 WebTransport over QUIC/UDP (`wtransport`).
/// Supports `/wt` (default room) and `/wt/r/<slot>` (path-multiplexed rooms).
/// `tls` comes from [`crate::tls::webtransport_tls_from_pem`] (re-reads the
/// certificate on renewal) or [`crate::tls::webtransport_tls_from_identity`].
pub async fn serve_webtransport(
    bind_addr: SocketAddr,
    tls: tokio_rustls::rustls::ServerConfig,
    registry: RoomRegistry,
) -> std::io::Result<()> {
    let config = ServerConfig::builder()
        .with_bind_address(bind_addr)
        .with_custom_tls(tls)
        .keep_alive_interval(Some(std::time::Duration::from_secs(3)))
        .build();
    let server = Endpoint::server(config)?;
    let local_port = server.local_addr()?.port();
    registry.set_webtransport_port(Some(local_port));

    loop {
        let incoming = server.accept().await;
        let reg = registry.clone();
        tokio::spawn(async move {
            let Ok(session_req) = incoming.await else {
                return;
            };
            let path = session_req.path().to_owned();
            let room = if let Some(slot) = path.strip_prefix("/wt/r/") {
                let clean = slot.split('?').next().unwrap_or(slot).trim_end_matches('/');
                reg.get(clean)
            } else if path == "/wt" || path.starts_with("/wt?") {
                reg.get_default()
            } else {
                None
            };
            let Some(room) = room else {
                session_req.not_found().await;
                return;
            };
            let Ok(conn) = session_req.accept().await else {
                return;
            };
            handle_webtransport_session(conn, room, reg.verifier).await;
        });
    }
}

async fn write_wt_frame(
    send_stream: &mut wtransport::SendStream,
    payload: &[u8],
) -> Result<(), wtransport::error::StreamWriteError> {
    let framed = encode_length_prefixed(payload);
    send_stream.write_all(&framed).await
}

/// Refuse a WebTransport join with a `JoinErrors` code: one JSON frame,
/// `{"refused":"<code>"}`, on the control stream, before the session drops.
/// wtransport cannot send a session close reason, and a browser does not show
/// a QUIC close reason to the page. A game packet starts with `GAME_PROTO`,
/// never `{`, so the client cannot mistake the frame for one.
async fn refuse_wt_join(
    conn: &wtransport::Connection,
    send_stream: &mut wtransport::SendStream,
    code: &str,
) {
    let body = serde_json::json!({ "refused": code }).to_string();
    if write_wt_frame(send_stream, body.as_bytes()).await.is_err() {
        return;
    }
    // Dropping the connection closes it, and a browser can discard stream
    // data it has not read yet. The client closes once it reads the frame;
    // give it two seconds.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        let _ = send_stream.finish().await;
        conn.closed().await;
    })
    .await;
}

async fn handle_webtransport_session(
    conn: wtransport::Connection,
    room: RoomHandle,
    verifier: Arc<dyn JoinVerifier>,
) {
    let Ok((mut send_stream, mut recv_stream)) = conn.accept_bi().await else {
        return;
    };

    // Read length-prefixed JSON handshake frame (`wtFrame.ts`) and preserve any
    // game frames coalesced into the same chunk.
    let mut frame_reader = StreamFrameReader::new(WEBTRANSPORT_MAX_FRAME_BYTES);
    let mut chunk = [0u8; 2048];
    let mut pending_game_frames: Vec<Vec<u8>> = Vec::new();
    let auth_frame = loop {
        match recv_stream.read(&mut chunk).await {
            Ok(Some(n)) => {
                let mut frames = frame_reader.push(&chunk[..n]).into_iter();
                if frame_reader.errored() {
                    return;
                }
                if let Some(first) = frames.next() {
                    pending_game_frames.extend(frames);
                    break first;
                }
            }
            _ => return,
        }
    };

    let Ok(auth) = serde_json::from_slice::<HandshakeAuth>(&auth_frame) else {
        return;
    };
    let room_ctx = room_join_context(&room);
    let claims = match verifier.verify_for_room(&auth, &room_ctx) {
        Ok(claims) => claims,
        Err(code) => return refuse_wt_join(&conn, &mut send_stream, &code).await,
    };
    let session_auth = SessionAuth {
        verifier: Arc::clone(&verifier),
        account_id: Some(claims.sub.clone()),
    };
    // Admission lock is the room's call (see `upgrade_ws`).

    let session_id = alloc_session_id("wt");
    let (event_tx, mut event_rx) = mpsc::channel::<Arc<Vec<u8>>>(SESSION_EVENT_QUEUE);
    let (welcome_tx, welcome_rx) = oneshot::channel();
    if !room.send_command_reliable(admission_command(
        session_id.clone(),
        claims,
        event_tx,
        welcome_tx,
    )) {
        return;
    }

    let welcome_bytes = match welcome_rx.await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(code)) => return refuse_wt_join(&conn, &mut send_stream, code).await,
        Err(_) => return,
    };
    if write_wt_frame(&mut send_stream, &welcome_bytes)
        .await
        .is_err()
    {
        room.send_command_reliable(RoomCommand::Leave {
            session_id,
            intentional: false,
        });
        return;
    }

    let mirror = Arc::new(Mutex::new(ClientNetMirror::new()));
    room.register_session_mirror(
        session_id.clone(),
        SessionTransportKind::WebTransport,
        Arc::clone(&mirror),
    );
    let _mirror_guard = MirrorGuard::new(room.clone(), session_id.clone());
    // Only an explicit `Leave` opcode is an intentional exit; anything else parks
    // the player in connection-issue grace (TS `onSessionDisconnect`).
    let mut intentional = false;
    let mut ended = false;
    let mut reliable_rate = IngressRateLimiter::reliable();
    let mut datagram_rate = IngressRateLimiter::datagrams();

    // Dispatch any coalesced game frames received right after the auth frame.
    for frame in pending_game_frames {
        match handle_wt_reliable_frame(
            &room,
            &session_auth,
            &session_id,
            &frame,
            &mirror,
            &mut send_stream,
            &mut reliable_rate,
        )
        .await
        {
            WtFrameOutcome::Continue => {}
            WtFrameOutcome::Leave => {
                intentional = true;
                ended = true;
                break;
            }
            WtFrameOutcome::Broken => {
                ended = true;
                break;
            }
        }
    }

    let mut pose_rx = room.subscribe_poses();
    let mut stream_buf = [0u8; 4096];

    while !ended {
        tokio::select! {
            biased;
            ev = event_rx.recv() => {
                let Some(bytes) = ev else {
                    break;
                };
                if write_wt_frame(&mut send_stream, bytes.as_slice()).await.is_err() {
                    break;
                }
            }
            changed = pose_rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let snap = pose_rx.borrow_and_update().clone();
                if let Some(snap) = snap {
                    let cap = conn.max_datagram_size().unwrap_or(0);
                    let bytes = {
                        let mut m = mirror.lock().unwrap_or_else(|e| e.into_inner());
                        if cap > 0 {
                            m.note_max_datagram_size(cap);
                        }
                        m.stamp_snapshot(&snap, SnapshotTransportKind::Volatile)
                    };
                    let oversize = cap > 0 && bytes.len() > cap;
                    let sent = !oversize && conn.send_datagram(bytes.as_slice()).is_ok();
                    let hb = {
                        let mut m = mirror.lock().unwrap_or_else(|e| e.into_inner());
                        m.record_volatile_attempt(snap.tick, bytes.len(), oversize, sent)
                            .then(|| m.stamp_snapshot(&snap, SnapshotTransportKind::Heartbeat))
                    };
                    if let Some(hb) = hb
                        && write_wt_frame(&mut send_stream, &hb).await.is_err()
                    {
                        break;
                    }
                }
            }
            dg = conn.receive_datagram() => {
                match dg {
                    Ok(datagram) => {
                        if !datagram_rate.allow() {
                            continue;
                        }
                        dispatch_game_packet(&room, &session_id, &datagram.payload(), true, None);
                    }
                    Err(_) => break,
                }
            }
            rd = recv_stream.read(&mut stream_buf) => {
                let Ok(Some(n)) = rd else {
                    break;
                };
                for frame in frame_reader.push(&stream_buf[..n]) {
                    match handle_wt_reliable_frame(
                        &room,
                        &session_auth,
                        &session_id,
                        &frame,
                        &mirror,
                        &mut send_stream,
                        &mut reliable_rate,
                    )
                    .await
                    {
                        WtFrameOutcome::Continue => {}
                        WtFrameOutcome::Leave => {
                            intentional = true;
                            ended = true;
                            break;
                        }
                        WtFrameOutcome::Broken => {
                            ended = true;
                            break;
                        }
                    }
                }
                if frame_reader.errored() {
                    break;
                }
            }
        }
    }

    room.send_command_reliable(RoomCommand::Leave {
        session_id,
        intentional,
    });
}

enum WtFrameOutcome {
    Continue,
    Leave,
    Broken,
}

/// Dispatch one reliable-stream game frame (dropped if `rate` is exhausted) and write any direct reply
/// (requested pose heartbeat, `Ready` resync) to the WT send stream.
async fn handle_wt_reliable_frame(
    room: &RoomHandle,
    auth: &SessionAuth,
    session_id: &str,
    frame: &[u8],
    mirror: &Mutex<ClientNetMirror>,
    send_stream: &mut wtransport::SendStream,
    rate: &mut IngressRateLimiter,
) -> WtFrameOutcome {
    if !rate.allow() {
        return WtFrameOutcome::Continue;
    }
    match dispatch_game_packet(room, session_id, frame, false, Some(auth)) {
        DispatchAction::Continue => WtFrameOutcome::Continue,
        DispatchAction::Leave => WtFrameOutcome::Leave,
        DispatchAction::Heartbeat(rx) => {
            if let Ok(snap) = rx.await {
                let hb = {
                    let mut m = mirror.lock().unwrap_or_else(|e| e.into_inner());
                    m.try_consume_client_heartbeat(snap.tick)
                        .then(|| m.stamp_snapshot(&snap, SnapshotTransportKind::Heartbeat))
                };
                if let Some(hb) = hb
                    && write_wt_frame(send_stream, &hb).await.is_err()
                {
                    return WtFrameOutcome::Broken;
                }
            }
            WtFrameOutcome::Continue
        }
        DispatchAction::Resync(rx) => {
            for f in rx.await.unwrap_or_default() {
                if write_wt_frame(send_stream, &f).await.is_err() {
                    return WtFrameOutcome::Broken;
                }
            }
            WtFrameOutcome::Continue
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ingress_limiter_allows_burst_then_drops() {
        let t0 = Instant::now();
        let mut r = IngressRateLimiter::new_at(150.0, 60.0, t0);
        for _ in 0..60 {
            assert!(r.allow_at(t0));
        }
        assert!(!r.allow_at(t0));
    }

    #[test]
    fn ingress_limiter_refills_at_rate() {
        let t0 = Instant::now();
        let mut r = IngressRateLimiter::new_at(150.0, 60.0, t0);
        while r.allow_at(t0) {}
        // 100 ms at 150/s = 15 tokens.
        let t1 = t0 + Duration::from_millis(100);
        let allowed = (0..100).filter(|_| r.allow_at(t1)).count();
        assert_eq!(allowed, 15);
    }

    #[test]
    fn ingress_limiter_passes_client_datagram_cadence() {
        // 20 Hz bundles of 6 datagrams (3 new frames + 3 redundant) = 120/s,
        // plus a 500 ms hitch caught up in one 33-datagram bundle.
        let t0 = Instant::now();
        let mut r = IngressRateLimiter::datagrams_at(t0);
        let mut t = t0;
        for i in 0..200 {
            t += Duration::from_millis(50);
            let n = if i == 100 {
                t += Duration::from_millis(500);
                33
            } else {
                6
            };
            for _ in 0..n {
                assert!(r.allow_at(t), "bundle {i} dropped");
            }
        }
    }

    #[test]
    fn ingress_limiter_caps_flood_near_rate() {
        let t0 = Instant::now();
        let mut r = IngressRateLimiter::datagrams_at(t0);
        let mut allowed = 0;
        // 10 000 datagrams/s for 2 s.
        for i in 0..20_000u64 {
            if r.allow_at(t0 + Duration::from_micros(i * 100)) {
                allowed += 1;
            }
        }
        let max = (INGRESS_DATAGRAM_BURST + 2.0 * INGRESS_DATAGRAMS_PER_SEC) as usize + 1;
        assert!(allowed <= max, "allowed {allowed} > {max}");
        assert!(allowed >= max - 2, "allowed {allowed}");
    }
}
