//! Shared trace replay for `bot_think_replay` (builtin) and
//! `official_think_replay` (the official build). Included with `#[path]`.

use doors_bot_protocol::{
    BotBrain, BotDecision, PipelineRequest, PipelineResponse, ReadyAction,
    decode_request_payload, decode_response_payload,
};
use doors_world::{MapCollision, WindowBody};
use std::process::ExitCode;
use std::sync::Arc;

fn frames(bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 4 <= bytes.len() {
        let len = u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
            as usize;
        let end = at + 4 + len;
        assert!(end <= bytes.len(), "truncated trace frame at byte {at}");
        out.push(&bytes[at + 4..end]);
        at = end;
    }
    assert_eq!(at, bytes.len(), "trailing bytes in trace");
    out
}

/// Field-level diff of two actions; empty when identical (floats bit-exact).
fn diff_action(ts: Option<&ReadyAction>, rs: Option<&ReadyAction>) -> Vec<String> {
    let mut out = Vec::new();
    match (ts, rs) {
        (None, None) => {}
        (Some(_), None) => out.push("action: ts=Some rust=None".into()),
        (None, Some(_)) => out.push("action: ts=None rust=Some".into()),
        (Some(a), Some(b)) => {
            match (&a.input, &b.input) {
                (Some(x), Some(y)) => {
                    let keys = |i: &doors_bot_protocol::BotInputIntent| {
                        format!(
                            "{}{}{}{}{}{}{}",
                            if i.forward { "W" } else { "-" },
                            if i.left { "A" } else { "-" },
                            if i.backward { "S" } else { "-" },
                            if i.right { "D" } else { "-" },
                            if i.jump { "J" } else { "-" },
                            if i.sprint { "R" } else { "-" },
                            if i.crouch { "C" } else { "-" },
                        )
                    };
                    if keys(x) != keys(y) {
                        out.push(format!("keys: ts={} rust={}", keys(x), keys(y)));
                    }
                    if x.yaw.to_bits() != y.yaw.to_bits() {
                        out.push(format!("yaw: ts={:?} rust={:?}", x.yaw, y.yaw));
                    }
                    if x.pitch.to_bits() != y.pitch.to_bits() {
                        out.push(format!("pitch: ts={:?} rust={:?}", x.pitch, y.pitch));
                    }
                }
                (x, y) if x.is_some() != y.is_some() => out.push(format!(
                    "input: ts={} rust={}",
                    x.is_some(),
                    y.is_some()
                )),
                _ => {}
            }
            if a.look_samples.len() != b.look_samples.len() {
                out.push(format!(
                    "look_samples.len: ts={} rust={}",
                    a.look_samples.len(),
                    b.look_samples.len()
                ));
            } else if let Some(i) = a.look_samples.iter().zip(&b.look_samples).position(|(x, y)| {
                x.yaw.to_bits() != y.yaw.to_bits() || x.pitch.to_bits() != y.pitch.to_bits()
            }) {
                out.push(format!(
                    "look_samples[{i}]: ts={:?} rust={:?}",
                    a.look_samples[i], b.look_samples[i]
                ));
            }
            if a.shoot != b.shoot {
                out.push(format!("shoot: ts={:?} rust={:?}", a.shoot, b.shoot));
            }
            if a.melee != b.melee {
                out.push(format!("melee: ts={} rust={}", a.melee, b.melee));
            }
            if a.reload != b.reload {
                out.push(format!("reload: ts={:?} rust={:?}", a.reload, b.reload));
            }
            if a.weapon != b.weapon {
                out.push(format!("weapon: ts={:?} rust={:?}", a.weapon, b.weapon));
            }
            if a.ability != b.ability {
                out.push(format!("ability: ts={:?} rust={:?}", a.ability, b.ability));
            }
        }
    }
    out
}

#[derive(Default)]
struct Stats {
    decisions: u64,
    divergent: u64,
    reported: usize,
    first_tick: Option<u32>,
    /// Coverage of the expected (TS) decisions: moving, shooting, melee,
    /// jumps, crouches, ability activations.
    moving: u64,
    shooting: u64,
    melee: u64,
    jump: u64,
    crouch: u64,
    ability: u64,
}

fn replay(path: &str, max_report: usize, brain: &mut dyn BotBrain) -> Stats {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    let frames = frames(&bytes);
    let mut stats = Stats::default();
    let mut i = 0;
    while i < frames.len() {
        let req = decode_request_payload(frames[i])
            .unwrap_or_else(|| panic!("{path}: frame {i} is not a decodable request"));
        i += 1;
        match req {
            PipelineRequest::LoadMap { revision, map, .. } => {
                let body = if map.is_zombots() {
                    WindowBody::Zombie
                } else {
                    WindowBody::Human
                };
                brain.load_map(&revision, Arc::new(MapCollision::new(*map, body)));
            }
            PipelineRequest::SynchronizeBots { bots, .. } => brain.synchronize_bots(&bots),
            PipelineRequest::ThinkBatch { input, .. } => {
                let expected = match decode_response_payload(frames[i]) {
                    Some(PipelineResponse::ThinkBatch { output, .. }) => output,
                    other => panic!("{path}: frame {i} expected think response, got {other:?}"),
                };
                i += 1;
                let got = brain.think_batch(&input);
                let got_decisions: &[BotDecision] =
                    got.as_ref().map_or(&[], |o| o.decisions.as_slice());
                for exp in &expected.decisions {
                    stats.decisions += 1;
                    if let Some(a) = exp.action.as_ref() {
                        stats.moving += u64::from(a.input.as_ref().is_some_and(|i| i.forward || i.backward || i.left || i.right));
                        stats.shooting += u64::from(a.shoot == Some(true));
                        stats.melee += u64::from(a.melee);
                        stats.jump += u64::from(a.input.as_ref().is_some_and(|i| i.jump));
                        stats.crouch += u64::from(a.input.as_ref().is_some_and(|i| i.crouch));
                        stats.ability += u64::from(a.ability.is_some());
                    }
                    let mine = got_decisions.iter().find(|d| d.bot_id == exp.bot_id);
                    let diffs = match mine {
                        None => vec!["decision missing".to_owned()],
                        Some(m) => diff_action(exp.action.as_ref(), m.action.as_ref()),
                    };
                    if diffs.is_empty() {
                        continue;
                    }
                    stats.divergent += 1;
                    stats.first_tick.get_or_insert(input.frame.tick);
                    if stats.reported < max_report {
                        stats.reported += 1;
                        println!(
                            "  tick {} bot {}: {}",
                            input.frame.tick,
                            exp.bot_id,
                            diffs.join("; ")
                        );
                    }
                }
            }
            PipelineRequest::Hello { .. } | PipelineRequest::Shutdown { .. } => {}
        }
    }
    stats
}

/// Replays every trace path in argv through a fresh brain from `make`.
pub fn run_main(make: &dyn Fn() -> Box<dyn BotBrain>) -> ExitCode {
    let max_report = std::env::var("BOT_PARITY_MAX_REPORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        eprintln!("usage: bot_think_replay <trace.bin>...");
        return ExitCode::from(2);
    }
    let require_ability = std::env::var("BOT_PARITY_REQUIRE_ABILITY").ok().as_deref() == Some("1");
    let mut ability_total = 0u64;
    let mut failed = false;
    for path in &paths {
        println!("{path}");
        let mut brain = make();
        let s = replay(path, max_report, brain.as_mut());
        let pct = if s.decisions == 0 {
            0.0
        } else {
            100.0 * (s.decisions - s.divergent) as f64 / s.decisions as f64
        };
        println!(
            "  {} / {} decisions identical ({pct:.2}%){}",
            s.decisions - s.divergent,
            s.decisions,
            s.first_tick
                .map(|t| format!(", first divergence at tick {t}"))
                .unwrap_or_default()
        );
        println!(
            "  coverage: {} moving, {} shooting, {} melee, {} jump, {} crouch, {} ability",
            s.moving, s.shooting, s.melee, s.jump, s.crouch, s.ability
        );
        ability_total += s.ability;
        failed |= s.divergent > 0 || s.decisions == 0;
    }
    if require_ability && ability_total == 0 {
        eprintln!("BOT_PARITY_REQUIRE_ABILITY: no ability activations in the expected decisions");
        failed = true;
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
