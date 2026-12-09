//! Brain-side codec (request decode / response encode) must invert the
//! host-side codec exactly, so a Rust brain sees what the host sent.

use doors_bot_protocol::*;
use doors_world::DoorsMap;

fn payload(frame: &[u8]) -> &[u8] {
    let len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    assert_eq!(len, frame.len() - 4);
    &frame[4..]
}

fn courtyard() -> DoorsMap {
    DoorsMap::from_json_str(&doors_test_assets::map_json("arena/Courtyard")).unwrap()
}

#[test]
fn load_map_roundtrips_bot_fields() {
    let map = courtyard();
    let frame = encode_load_map_request(7, "rev:1", &map);
    let Some(PipelineRequest::LoadMap {
        request_id,
        revision,
        map: got,
    }) = decode_request_payload(payload(&frame))
    else {
        panic!("load map did not decode");
    };
    assert_eq!(request_id, 7);
    assert_eq!(revision, "rev:1");
    assert_eq!(got.name, map.name);
    assert_eq!(got.bounds, map.bounds);
    assert_eq!(got.walls, map.walls);
    assert_eq!(got.wall_corners, map.wall_corners);
    // `runtimeMap` rebuilds side corners from EDGE_CORNERS, not the file.
    for (g, m) in [(got.team_a, map.team_a), (got.team_b, map.team_b)] {
        assert_eq!(g.edge, m.edge);
        assert_eq!(g.corners, m.edge.corners());
        assert_eq!(g.door_half_width, m.door_half_width);
        assert_eq!(g.spawn_radius, m.spawn_radius);
    }
    assert_eq!(got.bot_hints.len(), map.bot_hints.len());
}

fn player(id: &str) -> PlayerSnapshot {
    PlayerSnapshot {
        id: id.into(),
        kind: BodyKind::Bot,
        team: BotTeam::B,
        alive: true,
        crouch: false,
        on_ground: true,
        health: 87.5,
        score: 3,
        spawned_at_tick: 120,
        x: 1.25,
        y: 0.0,
        z: -4.5,
        velocity_x: 0.1,
        velocity_y: 0.0,
        velocity_z: -0.3,
        yaw: 1.1,
        pitch: -0.05,
        sprint_stamina: Some(0.75),
        move_yaw: MoveYaw::Null,
        match_player: Some(true),
        unlimited_ammo: None,
        weapons: Some(vec![WeaponInventorySnapshot {
            id: 1,
            ammo_in_magazine: 12,
            spare_clips: 2,
        }]),
        glitch_state: Some(GlitchVisibility::Revealed),
        objective_directive: Some(ObjectiveDirective::Defend),
        weapon: WeaponSnapshot {
            id: 1,
            ammo_in_magazine: 12,
            spare_clips: 2,
            reloading: false,
            last_shot_tick: -1.0,
        },
        skills: vec![SkillSnapshot {
            id: "heal".into(),
            equipped: true,
            charge: 0.5,
            active_until_tick: None,
            can_activate: Some(true),
        }],
    }
}

#[test]
fn think_batch_and_sync_roundtrip() {
    let input = ThinkBatchInput {
        frame: ThinkFrame {
            tick: 900,
            sim_delta: 0.05,
            map_revision: "rev".into(),
            doors_open: true,
            door_change_tick: Some(600),
            team_score_a: 1,
            team_score_b: 2,
            players: vec![player("b1"), player("b2")],
            match_over: false,
            open_sliding_door_ids: Some(vec!["d1".into()]),
            zombie_lure: None,
            combat_delay_ms_a: Some(10.0),
            combat_delay_ms_b: Some(0.0),
            door_push_a: None,
            door_push_b: None,
        },
        apply_tick: 909,
        bots: vec![BotShardEntry {
            bot_id: "b1".into(),
            spawned_at_tick: 120,
        }],
    };
    let frame = encode_think_batch_request(3, &input);
    assert_eq!(
        decode_request_payload(payload(&frame)),
        Some(PipelineRequest::ThinkBatch {
            request_id: 3,
            input
        })
    );

    let bots = vec![BotDefinition {
        id: "b1".into(),
        role: BotRole::Fill,
        profile: "medium".into(),
        random_seed: 42,
        profile_data: Some("abc".into()),
    }];
    let frame = encode_synchronize_bots_request(4, &bots);
    assert_eq!(
        decode_request_payload(payload(&frame)),
        Some(PipelineRequest::SynchronizeBots {
            request_id: 4,
            bots
        })
    );
}

#[test]
fn think_response_roundtrips() {
    let output = ThinkBatchOutput {
        tick: 10,
        apply_tick: 19,
        map_revision: "rev".into(),
        decisions: vec![
            BotDecision {
                bot_id: "b1".into(),
                spawned_at_tick: 1,
                action: Some(ReadyAction {
                    input: Some(BotInputIntent {
                        forward: true,
                        sprint: true,
                        yaw: 0.3,
                        pitch: 0.1,
                        ..Default::default()
                    }),
                    look_samples: vec![BotLookSample { yaw: 0.2, pitch: 0.0 }],
                    shoot: Some(true),
                    melee: true,
                    reload: Some(false),
                    weapon: Some(2),
                    ability: Some("teleport".into()),
                }),
            },
            BotDecision {
                bot_id: "b2".into(),
                spawned_at_tick: 2,
                action: None,
            },
        ],
    };
    let frame = encode_think_batch_response(5, &output);
    assert_eq!(
        decode_response_payload(payload(&frame)),
        Some(PipelineResponse::ThinkBatch {
            request_id: 5,
            output
        })
    );
}
