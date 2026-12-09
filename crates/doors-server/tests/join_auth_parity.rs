//! D5 join auth parity tests: Rust counterparts of
//! - `server-community/authority/openAdmission_test.ts`
//! - `server-community/authority/rankedAuth_test.ts`
//! - `server-community/runtime/joinAuth_test.ts`
//!
//! Plus live local join tests for guest / owner / reclaim / replayed tokens.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use doors_bot_protocol::default_map_revision;
use doors_net::GAME_PROTO;
use doors_server::auth::{
    ADMIN_TOKEN_TYPE, Ed25519AuthorityVerifier, HandshakeAuth, JOIN_TOKEN_TYPE, JoinRoomContext,
    JoinVerifier, OPEN_OFFICIAL_SERVER_IDS, OpenAdmissionConsumeResult, OpenAdmissionStore,
    OpenAssignmentClaims, OpenCommunityVerifier, ParsedOpenAssignment, ServerJoinMode,
    is_open_official_server_id, join_errors, join_passwords_match, open_admission_subject_key,
    parse_open_assignment_claims, parse_open_assignment_required,
};
use doors_server::authority::{
    AuthorityAdapter, HeatmapIngestBody, HeatmapReportResponse, MatchReportBody,
    MatchReportResponse, OpenReservationAckBody, OpenReservationAckResponse,
    OpenReservationAckStatus,
};
use doors_server::profile::{apply_profile, profile_from_claims, profile_from_join_claims};
use doors_server::{RoomCommand, RoomConfig, RunningRoom};
use doors_sim::{EntityRole, Player, SkillId, Team};
use doors_world::{DoorsMap, MapCollision, WindowBody};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Map, Value, json};
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now_sec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn sign_raw(sk: &SigningKey, kid: &str, typ: &str, payload: &Value) -> String {
    let header_json = json!({ "alg": "EdDSA", "kid": kid, "typ": typ });
    let header_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header_json).unwrap());
    let payload_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(payload).unwrap());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig = sk.sign(signing_input.as_bytes());
    format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

fn test_verifier(seed: u8) -> (SigningKey, Ed25519AuthorityVerifier) {
    let sk = SigningKey::from_bytes(&[seed; 32]);
    let verifier = Ed25519AuthorityVerifier::from_raw_key("current", sk.verifying_key().to_bytes())
        .expect("verifier");
    (sk, verifier)
}

fn auth_with_token(token: String) -> HandshakeAuth {
    HandshakeAuth {
        token: Some(token),
        proto: Some(GAME_PROTO),
        ..Default::default()
    }
}

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

// ---------------------------------------------------------------------------
// openAdmission_test.ts counterparts
// ---------------------------------------------------------------------------

#[test]
fn open_admission_subject_keys_distinguish_account_vs_guest() {
    assert_eq!(
        open_admission_subject_key(Some("user_1"), "Alice"),
        "account:user_1"
    );
    assert_eq!(open_admission_subject_key(None, "Alice"), "guest:alice");
    assert_eq!(
        open_admission_subject_key(Some("   "), "  Alice "),
        "guest:alice"
    );
}

#[test]
fn open_admission_jti_accepts_once_and_reclaims_same_subject() {
    let mut store = OpenAdmissionStore::new();
    let now = now_sec();
    let exp = now + 60;
    let subject = open_admission_subject_key(Some("user_a"), "A");
    assert_eq!(
        store.consume("jti_1", exp, &subject, now),
        OpenAdmissionConsumeResult::Accepted
    );
    assert_eq!(
        store.consume("jti_1", exp, &subject, now),
        OpenAdmissionConsumeResult::Reclaim
    );
    assert_eq!(store.len(), 1);
}

#[test]
fn open_admission_jti_rejects_cross_subject_replay() {
    let mut store = OpenAdmissionStore::new();
    let now = now_sec();
    let exp = now + 60;
    assert_eq!(
        store.consume(
            "jti_2",
            exp,
            &open_admission_subject_key(Some("user_a"), "A"),
            now
        ),
        OpenAdmissionConsumeResult::Accepted
    );
    assert_eq!(
        store.consume(
            "jti_2",
            exp,
            &open_admission_subject_key(Some("user_b"), "B"),
            now
        ),
        OpenAdmissionConsumeResult::Replay
    );
}

#[test]
fn open_admission_jti_rejects_expired_tokens() {
    let mut store = OpenAdmissionStore::new();
    let now = now_sec();
    assert_eq!(
        store.consume(
            "jti_exp",
            now - 1,
            &open_admission_subject_key(None, "Gone"),
            now
        ),
        OpenAdmissionConsumeResult::Replay
    );
}

// ---------------------------------------------------------------------------
// rankedAuth_test.ts counterparts
// ---------------------------------------------------------------------------

#[test]
fn open_official_server_ids_and_detection_match_ts() {
    assert_eq!(OPEN_OFFICIAL_SERVER_IDS, ["easy", "medium", "hard"]);

    // Open authentic ids
    assert!(is_open_official_server_id(Some("easy"), None));
    assert!(is_open_official_server_id(Some("medium"), None));
    assert!(is_open_official_server_id(Some("hard"), None));
    assert!(is_open_official_server_id(Some("g01/hard"), None));
    assert!(is_open_official_server_id(Some("g01/hard/2"), None));
    assert!(is_open_official_server_id(Some("MEDIUM"), None));
    assert!(is_open_official_server_id(Some(" hard "), None));
    assert!(is_open_official_server_id(Some("g00/0"), Some("easy")));
    assert!(is_open_official_server_id(Some("g00/1"), Some("hard")));
    assert!(is_open_official_server_id(Some("g00/3"), Some("medium")));

    // Co-op occupancies
    assert!(is_open_official_server_id(Some("raid"), None));
    assert!(is_open_official_server_id(Some("g00/4"), Some("raid")));
    assert!(is_open_official_server_id(Some("zombots"), None));
    assert!(is_open_official_server_id(Some("g00/5"), Some("zombots")));
    assert!(is_open_official_server_id(
        Some("local/5"),
        Some(" ZOMBOTS ")
    ));

    // Rejects ranked and unknown ids
    assert!(!is_open_official_server_id(Some("ranked"), None));
    assert!(!is_open_official_server_id(Some(""), None));
    assert!(!is_open_official_server_id(None, None));
    assert!(!is_open_official_server_id(Some("open-medium"), None));
    assert!(!is_open_official_server_id(Some("g00/0"), None));
    assert!(!is_open_official_server_id(Some("g00/2"), Some("ranked")));
    assert!(!is_open_official_server_id(
        Some("g00/4"),
        Some("community")
    ));
}

#[test]
fn parse_open_assignment_claims_requires_both_or_neither() {
    assert_eq!(
        parse_open_assignment_claims(&Map::new(), false),
        ParsedOpenAssignment::Absent
    );
    assert_eq!(
        parse_open_assignment_claims(
            &obj(json!({ "assignmentId": "osr_1", "jti": "jti_1" })),
            false
        ),
        ParsedOpenAssignment::Present(OpenAssignmentClaims {
            assignment_id: "osr_1".into(),
            jti: "jti_1".into(),
        })
    );
    assert_eq!(
        parse_open_assignment_claims(&obj(json!({ "assignmentId": "osr_1" })), false),
        ParsedOpenAssignment::Invalid
    );
    assert_eq!(
        parse_open_assignment_claims(&obj(json!({ "jti": "jti_1" })), false),
        ParsedOpenAssignment::Invalid
    );
    assert_eq!(
        parse_open_assignment_claims(&Map::new(), true),
        ParsedOpenAssignment::Invalid
    );
}

#[test]
fn expired_and_partial_assignment_tokens_are_rejected() {
    let (sk, verifier) = test_verifier(11);
    let now = now_sec();

    let expired = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_x",
            "username": "ExpiredOpen",
            "serverId": "g00/0",
            "modeId": "easy",
            "assignmentId": "osr_exp",
            "jti": "jti_exp",
            "exp": now - 1,
        }),
    );
    assert!(
        verifier
            .verify_ranked_join_token(&expired, Some("g00/0"), true, now)
            .is_err()
    );

    // Partial assignment claims (assignmentId without jti) are always rejected.
    let partial = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_partial",
            "username": "Partial",
            "serverId": "g00/0",
            "assignmentId": "osr_partial",
            "exp": now + 60,
        }),
    );
    assert!(
        verifier
            .verify_ranked_join_token(&partial, Some("g00/0"), false, now)
            .is_err()
    );
}

#[test]
fn join_token_scope_round_trips_and_feature_flag_rollback_matches_ts() {
    let (sk, verifier) = test_verifier(12);
    let now = now_sec();

    let scoped = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_scope",
            "username": "Scoped",
            "serverId": "ranked",
            "shotgun": 1,
            "scope": 4,
            "crosshair": 2,
            "exp": now + 60,
        }),
    );
    let claims = verifier
        .verify_ranked_join_token(&scoped, Some("ranked"), false, now)
        .expect("scoped token");
    let profile = profile_from_join_claims(&claims);
    assert_eq!(profile.equipment.shotgun, 1);
    assert_eq!(profile.equipment.scope, 4);
    assert_eq!(profile.equipment.crosshair, 2);

    // Omitted scope defaults to 0 (Standard), and omitted assignment claims pass when required=false
    // but fail when required=true.
    let plain = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_open",
            "username": "OpenPlayer",
            "serverId": "g00/0",
            "modeId": "easy",
            "exp": now + 60,
        }),
    );
    let ok = verifier
        .verify_ranked_join_token(&plain, Some("g00/0"), false, now)
        .expect("rollback accepts without assignment");
    assert_eq!(ok.username, "OpenPlayer");
    assert_eq!(profile_from_join_claims(&ok).equipment.scope, 0);
    assert!(
        verifier
            .verify_ranked_join_token(&plain, Some("g00/0"), true, now)
            .is_err()
    );
}

#[test]
fn solo_raid_and_synthetic_claims_round_trip() {
    let (sk, verifier) = test_verifier(13);
    let now = now_sec();

    let solo = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_solo",
            "username": "SoloRaid",
            "serverId": "g00/2",
            "modeId": "raid",
            "matchKind": "raid",
            "raidId": "maze",
            "team": "A",
            "partyId": "op_solo",
            "partySize": 1,
            "assignmentId": "osr_solo",
            "jti": "jti_solo",
            "soloRaid": true,
            "exp": now + 60,
        }),
    );
    let claims = verifier
        .verify_ranked_join_token(&solo, Some("g00/2"), true, now)
        .expect("solo raid");
    let profile = profile_from_join_claims(&claims);
    assert!(profile.solo_raid);
    assert_eq!(profile.raid_id.as_deref(), Some("maze"));
    assert_eq!(profile.party_size, Some(1));

    let syn = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "itest_ll_01",
            "username": "LL_one",
            "serverId": "g00/0",
            "modeId": "hard",
            "assignmentId": "osr_syn",
            "jti": "jti_syn",
            "synthetic": true,
            "exp": now + 60,
        }),
    );
    let syn_claims = verifier
        .verify_ranked_join_token(&syn, Some("g00/0"), true, now)
        .expect("synthetic");
    assert!(syn_claims.synthetic);

    let explicit_false = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_false",
            "username": "FalseBit",
            "serverId": "g00/0",
            "assignmentId": "osr_false",
            "jti": "jti_false",
            "synthetic": false,
            "exp": now + 60,
        }),
    );
    let false_claims = verifier
        .verify_ranked_join_token(&explicit_false, Some("g00/0"), true, now)
        .expect("false synthetic");
    assert!(!false_claims.synthetic);
}

#[test]
fn parse_open_assignment_required_matches_ts_env_parser() {
    assert_eq!(parse_open_assignment_required(None), Ok(false));
    assert_eq!(parse_open_assignment_required(Some("true")), Ok(true));
    assert_eq!(parse_open_assignment_required(Some("1")), Ok(true));
    assert_eq!(parse_open_assignment_required(Some("yes")), Ok(true));
    assert_eq!(parse_open_assignment_required(Some("on")), Ok(true));
    assert_eq!(parse_open_assignment_required(Some("false")), Ok(false));
    assert_eq!(parse_open_assignment_required(Some("0")), Ok(false));
    assert_eq!(parse_open_assignment_required(Some("off")), Ok(false));
    assert!(parse_open_assignment_required(Some("maybe")).is_err());
}

// ---------------------------------------------------------------------------
// joinAuth_test.ts counterparts
// ---------------------------------------------------------------------------

#[test]
fn join_passwords_match_compares_the_whole_password() {
    assert!(join_passwords_match("secret", "secret"));
    assert!(join_passwords_match("", ""));
    assert!(!join_passwords_match("secret", "Secret"));
    assert!(!join_passwords_match("secret", "secrets"));
}

#[test]
fn community_verifier_enforces_proto_password_and_spectate() {
    let ctx = JoinRoomContext {
        join_password: Some("secret".into()),
        ..Default::default()
    };
    assert_eq!(
        OpenCommunityVerifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(0),
                    ..Default::default()
                },
                &ctx
            )
            .unwrap_err(),
        join_errors::PROTOCOL_MISMATCH
    );
    assert_eq!(
        OpenCommunityVerifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(GAME_PROTO),
                    ..Default::default()
                },
                &ctx
            )
            .unwrap_err(),
        join_errors::PASSWORD_REQUIRED
    );
    assert_eq!(
        OpenCommunityVerifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(GAME_PROTO),
                    password: Some("nope".into()),
                    username: Some("Tester".into()),
                    ..Default::default()
                },
                &ctx
            )
            .unwrap_err(),
        join_errors::PASSWORD_INVALID
    );
    assert_eq!(
        OpenCommunityVerifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(GAME_PROTO),
                    password: Some("secret".into()),
                    spectate: Some(true),
                    ..Default::default()
                },
                &ctx
            )
            .unwrap_err(),
        join_errors::SPECTATE_DENIED
    );

    let guest = OpenCommunityVerifier
        .verify_for_room(
            &HandshakeAuth {
                proto: Some(GAME_PROTO),
                password: Some("secret".into()),
                username: Some("Tester".into()),
                ..Default::default()
            },
            &ctx,
        )
        .expect("community guest passes");
    assert_eq!(guest.username, "Tester");
    assert!(!guest.official);
    // Community / --dev guest has unrestricted abilities (`None`).
    let profile = profile_from_join_claims(&guest);
    assert_eq!(profile.owned_abilities, None);
    assert!(!profile.synthetic);
}

#[test]
fn official_verifier_requires_tokens_and_enforces_raid_and_ranked_modes() {
    let (sk, verifier) = test_verifier(14);
    let now = now_sec();

    // Missing token on ranked -> AUTH_REQUIRED
    let ranked_ctx = JoinRoomContext {
        server_id: Some("ranked".into()),
        mode_id: Some("ranked".into()),
        join_mode: Some(ServerJoinMode::Ranked),
        ..Default::default()
    };
    assert_eq!(
        verifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(GAME_PROTO),
                    ..Default::default()
                },
                &ranked_ctx
            )
            .unwrap_err(),
        join_errors::AUTH_REQUIRED
    );

    // Missing token on open with OPEN_ASSIGNMENT_REQUIRED -> ASSIGNMENT_REQUIRED
    let open_req_ctx = JoinRoomContext {
        server_id: Some("easy".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };
    assert_eq!(
        verifier
            .verify_for_room(
                &HandshakeAuth {
                    proto: Some(GAME_PROTO),
                    ..Default::default()
                },
                &open_req_ctx
            )
            .unwrap_err(),
        join_errors::ASSIGNMENT_REQUIRED
    );

    // Raid token matches raid runtime, rejected on non-raid runtime; PvP token rejected on raid runtime.
    let raid_tok = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_1",
            "username": "Raider",
            "serverId": "raid-1",
            "matchKind": "raid",
            "modeId": "raid",
            "team": "B",
            "raidId": "clocking-out",
            "partyId": "party-9",
            "partySize": 3,
            "soloRaid": true,
            "head": 4,
            "synthetic": true,
            "exp": now + 60,
        }),
    );
    let raid_ctx = JoinRoomContext {
        server_id: Some("raid-1".into()),
        mode_id: Some("raid".into()),
        is_raid_runtime: true,
        ..Default::default()
    };
    let ok = verifier
        .verify_for_room(&auth_with_token(raid_tok.clone()), &raid_ctx)
        .expect("raid token on raid runtime");
    let prof = profile_from_join_claims(&ok);
    assert_eq!(prof.raid_team, Some(Team::B));
    assert_eq!(prof.raid_id.as_deref(), Some("clocking-out"));
    assert_eq!(prof.party_id.as_deref(), Some("party-9"));
    assert_eq!(prof.party_size, Some(3));
    assert!(prof.solo_raid);
    assert_eq!(prof.equipment.head, 4);
    assert!(prof.synthetic);

    let non_raid_ctx = JoinRoomContext {
        server_id: Some("raid-1".into()),
        mode_id: Some("easy".into()),
        is_raid_runtime: false,
        ..Default::default()
    };
    assert_eq!(
        verifier
            .verify_for_room(&auth_with_token(raid_tok), &non_raid_ctx)
            .unwrap_err(),
        join_errors::AUTH_INVALID
    );

    let pvp_tok = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_1",
            "username": "Raider",
            "serverId": "raid-1",
            "modeId": "easy",
            "exp": now + 60,
        }),
    );
    assert_eq!(
        verifier
            .verify_for_room(&auth_with_token(pvp_tok), &raid_ctx)
            .unwrap_err(),
        join_errors::AUTH_INVALID
    );
}

#[test]
fn ranked_identity_ignores_assignment_claims_while_open_identity_keeps_them() {
    let (sk, verifier) = test_verifier(15);
    let now = now_sec();

    let tok = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_1",
            "username": "Ada",
            "serverId": "easy",
            "assignmentId": "asg_1",
            "jti": "jti_ranked_vs_open",
            "partyId": "party-1",
            "partySize": 2,
            "exp": now + 60,
        }),
    );

    let ranked_ctx = JoinRoomContext {
        server_id: Some("easy".into()),
        mode_id: Some("ranked".into()),
        join_mode: Some(ServerJoinMode::Ranked),
        ..Default::default()
    };
    let ranked = verifier
        .verify_for_room(&auth_with_token(tok.clone()), &ranked_ctx)
        .expect("ranked verifies");
    assert_eq!(ranked.jti, None);
    assert_eq!(ranked.admission_consume, None);
    let ranked_prof = profile_from_join_claims(&ranked);
    assert_eq!(ranked_prof.assignment_id, None);
    assert_eq!(ranked_prof.party_id.as_deref(), Some("party-1"));
    assert_eq!(ranked_prof.party_size, Some(2));
    // Official token without ownedAbilities -> Some([]) (guest, no abilities).
    assert_eq!(ranked_prof.owned_abilities, Some(vec![]));

    // Ranked did not consume the jti, so open still accepts it cleanly.
    let open_ctx = JoinRoomContext {
        server_id: Some("easy".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        ..Default::default()
    };
    let open = verifier
        .verify_for_room(&auth_with_token(tok), &open_ctx)
        .expect("open verifies");
    assert_eq!(open.jti.as_deref(), Some("jti_ranked_vs_open"));
    assert_eq!(
        open.admission_consume,
        Some(OpenAdmissionConsumeResult::Accepted)
    );
    let open_prof = profile_from_join_claims(&open);
    assert_eq!(open_prof.assignment_id.as_deref(), Some("asg_1"));
    assert_eq!(open_prof.owned_abilities, Some(vec![]));
}

#[test]
fn admin_spectate_requires_valid_single_use_spectate_token() {
    let (sk, verifier) = test_verifier(16);
    let now = now_sec();
    let spectate_tok = sign_raw(
        &sk,
        "current",
        ADMIN_TOKEN_TYPE,
        &json!({
            "typ": "admin_action",
            "sub": "admin_1",
            "cmd": "spectate",
            "jti": "adm_spec_1",
            "serverId": "easy",
            "exp": now + 60,
        }),
    );
    let ctx = JoinRoomContext {
        server_id: Some("easy".into()),
        mode_id: Some("easy".into()),
        ..Default::default()
    };
    let auth = HandshakeAuth {
        admin_token: Some(spectate_tok),
        proto: Some(GAME_PROTO),
        spectate: Some(true),
        ..Default::default()
    };
    let first = verifier
        .verify_for_room(&auth, &ctx)
        .expect("spectate token accepted once");
    assert!(first.spectator);
    assert_eq!(first.username, "Spectator");
    assert_eq!(first.sub, "admin_1");

    // Reusing the same admin spectate jti is denied.
    assert_eq!(
        verifier.verify_for_room(&auth, &ctx).unwrap_err(),
        join_errors::SPECTATE_DENIED
    );
}

#[test]
fn skill_claims_apply_guest_vs_owner_vs_community_unrestricted() {
    let (sk, verifier) = test_verifier(17);
    let now = now_sec();
    let ctx = JoinRoomContext {
        server_id: Some("easy".into()),
        mode_id: Some("easy".into()),
        ..Default::default()
    };

    // 1. Official token omitting ownedAbilities -> Some([]) (cannot activate abilities).
    let guest_tok = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_guest",
            "username": "GuestOne",
            "serverId": "easy",
            "exp": now + 60,
        }),
    );
    let guest_claims = verifier
        .verify_for_room(&auth_with_token(guest_tok), &ctx)
        .expect("guest token");
    let guest_profile = profile_from_join_claims(&guest_claims);
    assert_eq!(guest_profile.owned_abilities, Some(vec![]));
    let mut p_guest = Player::new(
        "g1".into(),
        "GuestOne".into(),
        Team::A,
        EntityRole::Human,
        0,
    );
    p_guest.restore_ability_charges();
    apply_profile(&mut p_guest, &guest_profile);
    assert_eq!(p_guest.owned_abilities, Some(vec![]));
    assert!(!p_guest.can_activate_ability(SkillId::Teleport, 1));

    // 2. Official token with ownedAbilities + skillLoadout -> owns & equips them.
    let owner_tok = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_owner",
            "username": "OwnerOne",
            "serverId": "easy",
            "ownedAbilities": ["teleport", "selfHeal"],
            "skillLoadout": ["selfHeal", "teleport", null, "glitch"],
            "exp": now + 60,
        }),
    );
    let owner_claims = verifier
        .verify_for_room(&auth_with_token(owner_tok), &ctx)
        .expect("owner token");
    let owner_profile = profile_from_join_claims(&owner_claims);
    assert_eq!(
        owner_profile.owned_abilities,
        Some(vec!["teleport".into(), "selfHeal".into()])
    );
    // Unowned "glitch" is stripped from loadout by normalize_skill_loadout.
    assert_eq!(
        owner_profile.skill_loadout,
        Some(vec![
            Some("selfHeal".into()),
            Some("teleport".into()),
            None,
            None
        ])
    );
    let mut p_owner = Player::new(
        "o1".into(),
        "OwnerOne".into(),
        Team::A,
        EntityRole::Human,
        0,
    );
    p_owner.restore_ability_charges();
    apply_profile(&mut p_owner, &owner_profile);
    assert!(p_owner.can_activate_ability(SkillId::Teleport, 1));
    assert!(!p_owner.can_activate_ability(SkillId::Glitch, 1));

    // 3. Community / --dev join (OpenCommunityVerifier) -> None (unrestricted).
    let dev_claims = OpenCommunityVerifier
        .verify_for_room(
            &HandshakeAuth {
                username: Some("DevUser".into()),
                proto: Some(GAME_PROTO),
                ..Default::default()
            },
            &ctx,
        )
        .expect("dev join");
    let dev_profile = profile_from_join_claims(&dev_claims);
    assert_eq!(dev_profile.owned_abilities, None);
    let mut p_dev = Player::new("d1".into(), "DevUser".into(), Team::A, EntityRole::Human, 0);
    p_dev.restore_ability_charges();
    apply_profile(&mut p_dev, &dev_profile);
    assert_eq!(p_dev.owned_abilities, None);
    assert!(p_dev.can_activate_ability(SkillId::Teleport, 1));

    // 4. Non-array skillLoadout in raw claims is ignored (TS profileFromClaims).
    let bad_loadout = profile_from_claims(&obj(json!({ "skillLoadout": { "slot": 1 } })));
    assert_eq!(bad_loadout.skill_loadout, None);
}

// ---------------------------------------------------------------------------
// Live local room join: seat counting on accept vs reclaim + host-wide replay
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RecordingAdapter {
    acks: Mutex<Vec<OpenReservationAckBody>>,
}

impl AuthorityAdapter for RecordingAdapter {
    fn enabled(&self) -> bool {
        true
    }

    fn report_match(
        &self,
        _body: MatchReportBody,
    ) -> tokio::sync::oneshot::Receiver<MatchReportResponse> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(MatchReportResponse::default());
        rx
    }

    fn report_heatmaps(
        &self,
        _body: HeatmapIngestBody,
    ) -> tokio::sync::oneshot::Receiver<HeatmapReportResponse> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(HeatmapReportResponse::default());
        rx
    }

    fn report_open_reservation_ack(
        &self,
        body: OpenReservationAckBody,
    ) -> tokio::sync::oneshot::Receiver<OpenReservationAckResponse> {
        self.acks.lock().unwrap().push(body);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(OpenReservationAckResponse {
            ok: true,
            ..Default::default()
        });
        rx
    }

    fn close(&self, _flush: Duration) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = tx.send(());
        rx
    }
}

fn load_courtyard() -> (String, Arc<MapCollision>) {
    let path = doors_test_assets::map("arena/Courtyard");
    let map = DoorsMap::from_json_str(&fs::read_to_string(&path).expect("read Courtyard"))
        .expect("parse Courtyard");
    let rev = default_map_revision(&map);
    (rev, Arc::new(MapCollision::new(map, WindowBody::Human)))
}

#[tokio::test]
async fn live_join_counts_seat_only_on_accept_not_reclaim_and_blocks_replay() {
    let (sk, verifier) = test_verifier(18);
    let now = now_sec();
    let (rev, collision) = load_courtyard();
    let adapter = Arc::new(RecordingAdapter::default());
    let room = RunningRoom::spawn_with_authority(
        RoomConfig {
            room_id: "0".into(),
            server_name: "Auth Parity Room".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 4,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: vec!["Courtyard".into()],
            map_catalog: vec![],
            intermission_seconds: 5,
            match_seed: 1,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
        None,
        adapter.clone(),
    );

    let room_ctx = JoinRoomContext {
        server_id: Some("g00/0".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };

    let tok_alice = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_alice",
            "username": "Alice",
            "serverId": "g00/0",
            "modeId": "easy",
            "assignmentId": "osr_alice",
            "jti": "jti_alice_1",
            "exp": now + 60,
        }),
    );

    // 1. First join -> Accepted, sends MemberConnected once.
    let c1 = verifier
        .verify_for_room(&auth_with_token(tok_alice.clone()), &room_ctx)
        .expect("first join accepted");
    assert_eq!(
        c1.admission_consume,
        Some(OpenAdmissionConsumeResult::Accepted)
    );
    let (tx1, rx1) = tokio::sync::oneshot::channel();
    assert!(room.handle.send_command_reliable(RoomCommand::Join {
        session_id: "s1".into(),
        account_id: Some(c1.sub.clone()),
        username: c1.username.clone(),
        profile: profile_from_join_claims(&c1),
        event_tx: None,
        reply: Some(tx1),
    }));
    assert!(rx1.await.expect("welcome 1").is_ok());

    // 2. Same-subject reclaim with same jti -> Reclaim, does NOT send a second MemberConnected
    //    and does NOT take a second seat (still 1 human).
    let c2 = verifier
        .verify_for_room(&auth_with_token(tok_alice), &room_ctx)
        .expect("reclaim accepted");
    assert_eq!(
        c2.admission_consume,
        Some(OpenAdmissionConsumeResult::Reclaim)
    );
    let (tx2, rx2) = tokio::sync::oneshot::channel();
    assert!(room.handle.send_command_reliable(RoomCommand::Join {
        session_id: "s2".into(),
        account_id: Some(c2.sub.clone()),
        username: c2.username.clone(),
        profile: profile_from_join_claims(&c2),
        event_tx: None,
        reply: Some(tx2),
    }));
    assert!(rx2.await.expect("welcome 2").is_ok());

    // Wait for room status publish (runs every 15 ticks ~250ms).
    let mut humans = 0;
    for _ in 0..20 {
        humans = room.handle.status().humans;
        if humans > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(humans, 1, "reclaim must not take a second seat");

    let acks = adapter.acks.lock().unwrap();
    let connected_count = acks
        .iter()
        .filter(|a| a.status == OpenReservationAckStatus::MemberConnected)
        .count();
    assert_eq!(
        connected_count, 1,
        "reclaim must not double-count reservation seat"
    );
    drop(acks);

    // 3. Cross-subject replay on a different slot sharing the same host verifier -> ADMISSION_REPLAY.
    let replay_other_slot = sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_mallory",
            "username": "Mallory",
            "serverId": "g00/1",
            "modeId": "easy",
            "assignmentId": "osr_alice",
            "jti": "jti_alice_1",
            "exp": now + 60,
        }),
    );
    let other_slot_ctx = JoinRoomContext {
        server_id: Some("g00/1".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };
    assert_eq!(
        verifier
            .verify_for_room(&auth_with_token(replay_other_slot), &other_slot_ctx)
            .unwrap_err(),
        join_errors::ADMISSION_REPLAY
    );
}

// ---------------------------------------------------------------------------
// Review fixes: per-room reclaim scope and draining reconnect through /ws.
// ---------------------------------------------------------------------------

fn easy_room(room_id: &str, max_humans: usize, adapter: Arc<RecordingAdapter>) -> RunningRoom {
    easy_room_reporting_as(room_id, None, max_humans, adapter)
}

fn easy_room_reporting_as(
    room_id: &str,
    authority_server_id: Option<&str>,
    max_humans: usize,
    adapter: Arc<RecordingAdapter>,
) -> RunningRoom {
    let (rev, collision) = load_courtyard();
    RunningRoom::spawn_with_authority(
        RoomConfig {
            room_id: room_id.into(),
            server_name: format!("Seat Ack Room {room_id}"),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: vec!["Courtyard".into()],
            map_catalog: vec![],
            intermission_seconds: 5,
            match_seed: 1,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: authority_server_id.map(str::to_owned),
        },
        collision,
        None,
        None,
        adapter,
    )
}

async fn join_claims(room: &RunningRoom, session: &str, claims: &doors_server::JoinClaims) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(room.handle.send_command_reliable(RoomCommand::Join {
        session_id: session.into(),
        account_id: Some(claims.sub.clone()),
        username: claims.username.clone(),
        profile: profile_from_join_claims(claims),
        event_tx: None,
        reply: Some(tx),
    }));
    tokio::time::timeout(Duration::from_secs(3), rx)
        .await
        .expect("join reply timeout")
        .expect("join reply channel")
        .is_ok()
}

async fn connected_acks(adapter: &RecordingAdapter, reservation: &str) -> usize {
    // Acks are sent from the room thread; give it a moment.
    tokio::time::sleep(Duration::from_millis(100)).await;
    adapter
        .acks
        .lock()
        .unwrap()
        .iter()
        .filter(|a| {
            a.reservation_id == reservation && a.status == OpenReservationAckStatus::MemberConnected
        })
        .count()
}

/// The handshake marks a token used before the room can refuse it. A player
/// refused by the room (here: full) who later gets in with the same token must
/// still fill their reservation seat, though the handshake now calls it a reclaim.
#[tokio::test]
async fn a_token_refused_by_the_room_still_acks_its_seat_when_retried() {
    let (sk, verifier) = test_verifier(20);
    let now = now_sec();
    let adapter = Arc::new(RecordingAdapter::default());
    let room = easy_room("0", 1, adapter.clone());
    let ctx = JoinRoomContext {
        server_id: Some("g00/0".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };
    let token = |sub: &str, name: &str, osr: &str, jti: &str| {
        auth_with_token(sign_raw(
            &sk,
            "current",
            JOIN_TOKEN_TYPE,
            &json!({
                "sub": sub, "username": name, "serverId": "g00/0", "modeId": "easy",
                "assignmentId": osr, "jti": jti, "exp": now + 60,
            }),
        ))
    };

    let alice = verifier
        .verify_for_room(&token("user_alice", "Alice", "osr_a", "jti_a"), &ctx)
        .unwrap();
    assert!(join_claims(&room, "sa", &alice).await);

    // Room of one is full: Bob is refused, but his token is now marked used.
    let bob_tok = token("user_bob", "Bob", "osr_b", "jti_b");
    let bob = verifier.verify_for_room(&bob_tok, &ctx).unwrap();
    assert_eq!(
        bob.admission_consume,
        Some(OpenAdmissionConsumeResult::Accepted)
    );
    assert!(
        !join_claims(&room, "sb1", &bob).await,
        "full room refuses Bob"
    );
    assert_eq!(connected_acks(&adapter, "osr_b").await, 0);

    // Alice leaves; Bob retries the same token. The handshake says reclaim, but
    // this room never seated him, so the seat is acked now.
    assert!(room.handle.send_command_reliable(RoomCommand::Leave {
        session_id: "sa".into(),
        intentional: true,
    }));
    let bob_retry = verifier.verify_for_room(&bob_tok, &ctx).unwrap();
    assert_eq!(
        bob_retry.admission_consume,
        Some(OpenAdmissionConsumeResult::Reclaim)
    );
    assert!(
        join_claims(&room, "sb2", &bob_retry).await,
        "Bob gets in on retry"
    );
    assert_eq!(connected_acks(&adapter, "osr_b").await, 1);

    // A real reconnect (Bob again) is still not a second seat.
    let bob_again = verifier.verify_for_room(&bob_tok, &ctx).unwrap();
    assert!(join_claims(&room, "sb3", &bob_again).await);
    assert_eq!(connected_acks(&adapter, "osr_b").await, 1);
}

/// A host slot room is `"0"` on the wire (`/r/0`) but `g00/0` to the
/// authority: its registry row and scoped credential use that id, and a
/// report or ack under the bare slot id is refused (no XP, no card reward).
#[tokio::test]
async fn a_slot_room_reports_under_its_authority_server_id() {
    let (sk, verifier) = test_verifier(22);
    let now = now_sec();
    let adapter = Arc::new(RecordingAdapter::default());
    let room = easy_room_reporting_as("0", Some("g00/0"), 4, adapter.clone());
    let ctx = JoinRoomContext {
        server_id: Some("g00/0".into()),
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };
    let tok = auth_with_token(sign_raw(
        &sk,
        "current",
        JOIN_TOKEN_TYPE,
        &json!({
            "sub": "user_slot", "username": "Slot", "serverId": "g00/0", "modeId": "easy",
            "assignmentId": "osr_slot", "jti": "jti_slot", "exp": now + 60,
        }),
    ));
    let claims = verifier.verify_for_room(&tok, &ctx).unwrap();
    assert!(join_claims(&room, "s_slot", &claims).await);
    assert_eq!(connected_acks(&adapter, "osr_slot").await, 1);
    let acks = adapter.acks.lock().unwrap();
    let ack = acks
        .iter()
        .find(|a| a.reservation_id == "osr_slot")
        .expect("seat ack");
    assert_eq!(ack.server_id, "g00/0");
}

/// One verifier serves every room on a host. A token seated in one room and then
/// presented by the same player to another room fills a seat in each, as two
/// separate TS runtime processes would; another player's use is still a replay.
#[tokio::test]
async fn the_same_token_in_a_second_room_on_the_host_acks_a_seat_there() {
    let (sk, verifier) = test_verifier(21);
    let now = now_sec();
    let adapter = Arc::new(RecordingAdapter::default());
    let room0 = easy_room("0", 4, adapter.clone());
    let room1 = easy_room("1", 4, adapter.clone());
    let ctx = JoinRoomContext {
        mode_id: Some("easy".into()),
        join_mode: Some(ServerJoinMode::Open),
        open_assignment_required: Some(true),
        ..Default::default()
    };
    let tok = |sub: &str, name: &str| {
        auth_with_token(sign_raw(
            &sk,
            "current",
            JOIN_TOKEN_TYPE,
            &json!({
                "sub": sub, "username": name, "serverId": "g00/0", "modeId": "easy",
                "assignmentId": "osr_a", "jti": "jti_a", "exp": now + 60,
            }),
        ))
    };
    let first = verifier
        .verify_for_room(&tok("user_alice", "Alice"), &ctx)
        .unwrap();
    assert!(join_claims(&room0, "s0", &first).await);
    let second = verifier
        .verify_for_room(&tok("user_alice", "Alice"), &ctx)
        .unwrap();
    assert!(join_claims(&room1, "s1", &second).await);
    assert_eq!(
        connected_acks(&adapter, "osr_a").await,
        2,
        "one seat per room"
    );
    assert_eq!(
        verifier
            .verify_for_room(&tok("user_mallory", "Mallory"), &ctx)
            .unwrap_err(),
        join_errors::ADMISSION_REPLAY
    );
}

/// Opens `/ws/r/0` with `token` and returns the first binary frame, or `None`
/// when the server closes (or refuses the upgrade) without one.
async fn ws_first_binary(
    addr: std::net::SocketAddr,
    token: &str,
) -> (
    Option<Vec<u8>>,
    Option<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
) {
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    let url = format!("ws://{addr}/ws/r/0?token={token}&proto={GAME_PROTO}");
    let mut ws = match tokio_tungstenite::connect_async(url).await {
        Ok((ws, _)) => ws,
        Err(_) => return (None, None),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let next = tokio::time::timeout_at(deadline, ws.next())
            .await
            .expect("timed out waiting for welcome or close");
        match next {
            Some(Ok(Message::Binary(b))) => return (Some(b.to_vec()), Some(ws)),
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return (None, None),
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test]
async fn draining_room_lets_a_seated_player_back_in_with_a_fresh_token_and_refuses_new_ones() {
    use doors_server::{RoomRegistry, build_http_ws_router};
    let (sk, verifier) = test_verifier(19);
    let now = now_sec();
    let (rev, collision) = load_courtyard();
    let adapter = Arc::new(RecordingAdapter::default());
    let room = RunningRoom::spawn_with_authority(
        RoomConfig {
            room_id: "0".into(),
            server_name: "Drain Reconnect Room".into(),
            mode_id: "easy".into(),
            map_revision: rev,
            max_humans: 4,
            autofill_bots: 0,
            match_duration_seconds: 450,
            map_rotation: vec!["Courtyard".into()],
            map_catalog: vec![],
            intermission_seconds: 5,
            match_seed: 1,
            bot_difficulty: Default::default(),
            raid_catalog: Default::default(),
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        collision,
        None,
        None,
        adapter.clone(),
    );
    let registry = RoomRegistry::new(Arc::new(verifier));
    registry.insert(room.handle.clone(), true);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_http_ws_router(registry);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let token = |sub: &str, name: &str, osr: &str, jti: &str| {
        sign_raw(
            &sk,
            "current",
            JOIN_TOKEN_TYPE,
            &json!({
                "sub": sub,
                "username": name,
                "serverId": "g00/0",
                "modeId": "easy",
                "assignmentId": osr,
                "jti": jti,
                "exp": now + 60,
            }),
        )
    };

    // Alice joins, then her socket drops (connection-issue grace keeps her seat).
    let (welcome, ws) =
        ws_first_binary(addr, &token("user_alice", "Alice", "osr_a1", "jti_a1")).await;
    assert!(welcome.is_some(), "first join must be welcomed");
    drop(ws);
    tokio::time::sleep(Duration::from_millis(100)).await;

    room.handle.set_draining(true);

    // Reconnect with a fresh token (new jti, so not a jti reclaim): TS lets a
    // player already in the match back in while draining.
    let (welcome, _alice) =
        ws_first_binary(addr, &token("user_alice", "Alice", "osr_a2", "jti_a2")).await;
    assert!(
        welcome.is_some(),
        "a seated player reconnecting while draining must be welcomed"
    );

    // A brand-new player is refused, and the room acks server_full.
    let (welcome, _) = ws_first_binary(addr, &token("user_bob", "Bob", "osr_b1", "jti_b1")).await;
    assert!(
        welcome.is_none(),
        "draining room must refuse a new admission"
    );
    let mut saw_full = false;
    for _ in 0..40 {
        saw_full = adapter.acks.lock().unwrap().iter().any(|a| {
            a.reservation_id == "osr_b1" && a.status == OpenReservationAckStatus::ServerFull
        });
        if saw_full {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_full, "refused admission must ack server_full");
    // The reconnect is not a fresh seat.
    let acks = adapter.acks.lock().unwrap();
    assert!(
        !acks
            .iter()
            .any(|a| a.reservation_id == "osr_a2"
                && a.status == OpenReservationAckStatus::ServerFull)
    );
    drop(acks);
    server.abort();
}

fn load_room_map(name: &str) -> doors_server::RoomMap {
    let path = doors_test_assets::map(&format!("arena/{name}"));
    let map =
        DoorsMap::from_json_str(&fs::read_to_string(&path).expect("read map")).expect("parse map");
    doors_server::RoomMap {
        name: name.to_owned(),
        revision: default_map_revision(&map),
        collision: Arc::new(MapCollision::new(map, WindowBody::Human)),
    }
}

async fn join_profile(
    room: &RunningRoom,
    session: &str,
    account: &str,
    profile: doors_server::profile::JoinProfile,
) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(room.handle.send_command_reliable(RoomCommand::Join {
        session_id: session.into(),
        account_id: Some(account.into()),
        username: account.into(),
        profile,
        event_tx: None,
        reply: Some(tx),
    }));
    tokio::time::timeout(Duration::from_secs(3), rx)
        .await
        .expect("join reply timeout")
        .expect("join reply channel")
        .is_ok()
}

const DUO_ROUNDS: [doors_sim::RaidRound; 10] = [doors_sim::RaidRound::plain("Crossroads"); 10];
const DUO_RAIDS: [doors_sim::RaidDef; 1] = [doors_sim::RaidDef {
    id: "duo",
    title: "Duo",
    map: "Crossroads",
    rounds: &DUO_ROUNDS,
    door_goal: 10,
    max_time_seconds: 240,
    normals: doors_sim::RaidNormals::DoorScaled,
}];

/// TS refuses a raid token whose team or raid id disagrees with the live raid in
/// `verifyJoinIdentity`: before the session reclaim, and with no reservation ack
/// (it is a bad token, not a full server).
#[tokio::test]
async fn raid_conflict_is_refused_before_reclaim_without_a_server_full_ack() {
    let crossroads = load_room_map("Crossroads");
    let courtyard = load_room_map("Courtyard");
    let adapter = Arc::new(RecordingAdapter::default());
    let room = RunningRoom::spawn_with_authority(
        RoomConfig {
            room_id: "raid".into(),
            server_name: "Raid Gate Room".into(),
            mode_id: "raid".into(),
            map_revision: courtyard.revision.clone(),
            max_humans: 4,
            autofill_bots: 0,
            match_duration_seconds: 900,
            map_rotation: vec![],
            map_catalog: vec![crossroads, courtyard.clone()],
            intermission_seconds: 5,
            match_seed: 1,
            bot_difficulty: Default::default(),
            raid_catalog: doors_sim::RaidCatalog {
                raids: &DUO_RAIDS,
                first_id: "duo",
            },
            join_password: None,
            no_bots_on_empty_server: false,
            authority_server_id: None,
        },
        courtyard.collision,
        None,
        None,
        adapter.clone(),
    );
    let member = |raid_id: &str, osr: &str| doors_server::profile::JoinProfile {
        raid_team: Some(Team::A),
        raid_id: Some(raid_id.to_owned()),
        party_size: Some(2),
        party_id: Some("party-1".to_owned()),
        assignment_id: Some(osr.to_owned()),
        ..Default::default()
    };

    assert!(
        join_profile(&room, "s1", "user_alice", member("duo", "osr_a1")).await,
        "first raid member activates the raid"
    );
    // Alice again, but with a token for another raid: refused even though she
    // is already in the match (TS checks the raid before findSessionConflict).
    assert!(
        !join_profile(&room, "s2", "user_alice", member("other-raid", "osr_a2")).await,
        "a conflicting raid token must not reclaim a seat"
    );
    // A new player with a conflicting token: refused, no server_full ack.
    assert!(!join_profile(&room, "s3", "user_bob", member("other-raid", "osr_b1")).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let acks = adapter.acks.lock().unwrap();
    assert!(
        !acks
            .iter()
            .any(|a| a.status == OpenReservationAckStatus::ServerFull),
        "raid refusals are token refusals, not server_full: {:?}",
        acks.iter()
            .map(|a| (&a.reservation_id, a.status))
            .collect::<Vec<_>>()
    );
}
