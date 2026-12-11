//! Public built-in in-process bot brain for community servers (zero private deps, zero IPC).

pub mod brain;
pub mod combat;
pub mod combat_delay;
pub mod config;
pub mod hooks;
pub mod nav;
pub mod player;
pub mod rng;
pub mod state;
pub mod thoughts;
pub mod view;
pub mod zombie_brain;
pub mod zombie_window;

pub mod engine;

pub use engine::BuiltinBotBrain;
