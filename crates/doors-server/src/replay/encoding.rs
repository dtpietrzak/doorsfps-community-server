//! Replay v1 canonical JSON encoding (10.2), section compression (19.6),
//! data boundary enforcement (20.3), and SHA-256 checksum helpers (20.6).

use crate::replay::container::ReplayContainer;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// Documented top-level section order (`REPLAY_CONTAINER_SECTION_ORDER`).
pub const REPLAY_CONTAINER_SECTION_ORDER: &[&str] = &[
    "header",
    "metadata",
    "initialState",
    "inputStream",
    "eventStream",
    "checkpoints",
    "index",
    "integrity",
];

/// Documented Header field order (`REPLAY_HEADER_FIELD_ORDER`).
pub const REPLAY_HEADER_FIELD_ORDER: &[&str] = &[
    "replayFormatVersion",
    "runtimeMatchId",
    "captureTick",
    "firstTick",
    "lastTick",
    "matchSeed",
    "tickRate",
    "matchDurationTicks",
    "matchEndTick",
    "doorCycleOriginTick",
    "map",
    "prematchEnabled",
    "raidDoorPolicy",
    "debugForceDoorsOpen",
    "phase",
];

/// Documented Metadata field order (`REPLAY_METADATA_FIELD_ORDER`).
pub const REPLAY_METADATA_FIELD_ORDER: &[&str] = &[
    "serverName",
    "serverId",
    "modeId",
    "raidId",
    "gameProto",
    "buildSha",
    "capturedAtIso",
    "simulationVersion",
];

/// Documented filled Index field order (`REPLAY_INDEX_FIELD_ORDER`).
pub const REPLAY_INDEX_FIELD_ORDER: &[&str] = &[
    "indexVersion",
    "checkpoints",
    "markers",
    "phases",
    "playerActivity",
];

/// Documented Integrity field order.
pub const REPLAY_INTEGRITY_FIELD_ORDER: &[&str] = &["schemaNote", "digest"];

/// Account, credential, and contact keys forbidden anywhere in a replay file (20.3).
pub const REPLAY_ACCOUNT_KEYS: &[&str] = &[
    "accountUserId",
    "accountId",
    "clerkUserId",
    "clerkId",
    "poolAccount",
    "email",
    "ip",
    "ipAddress",
    "password",
    "joinPassword",
    "token",
    "accessToken",
    "refreshToken",
    "sessionToken",
    "secret",
];

/// Refuse account keys and any non-null `socketId` anywhere in `value` (20.3).
pub fn assert_replay_data_boundary(value: &Value) -> Result<(), String> {
    walk_boundary(value, "")
}

fn walk_boundary(value: &Value, path: &str) -> Result<(), String> {
    match value {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                walk_boundary(item, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, val) in map {
                let here = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                if REPLAY_ACCOUNT_KEYS.contains(&key.as_str()) {
                    return Err(format!("replay-data-boundary: forbidden key {key} at {here}"));
                }
                if key == "socketId" && !val.is_null() {
                    return Err(format!(
                        "replay-data-boundary: live socketId at {here}"
                    ));
                }
                walk_boundary(val, &here)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

// ─── 19.6 Section compression (structural default omission) ─────────────────

fn is_pos_zero(v: &Value) -> bool {
    match v {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                u == 0
            } else if let Some(i) = n.as_i64() {
                i == 0
            } else if let Some(f) = n.as_f64() {
                f == 0.0 && !f.is_sign_negative()
            } else {
                false
            }
        }
        _ => false,
    }
}

fn is_num_eq(v: &Value, expected: f64) -> bool {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                f == expected && !(f == 0.0 && f.is_sign_negative())
            } else {
                false
            }
        }
        _ => false,
    }
}

fn is_empty_obj(v: &Value) -> bool {
    matches!(v, Value::Object(m) if m.is_empty())
}

fn is_empty_arr(v: &Value) -> bool {
    matches!(v, Value::Array(a) if a.is_empty())
}

fn pack_player_input(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        let drop = match k.as_str() {
            "sequence" | "yaw" | "pitch" => is_pos_zero(&v),
            "forward" | "backward" | "left" | "right" | "jump" | "sprint" | "crouch" => {
                v == Value::Bool(false)
            }
            _ => false,
        };
        if !drop {
            out.insert(k, v);
        }
    }
    Value::Object(out)
}

fn pack_aim(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "yaw" | "pitch") && is_pos_zero(&v) {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_movement_row(val: Value, parent_tick: Option<u64>) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "tick" if parent_tick.is_some() && v.as_u64() == parent_tick => continue,
            "selectedInput" => {
                if v.is_null() {
                    continue;
                }
                out.insert(k, pack_player_input(v));
            }
            "queuedInput" if v.is_object() => {
                out.insert(k, pack_player_input(v));
            }
            "appliedSequence" | "inputHoldTicks" if is_pos_zero(&v) => continue,
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_action_row(val: Value, parent_tick: Option<u64>) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let is_weapon_select = map.get("kind").and_then(Value::as_str) == Some("weaponSelect");
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "tick" if parent_tick.is_some() && v.as_u64() == parent_tick => continue,
            "ordinal" if is_pos_zero(&v) => continue,
            "weapon" if is_weapon_select && is_pos_zero(&v) => continue,
            "aim" => {
                out.insert(k, pack_aim(v));
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

pub fn pack_input_stream(val: Value) -> Value {
    let Value::Array(rows) = val else {
        return val;
    };
    Value::Array(
        rows.into_iter()
            .map(|row| {
                let Value::Object(map) = row else {
                    return row;
                };
                let parent_tick = map.get("tick").and_then(Value::as_u64);
                let mut out = Map::new();
                for (k, v) in map {
                    match k.as_str() {
                        "movement" => {
                            if let Value::Array(items) = v {
                                out.insert(
                                    k,
                                    Value::Array(
                                        items
                                            .into_iter()
                                            .map(|item| pack_movement_row(item, parent_tick))
                                            .collect(),
                                    ),
                                );
                            } else {
                                out.insert(k, v);
                            }
                        }
                        "actions" => {
                            if let Value::Array(items) = v {
                                if items.is_empty() {
                                    continue;
                                }
                                out.insert(
                                    k,
                                    Value::Array(
                                        items
                                            .into_iter()
                                            .map(|item| pack_action_row(item, parent_tick))
                                            .collect(),
                                    ),
                                );
                            } else {
                                out.insert(k, v);
                            }
                        }
                        _ => {
                            out.insert(k, v);
                        }
                    }
                }
                Value::Object(out)
            })
            .collect(),
    )
}

fn pack_authoritative_pose(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "x" | "y" | "z" | "yaw" | "pitch") && is_pos_zero(&v) {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_scores(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "A" | "B") && is_pos_zero(&v) {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_equipment(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        let drop = match k.as_str() {
            "head" | "visor" | "shoulder" | "body" | "leg" | "hue" | "gunHue" | "bulletHue"
            | "nameHue" | "pistol" | "rifle" | "shotgun" | "scope" | "crosshair" => {
                is_pos_zero(&v)
            }
            "crosshairColor" => is_num_eq(&v, -1.0),
            _ => false,
        };
        if !drop {
            out.insert(k, v);
        }
    }
    Value::Object(out)
}

fn pack_vec3(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "x" | "y" | "z") && is_pos_zero(&v) {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_roster_entry(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "team" if v.as_str() == Some("A") => continue,
            "isBot" | "isAgent" | "isBalanceBot" | "connectionIssue" | "unlimitedAmmo"
                if v == Value::Bool(false) =>
            {
                continue;
            }
            "alive" if v == Value::Bool(true) => continue,
            "maxHealth" if is_num_eq(&v, 100.0) => continue,
            "modelScale" | "moveSpeedScale" if is_num_eq(&v, 1.0) => continue,
            "skillLoadout" | "ownedAbilities" if v.is_null() => continue,
            "pose" => {
                let packed = pack_authoritative_pose(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            "equipment" => {
                let packed = pack_equipment(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_pellet(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "hitId" | "hitZone" | "hitPoint") && v.is_null() {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_shot(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "weapon" if is_pos_zero(&v) => continue,
            "hitId" | "hitZone" | "hitPoint" if v.is_null() => continue,
            "pellets" => {
                if let Value::Array(items) = v {
                    out.insert(k, Value::Array(items.into_iter().map(pack_pellet).collect()));
                } else {
                    out.insert(k, v);
                }
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_damage(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        let drop = match k.as_str() {
            "damage" | "health" => is_pos_zero(&v),
            "alive" => v == Value::Bool(true),
            "killed" | "critical" => v == Value::Bool(false),
            _ => false,
        };
        if !drop {
            out.insert(k, v);
        }
    }
    Value::Object(out)
}

fn pack_combat_outcome(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "shot" => {
                out.insert(k, pack_shot(v));
            }
            "damages" => {
                if let Value::Array(items) = v {
                    out.insert(k, Value::Array(items.into_iter().map(pack_damage).collect()));
                } else {
                    out.insert(k, v);
                }
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_event(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let Some(kind) = map.get("kind").and_then(Value::as_str).map(str::to_owned) else {
        return Value::Object(map);
    };
    let mut out = Map::new();
    for (k, v) in map {
        match (kind.as_str(), k.as_str()) {
            ("matchInit", "prematchEnabled" | "debugForceDoorsOpen")
                if v == Value::Bool(false) =>
            {
                continue;
            }
            ("matchInit" | "matchStart" | "matchEnd" | "matchDraw" | "score" | "gameOver", "scores") =>
            {
                let packed = pack_scores(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            ("matchInit" | "matchStart", "roster") => {
                if let Value::Array(items) = v {
                    out.insert(
                        k,
                        Value::Array(items.into_iter().map(pack_roster_entry).collect()),
                    );
                } else {
                    out.insert(k, v);
                }
            }
            (
                "humanJoin" | "botAdd" | "agentAdd" | "connectionStatus" | "teamAssign"
                | "playerRespawned",
                "player",
            ) => {
                out.insert(k, pack_roster_entry(v));
            }
            ("connectionStatus", "connectionIssue" | "respawned")
                if v == Value::Bool(false) =>
            {
                continue;
            }
            ("connectionStatus", "socketId") if v.is_null() => continue,
            ("loadoutCommit", "loadout") if v.is_null() => continue,
            ("readyVote", "ready") if v == Value::Bool(false) => continue,
            ("matchEnd" | "matchDraw", "scheduleRestart") if v == Value::Bool(false) => continue,
            ("matchEnd" | "matchDraw", "restartSeconds") if is_pos_zero(&v) => continue,
            ("matchEnd" | "matchDraw", "restartAtTick") if v.is_null() => continue,
            ("combatBurst", "outcomes") => {
                if let Value::Array(items) = v {
                    out.insert(
                        k,
                        Value::Array(items.into_iter().map(pack_combat_outcome).collect()),
                    );
                } else {
                    out.insert(k, v);
                }
            }
            ("playerDied", "weapon") if is_pos_zero(&v) => continue,
            ("score", "playerPose") => {
                let packed = pack_authoritative_pose(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            ("score", "playerAlive") if v == Value::Bool(true) => continue,
            ("score", "resetPlayerPoses") => {
                if let Value::Array(items) = v {
                    let mapped = items
                        .into_iter()
                        .map(|item| {
                            let Value::Object(mut m) = item else {
                                return item;
                            };
                            if let Some(p) = m.remove("pose") {
                                let packed = pack_authoritative_pose(p);
                                if !is_empty_obj(&packed) {
                                    m.insert("pose".to_owned(), packed);
                                }
                            }
                            Value::Object(m)
                        })
                        .collect();
                    out.insert(k, Value::Array(mapped));
                } else {
                    out.insert(k, v);
                }
            }
            ("gameOver", "restartInSeconds") if is_pos_zero(&v) => continue,
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

pub fn pack_event_stream(val: Value) -> Value {
    let Value::Array(rows) = val else {
        return val;
    };
    Value::Array(
        rows.into_iter()
            .map(|row| {
                let Value::Object(map) = row else {
                    return row;
                };
                let mut out = Map::new();
                for (k, v) in map {
                    if k == "events" {
                        if let Value::Array(items) = v {
                            if items.is_empty() {
                                continue;
                            }
                            out.insert(k, Value::Array(items.into_iter().map(pack_event).collect()));
                        } else {
                            out.insert(k, v);
                        }
                    } else {
                        out.insert(k, v);
                    }
                }
                Value::Object(out)
            })
            .collect(),
    )
}

fn pack_checkpoint_pose(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        let drop = match k.as_str() {
            "tick" | "x" | "y" | "z" | "yaw" | "pitch" | "velocityX" | "velocityY"
            | "velocityZ" | "landingAmount" => is_pos_zero(&v),
            "crouch" | "slide" => v == Value::Bool(false),
            "onGround" => v == Value::Bool(true),
            _ => false,
        };
        if !drop {
            out.insert(k, v);
        }
    }
    Value::Object(out)
}

fn pack_checkpoint_weapon(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(k.as_str(), "weaponId" | "ammoInMag" | "spareClips") && is_pos_zero(&v) {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

fn pack_checkpoint_player(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "team" if v.as_str() == Some("A") => continue,
            "isBot" | "isAgent" | "crouch" | "slideForceCrouch" | "unlimitedAmmo"
                if v == Value::Bool(false) =>
            {
                continue;
            }
            "onGround" | "alive" if v == Value::Bool(true) => continue,
            "x" | "y" | "z" | "yaw" | "pitch" | "velocityX" | "velocityY" | "velocityZ"
            | "sprintStamina" | "slideRemaining" | "slideDirX" | "slideDirZ"
            | "crouchHeldTicks" | "spawnedAtTick" | "hitSlowStacks" | "hitSlowEndsAtTick"
            | "weaponId" | "score" | "kills" | "deaths" | "xp"
                if is_pos_zero(&v) =>
            {
                continue;
            }
            "health" | "maxHealth" if is_num_eq(&v, 100.0) => continue,
            "lastLandedAtTick"
            | "diedAtTick"
            | "enemyDoorSinceTick"
            | "reloadEndsAtTick"
            | "weaponSwitchEndsAtTick"
            | "lastShotAtTick"
            | "lastMeleeAtTick"
            | "abilityGlobalLockEndsAtTick"
            | "abilityBarRegenEndsAtTick"
            | "abilityDoorRegenEndsAtTick"
            | "skillLoadout"
            | "ownedAbilities"
                if v.is_null() =>
            {
                continue;
            }
            "pausedReloadRemainingTicks"
            | "abilityEndsAtTick"
            | "abilitySpent"
            | "abilityNoSpendOnEnd"
                if is_empty_obj(&v) =>
            {
                continue;
            }
            "poseHistory" => {
                if let Value::Array(items) = v {
                    if items.is_empty() {
                        continue;
                    }
                    out.insert(
                        k,
                        Value::Array(items.into_iter().map(pack_checkpoint_pose).collect()),
                    );
                } else {
                    out.insert(k, v);
                }
            }
            "weaponLoadouts" => {
                if let Value::Array(items) = v {
                    out.insert(
                        k,
                        Value::Array(items.into_iter().map(pack_checkpoint_weapon).collect()),
                    );
                } else {
                    out.insert(k, v);
                }
            }
            "abilityFxOrigin" => {
                if let Value::Object(rec) = v {
                    if rec.is_empty() {
                        continue;
                    }
                    let packed: Map<String, Value> = rec
                        .into_iter()
                        .map(|(rk, rv)| (rk, pack_vec3(rv)))
                        .collect();
                    out.insert(k, Value::Object(packed));
                } else {
                    out.insert(k, v);
                }
            }
            "equipment" => {
                let packed = pack_equipment(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_checkpoint_match(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        match k.as_str() {
            "scores" => {
                let packed = pack_scores(v);
                if !is_empty_obj(&packed) {
                    out.insert(k, packed);
                }
            }
            "matchOver" | "inPrematch" | "debugForceDoorsOpen" if v == Value::Bool(false) => {
                continue;
            }
            "restartAtTick" | "doorsPowerUpUntilTick" if v.is_null() => continue,
            "doorCycleOriginTick" | "matchEndTick" | "matchDurationTicks" if is_pos_zero(&v) => {
                continue;
            }
            "raidDoorPolicy" if v.as_str() == Some("off") => continue,
            "raid" => {
                if let Value::Object(mut rm) = v {
                    if rm.get("active") == Some(&Value::Bool(false)) {
                        rm.remove("active");
                    }
                    if !rm.is_empty() {
                        out.insert(k, Value::Object(rm));
                    }
                } else {
                    out.insert(k, v);
                }
            }
            _ => {
                out.insert(k, v);
            }
        }
    }
    Value::Object(out)
}

fn pack_checkpoint_rng(val: Value) -> Value {
    let Value::Object(map) = val else {
        return val;
    };
    let mut out = Map::new();
    for (k, v) in map {
        if matches!(
            k.as_str(),
            "damage" | "spread" | "spawn" | "agents" | "collisionSpawn"
        ) && is_pos_zero(&v)
        {
            continue;
        }
        out.insert(k, v);
    }
    Value::Object(out)
}

pub fn pack_checkpoints(val: Value) -> Value {
    let Value::Array(rows) = val else {
        return val;
    };
    Value::Array(
        rows.into_iter()
            .map(|row| {
                let Value::Object(map) = row else {
                    return row;
                };
                let mut out = Map::new();
                for (k, v) in map {
                    match k.as_str() {
                        "matchSeed" if is_pos_zero(&v) => continue,
                        "rng" => {
                            let packed = pack_checkpoint_rng(v);
                            if !is_empty_obj(&packed) {
                                out.insert(k, packed);
                            }
                        }
                        "match" => {
                            out.insert(k, pack_checkpoint_match(v));
                        }
                        "players" => {
                            if let Value::Array(items) = v {
                                if items.is_empty() {
                                    continue;
                                }
                                out.insert(
                                    k,
                                    Value::Array(
                                        items.into_iter().map(pack_checkpoint_player).collect(),
                                    ),
                                );
                            } else {
                                out.insert(k, v);
                            }
                        }
                        "projectiles" if is_empty_arr(&v) => continue,
                        _ => {
                            out.insert(k, v);
                        }
                    }
                }
                Value::Object(out)
            })
            .collect(),
    )
}

// ─── Canonical JSON writer ──────────────────────────────────────────────────

fn write_ordered_object(
    out: &mut String,
    val: &Value,
    order: &[&str],
) -> Result<(), String> {
    let Value::Object(map) = val else {
        return Err("expected JSON object for ordered section".into());
    };
    out.push('{');
    let mut first = true;
    for &key in order {
        let Some(v) = map.get(key) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&serde_json::to_string(key).map_err(|e| e.to_string())?);
        out.push(':');
        out.push_str(&serde_json::to_string(v).map_err(|e| e.to_string())?);
    }
    out.push('}');
    Ok(())
}

/// Encode a `ReplayContainer` to canonical v1 UTF-8 JSON bytes matching
/// `encodeReplayContainer` in `replayEncoding.ts`.
pub fn encode_replay_container(container: &ReplayContainer) -> Result<Vec<u8>, String> {
    let raw = serde_json::to_value(container).map_err(|e| e.to_string())?;
    assert_replay_data_boundary(&raw)?;

    let Value::Object(mut doc) = raw else {
        return Err("container did not serialize as object".into());
    };

    let header = doc.remove("header").ok_or("missing header")?;
    let metadata = doc.remove("metadata").ok_or("missing metadata")?;
    let initial_state = doc.remove("initialState").ok_or("missing initialState")?;
    let input_stream = pack_input_stream(doc.remove("inputStream").ok_or("missing inputStream")?);
    let event_stream = pack_event_stream(doc.remove("eventStream").ok_or("missing eventStream")?);
    let checkpoints = pack_checkpoints(doc.remove("checkpoints").ok_or("missing checkpoints")?);
    let index = doc.remove("index").ok_or("missing index")?;
    let integrity = doc.remove("integrity").ok_or("missing integrity")?;

    let mut out = String::with_capacity(4096);
    out.push('{');

    out.push_str("\"header\":");
    write_ordered_object(&mut out, &header, REPLAY_HEADER_FIELD_ORDER)?;

    out.push_str(",\"metadata\":");
    write_ordered_object(&mut out, &metadata, REPLAY_METADATA_FIELD_ORDER)?;

    out.push_str(",\"initialState\":");
    out.push_str(&serde_json::to_string(&initial_state).map_err(|e| e.to_string())?);

    out.push_str(",\"inputStream\":");
    out.push_str(&serde_json::to_string(&input_stream).map_err(|e| e.to_string())?);

    out.push_str(",\"eventStream\":");
    out.push_str(&serde_json::to_string(&event_stream).map_err(|e| e.to_string())?);

    out.push_str(",\"checkpoints\":");
    out.push_str(&serde_json::to_string(&checkpoints).map_err(|e| e.to_string())?);

    out.push_str(",\"index\":");
    write_ordered_object(&mut out, &index, REPLAY_INDEX_FIELD_ORDER)?;

    out.push_str(",\"integrity\":");
    write_ordered_object(&mut out, &integrity, REPLAY_INTEGRITY_FIELD_ORDER)?;

    out.push('}');
    Ok(out.into_bytes())
}

// ─── 20.6 Checksum helpers (mirrors `replayChecksum.ts`) ────────────────────

pub const REPLAY_CHECKSUM_ALGORITHM: &str = "sha256";
pub const REPLAY_CHECKSUM_HEX_LENGTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayChecksumVerdict {
    Match,
    Unverified,
    Mismatch,
    Malformed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayFileSizeVerdict {
    Match,
    Unstamped,
    Truncated,
}

/// Compute lowercase 64-char SHA-256 hex digest over replay bytes.
pub fn replay_checksum_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

pub fn is_replay_checksum_hex(value: &str) -> bool {
    value.len() == REPLAY_CHECKSUM_HEX_LENGTH && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn replay_checksum_verdict(stored: Option<&str>, actual_hex: &str) -> ReplayChecksumVerdict {
    let Some(stored) = stored else {
        return ReplayChecksumVerdict::Unverified;
    };
    let expected = stored.trim();
    if expected.is_empty() {
        return ReplayChecksumVerdict::Unverified;
    }
    let actual = actual_hex.trim();
    if !is_replay_checksum_hex(expected) || !is_replay_checksum_hex(actual) {
        return ReplayChecksumVerdict::Malformed;
    }
    if expected.eq_ignore_ascii_case(actual) {
        ReplayChecksumVerdict::Match
    } else {
        ReplayChecksumVerdict::Mismatch
    }
}

pub fn replay_file_size_verdict(
    stamped: Option<u64>,
    actual_bytes: u64,
) -> ReplayFileSizeVerdict {
    match stamped {
        None => ReplayFileSizeVerdict::Unstamped,
        Some(s) if s == actual_bytes => ReplayFileSizeVerdict::Match,
        Some(_) => ReplayFileSizeVerdict::Truncated,
    }
}

pub fn replay_bytes_servable(
    size: ReplayFileSizeVerdict,
    checksum: ReplayChecksumVerdict,
) -> bool {
    if size == ReplayFileSizeVerdict::Truncated {
        return false;
    }
    matches!(
        checksum,
        ReplayChecksumVerdict::Match | ReplayChecksumVerdict::Unverified
    )
}
