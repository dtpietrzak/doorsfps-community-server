//! Replays TS-recorded Protocol v5 bot-think traces (see
//! `engine/tests/bot_think_parity.ts`) through `BuiltinBotBrain` and diffs
//! every decision against the TS engine's recorded response.
//!
//! Usage: cargo run --release -p doors-bot-builtin --example bot_think_replay -- <trace.bin>...
//! Env: `BOT_PARITY_MAX_REPORT` (default 8) divergent decisions printed per trace.

#[path = "support/replay_core.rs"]
mod replay_core;

use doors_bot_builtin::BuiltinBotBrain;
use std::process::ExitCode;

fn main() -> ExitCode {
    replay_core::run_main(&|| Box::new(BuiltinBotBrain::new()))
}
