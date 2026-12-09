use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use doors_bot_builtin::BuiltinBotBrain;
use doors_bot_protocol::{SubprocessBrain, default_map_revision};
use doors_net::{
    ByteReader, ByteWriter, GAME_PROTO, InputDgPacket, InputFrame, NetOpcode, SNAP_KEY_FORWARD,
    encode_input_bundle, encode_input_dg, read_header,
};
use doors_server::{
    Ed25519AuthorityVerifier, HandshakeAuth, JoinClaims, JoinVerifier, OpenCommunityVerifier,
    RoomCommand, RoomConfig, RoomRegistry, RunningRoom, build_http_ws_router, dispatch_game_packet,
};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use ed25519_dalek::{Signer, SigningKey};
use std::fs;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn load_courtyard() -> (String, Arc<MapCollision>) {
    let path = doors_test_assets::map("arena/Courtyard");
    let map = DoorsMap::from_json_str(&fs::read_to_string(&path).expect("read Courtyard"))
        .expect("parse Courtyard");
    let rev = default_map_revision(&map);
    (rev, Arc::new(MapCollision::new(map, WindowBody::Human)))
}

fn sign_jwt(sk: &SigningKey, kid: &str, typ: &str, claims: &JoinClaims) -> String {
    let header_json = serde_json::json!({ "alg": "EdDSA", "kid": kid, "typ": typ });
    let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header_json).unwrap());
    let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).unwrap());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = sk.sign(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

#[test]
fn ed25519_authority_verifier_enforces_jwt_envelope_and_jti_reclaim() {
    let secret = [7u8; 32];
    let sk = SigningKey::from_bytes(&secret);
    let vk_bytes = sk.verifying_key().to_bytes();
    let verifier = Ed25519AuthorityVerifier::from_raw_key("v1", vk_bytes)
        .expect("verifier")
        .with_server_id("srv-0");

    let mut extra = serde_json::Map::new();
    extra.insert("assignmentId".into(), serde_json::json!("asg_001"));
    let claims = JoinClaims {
        sub: "user_123".into(),
        username: "PlayerOne".into(),
        jti: Some("jti_unique_001".into()),
        exp: u64::MAX / 2,
        server_id: Some("srv-0".into()),
        synthetic: false,
        admin: false,
        official: true,
        spectator: false,
        admission_consume: None,
        extra,
    };
    let token = sign_jwt(&sk, "v1", "doors-join+jwt", &claims);

    // Client sends `name` and `joinToken` aliases.
    let ok_auth: HandshakeAuth = serde_json::from_value(serde_json::json!({
        "name": "IgnoredWhenTokenPresent",
        "joinToken": token,
        "proto": GAME_PROTO,
    }))
    .unwrap();
    let verified = verifier.verify(&ok_auth).expect("valid token passes");
    assert_eq!(verified.username, "PlayerOne");
    assert_eq!(
        verified.extra.get("assignmentId").and_then(|v| v.as_str()),
        Some("asg_001")
    );
    assert_eq!(
        verified.admission_consume,
        Some(doors_server::OpenAdmissionConsumeResult::Accepted)
    );

    // Look / progression claims ride along in `extra` and normalize like TS.
    let mut styled = claims.clone();
    styled.jti = Some("jti_styled".into());
    styled.extra = serde_json::json!({
        "assignmentId": "asg_styled",
        "head": 5,
        "hue": 1.2,
        "mmsRankId": "elite"
    })
    .as_object()
    .unwrap()
    .clone();
    let styled_token = sign_jwt(&sk, "v1", "doors-join+jwt", &styled);
    let v = verifier
        .verify(&HandshakeAuth {
            username: None,
            token: Some(styled_token),
            admin_token: None,
            spectate_token: None,
            proto: Some(GAME_PROTO),
            password: None,
            spectate: None,
        })
        .expect("styled token passes");
    let profile = doors_server::profile::profile_from_claims(&v.extra);
    assert_eq!(profile.equipment.head, 5);
    assert_eq!(profile.equipment.hue, 1.0);
    assert_eq!(profile.mms_rank_id.as_deref(), Some("elite"));

    // Same-subject reclaim with same jti is permitted and returns Reclaim.
    let reclaimed = verifier.verify(&ok_auth).expect("same-subject reclaim passes");
    assert_eq!(
        reclaimed.admission_consume,
        Some(doors_server::OpenAdmissionConsumeResult::Reclaim)
    );

    // Cross-subject replay with the same jti must fail.
    let other_claims = JoinClaims {
        sub: "user_999".into(),
        ..claims.clone()
    };
    let replay_token = sign_jwt(&sk, "v1", "doors-join+jwt", &other_claims);
    let replay_auth = HandshakeAuth {
        username: None,
        token: Some(replay_token),
        admin_token: None,
        spectate_token: None,
        proto: Some(GAME_PROTO),
        password: None,
        spectate: None,
    };
    assert!(
        verifier.verify(&replay_auth).is_err(),
        "cross-subject jti replay must be rejected"
    );

    // Wrong serverId must fail.
    let wrong_srv = JoinClaims {
        jti: Some("jti_unique_002".into()),
        server_id: Some("srv-other".into()),
        ..claims.clone()
    };
    let wrong_srv_token = sign_jwt(&sk, "v1", "doors-join+jwt", &wrong_srv);
    assert!(
        verifier
            .verify(&HandshakeAuth {
                username: None,
                token: Some(wrong_srv_token),
                admin_token: None,
                spectate_token: None,
                proto: Some(GAME_PROTO),
                password: None,
                spectate: None,
            })
            .is_err()
    );

    // OpenCommunityVerifier reads client `name` alias.
    let open_auth: HandshakeAuth = serde_json::from_value(serde_json::json!({
        "name": "Ada",
        "proto": GAME_PROTO,
    }))
    .unwrap();
    assert_eq!(
        OpenCommunityVerifier.verify(&open_auth).unwrap().username,
        "Ada"
    );

    // Wrong proto must fail.
    let bad_proto = HandshakeAuth {
        username: Some("Bob".into()),
        token: None,
        admin_token: None,
        spectate_token: None,
        proto: Some(GAME_PROTO - 1),
        password: None,
        spectate: None,
    };
    assert!(OpenCommunityVerifier.verify(&bad_proto).is_err());
}

#[tokio::test]
async fn live_room_emits_welcome_accepts_input_bundle_and_serves_http_status() {
    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "0".into(),
            server_name: "Test Room".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 4,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 0x1234_5678,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        Some(Box::new(BuiltinBotBrain::new())),
    );

    let registry = RoomRegistry::new(Arc::new(OpenCommunityVerifier));
    registry.insert(room.handle.clone(), true);

    // Bind a real TCP socket and query GET /api/status.
    let app = build_http_ws_router(registry.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(b"GET /api/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut http_resp = String::new();
    stream.read_to_string(&mut http_resp).await.unwrap();
    assert!(http_resp.contains("200 OK"), "status response: {http_resp}");
    assert!(http_resp.contains("\"roomId\":\"0\""));
    server_task.abort();

    let handle = registry.get("0").expect("room registered");
    let mut pose_rx = handle.subscribe_poses();

    // Join a human player and verify Welcome packet is emitted with session id.
    let (welcome_tx, welcome_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Join {
        profile: Default::default(),
        session_id: "ws_test0001".into(),
        account_id: None,
        username: "Ada".into(),
        event_tx: None,
        reply: Some(welcome_tx),
    }));
    let welcome = tokio::time::timeout(Duration::from_secs(2), welcome_rx)
        .await
        .expect("welcome timeout")
        .expect("welcome channel open")
        .expect("join accepted");
    let mut wr = ByteReader::new(&welcome);
    let (wop, _) = read_header(&mut wr).expect("valid Welcome header");
    assert_eq!(wop, NetOpcode::Welcome);
    assert_eq!(wr.str8(), "ws_test0001");

    // Send a 3-frame bundled Input packet + InputDg packet.
    let mut bw = ByteWriter::with_capacity(64);
    encode_input_bundle(
        &mut bw,
        &[
            InputFrame {
                sequence: 1,
                keys: SNAP_KEY_FORWARD,
                yaw: 0.0,
                pitch: 0.0,
            },
            InputFrame {
                sequence: 2,
                keys: SNAP_KEY_FORWARD,
                yaw: 0.0,
                pitch: 0.0,
            },
            InputFrame {
                sequence: 3,
                keys: SNAP_KEY_FORWARD,
                yaw: 0.0,
                pitch: 0.0,
            },
        ],
    );
    dispatch_game_packet(&handle, "ws_test0001", bw.as_slice(), false, None);

    let mut dw = ByteWriter::with_capacity(32);
    encode_input_dg(
        &mut dw,
        InputDgPacket {
            frame: InputFrame {
                sequence: 4,
                keys: SNAP_KEY_FORWARD,
                yaw: 0.25,
                pitch: 0.0,
            },
            edge_counters: InputDgPacket::pack_edge_counters(1, 0),
        },
    );
    dispatch_game_packet(&handle, "ws_test0001", dw.as_slice(), true, None);

    // Wait for a 20 Hz binary Snapshot frame.
    tokio::time::timeout(Duration::from_secs(2), pose_rx.changed())
        .await
        .expect("snapshot timeout")
        .expect("pose channel open");
    let snap = pose_rx.borrow().clone().expect("shared snapshot");
    let mut sw = ByteWriter::with_capacity(512);
    doors_net::encode_snapshot_with_transport(&mut sw, &snap, None);
    let mut r = ByteReader::new(sw.as_slice());
    let (op, _) = read_header(&mut r).expect("valid GAME_PROTO=7 header");
    assert_eq!(op, NetOpcode::Snapshot);
    let tick = r.u32();
    assert!(tick >= 3, "expected snapshot tick >= 3, got {tick}");

    // Draining must refuse new joins.
    handle.set_draining(true);
    let (deny_tx, deny_rx) = tokio::sync::oneshot::channel();
    handle.send_command(RoomCommand::Join {
        profile: Default::default(),
        session_id: "ws_test0002".into(),
        account_id: None,
        username: "Denied".into(),
        event_tx: None,
        reply: Some(deny_tx),
    });
    let denied = tokio::time::timeout(Duration::from_secs(2), deny_rx)
        .await
        .expect("deny timeout")
        .expect("deny channel");
    assert_eq!(denied, Err("SERVER_DRAINING"), "draining room must refuse joins");

    // External Python bot works inside RunningRoom + BotWorkerHandle.
    let py_script = doors_test_assets::walk_to_door_py();
    let (rev2, col2) = load_courtyard();
    let py_brain = SubprocessBrain::spawn("python3", &[py_script.to_str().unwrap()], "room-test")
        .expect("spawn python brain");
    let py_room = RunningRoom::spawn(
        RoomConfig {
            room_id: "py".into(),
            server_name: "Py Test Room".into(),
            mode_id: "community".into(),
            map_revision: rev2,
            max_humans: 8,
            autofill_bots: 2,
            match_duration_seconds: 900,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 0x99,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        col2,
        Some(Box::new(py_brain)),
    );
    let mut py_poses = py_room.handle.subscribe_poses();
    tokio::time::timeout(Duration::from_secs(2), py_poses.changed())
        .await
        .expect("py room snapshot timeout")
        .expect("py pose channel open");
    assert!(py_poses.borrow().is_some());
}

#[tokio::test]
async fn live_room_broadcasts_reliable_events_for_join_team_shoot_admin_and_leave() {
    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "ev".into(),
            server_name: "Events Test".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 0x55aa_1234,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let handle = room.handle.clone();

    let (ev1_tx, mut ev1_rx) = tokio::sync::mpsc::channel(64);
    let (w1_tx, w1_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Join {
        profile: Default::default(),
        session_id: "p1".into(),
        account_id: None,
        username: "Alice".into(),
        event_tx: Some(ev1_tx),
        reply: Some(w1_tx),
    }));
    let _ = tokio::time::timeout(Duration::from_secs(2), w1_rx)
        .await
        .expect("w1 timeout")
        .expect("w1 ch")
        .expect("w1 ok");

    // Joining p2 must broadcast PlayerJoined to p1.
    let (ev2_tx, mut ev2_rx) = tokio::sync::mpsc::channel(64);
    let (w2_tx, w2_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Join {
        profile: Default::default(),
        session_id: "p2".into(),
        account_id: None,
        username: "Bob".into(),
        event_tx: Some(ev2_tx),
        reply: Some(w2_tx),
    }));
    let _ = tokio::time::timeout(Duration::from_secs(2), w2_rx)
        .await
        .expect("w2 timeout")
        .expect("w2 ch")
        .expect("w2 ok");

    async fn wait_for_opcode(
        rx: &mut tokio::sync::mpsc::Receiver<Arc<Vec<u8>>>,
        want: NetOpcode,
    ) -> Vec<u8> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let pkt = tokio::time::timeout_at(deadline, rx.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out waiting for {want:?}"))
                .expect("event channel closed");
            let mut r = ByteReader::new(&pkt);
            if let Some((op, _)) = read_header(&mut r)
                && op == want
            {
                return (*pkt).clone();
            }
        }
    }

    let joined_pkt = wait_for_opcode(&mut ev1_rx, NetOpcode::PlayerJoined).await;
    assert!(!joined_pkt.is_empty());

    // Shoot from p1 must broadcast CombatBurst.
    let mut shoot_w = ByteWriter::with_capacity(32);
    doors_net::encode_aim(
        &mut shoot_w,
        NetOpcode::Shoot,
        &doors_net::AimPacket {
            yaw: 0.0,
            pitch: 0.0,
            origin: None,
            sequence: Some(1),
            client_tick: Some(10),
            last_applied_snapshot_tick: Some(9),
        },
    );
    dispatch_game_packet(&handle, "p1", shoot_w.as_slice(), false, None);
    let _ = wait_for_opcode(&mut ev1_rx, NetOpcode::CombatBurst).await;

    // AdminCommand must return an explicit AdminCommandResult (never silent stub).
    let mut adm_w = ByteWriter::with_capacity(32);
    doors_net::write_header(&mut adm_w, NetOpcode::AdminCommand, 0);
    adm_w.str16("dummy.admin.token");
    dispatch_game_packet(&handle, "p1", adm_w.as_slice(), false, None);
    let _ = wait_for_opcode(&mut ev1_rx, NetOpcode::AdminCommandResult).await;

    // ChangeTeam from p2 must return ChangeTeamResult.
    let mut ct_w = ByteWriter::with_capacity(8);
    doors_net::write_header(&mut ct_w, NetOpcode::ChangeTeam, 0);
    dispatch_game_packet(&handle, "p2", ct_w.as_slice(), false, None);
    let _ = wait_for_opcode(&mut ev2_rx, NetOpcode::ChangeTeamResult).await;

    // Leave p2 must broadcast PlayerLeft to p1.
    handle.send_command(RoomCommand::Leave {
        session_id: "p2".into(),
        intentional: true,
    });
    let _ = wait_for_opcode(&mut ev1_rx, NetOpcode::PlayerLeft).await;
}

async fn next_opcode_packet(
    rx: &mut tokio::sync::mpsc::Receiver<Arc<Vec<u8>>>,
    want: NetOpcode,
) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let pkt = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {want:?}"))
            .unwrap_or_else(|| panic!("event channel closed waiting for {want:?}"));
        let mut r = ByteReader::new(&pkt);
        if let Some((op, _)) = read_header(&mut r)
            && op == want
        {
            return (*pkt).clone();
        }
    }
}

fn welcome_player_id(welcome: &[u8]) -> String {
    let mut r = ByteReader::new(welcome);
    let (op, _) = read_header(&mut r).expect("welcome header");
    assert_eq!(op, NetOpcode::Welcome);
    r.str8()
}

async fn join_account(
    handle: &doors_server::RoomHandle,
    session_id: &str,
    account: &str,
) -> (String, tokio::sync::mpsc::Receiver<Arc<Vec<u8>>>) {
    let (ev_tx, ev_rx) = tokio::sync::mpsc::channel(64);
    let (w_tx, w_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command_reliable(RoomCommand::Join {
        profile: Default::default(),
        session_id: session_id.into(),
        account_id: Some(account.into()),
        username: account.into(),
        event_tx: Some(ev_tx),
        reply: Some(w_tx),
    }));
    let welcome = tokio::time::timeout(Duration::from_secs(2), w_rx)
        .await
        .expect("welcome timeout")
        .expect("welcome channel")
        .expect("join accepted");
    (welcome_player_id(&welcome), ev_rx)
}

#[tokio::test]
async fn reconnect_reclaims_roster_player_with_connection_issue_and_session_replaced() {
    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "rc".into(),
            server_name: "Reconnect Test".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 7,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let handle = room.handle.clone();

    let (alice_id, _alice_rx1) = join_account(&handle, "s1", "acct:alice").await;
    assert_eq!(alice_id, "s1");
    let (bob_id, mut bob_rx) = join_account(&handle, "s2", "acct:bob").await;
    assert_ne!(bob_id, alice_id);

    // Transport drop (not an explicit Leave): Alice stays on the roster in grace.
    assert!(handle.send_command_reliable(RoomCommand::Leave {
        session_id: "s1".into(),
        intentional: false,
    }));
    let issue = next_opcode_packet(&mut bob_rx, NetOpcode::PlayerConnectionIssue).await;
    let mut r = ByteReader::new(&issue);
    read_header(&mut r).unwrap();
    assert_eq!(r.str8(), alice_id);
    assert_eq!(r.u8(), doors_server::CONNECTION_ISSUE_TIMEOUT_SECONDS);

    // Reconnect on a new transport session reclaims the same roster id.
    let (reclaimed_id, mut alice_rx2) = join_account(&handle, "s3", "acct:alice").await;
    assert_eq!(
        reclaimed_id, alice_id,
        "reconnect must reclaim, not duplicate"
    );
    let restored = next_opcode_packet(&mut bob_rx, NetOpcode::PlayerConnectionRestored).await;
    let mut r = ByteReader::new(&restored);
    read_header(&mut r).unwrap();
    assert_eq!(r.str8(), alice_id);

    // Commands from the dead session no longer reach the player.
    assert!(handle.send_command_reliable(RoomCommand::Leave {
        session_id: "s1".into(),
        intentional: true,
    }));

    // Same account from another tab: the live session is told and closed.
    let (tab_id, _alice_rx3) = join_account(&handle, "s4", "acct:alice").await;
    assert_eq!(tab_id, alice_id);
    next_opcode_packet(&mut alice_rx2, NetOpcode::SessionReplaced).await;
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while alice_rx2.recv().await.is_some() {}
    })
    .await;
    assert!(closed.is_ok(), "replaced session queue must close");

    // The stale `s1` Leave above must not have removed Alice; an explicit
    // Leave from her live session does.
    assert!(handle.send_command_reliable(RoomCommand::Leave {
        session_id: "s4".into(),
        intentional: true,
    }));
    let left = next_opcode_packet(&mut bob_rx, NetOpcode::PlayerLeft).await;
    let mut r = ByteReader::new(&left);
    read_header(&mut r).unwrap();
    assert_eq!(r.str8(), alice_id);
}

#[tokio::test]
async fn overflowed_reliable_queue_resyncs_with_welcome_and_full_snapshot() {
    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "ovf".into(),
            server_name: "Overflow Test".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 9,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let handle = room.handle.clone();

    // Tiny queue that is never read while events pile up.
    let (ev_tx, mut ev_rx) = tokio::sync::mpsc::channel(4);
    let (w_tx, w_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command_reliable(RoomCommand::Join {
        profile: Default::default(),
        session_id: "p1".into(),
        account_id: None,
        username: "Slow".into(),
        event_tx: Some(ev_tx),
        reply: Some(w_tx),
    }));
    tokio::time::timeout(Duration::from_secs(2), w_rx)
        .await
        .expect("welcome timeout")
        .expect("welcome channel")
        .expect("join accepted");

    // Each team flip queues TeamChanged + ChangeTeamResult: far more than 4.
    for _ in 0..20 {
        assert!(handle.send_command(RoomCommand::ChangeTeam {
            session_id: "p1".into(),
            target: None,
        }));
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Drain: after the backlog, the room must deliver Welcome then a Snapshot.
    let welcome = next_opcode_packet(&mut ev_rx, NetOpcode::Welcome).await;
    assert_eq!(welcome_player_id(&welcome), "p1");
    let snap = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
        .await
        .expect("snapshot timeout")
        .expect("channel open");
    let mut r = ByteReader::new(&snap);
    let (op, _) = read_header(&mut r).expect("header");
    assert_eq!(
        op,
        NetOpcode::Snapshot,
        "resync Welcome is followed by a full Snapshot"
    );
}

fn load_competitive(name: &str) -> doors_server::RoomMap {
    let path = doors_test_assets::map(&format!("arena/{name}"));
    let map =
        DoorsMap::from_json_str(&fs::read_to_string(&path).expect("read map")).expect("parse map");
    doors_server::RoomMap {
        name: map.name.clone(),
        revision: default_map_revision(&map),
        collision: Arc::new(MapCollision::new(map, WindowBody::Human)),
    }
}

async fn next_opcode_within(
    rx: &mut tokio::sync::mpsc::Receiver<Arc<Vec<u8>>>,
    want: NetOpcode,
    secs: u64,
) -> Vec<u8> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let pkt = tokio::time::timeout_at(deadline, rx.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {want:?}"))
            .unwrap_or_else(|| panic!("event channel closed waiting for {want:?}"));
        let mut r = ByteReader::new(&pkt);
        if let Some((op, _)) = read_header(&mut r)
            && op == want
        {
            return (*pkt).clone();
        }
    }
}

#[tokio::test]
async fn intermission_map_vote_switches_map_with_map_change() {
    let courtyard = load_competitive("Courtyard");
    let crossroads = load_competitive("Crossroads");
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "mv".into(),
            server_name: "Map Vote Test".into(),
            mode_id: "easy".into(),
            map_revision: courtyard.revision.clone(),
            max_humans: 8,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: vec!["Courtyard".into(), "Crossroads".into()],
            map_catalog: vec![courtyard.clone(), crossroads.clone()],
            intermission_seconds: 1,
            match_seed: 11,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        Arc::clone(&courtyard.collision),
        None,
    );
    let handle = room.handle.clone();
    let (pid, mut rx) = join_account(&handle, "v1", "acct:voter").await;
    assert!(handle.send_command(RoomCommand::ForceMatchEnd));

    // Match ends -> GameOver offering both catalog maps.
    let go = next_opcode_within(&mut rx, NetOpcode::GameOver, 4).await;
    let (_, go_flags) = read_header(&mut ByteReader::new(&go)).expect("header");
    assert_ne!(go_flags & 2, 0, "GameOver carries the map vote");

    // Vote by case-insensitive name; the tally comes back with the catalog name.
    let mut vw = ByteWriter::with_capacity(32);
    doors_net::write_header(&mut vw, NetOpcode::MapVote, 0);
    vw.str8("crossroads");
    dispatch_game_packet(&handle, "v1", vw.as_slice(), false, None);
    let state = next_opcode_within(&mut rx, NetOpcode::MapVoteState, 2).await;
    let mut r = ByteReader::new(&state);
    read_header(&mut r).unwrap();
    assert_eq!(r.u8(), 2, "both catalog maps are options");
    assert_eq!(r.str8(), "Courtyard");
    assert_eq!(r.u8(), 0);
    assert_eq!(r.str8(), "Crossroads");
    assert_eq!(r.u8(), 1);

    // Intermission ends -> MapChange to the winner, then a Snapshot.
    let mc = next_opcode_within(&mut rx, NetOpcode::MapChange, 4).await;
    assert!(mc.len() > 100, "MapChange carries the new map");
    next_opcode_within(&mut rx, NetOpcode::Snapshot, 2).await;

    // `/api/status` refreshes at ~2 Hz.
    let mut status = handle.status();
    for _ in 0..40 {
        if status.map_name == "Crossroads" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = handle.status();
    }
    assert_eq!(status.map_name, "Crossroads");
    assert_eq!(
        status.maps,
        vec!["Courtyard".to_owned(), "Crossroads".to_owned()]
    );
    drop(pid);
}

#[tokio::test]
async fn passing_rebalance_vote_notices_then_moves_worst_heavy_human() {
    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "rb".into(),
            server_name: "Rebalance Test".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 6,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 13,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let handle = room.handle.clone();
    // Humans seat A, B, A (fewest humans, tie -> A).
    let (a1, mut a1_rx) = join_account(&handle, "h1", "acct:h1").await;
    let (b1, mut b1_rx) = join_account(&handle, "h2", "acct:h2").await;
    let (a2, mut a2_rx) = join_account(&handle, "h3", "acct:h3").await;

    // Under the fill target, B's human may switch to the bigger side: 3v0 humans.
    let mut ct = ByteWriter::with_capacity(8);
    doors_net::write_header(&mut ct, NetOpcode::ChangeTeam, 1); // team A
    dispatch_game_packet(&handle, "h2", ct.as_slice(), false, None);
    let res = next_opcode_within(&mut b1_rx, NetOpcode::ChangeTeamResult, 2).await;
    let mut r = ByteReader::new(&res);
    let (_, flags) = read_header(&mut r).unwrap();
    assert_ne!(flags & 1, 0, "switch accepted in the fill regime: {res:?}");

    // 2 of 3 humans vote (needs > 1/3): the worst heavy-side human gets a notice.
    let mut vote = ByteWriter::with_capacity(8);
    doors_net::write_header(&mut vote, NetOpcode::TeamRebalanceVote, 1);
    dispatch_game_packet(&handle, "h1", vote.as_slice(), false, None);
    dispatch_game_packet(&handle, "h3", vote.as_slice(), false, None);

    // Everyone is 0/0/0, nobody AFK -> lowest id wins the tie: h1.
    let notice = next_opcode_within(&mut a1_rx, NetOpcode::AutoTeamRebalanceNotice, 2).await;
    assert!(!notice.is_empty());

    // After AUTO_REBALANCE_DELAY_MS the swap fires as TeamChanged(auto_rebalance).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let pkt = tokio::time::timeout_at(deadline, a2_rx.recv())
            .await
            .expect("timed out waiting for auto-rebalance TeamChanged")
            .expect("channel open");
        let mut r = ByteReader::new(&pkt);
        let Some((op, _)) = read_header(&mut r) else {
            continue;
        };
        if op != NetOpcode::TeamChanged {
            continue;
        }
        if r.str8() == a1 {
            break;
        }
    }
    let _ = (b1, a2);
}

fn sign_value(sk: &SigningKey, kid: &str, typ: &str, payload: &serde_json::Value) -> String {
    let header_json = serde_json::json!({ "alg": "EdDSA", "kid": kid, "typ": typ });
    let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header_json).unwrap());
    let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload).unwrap());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = sk.sign(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

#[derive(Debug, Default)]
struct AdminReply {
    ok: bool,
    command: Option<String>,
    message: Option<String>,
    error: Option<String>,
    code: Option<String>,
    data: Option<serde_json::Value>,
}

fn decode_admin_reply(pkt: &[u8]) -> AdminReply {
    let mut r = ByteReader::new(pkt);
    let (_, f) = read_header(&mut r).expect("header");
    let mut out = AdminReply {
        ok: f & 1 != 0,
        ..AdminReply::default()
    };
    if f & 2 != 0 {
        out.command = Some(r.str8());
    }
    if f & 4 != 0 {
        out.message = Some(r.str16());
    }
    if f & 8 != 0 {
        out.error = Some(r.str16());
    }
    if f & 16 != 0 {
        out.code = Some(r.str8());
    }
    if f & 32 != 0 {
        let _jti = r.str8();
    }
    if f & 64 != 0 {
        out.data = Some(serde_json::from_str(&r.str16()).expect("data json"));
    }
    out
}

#[tokio::test]
async fn admin_commands_verify_tokens_and_run_kick_force_doors_and_change_map() {
    let sk = SigningKey::from_bytes(&[9u8; 32]);
    let verifier: Arc<dyn doors_server::JoinVerifier> = Arc::new(
        Ed25519AuthorityVerifier::from_raw_key("k1", sk.verifying_key().to_bytes())
            .unwrap()
            .with_server_id("easy"),
    );
    let auth = doors_server::SessionAuth {
        verifier: Arc::clone(&verifier),
        account_id: Some("acct:admin".into()),
    };
    let token = |jti: &str, cmd: &str, args: serde_json::Value| {
        sign_value(
            &sk,
            "k1",
            "doors-admin+jwt",
            &serde_json::json!({
                "typ": "admin_action", "sub": "acct:admin", "cmd": cmd, "args": args,
                "exp": 4_000_000_000u64, "jti": jti, "serverId": "easy"
            }),
        )
    };

    let courtyard = load_competitive("Courtyard");
    let crossroads = load_competitive("Crossroads");
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "adm".into(),
            server_name: "Admin Test".into(),
            mode_id: "easy".into(),
            map_revision: courtyard.revision.clone(),
            max_humans: 8,
            autofill_bots: 3,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: vec![courtyard.clone(), crossroads],
            intermission_seconds: 0,
            match_seed: 21,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        Arc::clone(&courtyard.collision),
        None,
    );
    let handle = room.handle.clone();
    let (admin_pid, mut rx) = join_account(&handle, "adm1", "acct:admin").await;
    let (_victim, _victim_rx) = join_account(&handle, "vic1", "acct:victim").await;

    let send = |tok: String| {
        let mut w = ByteWriter::with_capacity(512);
        doors_net::write_header(&mut w, NetOpcode::AdminCommand, 0);
        w.str16(&tok);
        dispatch_game_packet(&handle, &admin_pid, w.as_slice(), false, Some(&auth));
    };
    async fn reply(rx: &mut tokio::sync::mpsc::Receiver<Arc<Vec<u8>>>) -> AdminReply {
        decode_admin_reply(&next_opcode_within(rx, NetOpcode::AdminCommandResult, 2).await)
    }

    // Garbage token -> invalid; no authority keys -> unavailable.
    send("not.a.token".into());
    let r = reply(&mut rx).await;
    assert_eq!(r.code.as_deref(), Some("admin_token_invalid"));
    let mut w = ByteWriter::with_capacity(64);
    doors_net::write_header(&mut w, NetOpcode::AdminCommand, 0);
    w.str16("x");
    dispatch_game_packet(&handle, &admin_pid, w.as_slice(), false, None);
    assert_eq!(
        reply(&mut rx).await.code.as_deref(),
        Some("admin_unavailable")
    );

    // Kick a fill bot (case-insensitive name): removed and not refilled
    // (manualExtra). Which `botN` survived the join-time trim depends on team
    // balance, so try each; misses must be a clean not-found.
    let mut kicked = None;
    for n in 1..=3 {
        send(token(
            &format!("k{n}"),
            "kick",
            serde_json::json!({ "name": format!("BOT{n}") }),
        ));
        let r = reply(&mut rx).await;
        if r.ok {
            assert_eq!(
                r.message.as_deref(),
                Some(format!("Kicked fill bot \"bot{n}\".").as_str())
            );
            assert_eq!(r.data.as_ref().unwrap()["isBot"], true);
            kicked = Some(n);
            break;
        }
        assert_eq!(r.code.as_deref(), Some("admin_kick_not_found"), "{r:?}");
    }
    assert!(kicked.is_some(), "a fill bot was kicked");

    // Replaying a used token is refused.
    send(token("k1", "kick", serde_json::json!({ "name": "bot2" })));
    assert_eq!(
        reply(&mut rx).await.code.as_deref(),
        Some("admin_token_replay")
    );

    // Self-kick refused; kicking the other human works.
    send(token(
        "j2",
        "kick",
        serde_json::json!({ "name": "acct:admin" }),
    ));
    assert_eq!(
        reply(&mut rx).await.code.as_deref(),
        Some("admin_kick_self")
    );
    send(token(
        "j3",
        "kick",
        serde_json::json!({ "name": "ACCT:VICTIM" }),
    ));
    let r = reply(&mut rx).await;
    assert!(r.ok, "{r:?}");
    assert_eq!(r.data.as_ref().unwrap()["isBot"], false);

    // force_doors toggles on, then explicit off.
    send(token("j4", "force_doors", serde_json::json!({})));
    let r = reply(&mut rx).await;
    assert_eq!(r.data.as_ref().unwrap()["enabled"], true);
    send(token(
        "j5",
        "force_doors",
        serde_json::json!({ "enabled": false }),
    ));
    assert_eq!(
        reply(&mut rx).await.message.as_deref(),
        Some("Door cycle restored.")
    );

    // track_bots toggles bot heatmap tracking on then off, emitting BotHeatmapTracking (42).
    send(token("j6", "track_bots", serde_json::json!({})));
    let r = reply(&mut rx).await;
    assert_eq!(r.message.as_deref(), Some("Bot tracking engaged."));
    assert_eq!(r.data.as_ref().unwrap()["engaged"], true);
    let hm_on = next_opcode_within(&mut rx, NetOpcode::BotHeatmapTracking, 2).await;
    let mut hr = ByteReader::new(&hm_on);
    let (_, flags_on) = read_header(&mut hr).expect("BotHeatmapTracking header");
    assert_eq!(flags_on, 1);

    send(token("j6b", "track_bots", serde_json::json!({})));
    let r = reply(&mut rx).await;
    assert_eq!(r.message.as_deref(), Some("Bot tracking disengaged."));
    assert_eq!(r.data.as_ref().unwrap()["engaged"], false);
    let hm_off = next_opcode_within(&mut rx, NetOpcode::BotHeatmapTracking, 2).await;
    let mut hr = ByteReader::new(&hm_off);
    let (_, flags_off) = read_header(&mut hr).expect("BotHeatmapTracking header");
    assert_eq!(flags_off, 0);

    // change_map: unknown, already-on, then a live switch recorded as a draw.
    send(token(
        "j7",
        "change_map",
        serde_json::json!({ "mapName": "Nowhere" }),
    ));
    let r = reply(&mut rx).await;
    assert_eq!(r.code.as_deref(), Some("admin_unknown_map"));
    assert_eq!(
        r.error.as_deref(),
        Some("Unknown map \"Nowhere\". Available: Courtyard, Crossroads")
    );
    send(token(
        "j8",
        "change_map",
        serde_json::json!({ "mapName": "courtyard" }),
    ));
    assert_eq!(
        reply(&mut rx).await.message.as_deref(),
        Some("Already on map \"Courtyard\".")
    );
    send(token(
        "j9",
        "change_map",
        serde_json::json!({ "mapName": "crossroads" }),
    ));
    next_opcode_within(&mut rx, NetOpcode::MapChange, 2).await;
    let r = reply(&mut rx).await;
    assert_eq!(
        r.message.as_deref(),
        Some("Changed map to \"Crossroads\" (previous match recorded as a draw).")
    );
    assert_eq!(r.data.as_ref().unwrap()["endedAsDraw"], true);

    // Bot count: 3 autofill - 1 kicked; the victim's leave refills one slot
    // (1 human -> base 2, minus the kick = 1 bot... base is autofill - humans).
    let mut status = handle.status();
    for _ in 0..40 {
        if status.map_name == "Crossroads" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = handle.status();
    }
    assert_eq!(status.map_name, "Crossroads");
    assert_eq!(status.humans, 1);
    // autofill 3 - 1 human = 2, minus one kicked bot = 1.
    assert_eq!(status.bots, 1);
}

#[tokio::test]
async fn room_heatmaps_sample_and_flush_to_authority() {
    use doors_net::AimPacket;
    use doors_server::{
        AuthorityAdapter, HeatmapAction, HeatmapActorKind, HeatmapDoorPhase, HeatmapIngestBody,
        HeatmapReportResponse, MatchReportBody, MatchReportResponse, OpenReservationAckBody,
        OpenReservationAckResponse,
    };
    use doors_sim::PendingWeaponKind;
    use std::sync::Mutex;
    use tokio::sync::oneshot;

    struct CaptureAuthority {
        heatmaps: Mutex<Vec<HeatmapIngestBody>>,
    }

    impl AuthorityAdapter for CaptureAuthority {
        fn enabled(&self) -> bool {
            true
        }
        fn report_match(&self, _body: MatchReportBody) -> oneshot::Receiver<MatchReportResponse> {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(MatchReportResponse {
                ok: true,
                ..Default::default()
            });
            rx
        }
        fn report_heatmaps(
            &self,
            body: HeatmapIngestBody,
        ) -> oneshot::Receiver<HeatmapReportResponse> {
            self.heatmaps.lock().unwrap().push(body);
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(HeatmapReportResponse {
                ok: true,
                inserted: Some(1),
                error: None,
            });
            rx
        }
        fn report_open_reservation_ack(
            &self,
            _body: OpenReservationAckBody,
        ) -> oneshot::Receiver<OpenReservationAckResponse> {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(OpenReservationAckResponse {
                ok: true,
                ..Default::default()
            });
            rx
        }
        fn close(&self, _flush: Duration) -> oneshot::Receiver<()> {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(());
            rx
        }
    }

    let courtyard = load_competitive("Courtyard");
    let crossroads = load_competitive("Crossroads");

    let capture = Arc::new(CaptureAuthority {
        heatmaps: Mutex::new(Vec::new()),
    });
    let config = RoomConfig {
        room_id: "easy".to_owned(),
        server_name: "Heatmap Test".to_owned(),
        mode_id: "easy".to_owned(),
        map_revision: courtyard.revision.clone(),
        max_humans: 8,
        autofill_bots: 0,
        match_duration_seconds: 450,
        map_rotation: Vec::new(),
        map_catalog: vec![courtyard.clone(), crossroads],
        intermission_seconds: 0,
        match_seed: 21,
        bot_difficulty: Default::default(),
        raid_catalog: Default::default(),
        join_password: None,
        no_bots_on_empty_server: false,
        authority_server_id: None,
    };
    let room = RunningRoom::spawn_with_authority(
        config,
        Arc::clone(&courtyard.collision),
        None,
        None,
        capture.clone(),
    );
    let handle = room.handle.clone();

    let (tx, _rx) = tokio::sync::mpsc::channel(64);
    let (reply_tx, reply_rx) = oneshot::channel();
    assert!(handle.send_command(RoomCommand::Join {
        session_id: "p1".to_owned(),
        account_id: Some("user_hm_test".to_owned()),
        username: "HeatmapTester".to_owned(),
        profile: Default::default(),
        event_tx: Some(tx),
        reply: Some(reply_tx),
    }));
    assert!(reply_rx.await.expect("join reply").is_ok());

    // Walk forward for enough ticks to hit at least one 6-tick heatmap sample, and fire a shot.
    for seq in 1..=12u32 {
        assert!(handle.send_command(RoomCommand::Input {
            session_id: "p1".to_owned(),
            frame: InputFrame {
                sequence: seq,
                keys: SNAP_KEY_FORWARD,
                yaw: 0.0,
                pitch: 0.0,
            },
        }));
    }
    assert!(handle.send_command(RoomCommand::Aim {
        session_id: "p1".to_owned(),
        kind: PendingWeaponKind::Shoot,
        pkt: AimPacket {
            yaw: 0.0,
            pitch: 0.0,
            origin: None,
            client_tick: None,
            sequence: None,
            last_applied_snapshot_tick: None,
        },
    }));
    tokio::time::sleep(Duration::from_millis(250)).await;

    // Admin map change flushes live heatmaps before switching to Crossroads.
    let claims = doors_server::admin::AdminActionClaims {
        sub: "user_hm_test".to_owned(),
        cmd: "change_map".to_owned(),
        args: doors_server::admin::AdminArgs::ChangeMap {
            map_name: "Crossroads".to_owned(),
        },
        exp: u64::MAX / 2,
        jti: "hm-jti-1".to_owned(),
        server_id: Some("easy".to_owned()),
    };
    assert!(handle.send_command(RoomCommand::AdminCommand {
        session_id: "p1".to_owned(),
        outcome: Ok(claims),
    }));

    for _ in 0..40 {
        if !capture.heatmaps.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let posted = capture.heatmaps.lock().unwrap().clone();
    assert_eq!(posted.len(), 1, "expected exactly one heatmap batch");
    let body = &posted[0];
    assert_eq!(body.server_id, "easy");
    assert_eq!(body.map_name, "Courtyard");
    assert!(body.batch_id.as_deref().is_some_and(|s| !s.is_empty()));
    assert!(body.match_key.as_deref().is_some_and(|s| !s.is_empty()));
    assert_eq!(body.cell_size, Some(1.0));
    assert_eq!(body.sessions.len(), 1);
    let session = &body.sessions[0];
    assert_eq!(session.actor_kind, HeatmapActorKind::Human);
    assert_eq!(session.actor_key, "user_hm_test");
    assert_eq!(session.actor_name, "HeatmapTester");
    let open = session
        .cells
        .get(&HeatmapDoorPhase::Open)
        .expect("open door phase cells");
    assert!(
        open.contains_key(&HeatmapAction::Walk),
        "expected walk cells in open phase: {:?}",
        open
    );
    assert!(
        open.contains_key(&HeatmapAction::Shoot),
        "expected shoot cells in open phase: {:?}",
        open
    );
}

#[tokio::test]
async fn admin_spectator_watches_without_taking_a_seat() {
    // The client sends `spectate=1`: a string on both transports.
    let auth: HandshakeAuth =
        serde_json::from_value(serde_json::json!({ "spectate": "1" })).unwrap();
    assert_eq!(auth.spectate, Some(true));

    let (rev, collision) = load_courtyard();
    let room = RunningRoom::spawn(
        RoomConfig {
            room_id: "spec".into(),
            server_name: "Spectate Test".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 1,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: Vec::new(),
            map_catalog: Vec::new(),
            intermission_seconds: 0,
            match_seed: 0x5bec,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
    );
    let handle = room.handle.clone();

    let (spec_tx, mut spec_rx) = tokio::sync::mpsc::channel(64);
    let (welcome_tx, welcome_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Spectate {
        session_id: "watcher".into(),
        event_tx: spec_tx,
        reply: welcome_tx,
    }));
    welcome_rx.await.expect("reply").expect("spectator welcome");

    // The only seat is still free, and the spectator hears the join.
    let (w_tx, w_rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Join {
        profile: Default::default(),
        session_id: "p1".into(),
        account_id: None,
        username: "Alice".into(),
        event_tx: None,
        reply: Some(w_tx),
    }));
    w_rx.await.expect("reply").expect("seat free");
    let joined = tokio::time::timeout(Duration::from_secs(2), spec_rx.recv())
        .await
        .expect("timeout")
        .expect("open");
    assert_eq!(
        read_header(&mut ByteReader::new(&joined)).map(|(op, _)| op),
        Some(NetOpcode::PlayerJoined)
    );

    // Ready resyncs a spectator like any client.
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(handle.send_command(RoomCommand::Ready {
        session_id: "watcher".into(),
        reply: tx,
    }));
    assert_eq!(rx.await.expect("resync").len(), 2);

    assert!(handle.send_command(RoomCommand::Leave {
        session_id: "watcher".into(),
        intentional: true,
    }));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(handle.status().human_count, 1);
}
