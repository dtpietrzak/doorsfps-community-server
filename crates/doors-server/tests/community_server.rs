//! The community server product (mP P3): config.json parsing (ported from
//! the TS `host/loadConfig_test.ts`), map planning, the join password over a
//! real WebSocket, and `noBotsOnEmptyServer`.

use doors_bot_builtin::BuiltinBotBrain;
use doors_server::community::{
    MapPlanError, brain_command, community_room_config, config_path_candidates, config_summary,
    find_maps_root, map_dir_candidates, plan_maps,
};
use doors_server::config::{
    BotDifficulty, DEFAULT_AUTOFILL_BOTS, DEFAULT_MAX_PLAYERS, MATCH_DURATION_SECONDS_MAX,
    MATCH_DURATION_SECONDS_MIN, MAX_PLAYERS_MAX, MAX_PLAYERS_MIN, ServerBrainConfig, ServerConfig,
    parse_server_config,
};
use doors_server::maps::{COMMUNITY_MAP_POOLS, MapStore};
use doors_server::{OpenCommunityVerifier, RoomRegistry, RunningRoom, build_http_ws_router};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn cfg(v: serde_json::Value) -> ServerConfig {
    parse_server_config(&v)
}

// ── loadConfig_test.ts ──────────────────────────────────────────────────────

#[test]
fn empty_object_uses_defaults() {
    let c = cfg(json!({}));
    assert_eq!(c.max_players, DEFAULT_MAX_PLAYERS);
    assert_eq!(c.max_players, 8);
    assert_eq!(c.match_duration_seconds, 15 * 60);
    assert_eq!(c.map, None);
    assert_eq!(c.bots.autofill_bots, DEFAULT_AUTOFILL_BOTS);
    assert_eq!(c.bots.difficulty, BotDifficulty::Easy);
    assert!(c.bots.no_bots_on_empty_server);
    assert_eq!(c.bots.brain, ServerBrainConfig::default());
    assert_eq!(c.password, None);
}

#[test]
fn password_optional() {
    assert_eq!(cfg(json!({})).password, None);
    assert_eq!(cfg(json!({ "password": "" })).password, None);
    assert_eq!(cfg(json!({ "password": "   " })).password, None);
    assert_eq!(cfg(json!({ "password": 12 })).password, None);
    assert_eq!(cfg(json!({ "password": " secret " })).password.as_deref(), Some("secret"));
    assert_eq!(cfg(json!({ "password": "a".repeat(80) })).password.unwrap().len(), 64);
}

#[test]
fn reads_max_players_and_match_duration() {
    let c = cfg(json!({ "maxPlayers": 12, "matchDurationSeconds": 600, "bots": { "autofillBots": 6 } }));
    assert_eq!(c.max_players, 12);
    assert_eq!(c.match_duration_seconds, 600);
    assert_eq!(c.map, None);
    assert_eq!(c.bots.autofill_bots, 6);
    assert_eq!(c.bots.difficulty, BotDifficulty::Easy);
    assert!(c.bots.no_bots_on_empty_server);
}

#[test]
fn reads_map() {
    assert_eq!(cfg(json!({ "map": "Pillars" })).map.as_deref(), Some("Pillars"));
    assert_eq!(cfg(json!({ "map": "  Crossroads  " })).map.as_deref(), Some("Crossroads"));
    assert_eq!(cfg(json!({ "map": "" })).map, None);
    assert_eq!(cfg(json!({ "map": "   " })).map, None);
    assert_eq!(cfg(json!({ "map": null })).map, None);
}

#[test]
fn map_rotation_optional() {
    assert_eq!(cfg(json!({})).map_rotation, None);
    assert_eq!(cfg(json!({ "mapRotation": null })).map_rotation, None);
    assert_eq!(cfg(json!({ "mapRotation": "Pillars" })).map_rotation, None);
    assert_eq!(cfg(json!({ "mapRotation": [] })).map_rotation, Some(vec![]));
    assert_eq!(
        cfg(json!({ "mapRotation": ["Pillars", "  Crossroads  ", "", "pillars", 12, null] }))
            .map_rotation,
        Some(vec!["Pillars".to_owned(), "Crossroads".to_owned()])
    );
}

#[test]
fn reads_bots() {
    assert_eq!(cfg(json!({ "bots": { "autofillBots": 6 } })).bots.autofill_bots, 6);
    for (raw, want) in [
        ("hard", BotDifficulty::Hard),
        ("EASY", BotDifficulty::Easy),
        ("medium", BotDifficulty::Medium),
        ("extreme", BotDifficulty::Easy),
    ] {
        assert_eq!(cfg(json!({ "bots": { "difficulty": raw } })).bots.difficulty, want, "{raw}");
    }
    assert!(!cfg(json!({ "bots": { "noBotsOnEmptyServer": false } })).bots.no_bots_on_empty_server);
    assert!(cfg(json!({ "bots": { "noBotsOnEmptyServer": true } })).bots.no_bots_on_empty_server);
    assert!(cfg(json!({ "bots": {} })).bots.no_bots_on_empty_server);
}

#[test]
fn floors_and_clamps() {
    assert_eq!(cfg(json!({ "bots": { "autofillBots": 3.9 } })).bots.autofill_bots, 3);
    assert_eq!(cfg(json!({ "bots": { "autofillBots": -2 } })).bots.autofill_bots, 0);
    assert_eq!(cfg(json!({ "maxPlayers": 12.9 })).max_players, 12);
    assert_eq!(cfg(json!({ "maxPlayers": 0 })).max_players, MAX_PLAYERS_MIN);
    assert_eq!(cfg(json!({ "maxPlayers": -5 })).max_players, MAX_PLAYERS_MIN);
    assert_eq!(cfg(json!({ "maxPlayers": 999 })).max_players, MAX_PLAYERS_MAX);
    assert_eq!(cfg(json!({ "matchDurationSeconds": 90.7 })).match_duration_seconds, 90);
    assert_eq!(cfg(json!({ "matchDurationSeconds": 10 })).match_duration_seconds, MATCH_DURATION_SECONDS_MIN);
    assert_eq!(
        cfg(json!({ "matchDurationSeconds": 99_999 })).match_duration_seconds,
        MATCH_DURATION_SECONDS_MAX
    );
}

#[test]
fn invalid_types_fall_back_to_default() {
    let d = ServerConfig::default();
    assert_eq!(cfg(json!({ "bots": { "autofillBots": "nope" } })).bots.autofill_bots, d.bots.autofill_bots);
    assert_eq!(cfg(json!(null)).bots.autofill_bots, d.bots.autofill_bots);
    assert_eq!(cfg(json!({ "bots": { "difficulty": 12 } })).bots.difficulty, d.bots.difficulty);
    assert_eq!(
        cfg(json!({ "bots": { "noBotsOnEmptyServer": "yes" } })).bots.no_bots_on_empty_server,
        d.bots.no_bots_on_empty_server
    );
    assert_eq!(cfg(json!({ "maxPlayers": "lots" })).max_players, d.max_players);
    assert_eq!(cfg(json!({ "matchDurationSeconds": "long" })).match_duration_seconds, d.match_duration_seconds);
    assert_eq!(cfg(json!({ "map": 12 })).map, None);
    assert_eq!(cfg(json!({ "map": true })).map, None);
    assert_eq!(cfg(json!({ "mapRotation": 12 })).map_rotation, None);
    let builtin = ServerBrainConfig::default();
    assert_eq!(cfg(json!({})).bots.brain, builtin);
    assert_eq!(cfg(json!({ "bots": { "brain": "builtin" } })).bots.brain, builtin);
    assert_eq!(cfg(json!({ "bots": { "brain": [] } })).bots.brain, builtin);
    assert_eq!(cfg(json!({ "bots": { "brain": ["deno", ""] } })).bots.brain, builtin);
    assert_eq!(cfg(json!({ "bots": { "brain": ["deno", 1] } })).bots.brain, builtin);
    assert_eq!(cfg(json!({ "bots": { "brain": "deno run brain.ts" } })).bots.brain, builtin);
    assert_eq!(
        cfg(json!({ "bots": { "brain": ["deno", "run", "-A", " brain.ts "] } })).bots.brain,
        ServerBrainConfig::Command(vec!["deno".into(), "run".into(), "-A".into(), "brain.ts".into()])
    );
}

#[test]
fn shipped_default_config_needs_a_password() {
    // config.json as shipped: empty password, so the server refuses to start
    // until the operator sets one.
    let shipped = doors_test_assets::default_config();
    let c = doors_server::config::load_server_config_file(&shipped).expect("shipped config.json");
    assert_eq!(c.password, None);
}

// ── discovery, maps, room config ────────────────────────────────────────────

#[test]
fn discovery_lists() {
    let exe = Path::new("/opt/doors");
    assert_eq!(
        config_path_candidates(None, Some(exe)),
        vec![PathBuf::from("config.json"), exe.join("config.json")]
    );
    assert_eq!(config_path_candidates(Some(Path::new("x.json")), Some(exe)), vec![PathBuf::from("x.json")]);
    assert_eq!(map_dir_candidates(None, Some(exe)), vec![PathBuf::from("maps"), exe.join("maps")]);
    let root = doors_test_assets::maps_dir();
    assert_eq!(find_maps_root(&[PathBuf::from("/nope"), root.clone()]), Some(root));
}

fn store() -> MapStore {
    MapStore::load_pools(&doors_test_assets::maps_dir(), COMMUNITY_MAP_POOLS).unwrap()
}

#[test]
fn community_store_is_competitive_only() {
    let s = store();
    assert!(s.len() >= 4);
    assert!(s.iter().all(|m| !m.collision.map.is_zombots()));
    assert!(s.get("courtyard").is_some());
    assert_eq!(s.find("Courtyard.doors.json").map(|m| m.name.as_str()), Some("Courtyard"));
}

#[test]
fn rotation_narrows_and_orders_the_catalog() {
    let s = store();
    let c = cfg(json!({ "mapRotation": ["crossroads", "Nowhere", "Courtyard", "CROSSROADS"] }));
    let plan = plan_maps(&s, &c, |_| 0).unwrap();
    let names: Vec<&str> = plan.catalog.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Crossroads", "Courtyard"]);
    assert_eq!(plan.missing, ["Nowhere"]);
    assert_eq!(plan.start.name, "Crossroads");
}

#[test]
fn starting_map_by_name_stem_or_random_within_rotation() {
    let s = store();
    let by_name = plan_maps(&s, &cfg(json!({ "map": "courtyard" })), |_| 0).unwrap();
    assert_eq!(by_name.start.name, "Courtyard");
    let by_file = plan_maps(&s, &cfg(json!({ "map": "Courtyard.doors.json" })), |_| 0).unwrap();
    assert_eq!(by_file.start.name, "Courtyard");
    // A starting map outside the rotation is ignored (random within it).
    let outside = plan_maps(
        &s,
        &cfg(json!({ "map": "Courtyard", "mapRotation": ["Crossroads"] })),
        |n| n - 1,
    )
    .unwrap();
    assert_eq!(outside.start.name, "Crossroads");
    let random = plan_maps(&s, &cfg(json!({})), |n| n - 1).unwrap();
    assert_eq!(random.start.name, random.catalog.last().unwrap().name);
}

#[test]
fn unresolvable_rotation_and_empty_store_are_errors() {
    let s = store();
    match plan_maps(&s, &cfg(json!({ "mapRotation": ["Nowhere"] })), |_| 0) {
        Err(MapPlanError::RotationEmpty { requested, available }) => {
            assert_eq!(requested, ["Nowhere"]);
            assert!(available.iter().any(|n| n == "Courtyard"));
        }
        other => panic!("expected RotationEmpty, got {:?}", other.err()),
    }
    assert!(matches!(
        plan_maps(&MapStore::default(), &cfg(json!({})), |_| 0),
        Err(MapPlanError::NoMaps)
    ));
}

#[test]
fn room_config_carries_the_host_settings() {
    let s = store();
    let c = cfg(json!({
        "password": "pw", "maxPlayers": 10, "matchDurationSeconds": 300,
        "mapRotation": ["Crossroads", "Courtyard"],
        "bots": { "autofillBots": 6, "difficulty": "hard", "noBotsOnEmptyServer": false }
    }));
    let plan = plan_maps(&s, &c, |_| 0).unwrap();
    let rc = community_room_config(&c, "Friday Night", &plan, 7);
    assert_eq!(rc.server_name, "Friday Night");
    assert_eq!(rc.mode_id, "community");
    assert_eq!(rc.max_humans, 10);
    assert_eq!(rc.autofill_bots, 6);
    assert_eq!(rc.match_duration_seconds, 300);
    assert_eq!(rc.bot_difficulty, BotDifficulty::Hard);
    assert_eq!(rc.join_password.as_deref(), Some("pw"));
    assert!(!rc.no_bots_on_empty_server);
    assert_eq!(rc.map_rotation, ["Crossroads", "Courtyard"]);
    assert_eq!(rc.map_catalog.len(), 2);
    assert!(rc.raid_catalog.raids.is_empty());
    let summary = config_summary(&c);
    assert!(summary.contains("password=set") && !summary.contains("pw,"), "{summary}");
}

#[test]
fn cli_brain_wins_over_config() {
    let c = cfg(json!({ "bots": { "brain": ["node", "bot.js"] } }));
    let cli = vec!["python3".to_owned(), "b.py".to_owned()];
    assert_eq!(brain_command(Some(&cli), &c), Some(cli.clone()));
    assert_eq!(brain_command(None, &c), Some(vec!["node".to_owned(), "bot.js".to_owned()]));
    assert_eq!(brain_command(None, &cfg(json!({}))), None);
}

// ── live room: password + empty-server bots ─────────────────────────────────

async fn serve_room(c: &ServerConfig) -> (RunningRoom, std::net::SocketAddr) {
    let (room, addr, _) = serve_room_with_registry(c).await;
    (room, addr)
}

async fn serve_room_with_registry(
    c: &ServerConfig,
) -> (RunningRoom, std::net::SocketAddr, RoomRegistry) {
    let s = store();
    let plan = plan_maps(&s, c, |_| 0).unwrap();
    let rc = community_room_config(c, "Test", &plan, 1);
    let room = RunningRoom::spawn(rc, Arc::clone(&plan.start.collision), Some(Box::new(BuiltinBotBrain::new())));
    let registry = RoomRegistry::new(Arc::new(OpenCommunityVerifier));
    registry.insert(room.handle.clone(), true);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = build_http_ws_router(registry.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (room, addr, registry)
}

/// Joins over WS: `Ok` on the Welcome, `Err(reason)` on a refusal close.
async fn ws_join(addr: std::net::SocketAddr, query: &str) -> Result<(), String> {
    ws_join_as(addr, "Ada", query).await.map(drop)
}

type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// [`ws_join`] with a name; `Ok` keeps the socket so the player stays connected.
async fn ws_join_as(addr: std::net::SocketAddr, name: &str, query: &str) -> Result<Ws, String> {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    let url = format!("ws://{addr}/ws?name={name}&proto={}{query}", doors_net::GAME_PROTO);
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.expect("upgrade is accepted");
    match tokio::time::timeout(Duration::from_secs(5), ws.next()).await.expect("first frame") {
        Some(Ok(Message::Binary(_))) => Ok(ws),
        Some(Ok(Message::Close(Some(frame)))) => {
            assert_eq!(u16::from(frame.code), doors_server::net_server::JOIN_REFUSED_CLOSE);
            Err(frame.reason.to_string())
        }
        other => panic!("unexpected first frame: {other:?}"),
    }
}

#[tokio::test]
async fn room_refusals_reach_the_client_with_their_reason() {
    // TS `admitJoin` order: draining, name taken, full.
    let c = cfg(json!({
        "maxPlayers": 2,
        "bots": { "autofillBots": 1, "noBotsOnEmptyServer": false },
    }));
    let (room, addr) = serve_room(&c).await;
    for _ in 0..40 {
        if room.handle.status().bots > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(room.handle.status().bots > 0, "the fill bot is in");
    // A name held by a bot (any case) is taken; the client says "That name is
    // already taken on this server".
    assert_eq!(ws_join_as(addr, "BOT1", "").await.err(), Some("NAME_TAKEN".into()));

    let _ada = ws_join_as(addr, "Ada", "").await.expect("first human joins");
    // The same guest name in another case is the same guest coming back
    // (TS `findSessionConflict` is case-insensitive): it reclaims, not refused.
    let _ada_again = ws_join_as(addr, "ada", "").await.expect("same guest reclaims");
    let _bea = ws_join_as(addr, "Bea", "").await.expect("second human joins");
    for _ in 0..40 {
        if room.handle.status().humans == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(room.handle.status().humans, 2, "the reclaim did not add a third human");
    assert_eq!(ws_join_as(addr, "Cy", "").await.err(), Some("SERVER_FULL".into()));
}

/// Joins over WebTransport; `Err(code)` from the server's refusal frame.
async fn wt_join(port: u16, hash: wtransport::tls::Sha256Digest, auth: serde_json::Value) -> Result<(), String> {
    let config = wtransport::ClientConfig::builder()
        .with_bind_default()
        .with_server_certificate_hashes([hash])
        .build();
    let endpoint = wtransport::Endpoint::client(config).unwrap();
    let conn = endpoint.connect(format!("https://127.0.0.1:{port}/wt")).await.expect("session");
    let (mut send, mut recv) = conn.open_bi().await.unwrap().await.unwrap();
    let body = auth.to_string().into_bytes();
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&body);
    send.write_all(&frame).await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let first = loop {
        if buf.len() >= 4 {
            let len = u32::from_be_bytes(buf[..4].try_into().unwrap()) as usize;
            if buf.len() >= 4 + len {
                break buf[4..4 + len].to_vec();
            }
        }
        match tokio::time::timeout(Duration::from_secs(5), recv.read(&mut chunk)).await {
            Ok(Ok(Some(n))) => buf.extend_from_slice(&chunk[..n]),
            other => panic!("stream ended before a frame: {other:?}"),
        }
    };
    if first.first() == Some(&doors_net::GAME_PROTO) {
        return Ok(());
    }
    let v: serde_json::Value = serde_json::from_slice(&first).expect("refusal frame is JSON");
    Err(v["refused"].as_str().expect("refused code").to_owned())
}

#[tokio::test]
async fn webtransport_refusals_carry_their_reason() {
    let c = cfg(json!({ "password": "hunter2", "bots": { "autofillBots": 0 } }));
    let (_room, _addr, registry) = serve_room_with_registry(&c).await;
    let identity = wtransport::Identity::self_signed(["localhost", "127.0.0.1"]).unwrap();
    let hash = identity.certificate_chain().as_slice()[0].hash();
    let reg = registry.clone();
    tokio::spawn(async move {
        let _ = doors_server::net_server::serve_webtransport(
            "127.0.0.1:0".parse().unwrap(),
            doors_server::tls::webtransport_tls_from_identity(identity),
            reg,
        )
        .await;
    });
    let mut port = None;
    for _ in 0..40 {
        port = registry.webtransport_port();
        if port.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let port = port.expect("WebTransport bound");
    let proto = doors_net::GAME_PROTO;
    // Token / password refusal (before the room).
    assert_eq!(
        wt_join(port, hash.clone(), json!({ "name": "Ada", "proto": proto, "password": "nope" })).await,
        Err("PASSWORD_INVALID".into())
    );
    // Accepted: the first frame is the Welcome game packet.
    assert_eq!(
        wt_join(port, hash.clone(), json!({ "name": "Ada", "proto": proto, "password": "hunter2" })).await,
        Ok(())
    );
}

#[tokio::test]
async fn join_password_is_required_and_status_says_so() {
    let c = cfg(json!({ "password": "hunter2", "bots": { "autofillBots": 0 } }));
    let (room, addr) = serve_room(&c).await;
    assert!(room.handle.status().password_required);
    // The client shows these as Find's password messages (`friendlyError`).
    assert_eq!(ws_join(addr, "").await, Err("PASSWORD_REQUIRED".into()));
    assert_eq!(ws_join(addr, "&password=wrong").await, Err("PASSWORD_INVALID".into()));
    assert_eq!(ws_join(addr, "&password=hunter2").await, Ok(()));
}

#[tokio::test]
async fn no_bots_while_empty_then_fill_once_a_human_joins() {
    let c = cfg(json!({ "password": "pw", "bots": { "autofillBots": 4, "noBotsOnEmptyServer": true } }));
    let (room, addr) = serve_room(&c).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(room.handle.status().bots, 0, "empty server keeps no bots");

    let url = format!("ws://{addr}/ws?name=Ada&password=pw&proto={}", doors_net::GAME_PROTO);
    let (_ws, _) = tokio_tungstenite::connect_async(url).await.expect("join");
    let mut bots = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        bots = room.handle.status().bots;
        if bots > 0 {
            break;
        }
    }
    assert!(bots > 0, "bots fill once a human is connected");

    // The other setting: bots play on an empty server.
    let c2 = cfg(json!({ "password": "pw", "bots": { "autofillBots": 4, "noBotsOnEmptyServer": false } }));
    let (room2, _addr2) = serve_room(&c2).await;
    let mut bots2 = 0;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        bots2 = room2.handle.status().bots;
        if bots2 > 0 {
            break;
        }
    }
    assert!(bots2 > 0, "noBotsOnEmptyServer=false fills an empty server");
}

// ── bring-your-own brain (mP P4, Gate P item 4) ─────────────────────────────

/// Delegates to the external brain and records what it answered.
struct Recording {
    inner: doors_bot_protocol::SubprocessBrain,
    seen: Arc<std::sync::Mutex<Vec<(String, bool)>>>,
}

impl doors_bot_protocol::BotBrain for Recording {
    fn engine_version(&self) -> &str {
        self.inner.engine_version()
    }
    fn load_map(&mut self, revision: &str, collision: Arc<doors_world::MapCollision>) {
        self.inner.load_map(revision, collision);
    }
    fn synchronize_bots(&mut self, bots: &[doors_bot_protocol::BotDefinition]) {
        self.inner.synchronize_bots(bots);
    }
    fn think_batch(
        &mut self,
        input: &doors_bot_protocol::ThinkBatchInput,
    ) -> Option<doors_bot_protocol::ThinkBatchOutput> {
        let out = self.inner.think_batch(input);
        if let Some(out) = &out {
            let mut seen = self.seen.lock().unwrap();
            for d in &out.decisions {
                let forward = d.action.as_ref().and_then(|a| a.input).is_some_and(|i| i.forward);
                seen.push((d.bot_id.clone(), forward));
            }
        }
        out
    }
    fn shutdown(&mut self) {
        self.inner.shutdown();
    }
}

#[tokio::test]
async fn shipped_typescript_brain_drives_the_fill_bots_of_a_live_room() {
    let ts = doors_test_assets::walk_to_door_ts();
    let c = cfg(json!({
        "password": "pw",
        "bots": {
            "autofillBots": 3,
            "noBotsOnEmptyServer": false,
            "brain": ["node", ts.to_str().unwrap()],
        },
    }));
    let cmd = brain_command(None, &c).expect("config names the brain");
    let args: Vec<&str> = cmd[1..].iter().map(String::as_str).collect();
    let inner = doors_bot_protocol::SubprocessBrain::spawn(&cmd[0], &args, "community-test")
        .expect("spawn node (is node installed?)");
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let command = Recording { inner, seen: Arc::clone(&seen) };
    // As the binary wires it: fill + balance to the command, the rest built-in.
    let brain = doors_server::brain_router::RoleRoutedBrain::command(
        Box::new(command),
        Box::new(BuiltinBotBrain::new()),
    );

    let s = store();
    let plan = plan_maps(&s, &c, |_| 0).unwrap();
    let rc = community_room_config(&c, "BYO brain", &plan, 1);
    let room = RunningRoom::spawn(rc, Arc::clone(&plan.start.collision), Some(Box::new(brain)));

    let mut bots = std::collections::BTreeSet::new();
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        bots = seen.lock().unwrap().iter().filter(|(_, f)| *f).map(|(id, _)| id.clone()).collect();
        if bots.len() >= 3 {
            break;
        }
    }
    assert_eq!(room.handle.status().bots, 3);
    assert!(bots.len() >= 3, "every fill bot walks on the brain's orders, got {bots:?}");
    room.handle.stop();
}
