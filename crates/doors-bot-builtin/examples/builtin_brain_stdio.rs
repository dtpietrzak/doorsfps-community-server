//! `BuiltinBotBrain` as a Protocol v5 command brain on stdin/stdout, e.g.
//! `cargo run -p doors-bot-protocol --example check_brain -- <this binary>`.

use doors_bot_builtin::BuiltinBotBrain;

fn main() -> std::io::Result<()> {
    doors_bot_protocol::serve_stdio(&mut BuiltinBotBrain::new())
}
