//! Per-session pose stream & net mirror matching
//! `server-community/transport/poseHeartbeat.ts` and `runtime/poseStream.ts`.

use doors_net::{
    ByteWriter, SharedSnapshot, SnapshotTransport, SnapshotTransportKind,
    encode_snapshot_with_transport,
};
use doors_sim::TICK_HZ;
use serde::Serialize;
use std::time::Instant;

/// Min spacing between reliable pose keyframes per client (~200 ms / 5 Hz cap at 60 Hz).
pub const POSE_HEARTBEAT_SPACING_TICKS: u32 = {
    let min_ms = TICK_HZ / 5; // 12 ticks at 60 Hz
    if min_ms == 0 { 1 } else { min_ms }
};

#[derive(Debug, Clone)]
pub struct ClientNetMirror {
    pub emit_seq: u32,
    pub volatile_sent: u64,
    pub volatile_drops: u64,
    pub volatile_oversize: u64,
    pub largest_volatile_bytes: usize,
    pub max_datagram_size: Option<usize>,
    pub reliable_heartbeats: u64,
    pub client_requested: u64,
    pub last_reliable_pose_tick: i64,
    pub last_backed_up_tick: i64,
    pub peak_write_buffer: usize,
    pub last_ping_volatile_sent: u64,
    pub last_ping_volatile_drops: u64,
    pub recent_vol_drop_pct: f64,
    started_at: Instant,
}

impl Default for ClientNetMirror {
    fn default() -> Self {
        Self::new()
    }
}

impl ClientNetMirror {
    pub fn new() -> Self {
        Self {
            emit_seq: 0,
            volatile_sent: 0,
            volatile_drops: 0,
            volatile_oversize: 0,
            largest_volatile_bytes: 0,
            max_datagram_size: None,
            reliable_heartbeats: 0,
            client_requested: 0,
            last_reliable_pose_tick: -1_000_000_000,
            last_backed_up_tick: -1_000_000_000,
            peak_write_buffer: 0,
            last_ping_volatile_sent: 0,
            last_ping_volatile_drops: 0,
            recent_vol_drop_pct: 0.0,
            started_at: Instant::now(),
        }
    }

    /// Monotonic milliseconds since session start (equivalent to JS `performance.now()`).
    #[inline]
    pub fn now_ms(&self) -> f64 {
        self.started_at.elapsed().as_secs_f64() * 1000.0
    }

    pub fn note_max_datagram_size(&mut self, cap: usize) {
        if cap == 0 {
            return;
        }
        self.max_datagram_size = Some(match self.max_datagram_size {
            Some(prev) => prev.min(cap),
            None => cap,
        });
    }

    /// Stamp a per-session transport header onto a shared snapshot body without mutating it.
    pub fn stamp_snapshot(
        &mut self,
        snap: &SharedSnapshot,
        kind: SnapshotTransportKind,
    ) -> Vec<u8> {
        self.emit_seq = self.emit_seq.wrapping_add(1);
        let mut w = ByteWriter::with_capacity(32 + snap.body.len());
        encode_snapshot_with_transport(
            &mut w,
            snap,
            Some(SnapshotTransport {
                emit_seq: self.emit_seq,
                emit_at_ms: self.now_ms(),
                kind,
            }),
        );
        w.into_vec()
    }

    #[inline]
    pub fn should_send_reliable_pose(
        &self,
        tick: u32,
        transport_writable: bool,
        client_requested: bool,
    ) -> bool {
        let cooled = i64::from(tick) - self.last_reliable_pose_tick
            >= i64::from(POSE_HEARTBEAT_SPACING_TICKS);
        if !cooled {
            return false;
        }
        client_requested || !transport_writable
    }

    /// Record a volatile datagram attempt and return whether a reliable keyframe should follow.
    pub fn record_volatile_attempt(
        &mut self,
        tick: u32,
        packet_len: usize,
        oversize: bool,
        sent: bool,
    ) -> bool {
        if packet_len > self.largest_volatile_bytes {
            self.largest_volatile_bytes = packet_len;
        }
        let transport_writable = if sent {
            self.volatile_sent += 1;
            true
        } else {
            if oversize {
                self.volatile_oversize += 1;
            }
            self.volatile_drops += 1;
            self.last_backed_up_tick = i64::from(tick);
            false
        };
        if self.should_send_reliable_pose(tick, transport_writable, false) {
            self.last_reliable_pose_tick = i64::from(tick);
            self.reliable_heartbeats += 1;
            true
        } else {
            false
        }
    }

    pub fn try_consume_client_heartbeat(&mut self, tick: u32) -> bool {
        if !self.should_send_reliable_pose(tick, true, true) {
            return false;
        }
        self.last_reliable_pose_tick = i64::from(tick);
        self.reliable_heartbeats += 1;
        self.client_requested += 1;
        true
    }

    pub fn note_ping_interval(&mut self) -> f64 {
        let d_sent = self
            .volatile_sent
            .saturating_sub(self.last_ping_volatile_sent);
        let d_drop = self
            .volatile_drops
            .saturating_sub(self.last_ping_volatile_drops);
        let den = d_sent + d_drop;
        self.recent_vol_drop_pct = if den > 0 {
            (100.0 * d_drop as f64) / den as f64
        } else {
            0.0
        };
        self.last_ping_volatile_sent = self.volatile_sent;
        self.last_ping_volatile_drops = self.volatile_drops;
        self.recent_vol_drop_pct
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionTransportKind {
    #[default]
    WebSocket,
    WebTransport,
}

/// Host-wide rollup of per-session `ClientNetMirror` counters.
/// Matches `NetMirrorSummary` in `server-community/transport/poseHeartbeat.ts`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetMirrorSummary {
    pub clients: usize,
    pub volatile_sent: u64,
    pub volatile_drops: u64,
    pub volatile_oversize: u64,
    pub largest_volatile_bytes: usize,
    pub max_datagram_size: Option<usize>,
    pub reliable_heartbeats: u64,
    pub client_requested: u64,
    pub peak_write_buffer: usize,
    pub clients_with_drops: usize,
}

pub fn summarize_net_mirrors<'a>(
    mirrors: impl IntoIterator<Item = &'a ClientNetMirror>,
) -> NetMirrorSummary {
    let mut out = NetMirrorSummary::default();
    for m in mirrors {
        out.clients += 1;
        out.volatile_sent += m.volatile_sent;
        out.volatile_drops += m.volatile_drops;
        out.volatile_oversize += m.volatile_oversize;
        out.reliable_heartbeats += m.reliable_heartbeats;
        out.client_requested += m.client_requested;
        if m.largest_volatile_bytes > out.largest_volatile_bytes {
            out.largest_volatile_bytes = m.largest_volatile_bytes;
        }
        if let Some(cap) = m.max_datagram_size
            && cap > 0
        {
            out.max_datagram_size = Some(match out.max_datagram_size {
                Some(prev) => prev.min(cap),
                None => cap,
            });
        }
        if m.peak_write_buffer > out.peak_write_buffer {
            out.peak_write_buffer = m.peak_write_buffer;
        }
        if m.volatile_drops > 0 {
            out.clients_with_drops += 1;
        }
    }
    out
}

/// Per-human input health row exported in `/api/status` `netMirror.players`.
/// Matches `runtimeStatus.ts`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetMirrorPlayerHealth {
    pub id: String,
    pub in_overwritten: u64,
    pub in_repeat_ticks: u64,
    pub in_accepted: u64,
    pub input_gap_p95_ms: Option<f64>,
    pub shot_delay_p95_ms: Option<f64>,
    pub alive: bool,
    pub connection_issue: bool,
}

/// Full `netMirror` block exported in `/api/status`.
/// Matches `RuntimeStatusSnapshot["netMirror"]` in `server-community/runtime/runtimeStatus.ts`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetMirrorStatus {
    #[serde(flatten)]
    pub summary: NetMirrorSummary,
    pub websocket_sessions: usize,
    pub web_transport_sessions: usize,
    pub players: Vec<NetMirrorPlayerHealth>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_net_mirrors_rolls_up_counts_and_min_datagram_cap() {
        let mut a = ClientNetMirror::new();
        a.volatile_sent = 10;
        a.volatile_drops = 2;
        a.volatile_oversize = 1;
        a.largest_volatile_bytes = 900;
        a.note_max_datagram_size(1200);
        a.reliable_heartbeats = 3;
        a.client_requested = 1;
        a.peak_write_buffer = 4;

        let mut b = ClientNetMirror::new();
        b.volatile_sent = 5;
        b.volatile_drops = 0;
        b.largest_volatile_bytes = 1100;
        b.note_max_datagram_size(1000);
        b.peak_write_buffer = 2;

        let s = summarize_net_mirrors([&a, &b]);
        assert_eq!(s.clients, 2);
        assert_eq!(s.volatile_sent, 15);
        assert_eq!(s.volatile_drops, 2);
        assert_eq!(s.volatile_oversize, 1);
        assert_eq!(s.largest_volatile_bytes, 1100);
        assert_eq!(s.max_datagram_size, Some(1000));
        assert_eq!(s.reliable_heartbeats, 3);
        assert_eq!(s.client_requested, 1);
        assert_eq!(s.peak_write_buffer, 4);
        assert_eq!(s.clients_with_drops, 1);
    }
}
