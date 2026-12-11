//! Standalone community & multi-room game server crate:
//! 60 Hz `RunningRoom`, off-thread `BotWorkerHandle`, `JoinVerifier` (open + Ed25519),
//! raw binary WebSocket (`axum`), and HTTP/3 WebTransport (`wtransport`).

pub mod admin;
pub mod auth;
pub mod authority;
mod bot_aim_assist;
pub mod bot_apply;
mod bot_fill;
pub mod bot_worker;
pub mod community;
pub mod brain_router;
pub mod config;
pub mod arena_log;
pub mod dynamic_arena;
pub mod heatmaps;
pub mod lifecycle;
pub mod host_channel;
pub mod host_metrics;
pub mod maps;
pub mod match_reports;
pub mod net_server;
pub mod pose_stream;
pub mod profile;
pub mod raid;
pub mod release_lock;
pub mod replay;
pub mod room;
pub mod room_rules;
pub mod seat_acks;
pub mod tick_timing;
pub mod tls;
pub mod zombots;

pub use auth::*;
pub use authority::*;
pub use bot_worker::*;
pub use config::*;
pub use doors_sim;
pub use heatmaps::*;
pub use host_metrics::*;
pub use match_reports::*;
pub use net_server::*;
pub use pose_stream::*;
pub use release_lock::*;
pub use room::*;
pub use room_rules::{AFK_KICK_MS, AFK_TIMEOUT_MS, MATCH_RESTART_SECONDS, RoomMap};
