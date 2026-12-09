//! Check a command brain before you run it on a server:
//!
//!   cargo run -p doors-bot-protocol --example check_brain -- python3 my_brain.py
//!   cargo run -p doors-bot-protocol --example check_brain -- --map maps/arena/Foundry.doors.json node my_brain.ts
//!
//! Plays one session on Courtyard (or `--map`): hello, map, a roster of three
//! fill pawns and a balance pawn, 40 bot periods of think batches with a
//! human and a grey agent in the world, a respawn partway through, shutdown.
//! Prints every reply the server would drop; exits 1 if there are any.

use doors_bot_protocol::conformance::{ConformanceOptions, THINK_BUDGET, run_conformance};
use doors_world::DoorsMap;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--") {
        args.remove(0);
    }
    let mut map_path = None;
    if args.first().is_some_and(|a| a == "--map") {
        if args.len() < 2 {
            eprintln!("--map needs a path");
            return ExitCode::from(2);
        }
        map_path = Some(PathBuf::from(args.remove(1)));
        args.remove(0);
    }
    if args.first().is_some_and(|a| a == "--") {
        args.remove(0);
    }
    if args.is_empty() {
        eprintln!("usage: check_brain [--map <file.doors.json>] [--] <brain command…>");
        return ExitCode::from(2);
    }
    let path = map_path.unwrap_or_else(|| doors_test_assets::map("arena/Courtyard"));
    let map = match std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|text| DoorsMap::from_json_str(&text).map_err(|e| e.to_string()))
    {
        Ok(map) => map,
        Err(e) => {
            eprintln!("could not load {}: {e}", path.display());
            return ExitCode::from(2);
        }
    };

    let report = run_conformance(&args, &map, &ConformanceOptions::default());
    for note in &report.notes {
        println!("note: {note}");
    }
    for failure in &report.failures {
        println!("FAIL: {failure}");
    }
    println!(
        "{}: {} think batches, slowest {:.1} ms (budget {} ms)",
        if report.ok() { "PASS" } else { "FAIL" },
        report.batches,
        report.slowest.as_secs_f64() * 1000.0,
        THINK_BUDGET.as_millis()
    );
    if report.ok() { ExitCode::SUCCESS } else { ExitCode::from(1) }
}
