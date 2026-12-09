//! Cross-language wire codec conformance helper.
//!
//! Subcommands:
//!   emit-server    — encodes golden server->client packets from a scripted PlayerManager
//!                    and prints JSON `[{ "name": "...", "hex": "..." }, ...]` to stdout.
//!   verify-client  — reads JSON `[{ "name": "...", "hex": "..." }, ...]` from stdin
//!                    (encoded by TypeScript `encodeGamePacket`), decodes each with
//!                    `doors-net`, asserts zero trailing bytes, and prints decoded JSON.

use doors_net::{
    AdminCommandResultPayload, ByteReader, ByteWriter, GameOverPayload, GameOverPlayerStat,
    GameOverWinner, MapChangePayload, MapVoteOption, MapVoteStatePayload, MatchKind, MatchPhase,
    MatchProgressionPayload, MatchStartPayload, NetOpcode, PingNetTelemetry, PingPayload,
    PingSrvTelemetry, RaidHudPayload, RebalanceVoteStatePayload, ScorePayload, SnapshotTransport,
    SnapshotTransportKind, ZombotsDoorPaid, ZombotsFeedEvent, ZombotsHudPayload, ZombotsHudPlayer,
    ZombotsHudRevive, ZombotsPhase, ZombotsPointReason, ZombotsRackWeapon,
    TeamChangeReason, WelcomePayload, WireCombatOutcome, WireDamage, WireDeath, WireHitZone,
    WireShot, WireShotPellet, WireTeam, XpMode, decode_ability, decode_admin_command, decode_aim,
    decode_change_team, decode_input, decode_input_dg, decode_map_vote, decode_pong, decode_skill_loadout,
    decode_team_rebalance_vote, encode_admin_command_result, encode_auto_team_rebalance_cancel,
    encode_auto_team_rebalance_notice, encode_bot_heatmap_tracking, encode_change_team_result,
    encode_combat_burst,
    encode_game_over_packet, encode_kicked, encode_map_change, encode_map_vote_state,
    encode_zombots_state,
    encode_match_progression, encode_match_start, encode_match_voided, encode_ping,
    encode_player_connection_issue,
    encode_player_connection_restored, encode_player_joined, encode_player_left,
    encode_player_respawned, encode_prematch_state, encode_score, encode_session_replaced,
    encode_snapshot_with_transport, encode_team_changed, encode_team_rebalance_vote_result,
    encode_team_rebalance_vote_state, encode_welcome_packet, read_header,
};
use doors_server::room::{
    RoomConfig, WirePlayerMode, build_shared_snapshot, encode_welcome, player_to_wire,
};
use doors_sim::{EntityRole, PlayerManager, Team};
use doors_world::{MapCollision, WindowBody};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;
use std::sync::Arc;

#[derive(Serialize, Deserialize)]
struct PacketFixture {
    name: String,
    hex: String,
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn from_hex(hex: &str) -> Vec<u8> {
    assert!(hex.len().is_multiple_of(2), "odd hex length");
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16).expect("valid hex");
        let lo = (bytes[i + 1] as char).to_digit(16).expect("valid hex");
        out.push(((hi << 4) | lo) as u8);
    }
    out
}

fn load_courtyard() -> Arc<MapCollision> {
    let path = doors_test_assets::map("arena/Courtyard");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    let map: doors_world::DoorsMap =
        serde_json::from_str(&raw).expect("parse Courtyard.doors.json");
    Arc::new(MapCollision::new(map, WindowBody::Human))
}

fn emit_server() {
    let collision = load_courtyard();
    let mut pm = PlayerManager::new(collision, 42);
    let tick = 120u32;

    {
        let p1 = pm
            .add_player(
                "p1".to_owned(),
                "Alice".to_owned(),
                Team::A,
                EntityRole::Human,
                tick,
            )
            .expect("add p1");
        p1.move_state.x = 1.25;
        p1.move_state.y = 0.0;
        p1.move_state.z = -3.5;
        p1.yaw = 0.75;
        p1.pitch = -0.125;
        p1.health = 85.0;
        p1.score = 2;
        p1.kills = 4;
        p1.deaths = 1;
        p1.last_processed_input_seq = 77;
        // Join-token look through the same normalizer as live joins.
        let claims = serde_json::json!({
            "head": 3, "visor": 2, "shoulder": 1, "body": 7, "leg": 4,
            "hue": 0.6, "gunHue": -1, "bulletHue": 2, "nameHue": -0.5,
            "crosshairColor": 200 | (60 << 9) | (90 << 16),
            "pistol": 1, "rifle": 2, "shotgun": 3, "scope": 4, "crosshair": 2
        });
        doors_server::profile::apply_profile(
            p1,
            &doors_server::profile::profile_from_claims(claims.as_object().unwrap()),
        );
        p1.applied_sequence = 77;
        p1.input_hold_ticks = 2;
        p1.velocity_x = 3.25;
        p1.move_state.velocity_y = 1.5;
        p1.velocity_z = -2.0;
        p1.move_state.crouch = true;
        p1.move_state.crouch_held_ticks = 9;
        p1.move_state.sprint_stamina = 4.25;
        p1.hit_slow_stacks = 2;
        p1.hit_slow_ends_at_tick = tick + 30;
        p1.overshield = 25.0;
        p1.bounty = true;
        p1.xp = 12345;
        p1.mms_rank_id = Some("vanguard".to_owned());
        p1.founder_badge = true;
        p1.ping_ms = 42.0;
        p1.skill_loadout = Some(vec![
            Some("quick".to_owned()),
            None,
            Some("teleport".to_owned()),
        ]);
        p1.ammo[usize::from(p1.active_weapon)].in_mag = 5;
        p1.start_reload(tick);
    }

    {
        let b1 = pm
            .add_player(
                "bot-1".to_owned(),
                "Bot 1".to_owned(),
                Team::B,
                EntityRole::Bot,
                tick,
            )
            .expect("add bot-1");
        b1.move_state.x = -4.0;
        b1.move_state.y = 0.0;
        b1.move_state.z = 5.5;
        b1.yaw = -1.2;
        b1.pitch = 0.05;
        b1.health = 100.0;
        b1.bot_dec = 0x1234;
    }

    pm.score_a = 3;
    pm.score_b = 1;
    pm.door_change_tick = 60;
    pm.match_end_tick = 54_000;

    let config = RoomConfig {
        room_id: "r1".to_owned(),
        server_name: "Doors Rust Dev".to_owned(),
        mode_id: "easy".to_owned(),
        map_revision: "courtyard-v1".to_owned(),
        max_humans: 8,
        autofill_bots: 1,
        match_duration_seconds: 450,
        map_rotation: Vec::new(),
        map_catalog: Vec::new(),
        intermission_seconds: 0,
        match_seed: 42,
        bot_difficulty: Default::default(),
        raid_catalog: Default::default(),
        join_password: None,
        no_bots_on_empty_server: false,
        authority_server_id: None,
    };

    let life = doors_server::Lifecycle::new(&config, &pm.collision, "courtyard-v1");
    let welcome = encode_welcome(&pm, &config, &life, "p1", tick).expect("encode_welcome");

    // Intermission join: Welcome carries the GameOver trailer with a live map
    // vote across a two-map catalog, plus the rebalance-vote trailer.
    let intermission_welcome = {
        let mut cfg = config.clone();
        cfg.map_catalog = vec![
            doors_server::RoomMap {
                name: "Courtyard".to_owned(),
                revision: "courtyard-v1".to_owned(),
                collision: Arc::clone(&pm.collision),
            },
            doors_server::RoomMap {
                name: "Crossroads".to_owned(),
                revision: "crossroads-v1".to_owned(),
                collision: Arc::clone(&pm.collision),
            },
        ];
        let mut life = doors_server::Lifecycle::new(&cfg, &pm.collision, "courtyard-v1");
        life.restart_at_tick = Some(tick + 25 * 60);
        life.game_over_winner = doors_net::GameOverWinner::A;
        life.map_votes
            .insert("p1".to_owned(), "Crossroads".to_owned());
        pm.match_over = true;
        let bytes = encode_welcome(&pm, &cfg, &life, "p1", tick).expect("intermission welcome");
        pm.match_over = false;
        bytes
    };
    let shared_snap = build_shared_snapshot(&pm, tick, Some(MatchPhase::Live));
    // A grey agent on a motion row carries its name + dome look (TS
    // `toSnapshot` adds `snapshotLook` for agents in every mode).
    let agent_snapshot = {
        let a = pm
            .add_player(
                "agent:1-00000001".to_owned(),
                "agent1".to_owned(),
                Team::A,
                EntityRole::Agent,
                tick,
            )
            .expect("add agent");
        a.equipment = doors_sim::agent_player_equipment();
        a.unlimited_ammo = true;
        let snap = build_shared_snapshot(&pm, tick, Some(MatchPhase::Live));
        let mut w = ByteWriter::with_capacity(512);
        encode_snapshot_with_transport(&mut w, &snap, None);
        pm.remove_player("agent:1-00000001");
        w.into_vec()
    };
    let mut snap_writer = ByteWriter::with_capacity(512);
    encode_snapshot_with_transport(
        &mut snap_writer,
        &shared_snap,
        Some(SnapshotTransport {
            emit_seq: 17,
            emit_at_ms: 1234.5,
            kind: SnapshotTransportKind::Volatile,
        }),
    );
    let mut hb_writer = ByteWriter::with_capacity(512);
    encode_snapshot_with_transport(
        &mut hb_writer,
        &shared_snap,
        Some(SnapshotTransport {
            emit_seq: 18,
            emit_at_ms: 1450.25,
            kind: SnapshotTransportKind::Heartbeat,
        }),
    );

    let p1_full = player_to_wire(
        pm.get_player("p1").unwrap(),
        tick,
        WirePlayerMode::Full,
        &pm.collision.map,
    );
    let b1_full = player_to_wire(
        pm.get_player("bot-1").unwrap(),
        tick,
        WirePlayerMode::Full,
        &pm.collision.map,
    );

    let mut combat_w = ByteWriter::with_capacity(256);
    encode_combat_burst(
        &mut combat_w,
        &[WireCombatOutcome {
            shot: WireShot {
                shooter_id: "p1".to_owned(),
                origin: [1.0, 1.5, -2.0],
                direction: [0.0, 0.0, 1.0],
                weapon: 2,
                hit_id: Some("bot-1".to_owned()),
                hit_zone: Some(WireHitZone::Head),
                hit_point: Some([1.0, 1.6, 4.0]),
                melee: false,
                pellets: vec![WireShotPellet {
                    direction: [0.0, 0.0, 1.0],
                    hit_id: Some("bot-1".to_owned()),
                    hit_zone: Some(WireHitZone::Head),
                    hit_point: Some([1.0, 1.6, 4.0]),
                }],
            },
            damages: vec![WireDamage {
                target_id: "bot-1".to_owned(),
                shooter_id: "p1".to_owned(),
                damage: 45,
                health: 0,
                zone: WireHitZone::Head,
                alive: false,
                critical: true,
                hit_slow_stacks: Some(1),
                hit_slow_ends_at_tick: Some(tick + 30),
            }],
            deaths: vec![WireDeath {
                victim_id: "bot-1".to_owned(),
                killer_id: "p1".to_owned(),
                zone: WireHitZone::Head,
                weapon: 2,
                killer_name: "Alice".to_owned(),
                victim_name: "Bot 1".to_owned(),
                killer_team: WireTeam::A,
                victim_team: WireTeam::B,
                killer_is_agent: false,
                victim_is_agent: false,
            }],
            leech: true,
        }],
    );

    let mut joined_w = ByteWriter::with_capacity(256);
    encode_player_joined(&mut joined_w, &p1_full);

    let mut left_w = ByteWriter::with_capacity(32);
    encode_player_left(&mut left_w, "bot-1");

    let mut conn_issue_w = ByteWriter::with_capacity(32);
    encode_player_connection_issue(&mut conn_issue_w, "p1", 15);

    let mut conn_restored_w = ByteWriter::with_capacity(256);
    encode_player_connection_restored(&mut conn_restored_w, "p1", &p1_full);

    let mut replaced_w = ByteWriter::with_capacity(64);
    encode_session_replaced(
        &mut replaced_w,
        "reconnected",
        "Session replaced by newer tab",
    );

    let mut kicked_w = ByteWriter::with_capacity(64);
    encode_kicked(&mut kicked_w, "afk", "Kicked for inactivity");

    let mut respawned_w = ByteWriter::with_capacity(256);
    encode_player_respawned(&mut respawned_w, &b1_full);

    let mut score_w = ByteWriter::with_capacity(512);
    encode_score(
        &mut score_w,
        &ScorePayload {
            scorer_id: "p1",
            team: WireTeam::A,
            score_a: 4,
            score_b: 1,
            player: &p1_full,
            reset_players: std::slice::from_ref(&b1_full),
        },
    );

    let mut game_over_w = ByteWriter::with_capacity(512);
    encode_game_over_packet(
        &mut game_over_w,
        &GameOverPayload {
            winner: GameOverWinner::A,
            score_a: 5,
            score_b: 1,
            players: vec![GameOverPlayerStat {
                id: "p1".to_owned(),
                name: "Alice".to_owned(),
                team: WireTeam::A,
                score: 3,
                kills: 8,
                deaths: 2,
                alive: true,
                xp: 12345,
                mms_rank_id: Some("vanguard".to_owned()),
                founder_badge: true,
            }],
            restart_in_seconds: 15,
            return_to_menu: false,
            map_vote: Some(MapVoteStatePayload {
                options: vec![
                    MapVoteOption {
                        name: "Courtyard".to_owned(),
                        votes: 2,
                    },
                    MapVoteOption {
                        name: "Crossroads".to_owned(),
                        votes: 1,
                    },
                ],
                voter_count: 3,
            }),
            xp_mode: Some(XpMode::Unranked),
            match_kind: MatchKind::Competitive,
            raid: None,
            zombots: None,
        },
    );

    let mut match_start_w = ByteWriter::with_capacity(512);
    encode_match_start(
        &mut match_start_w,
        &MatchStartPayload {
            doors_open: true,
            door_change_tick: 60,
            match_end_tick: 54_000,
            score_a: 0,
            score_b: 0,
            phase: Some(MatchPhase::Live),
            players: &[p1_full.clone(), b1_full.clone()],
        },
    );

    let mut map_change_w = ByteWriter::with_capacity(2048);
    encode_map_change(
        &mut map_change_w,
        &MapChangePayload {
            doors_open: true,
            door_change_tick: 60,
            match_end_tick: 54_000,
            score_a: 0,
            score_b: 0,
            map: &pm.collision.map,
            players: &[p1_full.clone(), b1_full.clone()],
            ended_as_draw: false,
            previous_scores: Some((5, 2)),
            raid_stage: false,
            prev_map: Some("Courtyard"),
            next_map: Some("Crossroads"),
        },
    );

    let mut ping_w = ByteWriter::with_capacity(128);
    encode_ping(
        &mut ping_w,
        &PingPayload {
            t: 1_700_000_000_000.0,
            srv: Some(PingSrvTelemetry {
                hz: 60,
                avg: 0.12,
                peak: 0.35,
                budget_ms: 16.67,
            }),
            net: Some(PingNetTelemetry {
                v_sent: 100,
                v_drop: 2,
                hb: 1,
                peak_wb: 0,
                h_sent: 200,
                h_drop: 3,
                h_peak_wb: 0,
                h_drop_clients: 1,
                rw_clamp: Some((4, 1, 3, 5)),
            }),
        },
    );

    let mut team_changed_w = ByteWriter::with_capacity(256);
    encode_team_changed(
        &mut team_changed_w,
        "p1",
        WireTeam::B,
        TeamChangeReason::Manual,
        &p1_full,
    );

    let mut change_team_res_w = ByteWriter::with_capacity(32);
    encode_change_team_result(&mut change_team_res_w, false, None, Some("Teams are full"));

    let mut rb_notice_w = ByteWriter::with_capacity(64);
    encode_auto_team_rebalance_notice(
        &mut rb_notice_w,
        5000,
        WireTeam::A,
        WireTeam::B,
        "Moving to Team B in 5s",
    );

    let mut rb_cancel_w = ByteWriter::with_capacity(32);
    encode_auto_team_rebalance_cancel(&mut rb_cancel_w, Some("balanced"));

    let mut rb_vote_res_w = ByteWriter::with_capacity(32);
    encode_team_rebalance_vote_result(&mut rb_vote_res_w, true, true, None);

    let mut rb_vote_state_w = ByteWriter::with_capacity(16);
    encode_team_rebalance_vote_state(
        &mut rb_vote_state_w,
        &RebalanceVoteStatePayload {
            votes: 2,
            needed: 3,
            humans: 5,
            needed_by_balance: true,
            you_voted: true,
        },
    );

    let mut map_vote_w = ByteWriter::with_capacity(64);
    encode_map_vote_state(
        &mut map_vote_w,
        &MapVoteStatePayload {
            options: vec![MapVoteOption {
                name: "Courtyard".to_owned(),
                votes: 3,
            }],
            voter_count: 4,
        },
    );

    let mut admin_res_w = ByteWriter::with_capacity(128);
    encode_admin_command_result(
        &mut admin_res_w,
        &AdminCommandResultPayload {
            ok: false,
            command: Some("kick"),
            message: None,
            error: Some("Not authorized"),
            code: Some("FORBIDDEN"),
            jti: None,
            data_json: None,
        },
    );

    let resync = doors_server::encode_resync(&pm, &config, &life, "p1", tick);
    assert_eq!(resync.len(), 2, "resync = Welcome + full Snapshot");

    // After the bytes above are captured. Unrestricted Quick at tick 120 ends at 270.
    pm.get_player_mut("p1").unwrap().restore_ability_charges();
    assert!(pm.handle_ability("p1", "quick", tick));
    let welcome_quick = encode_welcome(&pm, &config, &life, "p1", tick).expect("welcome quick");
    let quick_shared = build_shared_snapshot(&pm, tick, Some(MatchPhase::Live));
    let mut quick_snap_w = ByteWriter::with_capacity(512);
    encode_snapshot_with_transport(&mut quick_snap_w, &quick_shared, None);

    // After the open-room bytes above are stored. Ranked warm-up on the same
    // roster: one human, doors shut, clock parked at u32::MAX.
    pm.enable_prematch();
    let welcome_prematch =
        encode_welcome(&pm, &config, &life, "p1", tick).expect("welcome prematch");
    let prematch = doors_server::prematch_payload(&pm.prematch_state());
    let mut prematch_w = ByteWriter::with_capacity(128);
    encode_prematch_state(&mut prematch_w, &prematch);
    let mut void_w = ByteWriter::with_capacity(128);
    encode_match_voided(&mut void_w, "p1", "Alice", "Match voided — free to leave");

    let mut prog_w = ByteWriter::with_capacity(200);
    encode_match_progression(
        &mut prog_w,
        &MatchProgressionPayload {
            match_id: Some(42),
            skill_before: 100.0,
            skill_delta: 14.0,
            skill_after: 114.0,
            mmr_before: 1200.0,
            mmr_delta: 14.0,
            mmr_after: 1214.0,
            xp_before: 500.0,
            xp_earned: 125.0,
            xp_after: 625.0,
            coins_before: 50.0,
            coins_earned: 15.0,
            coins_after: 65.0,
            team_skill_pot: 30.0,
            team_share: 10.0,
            door_bonus: 4.0,
            doors: 4.0,
            share_of_pot: 0.5,
            performance_rank: 1.0,
            team_size: 2.0,
        },
    );
    let mut prog_no_id_w = ByteWriter::with_capacity(200);
    encode_match_progression(
        &mut prog_no_id_w,
        &MatchProgressionPayload {
            match_id: None,
            skill_before: 0.0,
            skill_delta: 0.0,
            skill_after: 0.0,
            mmr_before: 0.0,
            mmr_delta: 0.0,
            mmr_after: 0.0,
            xp_before: 10.0,
            xp_earned: 20.0,
            xp_after: 30.0,
            coins_before: 5.0,
            coins_earned: 2.0,
            coins_after: 7.0,
            team_skill_pot: 0.0,
            team_share: 0.0,
            door_bonus: 0.0,
            doors: 0.0,
            share_of_pot: 1.0,
            performance_rank: 1.0,
            team_size: 1.0,
        },
    );

    // New packets only. The bytes above stay the competitive fixtures.
    let raid_hud = RaidHudPayload {
        door: 4,
        goal: 10,
        respawn_ms: 30_000,
        title: "Breezeway".to_owned(),
        map: Some("Crossroads".to_owned()),
        prev_map: Some("Cornfield".to_owned()),
        next_map: Some("Levels".to_owned()),
    };
    let raid_players = [p1_full.clone()];
    let raid_owned: Vec<String> = Vec::new();
    let raid_loadout = [None, None, None, None];
    let mut welcome_raid_w = ByteWriter::with_capacity(2048);
    encode_welcome_packet(
        &mut welcome_raid_w,
        &WelcomePayload {
            id: "p1",
            server_name: "Doors Raid",
            tick_rate: 60,
            snapshot_rate: 20,
            tick,
            doors_open: false,
            door_change_tick: 60,
            match_end_tick: 54_000,
            team: WireTeam::A,
            score_a: 4,
            score_b: 0,
            spawn: &p1_full,
            players: &raid_players,
            map: &pm.collision.map,
            ranked: false,
            spectator: false,
            autofill_bots: None,
            match_kind: MatchKind::Raid,
            game_over: None,
            prematch: None,
            rebalance_vote: None,
            owned_abilities: Some(&raid_owned),
            skill_loadout: Some(&raid_loadout),
            raid: Some(&raid_hud),
            zombots: None,
        },
    );
    let mut map_change_raid_w = ByteWriter::with_capacity(2048);
    encode_map_change(
        &mut map_change_raid_w,
        &MapChangePayload {
            doors_open: false,
            door_change_tick: 60,
            match_end_tick: 54_000,
            score_a: 4,
            score_b: 0,
            map: &pm.collision.map,
            players: &raid_players,
            ended_as_draw: false,
            previous_scores: None,
            raid_stage: true,
            prev_map: Some("Cornfield"),
            next_map: Some("Levels"),
        },
    );
    let mut game_over_raid_w = ByteWriter::with_capacity(512);
    encode_game_over_packet(
        &mut game_over_raid_w,
        &GameOverPayload {
            winner: GameOverWinner::B,
            score_a: 4,
            score_b: 1,
            players: Vec::new(),
            restart_in_seconds: 60,
            return_to_menu: true,
            map_vote: None,
            xp_mode: Some(XpMode::Unranked),
            match_kind: MatchKind::Raid,
            raid: Some(raid_hud),
            zombots: None,
        },
    );

    // Quiet body: players and doors, no feed, no distractor. The reader omits
    // `events`, `distractorUses`, and the distractor end tick.
    let zombots_welcome_hud = ZombotsHudPayload {
        phase: ZombotsPhase::Wave,
        wave: 7,
        zombies_left: 19,
        next_wave_at_tick: 0,
        open_door_ids: vec!["door-1".to_owned(), "door-2".to_owned()],
        door_paid: vec![ZombotsDoorPaid {
            door_id: "door-3".to_owned(),
            paid: 3000,
        }],
        players: zombots_hud_players(),
        revives: zombots_hud_revives(),
        events: Vec::new(),
        distractor_uses: 0,
        distractor_ends_at_tick: 0,
        distractor_rack_id: None,
    };
    let zombots_state_hud = ZombotsHudPayload {
        events: zombots_feed_events(),
        distractor_uses: 2,
        distractor_ends_at_tick: 4800,
        distractor_rack_id: Some("rack-d1".to_owned()),
        ..zombots_welcome_hud.clone()
    };
    let zombots_over_hud = ZombotsHudPayload {
        phase: ZombotsPhase::Over,
        events: vec![ZombotsFeedEvent::RunOver { wave_reached: 7 }],
        ..zombots_welcome_hud.clone()
    };
    let zombots_players = [p1_full.clone()];
    let zombots_owned: Vec<String> = Vec::new();
    let zombots_loadout = [None, None, None, None];
    let mut welcome_zombots_w = ByteWriter::with_capacity(4096);
    encode_welcome_packet(
        &mut welcome_zombots_w,
        &WelcomePayload {
            id: "p1",
            server_name: "Doors Zombots",
            tick_rate: 60,
            snapshot_rate: 20,
            tick,
            doors_open: false,
            door_change_tick: 60,
            match_end_tick: 54_000,
            team: WireTeam::A,
            score_a: 0,
            score_b: 0,
            spawn: &p1_full,
            players: &zombots_players,
            map: &pm.collision.map,
            ranked: false,
            spectator: false,
            autofill_bots: None,
            match_kind: MatchKind::Zombots,
            game_over: None,
            prematch: None,
            rebalance_vote: None,
            owned_abilities: Some(&zombots_owned),
            skill_loadout: Some(&zombots_loadout),
            raid: None,
            zombots: Some(&zombots_welcome_hud),
        },
    );
    let mut zombots_state_w = ByteWriter::with_capacity(1024);
    encode_zombots_state(&mut zombots_state_w, &zombots_state_hud);
    let mut game_over_zombots_w = ByteWriter::with_capacity(1024);
    encode_game_over_packet(
        &mut game_over_zombots_w,
        &GameOverPayload {
            winner: GameOverWinner::B,
            score_a: 0,
            score_b: 0,
            players: Vec::new(),
            restart_in_seconds: 10,
            return_to_menu: true,
            map_vote: None,
            xp_mode: None,
            match_kind: MatchKind::Zombots,
            raid: None,
            zombots: Some(zombots_over_hud),
        },
    );

    let fixtures = vec![
        PacketFixture {
            name: "welcome".to_owned(),
            hex: to_hex(&welcome),
        },
        PacketFixture {
            name: "intermission_welcome".to_owned(),
            hex: to_hex(&intermission_welcome),
        },
        PacketFixture {
            name: "resync_welcome".to_owned(),
            hex: to_hex(&resync[0]),
        },
        PacketFixture {
            name: "resync_full_snapshot".to_owned(),
            hex: to_hex(&resync[1]),
        },
        PacketFixture {
            name: "snapshot".to_owned(),
            hex: to_hex(snap_writer.as_slice()),
        },
        PacketFixture {
            name: "agent_snapshot".to_owned(),
            hex: to_hex(&agent_snapshot),
        },
        PacketFixture {
            name: "snapshot_heartbeat".to_owned(),
            hex: to_hex(hb_writer.as_slice()),
        },
        PacketFixture {
            name: "combat_burst".to_owned(),
            hex: to_hex(combat_w.as_slice()),
        },
        PacketFixture {
            name: "player_joined".to_owned(),
            hex: to_hex(joined_w.as_slice()),
        },
        PacketFixture {
            name: "player_left".to_owned(),
            hex: to_hex(left_w.as_slice()),
        },
        PacketFixture {
            name: "player_connection_issue".to_owned(),
            hex: to_hex(conn_issue_w.as_slice()),
        },
        PacketFixture {
            name: "player_connection_restored".to_owned(),
            hex: to_hex(conn_restored_w.as_slice()),
        },
        PacketFixture {
            name: "session_replaced".to_owned(),
            hex: to_hex(replaced_w.as_slice()),
        },
        PacketFixture {
            name: "kicked".to_owned(),
            hex: to_hex(kicked_w.as_slice()),
        },
        PacketFixture {
            name: "player_respawned".to_owned(),
            hex: to_hex(respawned_w.as_slice()),
        },
        PacketFixture {
            name: "score".to_owned(),
            hex: to_hex(score_w.as_slice()),
        },
        PacketFixture {
            name: "game_over".to_owned(),
            hex: to_hex(game_over_w.as_slice()),
        },
        PacketFixture {
            name: "match_start".to_owned(),
            hex: to_hex(match_start_w.as_slice()),
        },
        PacketFixture {
            name: "map_change".to_owned(),
            hex: to_hex(map_change_w.as_slice()),
        },
        PacketFixture {
            name: "ping".to_owned(),
            hex: to_hex(ping_w.as_slice()),
        },
        PacketFixture {
            name: "team_changed".to_owned(),
            hex: to_hex(team_changed_w.as_slice()),
        },
        PacketFixture {
            name: "change_team_result".to_owned(),
            hex: to_hex(change_team_res_w.as_slice()),
        },
        PacketFixture {
            name: "auto_team_rebalance_notice".to_owned(),
            hex: to_hex(rb_notice_w.as_slice()),
        },
        PacketFixture {
            name: "auto_team_rebalance_cancel".to_owned(),
            hex: to_hex(rb_cancel_w.as_slice()),
        },
        PacketFixture {
            name: "team_rebalance_vote_result".to_owned(),
            hex: to_hex(rb_vote_res_w.as_slice()),
        },
        PacketFixture {
            name: "team_rebalance_vote_state".to_owned(),
            hex: to_hex(rb_vote_state_w.as_slice()),
        },
        PacketFixture {
            name: "map_vote_state".to_owned(),
            hex: to_hex(map_vote_w.as_slice()),
        },
        PacketFixture {
            name: "admin_command_result".to_owned(),
            hex: to_hex(admin_res_w.as_slice()),
        },
        PacketFixture {
            name: "match_progression".to_owned(),
            hex: to_hex(prog_w.as_slice()),
        },
        PacketFixture {
            name: "match_progression_no_id".to_owned(),
            hex: to_hex(prog_no_id_w.as_slice()),
        },
        PacketFixture {
            name: "welcome_quick".to_owned(),
            hex: to_hex(&welcome_quick),
        },
        PacketFixture {
            name: "snapshot_quick".to_owned(),
            hex: to_hex(quick_snap_w.as_slice()),
        },
        PacketFixture {
            name: "welcome_prematch".to_owned(),
            hex: to_hex(&welcome_prematch),
        },
        PacketFixture {
            name: "prematch_state".to_owned(),
            hex: to_hex(prematch_w.as_slice()),
        },
        PacketFixture {
            name: "match_voided".to_owned(),
            hex: to_hex(void_w.as_slice()),
        },
        PacketFixture {
            name: "welcome_raid".to_owned(),
            hex: to_hex(welcome_raid_w.as_slice()),
        },
        PacketFixture {
            name: "map_change_raid".to_owned(),
            hex: to_hex(map_change_raid_w.as_slice()),
        },
        PacketFixture {
            name: "game_over_raid".to_owned(),
            hex: to_hex(game_over_raid_w.as_slice()),
        },
        PacketFixture {
            name: "welcome_zombots".to_owned(),
            hex: to_hex(welcome_zombots_w.as_slice()),
        },
        PacketFixture {
            name: "zombots_state".to_owned(),
            hex: to_hex(zombots_state_w.as_slice()),
        },
        PacketFixture {
            name: "game_over_zombots".to_owned(),
            hex: to_hex(game_over_zombots_w.as_slice()),
        },
        // E1: what the client WASM sends (`encode_input_dg_packet`), for
        // TS `decodeGamePacket`. Counters 13 / 2 exercise both nibbles.
        PacketFixture {
            name: "input_dg".to_owned(),
            hex: {
                let mut w = ByteWriter::with_capacity(16);
                doors_net::encode_input_dg(
                    &mut w,
                    doors_net::InputDgPacket {
                        frame: doors_net::InputFrame { sequence: 42, keys: 1 | 32, yaw: 0.25, pitch: -0.1 },
                        edge_counters: doors_net::InputDgPacket::pack_edge_counters(13, 2),
                    },
                );
                to_hex(w.as_slice())
            },
        },
        PacketFixture {
            name: "bot_heatmap_tracking_on".to_owned(),
            hex: {
                let mut w = ByteWriter::with_capacity(8);
                encode_bot_heatmap_tracking(&mut w, true);
                to_hex(w.as_slice())
            },
        },
        PacketFixture {
            name: "bot_heatmap_tracking_off".to_owned(),
            hex: {
                let mut w = ByteWriter::with_capacity(8);
                encode_bot_heatmap_tracking(&mut w, false);
                to_hex(w.as_slice())
            },
        },
    ];

    println!("{}", serde_json::to_string(&fixtures).unwrap());
}

fn zombots_hud_players() -> Vec<ZombotsHudPlayer> {
    vec![
        ZombotsHudPlayer {
            id: "p1".to_owned(),
            points: 1250,
            total_points: 4500,
            headshots: 18,
            downed: false,
        },
        ZombotsHudPlayer {
            id: "p2".to_owned(),
            points: 0,
            total_points: 900,
            headshots: 3,
            downed: true,
        },
    ]
}

fn zombots_hud_revives() -> Vec<ZombotsHudRevive> {
    vec![ZombotsHudRevive {
        reviver_id: "p1".to_owned(),
        target_id: "p2".to_owned(),
        presses: 13,
    }]
}

/// Every feed kind, plus the distractor points row from `codec_zombots_test.ts`.
fn zombots_feed_events() -> Vec<ZombotsFeedEvent> {
    vec![
        ZombotsFeedEvent::WaveStart {
            wave: 7,
            zombie_count: 30,
        },
        ZombotsFeedEvent::WaveCleared { wave: 6 },
        ZombotsFeedEvent::PlayerDowned {
            player_id: "p2".to_owned(),
        },
        ZombotsFeedEvent::PlayerRevived {
            player_id: "p2".to_owned(),
            by: "p1".to_owned(),
            health: 0.5,
        },
        ZombotsFeedEvent::PointsChanged {
            player_id: "p1".to_owned(),
            points: 1250,
            delta: -50,
            reason: ZombotsPointReason::RevivePress,
        },
        ZombotsFeedEvent::DoorOpened {
            door_id: "door-2".to_owned(),
            by: "p1".to_owned(),
        },
        ZombotsFeedEvent::WeaponTaken {
            player_id: "p1".to_owned(),
            rack_id: "rack-2".to_owned(),
            weapon: ZombotsRackWeapon::Rifle,
        },
        ZombotsFeedEvent::PointsChanged {
            player_id: "p1".to_owned(),
            points: 1150,
            delta: -100,
            reason: ZombotsPointReason::GunRack,
        },
        ZombotsFeedEvent::RackRefused {
            player_id: "p1".to_owned(),
            rack_id: "rack-2".to_owned(),
        },
        ZombotsFeedEvent::RunOver { wave_reached: 7 },
        ZombotsFeedEvent::PointsChanged {
            player_id: "p1".to_owned(),
            points: 500,
            delta: -2500,
            reason: ZombotsPointReason::Distractor,
        },
    ]
}

fn verify_client() {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .expect("read stdin");
    let fixtures: Vec<PacketFixture> = serde_json::from_str(&raw).expect("parse fixtures");
    let mut results: Vec<Value> = Vec::with_capacity(fixtures.len());

    for f in fixtures {
        let bytes = from_hex(&f.hex);
        let mut r = ByteReader::new(&bytes);
        let (opcode, flags) =
            read_header(&mut r).unwrap_or_else(|| panic!("{}: failed to read header", f.name));
        let decoded = match opcode {
            NetOpcode::Input => {
                let frames = decode_input(&mut r, flags)
                    .unwrap_or_else(|| panic!("{}: decode_input failed", f.name));
                json!({
                    "frames": frames.into_iter().map(|fr| json!({
                        "sequence": fr.sequence,
                        "keys": fr.keys,
                        "yaw": fr.yaw,
                        "pitch": fr.pitch,
                    })).collect::<Vec<_>>()
                })
            }
            NetOpcode::InputDg => {
                let pkt = decode_input_dg(&mut r)
                    .unwrap_or_else(|| panic!("{}: decode_input_dg failed", f.name));
                json!({
                    "sequence": pkt.frame.sequence,
                    "keys": pkt.frame.keys,
                    "yaw": pkt.frame.yaw,
                    "pitch": pkt.frame.pitch,
                    "jumpCounter": pkt.jump_counter(),
                    "lungeCounter": pkt.lunge_counter(),
                })
            }
            NetOpcode::Shoot | NetOpcode::Melee | NetOpcode::Interact => {
                let aim = decode_aim(&mut r, flags)
                    .unwrap_or_else(|| panic!("{}: decode_aim failed", f.name));
                json!({
                    "yaw": aim.yaw,
                    "pitch": aim.pitch,
                    "origin": aim.origin,
                    "sequence": aim.sequence,
                    "clientTick": aim.client_tick,
                    "lastAppliedSnapshotTick": aim.last_applied_snapshot_tick,
                })
            }
            NetOpcode::Reload
            | NetOpcode::Ready
            | NetOpcode::Leave
            | NetOpcode::RequestPoseHeartbeat
            | NetOpcode::MapLoaded => {
                json!({})
            }
            NetOpcode::WeaponSwitch => {
                let weapon = r.u8();
                json!({ "weapon": weapon })
            }
            NetOpcode::Pong => {
                let t = decode_pong(&mut r, flags)
                    .unwrap_or_else(|| panic!("{}: decode_pong failed", f.name));
                json!({ "t": t })
            }
            NetOpcode::Ability => {
                let ability = decode_ability(&mut r);
                json!({ "ability": ability })
            }
            NetOpcode::SkillLoadout => {
                let slots = decode_skill_loadout(&mut r)
                    .unwrap_or_else(|| panic!("{}: decode_skill_loadout failed", f.name));
                json!({ "slots": slots })
            }
            NetOpcode::ChangeTeam => {
                let team = decode_change_team(flags).map(|t| match t {
                    WireTeam::A => "A",
                    WireTeam::B => "B",
                });
                json!({ "team": team })
            }
            NetOpcode::TeamRebalanceVote => {
                json!({ "vote": decode_team_rebalance_vote(flags) })
            }
            NetOpcode::MatchReady => {
                json!({ "ready": doors_net::decode_match_ready(flags) })
            }
            NetOpcode::MapVote => {
                let map_name = decode_map_vote(&mut r)
                    .unwrap_or_else(|| panic!("{}: decode_map_vote failed", f.name));
                json!({ "mapName": map_name })
            }
            NetOpcode::AdminCommand => {
                let token = decode_admin_command(&mut r)
                    .unwrap_or_else(|| panic!("{}: decode_admin_command failed", f.name));
                json!({ "token": token })
            }
            other => panic!("{}: unhandled client opcode {:?}", f.name, other),
        };
        assert!(
            r.is_ok(),
            "{}: ByteReader overflowed for opcode {:?}",
            f.name,
            opcode
        );
        assert_eq!(
            r.remaining(),
            0,
            "{}: {} trailing byte(s) for opcode {:?}",
            f.name,
            r.remaining(),
            opcode
        );
        results.push(json!({
            "name": f.name,
            "opcode": opcode as u8,
            "decoded": decoded,
        }));
    }

    println!("{}", serde_json::to_string(&results).unwrap());
}

fn parse_configs() {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .expect("read stdin");
    let inputs: Vec<Value> = serde_json::from_str(&raw).expect("parse config inputs");
    let parsed: Vec<doors_server::ServerConfig> = inputs
        .iter()
        .map(doors_server::parse_server_config)
        .collect();
    println!("{}", serde_json::to_string(&parsed).unwrap());
}

fn emit_status() {
    let collision = load_courtyard();
    let room = doors_server::RunningRoom::spawn(
        RoomConfig {
            room_id: "0".to_owned(),
            server_name: "Doors easy #0".to_owned(),
            mode_id: "easy".to_owned(),
            map_revision: "courtyard-v1".to_owned(),
            max_humans: 8,
            autofill_bots: 5,
            match_duration_seconds: 450,
            map_rotation: vec!["Courtyard".to_owned(), "Crossroads".to_owned()],
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 42,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let status = room.handle.status();
    room.handle.stop();
    println!("{}", serde_json::to_string(&status).unwrap());
}

fn emit_heatmap() {
    use doors_server::{HEATMAP_CELL_SIZE, HEATMAP_SAMPLE_EVERY_TICKS, HeatmapTracker};
    use doors_sim::{MoveInput, Player};
    use std::collections::HashSet;

    let mut tracker = HeatmapTracker::new(HEATMAP_CELL_SIZE, 60);
    tracker.set_bot_tracking(true);
    let empty = HashSet::new();

    let mut human = Player::new(
        "h1".to_owned(),
        "Alice".to_owned(),
        Team::A,
        EntityRole::Human,
        0,
    );
    human.account_user_id = Some("user_alice".to_owned());
    human.move_state.x = 3.2;
    human.move_state.z = 4.8;
    human.move_state.on_ground = true;
    human.kills = 4;
    human.deaths = 1;
    human.score = 2;
    human.last_input = Some(MoveInput {
        forward: true,
        jump: true,
        ..MoveInput::default()
    });

    let mut bot = Player::new(
        "b1".to_owned(),
        "bot1".to_owned(),
        Team::B,
        EntityRole::Bot,
        0,
    );
    bot.move_state.x = -1.5;
    bot.move_state.z = 2.1;
    bot.kills = 1;
    bot.deaths = 3;
    bot.score = 0;
    bot.last_input = Some(MoveInput {
        forward: true,
        sprint: true,
        ..MoveInput::default()
    });

    let players = vec![human.clone(), bot.clone()];
    for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
        tracker.tick(&players, &empty, "live", i + 1, true);
    }
    for i in 0..HEATMAP_SAMPLE_EVERY_TICKS {
        tracker.tick(&players, &empty, "live", 100 + i, false);
    }
    tracker.record_shoot(&human, false, Some(true));

    let mut body = tracker
        .build_ingest_payload(
            "Courtyard",
            "easy",
            Some("match-conformance-1".to_owned()),
            &players,
            &empty,
        )
        .expect("build_ingest_payload");
    body.host_id = Some("host-local".to_owned());
    body.runtime_id = Some("easy".to_owned());
    body.batch_id = Some("hm-batch-conformance-1".to_owned());
    println!("{}", serde_json::to_string(&body).unwrap());
}

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    match cmd.as_str() {
        "emit-server" => emit_server(),
        "verify-client" => verify_client(),
        "parse-configs" => parse_configs(),
        "emit-status" => emit_status(),
        "emit-heatmap" => emit_heatmap(),
        _ => {
            eprintln!(
                "usage: codec_conformance <emit-server|verify-client|parse-configs|emit-status|emit-heatmap>"
            );
            std::process::exit(2);
        }
    }
}
