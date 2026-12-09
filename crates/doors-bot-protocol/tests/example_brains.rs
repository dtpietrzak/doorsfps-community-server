//! The shipped bring-your-own-brain examples (`examples/bots/`) speak
//! protocol v5 to `SubprocessBrain`: handshake, map, bot sync, think batches
//! with every optional field set, and shutdown. Each example must run, so
//! these tests fail (not skip) when its interpreter is missing.

use doors_bot_protocol::{
    BodyKind, BotBrain, BotDefinition, BotRole, BotShardEntry, BotTeam, GlitchVisibility, MoveYaw,
    ObjectiveDirective, PlayerSnapshot, SkillSnapshot, SubprocessBrain, ThinkBatchInput,
    ThinkBatchOutput, ThinkFrame, WeaponInventorySnapshot, WeaponSnapshot,
    decode_response_payload, default_map_revision,
};
use doors_world::{DoorsMap, MapCollision, Vec2, WindowBody};
use std::fs;
use std::path::Path;
use std::sync::Arc;

fn courtyard() -> (String, Arc<MapCollision>) {
    let map_path = doors_test_assets::map("arena/Courtyard");
    let map = DoorsMap::from_json_str(&fs::read_to_string(&map_path).expect("read Courtyard"))
        .expect("parse Courtyard");
    let rev = default_map_revision(&map);
    let parts: Vec<&str> = rev.split(':').collect();
    assert_eq!(parts.len(), 3, "revision must be name:version:fnv1a32");
    assert_eq!(parts[0], map.name);
    assert_eq!(parts[2].len(), 8);
    (rev, Arc::new(MapCollision::new(map, WindowBody::Human)))
}

fn player(id: &str, team: BotTeam, alive: bool, spawned_at: u32, rich: bool) -> PlayerSnapshot {
    PlayerSnapshot {
        id: id.into(),
        kind: BodyKind::Bot,
        team,
        alive,
        crouch: false,
        on_ground: true,
        health: if alive { 100.0 } else { 0.0 },
        score: 3,
        spawned_at_tick: spawned_at,
        x: 0.0,
        y: 1.5,
        z: -10.0,
        velocity_x: 0.5,
        velocity_y: 0.0,
        velocity_z: -0.25,
        yaw: 0.1,
        pitch: -0.05,
        sprint_stamina: Some(0.75),
        move_yaw: if rich { MoveYaw::Value(1.25) } else { MoveYaw::Null },
        match_player: Some(true),
        unlimited_ammo: rich.then_some(false),
        weapons: rich.then(|| {
            vec![
                WeaponInventorySnapshot { id: 0, ammo_in_magazine: 12, spare_clips: 2 },
                WeaponInventorySnapshot { id: 2, ammo_in_magazine: 5, spare_clips: 1 },
            ]
        }),
        glitch_state: rich.then_some(GlitchVisibility::Revealed),
        objective_directive: rich.then_some(ObjectiveDirective::Capture),
        weapon: WeaponSnapshot {
            id: 0,
            ammo_in_magazine: 12,
            spare_clips: 2,
            reloading: rich,
            last_shot_tick: 7.0,
        },
        skills: if rich {
            vec![
                SkillSnapshot {
                    id: "teleport".into(),
                    equipped: true,
                    charge: 0.5,
                    active_until_tick: Some(40),
                    can_activate: Some(true),
                },
                SkillSnapshot {
                    id: "overshield".into(),
                    equipped: false,
                    charge: 1.0,
                    active_until_tick: None,
                    can_activate: None,
                },
            ]
        } else {
            Vec::new()
        },
    }
}

/// One think batch. `rich` sets every optional player and frame field, so a
/// brain that skips one wrongly misreads the pawn list that follows.
fn batch(rev: &str, tick: u32, spawned_at: u32, rich: bool) -> ThinkBatchInput {
    ThinkBatchInput {
        frame: ThinkFrame {
            tick,
            sim_delta: 1.0 / 60.0,
            map_revision: rev.into(),
            doors_open: true,
            door_change_tick: Some(1800),
            team_score_a: 1,
            team_score_b: 2,
            players: vec![
                player("bot:ex-1", BotTeam::A, true, spawned_at, rich),
                player("bot:ex-2", BotTeam::B, false, 1, rich),
            ],
            match_over: false,
            open_sliding_door_ids: rich.then(|| vec!["door-1".into(), "door-2".into()]),
            zombie_lure: rich.then_some(Vec2 { x: 4.0, z: -3.0 }),
            combat_delay_ms_a: rich.then_some(120.0),
            combat_delay_ms_b: rich.then_some(80.0),
            door_push_a: rich.then_some(0.25),
            door_push_b: None,
        },
        apply_tick: tick + 6,
        bots: vec![
            BotShardEntry { bot_id: "bot:ex-1".into(), spawned_at_tick: spawned_at },
            BotShardEntry { bot_id: "bot:ex-2".into(), spawned_at_tick: 1 },
        ],
    }
}

/// Runs one example through a whole session; returns its live pawn's yaws.
fn converse(program: &str, args: &[&str], engine_version: &str) -> Vec<f64> {
    let (rev, collision) = courtyard();
    let mut brain = SubprocessBrain::spawn(program, args, "doors-engine-test")
        .unwrap_or_else(|e| panic!("spawn {program} {args:?} (is {program} installed?): {e}"));
    assert_eq!(brain.engine_version(), engine_version);

    brain.load_map(&rev, Arc::clone(&collision));
    assert!(brain.is_alive(), "load_map must receive accepted ack");
    brain.synchronize_bots(&[
        BotDefinition {
            id: "bot:ex-1".into(),
            role: BotRole::Fill,
            profile: "fill".into(),
            random_seed: 1234,
            profile_data: None,
        },
        BotDefinition {
            id: "bot:ex-2".into(),
            role: BotRole::Fill,
            profile: "fill".into(),
            random_seed: 99,
            profile_data: Some("opaque".into()),
        },
    ]);
    assert!(brain.is_alive(), "synchronize_bots must receive accepted ack");

    let mut yaws = Vec::new();
    for step in 0..6u32 {
        let tick = 12 + step * 3;
        let spawned_at = if step >= 3 { 20 } else { 1 };
        let rich = step % 2 == 1;
        let output: ThinkBatchOutput = brain
            .think_batch(&batch(&rev, tick, spawned_at, rich))
            .unwrap_or_else(|| panic!("{engine_version}: no valid batch at tick {tick} (rich {rich})"));
        assert_eq!(output.tick, tick);
        assert_eq!(output.apply_tick, tick + 6, "{engine_version}: misread apply tick (rich {rich})");
        assert_eq!(output.map_revision, rev);
        assert_eq!(output.decisions.len(), 2);
        let live = &output.decisions[0];
        assert_eq!(live.bot_id, "bot:ex-1");
        assert_eq!(live.spawned_at_tick, spawned_at);
        let inp = live.action.as_ref().and_then(|a| a.input).expect("live pawn gets input");
        assert!(inp.forward, "{engine_version} must hold forward");
        assert!(inp.yaw.abs() > 3.0, "expected yaw near ±PI, got {}", inp.yaw);
        yaws.push(inp.yaw);
        assert_eq!(output.decisions[1].bot_id, "bot:ex-2", "decisions answer in request order");
    }

    brain.shutdown();
    assert!(brain.shutdown_acked(), "shutdown must be acknowledged");
    yaws
}

fn path_str(p: &Path) -> &str {
    p.to_str().expect("utf8 path")
}

#[test]
fn python_example_brain_plays_protocol_v5() {
    let py = doors_test_assets::walk_to_door_py();
    converse("python3", &[path_str(&py)], "walk-to-door.py");
}

#[test]
fn typescript_example_brain_plays_protocol_v5_on_node_and_deno() {
    let ts = doors_test_assets::walk_to_door_ts();
    let node = converse("node", &[path_str(&ts)], "walk-to-door.ts");
    let deno = converse("deno", &["run", "--quiet", path_str(&ts)], "walk-to-door.ts");
    assert_eq!(node, deno, "same script, same decisions");
    let py = converse("python3", &[path_str(&doors_test_assets::walk_to_door_py())], "walk-to-door.py");
    assert_eq!(node, py, "both examples steer at the same door");
}

#[test]
fn decoder_rejects_hostile_count_and_trailing_bytes() {
    // RESPONSE_THINK_BATCH with count = u32::MAX on a short payload must fail immediately.
    let mut hostile = vec![0x42, 0x50, 1, 83, 1, 0, 0, 0];
    hostile.extend_from_slice(&12u32.to_le_bytes());
    hostile.extend_from_slice(&21u32.to_le_bytes());
    hostile.extend_from_slice(&0u16.to_le_bytes()); // empty revision
    hostile.extend_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_response_payload(&hostile).is_none());

    // RESPONSE_ACKNOWLEDGEMENT with extra trailing byte must fail.
    let trailing = vec![0x42, 0x50, 1, 82, 1, 0, 0, 0, 1, 0xFF];
    assert!(decode_response_payload(&trailing).is_none());

    // Valid RESPONSE_ACKNOWLEDGEMENT without trailing bytes succeeds.
    let valid = vec![0x42, 0x50, 1, 82, 1, 0, 0, 0, 1];
    assert!(decode_response_payload(&valid).is_some());
}

// ── conformance check (docs/bot-protocol.md "Check your brain") ────────────

fn check(command: &[&str]) -> doors_bot_protocol::conformance::ConformanceReport {
    let map = DoorsMap::from_json_str(&doors_test_assets::map_json("arena/Courtyard")).unwrap();
    let command: Vec<String> = command.iter().map(|s| (*s).to_owned()).collect();
    doors_bot_protocol::conformance::run_conformance(&command, &map, &Default::default())
}

#[test]
fn shipped_examples_pass_the_conformance_check() {
    let py = doors_test_assets::walk_to_door_py();
    let ts = doors_test_assets::walk_to_door_ts();
    for command in [vec!["python3", path_str(&py)], vec!["node", path_str(&ts)]] {
        let report = check(&command);
        assert!(report.ok(), "{command:?}: {:?}", report.failures);
        assert_eq!(report.batches, 120);
    }
}

/// A tiny Python brain: answers hello with `version`, acknowledges map and
/// sync, and answers each think with `decisions` (a Python expression over
/// `pawns`, the requested `(id, spawned_at)` list).
fn broken_brain(version: u16, decisions: &str) -> Vec<String> {
    probe_brain(version, decisions, 0.0)
}

/// [`broken_brain`], sleeping `first_think_delay` seconds before its first
/// think reply.
fn probe_brain(version: u16, decisions: &str, first_think_delay: f64) -> Vec<String> {
    let script = format!(
        r#"
import struct, sys, time
delay = {first_think_delay}
i, o = sys.stdin.buffer, sys.stdout.buffer
def frame(kind, rid, body):
    p = b"BP\x01" + bytes([kind]) + struct.pack("<I", rid) + body
    o.write(struct.pack("<I", len(p)) + p); o.flush()
def s(t):
    b = t.encode(); return struct.pack("<H", len(b)) + b
while True:
    n = i.read(4)
    if len(n) < 4: break
    p = i.read(struct.unpack("<I", n)[0]); kind = p[3]; rid = struct.unpack_from("<I", p, 4)[0]
    if kind == 17: frame(81, rid, struct.pack("<H", {version}) + s("broken"))
    elif kind in (18, 19, 21): frame(82, rid, b"\x01")
    elif kind == 20:
        b = p[8:]; tick = struct.unpack_from("<I", b, 0)[0]
        rl = struct.unpack_from("<H", b, 12)[0]; rev = b[14:14 + rl].decode()
        # The batch ends with applyTick, count, then (u16 len, id, u32) per pawn.
        # The checker's pawns are bot1..bot3 and bot, so walk back from the end.
        at = len(b)
        pawns = []
        while True:
            for pid in ("bot1", "bot2", "bot3", "bot"):
                e = s(pid)
                st = at - 4 - len(e)
                if st >= 0 and b[st:st + len(e)] == e:
                    pawns.insert(0, (pid, struct.unpack_from("<I", b, at - 4)[0])); at = st; break
            else: break
        apply_tick = struct.unpack_from("<I", b, at - 8)[0]
        out = struct.pack("<II", tick, apply_tick) + s(rev)
        ds = {decisions}
        out += struct.pack("<I", len(ds))
        for pid, sp in ds: out += s(pid) + struct.pack("<I", sp) + b"\x00"
        time.sleep(delay); delay = 0
        frame(83, rid, out)
"#
    );
    vec!["python3".into(), "-c".into(), script]
}

#[test]
fn conformance_check_reports_what_the_server_would_drop() {
    let run = |cmd: Vec<String>| {
        let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
        check(&refs)
    };

    let good = run(broken_brain(5, "pawns"));
    assert!(good.ok(), "the probe itself must be valid: {:?}", good.failures);

    let wrong_version = run(broken_brain(4, "pawns"));
    assert!(wrong_version.failures.iter().any(|f| f.contains("brain speaks 4")), "{:?}", wrong_version.failures);

    let stale_spawn = run(broken_brain(5, "[(p, 10) for p, _ in pawns]"));
    assert!(
        stale_spawn.failures.iter().any(|f| f.contains("bot2 spawnedAtTick 10")),
        "a remembered spawnedAtTick after the respawn is caught: {:?}",
        stale_spawn.failures
    );

    let missing = run(broken_brain(5, "pawns[:-1]"));
    assert!(missing.failures.iter().any(|f| f.contains("decisions for")), "{:?}", missing.failures);

    let reordered = run(broken_brain(5, "pawns[::-1]"));
    assert!(reordered.failures.iter().any(|f| f.contains("expected")), "{:?}", reordered.failures);

    let gone = check(&["python3", "-c", "import sys; sys.stdin.buffer.read(4)"]);
    assert!(gone.failures.iter().any(|f| f.contains("hello: brain exited")), "{:?}", gone.failures);
}

#[test]
fn a_late_think_reply_drops_that_batch_and_keeps_the_brain() {
    let (rev, collision) = courtyard();
    let cmd = probe_brain(5, "pawns", 0.3);
    let args: Vec<&str> = cmd[1..].iter().map(String::as_str).collect();
    let mut brain = SubprocessBrain::spawn(&cmd[0], &args, "late-test").expect("spawn probe");
    brain.load_map(&rev, collision);
    brain.synchronize_bots(&[BotDefinition {
        id: "bot1".into(),
        role: BotRole::Fill,
        profile: "community".into(),
        random_seed: 1,
        profile_data: None,
    }]);
    let input = |tick: u32| {
        let mut b = batch(&rev, tick, 1, false);
        b.bots = vec![BotShardEntry { bot_id: "bot1".into(), spawned_at_tick: 1 }];
        b
    };
    assert!(brain.think_batch(&input(12)).is_none(), "300 ms is past the 100 ms deadline");
    assert!(brain.is_alive(), "one late reply must not restart the brain");
    // A few bot periods later the next think skips the late reply to tick 12
    // and gets its own.
    std::thread::sleep(std::time::Duration::from_millis(250));
    let out = brain.think_batch(&input(15)).expect("next think answers");
    assert_eq!(out.tick, 15);
    let out = brain.think_batch(&input(18)).expect("and the one after");
    assert_eq!(out.tick, 18);
    brain.shutdown();
    assert!(brain.shutdown_acked());
}
