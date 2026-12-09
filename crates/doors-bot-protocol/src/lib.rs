//! Protocol v5 bot-think wire contract, `BotBrain` trait, and `SubprocessBrain` (stdin/stdout).

pub mod conformance;
pub mod model;
pub mod serve;
pub mod subprocess;
pub mod wire;

pub use model::*;
pub use serve::*;
pub use subprocess::*;
pub use wire::*;
