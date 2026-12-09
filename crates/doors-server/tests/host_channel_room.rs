//! A live room with a fake population director on the in-process channel:
//! hello on boot, a put swaps a boot `botN` for the identity, the accept
//! comes after the pawn event, and dropping the room ends the channel.

use doors_bot_protocol::default_map_revision;
use doors_server::host_channel::{
    ChurnPolicy, DirectorToHost, HostToDirector, PoolIdentity, RoomHostChannel, VoteSeedPolicy,
};
use doors_server::{NoopAuthorityAdapter, RoomConfig, RunningRoom};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::sync::mpsc;

fn courtyard() -> (String, Arc<MapCollision>) {
    let path = doors_test_assets::map("arena/Courtyard");
    let map = DoorsMap::from_json_str(&std::fs::read_to_string(path).expect("read")).expect("parse");
    (default_map_revision(&map), Arc::new(MapCollision::new(map, WindowBody::Human)))
}

fn identity(n: u32, name: &str) -> PoolIdentity {
    PoolIdentity {
        id: format!("pool-{n}"),
        name: name.into(),
        account_id: Some(format!("acct_test_{n:02}")),
        equipment: None,
        skills: None,
        xp: Some(10),
        rank_id: None,
        founder_badge: false,
        initial_ping_ms: Some(55),
        profile: "community".into(),
        profile_data: None,
    }
}

async fn next(rx: &mut mpsc::UnboundedReceiver<HostToDirector>) -> Option<HostToDirector> {
    tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("director message in time")
}

#[tokio::test]
async fn room_talks_to_a_director_over_the_in_process_channel() {
    let (rev, collision) = courtyard();
    let (to_director, mut from_room) = mpsc::unbounded_channel();
    let (to_room, from_director) = std::sync::mpsc::channel();
    let room = RunningRoom::spawn_with_host_channel(
        RoomConfig {
            room_id: "0".into(),
            server_name: "Easy".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 8,
            autofill_bots: 4,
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
        None,
        Arc::new(NoopAuthorityAdapter),
        Arc::new(AtomicBool::new(false)),
        None,
        None,
        Some(RoomHostChannel { to_director, from_director }),
    );

    assert_eq!(
        next(&mut from_room).await,
        Some(HostToDirector::Hello { runtime_id: "easy".into(), map: "Courtyard".into(), max_players: 8 })
    );

    to_room
        .send(DirectorToHost::SetPolicy {
            churn: Some(ChurnPolicy { band: 1, human_mirror_chance: 0.3, min_delay_ms: 60_000, max_delay_ms: 60_000 }),
            seed_map_votes: Some(VoteSeedPolicy { min_share: 0.2, max_share: 0.8 }),
        })
        .unwrap();
    // The second row has a blank name: the room drops it without a word, as
    // the TS line parser does.
    to_room.send(DirectorToHost::PutIdentities(vec![identity(1, "Ada"), identity(2, "  ")])).unwrap();

    let Some(HostToDirector::PawnTook { identity_id, pawn_id }) = next(&mut from_room).await else {
        panic!("expected pawn-took");
    };
    assert_eq!(identity_id, "pool-1");
    assert!(pawn_id.starts_with("bot:"), "{pawn_id}");
    assert_eq!(
        next(&mut from_room).await,
        Some(HostToDirector::IdentitiesAccepted { accepted: vec!["pool-1".into()], dropped: Vec::new() })
    );
    to_room.send(DirectorToHost::SetPing { pawn_id, ping_ms: 61.0 }).unwrap();

    // Four bodies still: three `botN` and the pool pawn.
    let mut names = Vec::new();
    for _ in 0..50 {
        let status = room.handle.status();
        names = status.board.iter().filter(|e| e.is_bot).map(|e| e.name.clone()).collect();
        names.sort();
        if names.contains(&"Ada".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(names.contains(&"Ada".to_owned()), "{names:?}");
    assert_eq!(names.iter().filter(|n| n.starts_with("bot")).count(), 3, "{names:?}");

    drop(room);
    // The room thread is gone, so its sender is too.
    assert_eq!(next(&mut from_room).await, None);
}
