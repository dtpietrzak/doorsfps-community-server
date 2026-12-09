//! Authoritative checkpoint capture and `fnv1a64` digest.
//!
//! The oracle is `server-community/replay/authoritativeCheckpoint.ts` and
//! `replayStateHash.ts`. Object keys are sorted. `-0` and `0` stay distinct.
//! A shell gun's `chambered: true` and a null shell timer are dropped by the
//! hasher, matching `weaponForHash` / `playerForHash`.

use crate::balance::BalanceState;
use crate::combat::PoseSample;
use crate::manager::{PlayerManager, RaidDoorPolicy};
use crate::player::{EntityRole, Player, PlayerEquipment, Team};
use crate::raid::{RaidFailReason, RaidProgress};
use crate::skills::{SKILL_COUNT, SkillId};
use crate::weapons::{WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN, get_weapon};
use serde::{Deserialize, Serialize};
// JSON numbers in the regression fixtures must round the same way as
// `JSON.parse`. serde_json's default float parser is off by one ulp on some
// of those decimals, so this crate enables its `float_roundtrip` feature
// (exact, like `f64::from_str`). The fields stay plain `f64`: a `RawValue`
// reader breaks once a checkpoint type sits inside an internally tagged
// enum, such as a replay roster event read back from a spill file.
use std::collections::BTreeMap;

pub const CHECKPOINT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Checkpoint {
    pub schema_version: u32,
    pub tick: u32,
    pub runtime_match_id: String,
    pub map: CheckpointMap,
    pub match_seed: u32,
    pub rng: CheckpointRng,
    #[serde(rename = "match")]
    pub match_state: CheckpointMatch,
    pub players: Vec<CheckpointPlayer>,
    pub projectiles: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointMap {
    pub name: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointRng {
    pub damage: u32,
    pub spread: u32,
    pub spawn: u32,
    pub agents: u32,
    pub collision_spawn: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointMatch {
    pub scores: CheckpointScores,
    pub match_over: bool,
    pub in_prematch: bool,
    pub restart_at_tick: Option<u32>,
    pub door_cycle_origin_tick: u32,
    pub doors_power_up_until_tick: Option<u32>,
    pub raid_door_policy: String,
    pub debug_force_doors_open: bool,
    pub match_end_tick: u32,
    pub match_duration_ticks: u32,
    pub raid: CheckpointRaid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zombots: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointScores {
    #[serde(rename = "A")]
    pub a: i32,
    #[serde(rename = "B")]
    pub b: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointRaid {
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_humans: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointWeapon {
    pub weapon_id: u32,
    pub ammo_in_mag: u32,
    pub spare_clips: u32,
    /// Present for shell guns. The hasher drops `true` (and a missing value).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chambered: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointOrigin {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointPose {
    pub tick: u32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub crouch: bool,
    pub slide: bool,
    pub yaw: f64,
    pub pitch: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub on_ground: bool,
    pub landing_amount: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointEquipment {
    pub head: u32,
    pub visor: u32,
    pub shoulder: u32,
    pub body: u32,
    pub leg: u32,
    pub hue: f64,
    pub gun_hue: f64,
    pub bullet_hue: f64,
    pub crosshair_color: i32,
    pub name_hue: f64,
    pub pistol: u32,
    pub rifle: u32,
    pub shotgun: u32,
    pub scope: u32,
    pub crosshair: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckpointPlayer {
    pub id: String,
    pub team: String,
    pub is_bot: bool,
    pub is_agent: bool,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    pub on_ground: bool,
    pub crouch: bool,
    pub sprint_stamina: f64,
    pub slide_remaining: f64,
    pub slide_dir_x: f64,
    pub slide_dir_z: f64,
    pub slide_force_crouch: bool,
    pub crouch_held_ticks: u32,
    pub last_landed_at_tick: Option<u32>,
    pub pose_history: Vec<CheckpointPose>,
    pub alive: bool,
    pub health: f64,
    pub max_health: f64,
    pub spawned_at_tick: u32,
    pub died_at_tick: Option<u32>,
    pub enemy_door_since_tick: Option<u32>,
    pub hit_slow_stacks: u32,
    pub hit_slow_ends_at_tick: u32,
    pub weapon_id: u32,
    pub weapon_loadouts: Vec<CheckpointWeapon>,
    pub reload_ends_at_tick: Option<u32>,
    pub weapon_switch_ends_at_tick: Option<u32>,
    pub last_shot_at_tick: Option<u32>,
    pub last_melee_at_tick: Option<u32>,
    pub paused_reload_remaining_ticks: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_reload_next_at_tick: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pump_ends_at_tick: Option<u32>,
    pub unlimited_ammo: bool,
    pub ability_ends_at_tick: BTreeMap<String, u32>,
    pub ability_fx_origin: BTreeMap<String, CheckpointOrigin>,
    pub ability_spent: BTreeMap<String, bool>,
    pub ability_global_lock_ends_at_tick: Option<u32>,
    pub ability_bar_regen_ends_at_tick: Option<u32>,
    pub ability_door_regen_ends_at_tick: Option<u32>,
    pub ability_no_spend_on_end: BTreeMap<String, bool>,
    pub equipment: CheckpointEquipment,
    pub skill_loadout: Option<Vec<Option<String>>>,
    pub owned_abilities: Option<Vec<String>>,
    pub score: i32,
    pub kills: i32,
    pub deaths: i32,
    pub xp: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zombots: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Null,
    Num(f64),
    Bool(bool),
    Str(String),
    Arr(Vec<Node>),
    Map(Vec<(String, Node)>),
}

/// Capture one tick boundary. There is no authoritative-event buffer in this
/// crate yet, so the TS "drain first" check is vacuous.
pub fn capture_checkpoint(pm: &PlayerManager, tick: u32, runtime_match_id: &str) -> Checkpoint {
    let zombots_on = pm.zombots_rules.is_some();
    let mut players: Vec<CheckpointPlayer> = pm
        .players
        .iter()
        .map(|player| capture_player(player, zombots_on))
        .collect();
    players.sort_by(|a, b| a.id.cmp(&b.id));
    Checkpoint {
        schema_version: CHECKPOINT_SCHEMA_VERSION,
        tick,
        runtime_match_id: runtime_match_id.to_owned(),
        map: CheckpointMap {
            name: pm.collision.map.name.clone(),
            version: u32::from(pm.collision.map.version),
        },
        match_seed: pm.rng.match_seed,
        rng: CheckpointRng {
            damage: pm.rng.damage.get_state(),
            spread: pm.rng.spread.get_state(),
            spawn: pm.rng.spawn.get_state(),
            agents: pm.rng.agents.get_state(),
            collision_spawn: pm.collision.get_spawn_rng_state(),
        },
        match_state: CheckpointMatch {
            scores: CheckpointScores {
                a: pm.score_a,
                b: pm.score_b,
            },
            match_over: pm.match_over,
            in_prematch: pm.in_prematch,
            restart_at_tick: pm.restart_at_tick,
            door_cycle_origin_tick: pm.door_cycle_origin_tick,
            doors_power_up_until_tick: pm.doors_power_up_until_tick,
            raid_door_policy: pm.raid_door_policy.as_str().to_owned(),
            debug_force_doors_open: pm.debug_force_doors_open,
            match_end_tick: pm.match_end_tick,
            match_duration_ticks: pm.match_duration_ticks,
            raid: raid_checkpoint(pm),
            zombots: match_zombots_json(pm),
            balance: pm.balance_rules.then_some(serde_json::Value::Bool(true)),
        },
        players,
        projectiles: Vec::new(),
    }
}

fn capture_player(p: &Player, zombots_on: bool) -> CheckpointPlayer {
    let weapon_ids = [WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN];
    let weapon_loadouts = weapon_ids
        .into_iter()
        .map(|id| {
            let slot = p.ammo[usize::from(id)];
            let shell = get_weapon(id).shell_reload.is_some();
            CheckpointWeapon {
                weapon_id: u32::from(id),
                ammo_in_mag: slot.in_mag,
                spare_clips: slot.spare_clips,
                chambered: shell.then_some(p.chambered[usize::from(id)]),
            }
        })
        .collect();

    let mut paused = BTreeMap::new();
    for (index, remaining) in p.paused_reload_ticks.iter().enumerate() {
        if let Some(ticks) = remaining {
            paused.insert(index.to_string(), *ticks);
        }
    }

    let mut ability_ends = BTreeMap::new();
    let mut ability_fx = BTreeMap::new();
    let mut ability_no_spend = BTreeMap::new();
    for index in 0..SKILL_COUNT {
        let Some(id) = skill_name(index) else {
            continue;
        };
        if let Some(tick) = p.ability_ends_at_tick[index] {
            ability_ends.insert(id.to_owned(), tick);
        }
        if let Some(origin) = p.ability_fx_origin[index] {
            ability_fx.insert(
                id.to_owned(),
                CheckpointOrigin {
                    x: origin[0],
                    y: origin[1],
                    z: origin[2],
                },
            );
        }
        if p.ability_no_spend_on_end[index] {
            ability_no_spend.insert(id.to_owned(), true);
        }
    }
    let mut ability_spent = BTreeMap::new();
    for id in &p.ability_spent {
        ability_spent.insert(id.clone(), true);
    }

    let pose_history = p
        .checkpoint_pose_history()
        .into_iter()
        .map(|s| CheckpointPose {
            tick: s.tick,
            x: s.x,
            y: s.y,
            z: s.z,
            crouch: s.crouch,
            slide: s.slide,
            yaw: s.yaw,
            pitch: s.pitch,
            velocity_x: s.velocity_x,
            velocity_y: s.velocity_y,
            velocity_z: s.velocity_z,
            on_ground: s.on_ground,
            landing_amount: s.landing_amount,
        })
        .collect();

    let eq = &p.equipment;
    CheckpointPlayer {
        id: p.id.clone(),
        team: match p.team {
            Team::A => "A",
            Team::B => "B",
        }
        .to_owned(),
        is_bot: p.role == EntityRole::RaidBot,
        is_agent: p.role == EntityRole::Agent,
        x: p.move_state.x,
        y: p.move_state.y,
        z: p.move_state.z,
        yaw: p.yaw,
        pitch: p.pitch,
        velocity_x: p.velocity_x,
        velocity_y: p.move_state.velocity_y,
        velocity_z: p.velocity_z,
        on_ground: p.move_state.on_ground,
        crouch: p.move_state.crouch,
        sprint_stamina: p.move_state.sprint_stamina,
        slide_remaining: p.move_state.slide_remaining,
        slide_dir_x: p.move_state.slide_dir_x,
        slide_dir_z: p.move_state.slide_dir_z,
        slide_force_crouch: p.move_state.slide_force_crouch,
        crouch_held_ticks: p.move_state.crouch_held_ticks,
        last_landed_at_tick: p.last_landed_at_tick,
        pose_history,
        health: p.health,
        max_health: p.max_health,
        alive: p.alive,
        spawned_at_tick: p.spawned_at_tick,
        died_at_tick: p.died_at_tick,
        enemy_door_since_tick: p.enemy_door_since_tick,
        hit_slow_stacks: u32::from(p.hit_slow_stacks),
        hit_slow_ends_at_tick: p.hit_slow_ends_at_tick,
        weapon_id: u32::from(p.active_weapon),
        weapon_loadouts,
        reload_ends_at_tick: p.reload_ends_at_tick,
        weapon_switch_ends_at_tick: p.switch_ends_at_tick,
        last_shot_at_tick: p.last_shot_tick,
        last_melee_at_tick: p.last_melee_tick,
        paused_reload_remaining_ticks: paused,
        shell_reload_next_at_tick: p.shell_reload_next_at_tick,
        pump_ends_at_tick: p.pumping_ends_at_tick,
        unlimited_ammo: p.unlimited_ammo,
        ability_ends_at_tick: ability_ends,
        ability_fx_origin: ability_fx,
        ability_spent,
        ability_global_lock_ends_at_tick: p.ability_global_lock_ends_at_tick,
        ability_bar_regen_ends_at_tick: p.ability_bar_regen_ends_at_tick,
        ability_door_regen_ends_at_tick: p.ability_door_regen_ends_at_tick,
        ability_no_spend_on_end: ability_no_spend,
        equipment: CheckpointEquipment {
            head: u32::from(eq.head),
            visor: u32::from(eq.visor),
            shoulder: u32::from(eq.shoulder),
            body: u32::from(eq.body),
            leg: u32::from(eq.leg),
            hue: eq.hue,
            gun_hue: eq.gun_hue,
            bullet_hue: eq.bullet_hue,
            crosshair_color: eq.crosshair_color,
            name_hue: eq.name_hue,
            pistol: u32::from(eq.pistol),
            rifle: u32::from(eq.rifle),
            shotgun: u32::from(eq.shotgun),
            scope: u32::from(eq.scope),
            crosshair: u32::from(eq.crosshair),
        },
        skill_loadout: p.skill_loadout.clone(),
        owned_abilities: p.owned_abilities.clone(),
        score: p.score,
        kills: p.kills,
        deaths: p.deaths,
        xp: p.xp,
        zombots: zombots_on.then(|| player_zombots_json(p)),
        balance: player_balance_json(p),
    }
}

fn match_zombots_json(pm: &PlayerManager) -> Option<serde_json::Value> {
    let rules = pm.zombots_rules?;
    Some(serde_json::json!({
        "rules": {
            "armedWeapons": rules.armed_weapons,
            "downedState": rules.downed_state,
        },
        "openDoorIds": pm.collision.open_sliding_door_ids(),
    }))
}

fn player_zombots_json(player: &Player) -> serde_json::Value {
    let armed_mask = match player.armed_weapons {
        None => serde_json::Value::Null,
        Some(mask) => serde_json::json!(mask),
    };
    let melee = match player.melee_damage_override {
        None => serde_json::Value::Null,
        Some(damage) => serde_json::json!(damage),
    };
    let window_crawl = match &player.window_crawl {
        None => serde_json::Value::Null,
        Some(crawl) => serde_json::json!({
            "variant": crawl.variant,
            "tick": crawl.tick,
            "startX": crawl.start_x,
            "startZ": crawl.start_z,
            "centerX": crawl.center_x,
            "centerZ": crawl.center_z,
            "endX": crawl.end_x,
            "endZ": crawl.end_z,
            "yaw": crawl.yaw,
        }),
    };
    serde_json::json!({
        "armedMask": armed_mask,
        "meleeDamageOverride": melee,
        "downOnDeath": player.down_on_death,
        "downed": player.downed,
        "climbsWindows": player.climbs_windows,
        "windowCrawl": window_crawl,
    })
}

/// Omitted while the balance state is initial and the shield pool is empty.
fn player_balance_json(player: &Player) -> Option<serde_json::Value> {
    if player.balance.is_initial() && player.overshield == 0.0 {
        return None;
    }
    Some(serde_json::json!({
        "deathsSinceKill": player.balance.deaths_since_kill,
        "killsSinceDeath": player.balance.kills_since_death,
        "overshieldActive": player.balance.overshield_active,
        "bounty": player.balance.bounty,
        "overshield": player.overshield,
    }))
}

fn skill_name(index: usize) -> Option<&'static str> {
    match index {
        0 => Some(SkillId::Quick.as_str()),
        1 => Some(SkillId::Glitch.as_str()),
        2 => Some(SkillId::Rewind.as_str()),
        3 => Some(SkillId::Teleport.as_str()),
        4 => Some(SkillId::SelfHeal.as_str()),
        5 => Some(SkillId::TeamHeal.as_str()),
        6 => Some(SkillId::Leech.as_str()),
        7 => Some(SkillId::ForceField.as_str()),
        8 => Some(SkillId::Bullets.as_str()),
        9 => Some(SkillId::Hawkeyes.as_str()),
        10 => Some(SkillId::RapidFire.as_str()),
        11 => Some(SkillId::OneShot.as_str()),
        _ => None,
    }
}

pub fn hash_checkpoint(checkpoint: &Checkpoint) -> String {
    let node = checkpoint_node(checkpoint);
    let mut text = String::new();
    encode(&node, &mut text);
    format!("fnv1a64:{:016x}", fnv1a64(&text))
}

/// First path where the hashed forms differ. `None` when the digests match.
pub fn first_checkpoint_diff(expected: &Checkpoint, actual: &Checkpoint) -> Option<String> {
    diff_node(&checkpoint_node(expected), &checkpoint_node(actual), "$")
}

fn checkpoint_node(checkpoint: &Checkpoint) -> Node {
    let mut players: Vec<&CheckpointPlayer> = checkpoint.players.iter().collect();
    players.sort_by(|a, b| a.id.cmp(&b.id));
    Node::Map(sorted([
        (
            "schemaVersion",
            Node::Num(f64::from(checkpoint.schema_version)),
        ),
        ("tick", Node::Num(f64::from(checkpoint.tick))),
        (
            "runtimeMatchId",
            Node::Str(checkpoint.runtime_match_id.clone()),
        ),
        (
            "map",
            Node::Map(sorted([
                ("name", Node::Str(checkpoint.map.name.clone())),
                ("version", Node::Num(f64::from(checkpoint.map.version))),
            ])),
        ),
        ("matchSeed", Node::Num(f64::from(checkpoint.match_seed))),
        ("rng", rng_node(&checkpoint.rng)),
        ("match", match_node(&checkpoint.match_state)),
        (
            "players",
            Node::Arr(players.into_iter().map(player_node).collect()),
        ),
        (
            "projectiles",
            Node::Arr(checkpoint.projectiles.iter().map(json_node).collect()),
        ),
    ]))
}

fn rng_node(rng: &CheckpointRng) -> Node {
    Node::Map(sorted([
        ("damage", Node::Num(f64::from(rng.damage))),
        ("spread", Node::Num(f64::from(rng.spread))),
        ("spawn", Node::Num(f64::from(rng.spawn))),
        ("agents", Node::Num(f64::from(rng.agents))),
        ("collisionSpawn", Node::Num(f64::from(rng.collision_spawn))),
    ]))
}

fn match_node(state: &CheckpointMatch) -> Node {
    let mut fields = vec![
        (
            "scores",
            Node::Map(sorted([
                ("A", Node::Num(f64::from(state.scores.a))),
                ("B", Node::Num(f64::from(state.scores.b))),
            ])),
        ),
        ("matchOver", Node::Bool(state.match_over)),
        ("inPrematch", Node::Bool(state.in_prematch)),
        ("restartAtTick", opt_u32(state.restart_at_tick)),
        (
            "doorCycleOriginTick",
            Node::Num(f64::from(state.door_cycle_origin_tick)),
        ),
        (
            "doorsPowerUpUntilTick",
            opt_u32(state.doors_power_up_until_tick),
        ),
        ("raidDoorPolicy", Node::Str(state.raid_door_policy.clone())),
        (
            "debugForceDoorsOpen",
            Node::Bool(state.debug_force_doors_open),
        ),
        ("matchEndTick", Node::Num(f64::from(state.match_end_tick))),
        (
            "matchDurationTicks",
            Node::Num(f64::from(state.match_duration_ticks)),
        ),
        ("raid", raid_node(&state.raid)),
    ];
    if let Some(zombots) = &state.zombots {
        fields.push(("zombots", json_node(zombots)));
    }
    if let Some(balance) = &state.balance {
        fields.push(("balance", json_node(balance)));
    }
    Node::Map(sorted_owned(fields))
}

fn raid_checkpoint(pm: &PlayerManager) -> CheckpointRaid {
    let Some(progress) = &pm.raid_progress else {
        return CheckpointRaid {
            active: false,
            wave: None,
            started: None,
            ended: None,
            expected_humans: None,
            fail_reason: None,
        };
    };
    CheckpointRaid {
        active: true,
        wave: Some(progress.wave),
        started: Some(progress.started),
        ended: Some(progress.ended),
        expected_humans: Some(progress.expected_humans),
        fail_reason: progress
            .fail_reason
            .map(|reason| reason.as_str().to_owned()),
    }
}

fn raid_node(raid: &CheckpointRaid) -> Node {
    if !raid.active {
        return Node::Map(vec![("active".to_owned(), Node::Bool(false))]);
    }
    let fail = match &raid.fail_reason {
        Some(reason) => Node::Str(reason.clone()),
        None => Node::Null,
    };
    Node::Map(sorted([
        ("active", Node::Bool(true)),
        ("wave", Node::Num(f64::from(raid.wave.unwrap_or(0)))),
        ("started", Node::Bool(raid.started.unwrap_or(false))),
        ("ended", Node::Bool(raid.ended.unwrap_or(false))),
        (
            "expectedHumans",
            Node::Num(f64::from(raid.expected_humans.unwrap_or(0))),
        ),
        ("failReason", fail),
    ]))
}

fn player_node(player: &CheckpointPlayer) -> Node {
    let mut weapons = player.weapon_loadouts.clone();
    weapons.sort_by_key(|w| w.weapon_id);
    let mut fields = vec![
        ("id", Node::Str(player.id.clone())),
        ("team", Node::Str(player.team.clone())),
        ("isBot", Node::Bool(player.is_bot)),
        ("isAgent", Node::Bool(player.is_agent)),
        ("x", Node::Num(player.x)),
        ("y", Node::Num(player.y)),
        ("z", Node::Num(player.z)),
        ("yaw", Node::Num(player.yaw)),
        ("pitch", Node::Num(player.pitch)),
        ("velocityX", Node::Num(player.velocity_x)),
        ("velocityY", Node::Num(player.velocity_y)),
        ("velocityZ", Node::Num(player.velocity_z)),
        ("onGround", Node::Bool(player.on_ground)),
        ("crouch", Node::Bool(player.crouch)),
        ("sprintStamina", Node::Num(player.sprint_stamina)),
        ("slideRemaining", Node::Num(player.slide_remaining)),
        ("slideDirX", Node::Num(player.slide_dir_x)),
        ("slideDirZ", Node::Num(player.slide_dir_z)),
        ("slideForceCrouch", Node::Bool(player.slide_force_crouch)),
        (
            "crouchHeldTicks",
            Node::Num(f64::from(player.crouch_held_ticks)),
        ),
        ("lastLandedAtTick", opt_u32(player.last_landed_at_tick)),
        (
            "poseHistory",
            Node::Arr(player.pose_history.iter().map(pose_node).collect()),
        ),
        ("health", Node::Num(player.health)),
        ("maxHealth", Node::Num(player.max_health)),
        ("alive", Node::Bool(player.alive)),
        (
            "spawnedAtTick",
            Node::Num(f64::from(player.spawned_at_tick)),
        ),
        ("diedAtTick", opt_u32(player.died_at_tick)),
        ("enemyDoorSinceTick", opt_u32(player.enemy_door_since_tick)),
        (
            "hitSlowStacks",
            Node::Num(f64::from(player.hit_slow_stacks)),
        ),
        (
            "hitSlowEndsAtTick",
            Node::Num(f64::from(player.hit_slow_ends_at_tick)),
        ),
        ("weaponId", Node::Num(f64::from(player.weapon_id))),
        (
            "weaponLoadouts",
            Node::Arr(weapons.iter().map(weapon_node).collect()),
        ),
        ("reloadEndsAtTick", opt_u32(player.reload_ends_at_tick)),
        (
            "weaponSwitchEndsAtTick",
            opt_u32(player.weapon_switch_ends_at_tick),
        ),
        ("lastShotAtTick", opt_u32(player.last_shot_at_tick)),
        ("lastMeleeAtTick", opt_u32(player.last_melee_at_tick)),
        (
            "pausedReloadRemainingTicks",
            u32_map(&player.paused_reload_remaining_ticks),
        ),
        ("unlimitedAmmo", Node::Bool(player.unlimited_ammo)),
        ("abilityEndsAtTick", u32_map(&player.ability_ends_at_tick)),
        ("abilityFxOrigin", origin_map(&player.ability_fx_origin)),
        ("abilitySpent", bool_map(&player.ability_spent)),
        (
            "abilityGlobalLockEndsAtTick",
            opt_u32(player.ability_global_lock_ends_at_tick),
        ),
        (
            "abilityBarRegenEndsAtTick",
            opt_u32(player.ability_bar_regen_ends_at_tick),
        ),
        (
            "abilityDoorRegenEndsAtTick",
            opt_u32(player.ability_door_regen_ends_at_tick),
        ),
        (
            "abilityNoSpendOnEnd",
            bool_map(&player.ability_no_spend_on_end),
        ),
        ("equipment", equipment_node(&player.equipment)),
        (
            "skillLoadout",
            loadout_node(player.skill_loadout.as_deref()),
        ),
        (
            "ownedAbilities",
            owned_node(player.owned_abilities.as_deref()),
        ),
        ("score", Node::Num(f64::from(player.score))),
        ("kills", Node::Num(f64::from(player.kills))),
        ("deaths", Node::Num(f64::from(player.deaths))),
        ("xp", Node::Num(f64::from(player.xp))),
    ];
    if let Some(tick) = player.shell_reload_next_at_tick {
        fields.push(("shellReloadNextAtTick", Node::Num(f64::from(tick))));
    }
    if let Some(tick) = player.pump_ends_at_tick {
        fields.push(("pumpEndsAtTick", Node::Num(f64::from(tick))));
    }
    if let Some(zombots) = &player.zombots {
        fields.push(("zombots", json_node(zombots)));
    }
    if let Some(balance) = &player.balance {
        fields.push(("balance", json_node(balance)));
    }
    Node::Map(sorted_owned(fields))
}

fn weapon_node(slot: &CheckpointWeapon) -> Node {
    let mut fields = vec![
        ("weaponId", Node::Num(f64::from(slot.weapon_id))),
        ("ammoInMag", Node::Num(f64::from(slot.ammo_in_mag))),
        ("spareClips", Node::Num(f64::from(slot.spare_clips))),
    ];
    if slot.chambered == Some(false) {
        fields.push(("chambered", Node::Bool(false)));
    }
    Node::Map(sorted_owned(fields))
}

fn pose_node(pose: &CheckpointPose) -> Node {
    Node::Map(sorted([
        ("tick", Node::Num(f64::from(pose.tick))),
        ("x", Node::Num(pose.x)),
        ("y", Node::Num(pose.y)),
        ("z", Node::Num(pose.z)),
        ("crouch", Node::Bool(pose.crouch)),
        ("slide", Node::Bool(pose.slide)),
        ("yaw", Node::Num(pose.yaw)),
        ("pitch", Node::Num(pose.pitch)),
        ("velocityX", Node::Num(pose.velocity_x)),
        ("velocityY", Node::Num(pose.velocity_y)),
        ("velocityZ", Node::Num(pose.velocity_z)),
        ("onGround", Node::Bool(pose.on_ground)),
        ("landingAmount", Node::Num(pose.landing_amount)),
    ]))
}

fn equipment_node(eq: &CheckpointEquipment) -> Node {
    Node::Map(sorted([
        ("head", Node::Num(f64::from(eq.head))),
        ("visor", Node::Num(f64::from(eq.visor))),
        ("shoulder", Node::Num(f64::from(eq.shoulder))),
        ("body", Node::Num(f64::from(eq.body))),
        ("leg", Node::Num(f64::from(eq.leg))),
        ("hue", Node::Num(eq.hue)),
        ("gunHue", Node::Num(eq.gun_hue)),
        ("bulletHue", Node::Num(eq.bullet_hue)),
        ("crosshairColor", Node::Num(f64::from(eq.crosshair_color))),
        ("nameHue", Node::Num(eq.name_hue)),
        ("pistol", Node::Num(f64::from(eq.pistol))),
        ("rifle", Node::Num(f64::from(eq.rifle))),
        ("shotgun", Node::Num(f64::from(eq.shotgun))),
        ("scope", Node::Num(f64::from(eq.scope))),
        ("crosshair", Node::Num(f64::from(eq.crosshair))),
    ]))
}

fn loadout_node(slots: Option<&[Option<String>]>) -> Node {
    match slots {
        None => Node::Null,
        Some(slots) => Node::Arr(
            slots
                .iter()
                .map(|slot| match slot {
                    Some(id) => Node::Str(id.clone()),
                    None => Node::Null,
                })
                .collect(),
        ),
    }
}

fn owned_node(owned: Option<&[String]>) -> Node {
    match owned {
        None => Node::Null,
        Some(ids) => Node::Arr(ids.iter().cloned().map(Node::Str).collect()),
    }
}

fn u32_map(map: &BTreeMap<String, u32>) -> Node {
    Node::Map(
        map.iter()
            .map(|(k, v)| (k.clone(), Node::Num(f64::from(*v))))
            .collect(),
    )
}

fn bool_map(map: &BTreeMap<String, bool>) -> Node {
    Node::Map(
        map.iter()
            .map(|(k, v)| (k.clone(), Node::Bool(*v)))
            .collect(),
    )
}

fn origin_map(map: &BTreeMap<String, CheckpointOrigin>) -> Node {
    Node::Map(
        map.iter()
            .map(|(k, o)| {
                (
                    k.clone(),
                    Node::Map(sorted([
                        ("x", Node::Num(o.x)),
                        ("y", Node::Num(o.y)),
                        ("z", Node::Num(o.z)),
                    ])),
                )
            })
            .collect(),
    )
}

fn opt_u32(value: Option<u32>) -> Node {
    match value {
        Some(n) => Node::Num(f64::from(n)),
        None => Node::Null,
    }
}

fn json_node(value: &serde_json::Value) -> Node {
    match value {
        serde_json::Value::Null => Node::Null,
        serde_json::Value::Bool(v) => Node::Bool(*v),
        serde_json::Value::Number(n) => Node::Num(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Node::Str(s.clone()),
        serde_json::Value::Array(items) => Node::Arr(items.iter().map(json_node).collect()),
        serde_json::Value::Object(map) => {
            let mut pairs: Vec<(String, Node)> =
                map.iter().map(|(k, v)| (k.clone(), json_node(v))).collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            Node::Map(pairs)
        }
    }
}

fn sorted<const N: usize>(fields: [(&str, Node); N]) -> Vec<(String, Node)> {
    let mut pairs: Vec<(String, Node)> =
        fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

fn sorted_owned(mut fields: Vec<(&str, Node)>) -> Vec<(String, Node)> {
    fields.sort_by(|a, b| a.0.cmp(b.0));
    fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

fn encode(node: &Node, out: &mut String) {
    match node {
        Node::Null => out.push_str("z;"),
        Node::Num(n) => {
            out.push_str("n:");
            out.push_str(&float64_hex(*n));
            out.push(';');
        }
        Node::Bool(v) => out.push_str(if *v { "b:1;" } else { "b:0;" }),
        Node::Str(text) => {
            out.push_str("s:");
            out.push_str(&utf16_len(text).to_string());
            out.push(':');
            out.push_str(text);
            out.push(';');
        }
        Node::Arr(items) => {
            out.push_str("a:");
            out.push_str(&items.len().to_string());
            out.push(';');
            for item in items {
                encode(item, out);
            }
        }
        Node::Map(pairs) => {
            out.push_str("o:");
            out.push_str(&pairs.len().to_string());
            out.push(';');
            for (key, value) in pairs {
                encode(&Node::Str(key.clone()), out);
                encode(value, out);
            }
        }
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn float64_hex(n: f64) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = n.to_le_bytes();
    let mut out = String::with_capacity(16);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

fn fnv1a64(text: &str) -> u64 {
    const OFFSET: u64 = 14_695_981_039_346_656_037;
    const PRIME: u64 = 1_099_511_628_211;
    let mut hash = OFFSET;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn diff_node(expected: &Node, actual: &Node, path: &str) -> Option<String> {
    match (expected, actual) {
        (Node::Null, Node::Null) | (Node::Bool(_), Node::Bool(_)) if expected == actual => None,
        (Node::Num(a), Node::Num(b)) if a.to_bits() == b.to_bits() => None,
        (Node::Str(a), Node::Str(b)) if a == b => None,
        (Node::Arr(a), Node::Arr(b)) => {
            if a.len() != b.len() {
                return Some(format!("{path}: array length {} != {}", a.len(), b.len()));
            }
            for (index, (left, right)) in a.iter().zip(b.iter()).enumerate() {
                if let Some(diff) = diff_node(left, right, &format!("{path}[{index}]")) {
                    return Some(diff);
                }
            }
            None
        }
        (Node::Map(a), Node::Map(b)) => {
            let mut keys: Vec<&str> = a.iter().map(|(k, _)| k.as_str()).collect();
            for (key, _) in b {
                if !keys.contains(&key.as_str()) {
                    keys.push(key);
                }
            }
            keys.sort_unstable();
            for key in keys {
                let left = a.iter().find(|(k, _)| k == key);
                let right = b.iter().find(|(k, _)| k == key);
                match (left, right) {
                    (None, Some(_)) => {
                        return Some(format!("{path}.{key}: missing on expected"));
                    }
                    (Some(_), None) => {
                        return Some(format!("{path}.{key}: missing on actual"));
                    }
                    (Some((_, l)), Some((_, r))) => {
                        if let Some(diff) = diff_node(l, r, &format!("{path}.{key}")) {
                            return Some(diff);
                        }
                    }
                    (None, None) => {}
                }
            }
            None
        }
        _ => Some(format!("{path}: {expected:?} != {actual:?}")),
    }
}

/// Clear-first restore. No spawn draw and no reseed. Matches
/// `PlayerManager.restoreFromCheckpoint` for the fields capture hashes.
pub fn restore_checkpoint(pm: &mut PlayerManager, checkpoint: &Checkpoint) {
    let state = &checkpoint.match_state;
    pm.score_a = state.scores.a;
    pm.score_b = state.scores.b;
    pm.match_over = state.match_over;
    pm.in_prematch = state.in_prematch;
    pm.restart_at_tick = state.restart_at_tick;
    pm.door_cycle_origin_tick = state.door_cycle_origin_tick;
    pm.doors_power_up_until_tick = state.doors_power_up_until_tick;
    pm.raid_door_policy = raid_policy(&state.raid_door_policy);
    pm.raid_progress = raid_progress_from(&state.raid);
    pm.debug_force_doors_open = state.debug_force_doors_open;
    pm.match_end_tick = state.match_end_tick;
    pm.match_duration_ticks = state.match_duration_ticks;
    pm.pending_weapons.clear();

    pm.rng.match_seed = checkpoint.match_seed;
    pm.rng.damage.set_state(checkpoint.rng.damage);
    pm.rng.spread.set_state(checkpoint.rng.spread);
    pm.rng.spawn.set_state(checkpoint.rng.spawn);
    pm.rng.agents.set_state(checkpoint.rng.agents);
    std::sync::Arc::make_mut(&mut pm.collision).set_spawn_rng_state(checkpoint.rng.collision_spawn);

    pm.players.clear();
    for row in &checkpoint.players {
        pm.players.push(restore_player(row));
    }
    pm.players.sort_by(|a, b| a.id.cmp(&b.id));
    // Lobby scratch is not in the frame. A restored live match must not
    // stay voided, and ready votes must not leak across the load.
    pm.ready_votes.clear();
    pm.live_match_voided = false;
    pm.abandoned_by = None;
    // Assign the flag directly. `set_balance_rules(false)` would wipe the
    // rows just restored.
    pm.balance_rules = state
        .balance
        .as_ref()
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    // Assign the rules directly. `set_zombots_rules` would wipe the armed
    // sets just restored from each player row.
    pm.zombots_rules = state.zombots.as_ref().and_then(parse_zombots_rules);
    if let Some(ids) = state
        .zombots
        .as_ref()
        .and_then(|value| value.get("openDoorIds"))
        .and_then(serde_json::Value::as_array)
    {
        let collision = std::sync::Arc::make_mut(&mut pm.collision);
        for id in ids {
            if let Some(id) = id.as_str() {
                collision.open_sliding_door(id);
            }
        }
    }
    pm.rebuild_crawl_portals();

    let (open, change) = pm.door_cycle_state(checkpoint.tick);
    pm.doors_open = open;
    pm.door_change_tick = change;
}

fn raid_policy(label: &str) -> RaidDoorPolicy {
    match label {
        "idle" => RaidDoorPolicy::Idle,
        "open" => RaidDoorPolicy::Open,
        _ => RaidDoorPolicy::Off,
    }
}

fn raid_progress_from(raid: &CheckpointRaid) -> Option<RaidProgress> {
    if !raid.active {
        return None;
    }
    Some(RaidProgress {
        wave: raid.wave.unwrap_or(0),
        started: raid.started.unwrap_or(false),
        ended: raid.ended.unwrap_or(false),
        expected_humans: raid.expected_humans.unwrap_or(0),
        fail_reason: raid.fail_reason.as_deref().and_then(RaidFailReason::parse),
    })
}

fn restore_player(row: &CheckpointPlayer) -> Player {
    let team = if row.team == "B" { Team::B } else { Team::A };
    let role = if row.is_agent {
        EntityRole::Agent
    } else if row.is_bot {
        EntityRole::RaidBot
    } else {
        EntityRole::Human
    };
    let mut player = Player::new(
        row.id.clone(),
        row.id.clone(),
        team,
        role,
        row.spawned_at_tick,
    );
    player.move_state.x = row.x;
    player.move_state.y = row.y;
    player.move_state.z = row.z;
    player.move_state.velocity_y = row.velocity_y;
    player.move_state.on_ground = row.on_ground;
    player.move_state.crouch = row.crouch;
    player.move_state.sprint_stamina = row.sprint_stamina;
    player.move_state.slide_remaining = row.slide_remaining;
    player.move_state.slide_dir_x = row.slide_dir_x;
    player.move_state.slide_dir_z = row.slide_dir_z;
    player.move_state.slide_force_crouch = row.slide_force_crouch;
    player.move_state.crouch_held_ticks = row.crouch_held_ticks;
    player.yaw = row.yaw;
    player.pitch = row.pitch;
    player.velocity_x = row.velocity_x;
    player.velocity_z = row.velocity_z;
    player.last_landed_at_tick = row.last_landed_at_tick;
    player.pose_history.clear();
    for sample in &row.pose_history {
        player.pose_history.push(PoseSample {
            tick: sample.tick,
            x: sample.x,
            y: sample.y,
            z: sample.z,
            yaw: sample.yaw,
            pitch: sample.pitch,
            velocity_x: sample.velocity_x,
            velocity_y: sample.velocity_y,
            velocity_z: sample.velocity_z,
            landing_amount: sample.landing_amount,
            crouch: sample.crouch,
            slide: sample.slide,
            on_ground: sample.on_ground,
            alive: row.alive,
        });
    }

    player.max_health = row.max_health;
    player.health = row.health;
    player.alive = row.alive;
    player.spawned_at_tick = row.spawned_at_tick;
    player.died_at_tick = row.died_at_tick;
    player.enemy_door_since_tick = row.enemy_door_since_tick;
    player.hit_slow_stacks = u8::try_from(row.hit_slow_stacks).unwrap_or(u8::MAX);
    player.hit_slow_ends_at_tick = row.hit_slow_ends_at_tick;
    player.last_overlap_oof = false;
    restore_balance(&mut player, row.balance.as_ref());

    if let Some(id) = u8::try_from(row.weapon_id)
        .ok()
        .filter(|id| *id <= WEAPON_SHOTGUN)
    {
        player.active_weapon = id;
    }
    for slot in &row.weapon_loadouts {
        let Some(index) = u8::try_from(slot.weapon_id)
            .ok()
            .filter(|id| *id <= WEAPON_SHOTGUN)
        else {
            continue;
        };
        let index = usize::from(index);
        player.ammo[index].in_mag = slot.ammo_in_mag;
        player.ammo[index].spare_clips = slot.spare_clips;
        player.chambered[index] = slot.chambered.unwrap_or(true);
    }
    player.reload_ends_at_tick = row.reload_ends_at_tick;
    player.switch_ends_at_tick = row.weapon_switch_ends_at_tick;
    player.last_shot_tick = row.last_shot_at_tick;
    player.last_melee_tick = row.last_melee_at_tick;
    player.paused_reload_ticks = [None; 3];
    for (key, remaining) in &row.paused_reload_remaining_ticks {
        if let Ok(index) = key.parse::<usize>()
            && index < player.paused_reload_ticks.len()
        {
            player.paused_reload_ticks[index] = Some(*remaining);
        }
    }
    player.shell_reload_next_at_tick = row.shell_reload_next_at_tick;
    player.pumping_ends_at_tick = row.pump_ends_at_tick;
    player.unlimited_ammo = row.unlimited_ammo;

    player.ability_ends_at_tick = [None; SKILL_COUNT];
    player.ability_fx_origin = [None; SKILL_COUNT];
    player.ability_no_spend_on_end = [false; SKILL_COUNT];
    player.ability_spent.clear();
    for (id, tick) in &row.ability_ends_at_tick {
        let Some(skill) = SkillId::parse(id) else {
            continue;
        };
        player.ability_ends_at_tick[skill.index()] = Some(*tick);
    }
    for (id, origin) in &row.ability_fx_origin {
        let Some(skill) = SkillId::parse(id) else {
            continue;
        };
        player.ability_fx_origin[skill.index()] = Some([origin.x, origin.y, origin.z]);
    }
    for (id, spent) in &row.ability_spent {
        if *spent {
            player.ability_spent.push(id.clone());
        }
    }
    player.ability_spent.sort();
    player.ability_global_lock_ends_at_tick = row.ability_global_lock_ends_at_tick;
    player.ability_bar_regen_ends_at_tick = row.ability_bar_regen_ends_at_tick;
    player.ability_door_regen_ends_at_tick = row.ability_door_regen_ends_at_tick;
    for (id, flag) in &row.ability_no_spend_on_end {
        if *flag && let Some(skill) = SkillId::parse(id) {
            player.ability_no_spend_on_end[skill.index()] = true;
        }
    }
    player.equipment = equipment_from_checkpoint(&row.equipment);
    player.skill_loadout = row.skill_loadout.clone();
    player.owned_abilities = row.owned_abilities.clone();
    player.score = row.score;
    player.kills = row.kills;
    player.deaths = row.deaths;
    player.xp = row.xp;
    player.input_queue.clear();
    player.last_input = None;
    if let Some(zombots) = &row.zombots {
        restore_zombots_player(&mut player, zombots);
    }
    player
}

fn parse_zombots_rules(value: &serde_json::Value) -> Option<crate::zombots::ZombotsSimRules> {
    let rules = value.get("rules")?;
    Some(crate::zombots::ZombotsSimRules {
        armed_weapons: rules
            .get("armedWeapons")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        downed_state: rules
            .get("downedState")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

fn restore_zombots_player(player: &mut Player, value: &serde_json::Value) {
    player.armed_weapons = match value.get("armedMask") {
        None | Some(serde_json::Value::Null) => None,
        Some(mask) => Some(mask.as_u64().unwrap_or(0) as u8),
    };
    player.melee_damage_override = value
        .get("meleeDamageOverride")
        .and_then(serde_json::Value::as_f64);
    player.down_on_death = value
        .get("downOnDeath")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    player.downed = value
        .get("downed")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    player.climbs_windows = value
        .get("climbsWindows")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    player.window_crawl = value.get("windowCrawl").and_then(parse_window_crawl);
}

fn parse_window_crawl(value: &serde_json::Value) -> Option<crate::zombots::WindowCrawlState> {
    if value.is_null() {
        return None;
    }
    let num = |key| value.get(key).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    Some(crate::zombots::WindowCrawlState {
        variant: value.get("variant").and_then(serde_json::Value::as_u64).unwrap_or(1) as u8,
        tick: value.get("tick").and_then(serde_json::Value::as_u64).unwrap_or(0) as u32,
        start_x: num("startX"),
        start_z: num("startZ"),
        center_x: num("centerX"),
        center_z: num("centerZ"),
        end_x: num("endX"),
        end_z: num("endZ"),
        yaw: num("yaw"),
    })
}

fn restore_balance(player: &mut Player, value: Option<&serde_json::Value>) {
    let Some(value) = value else {
        player.reset_balance();
        return;
    };
    let count = |key| {
        value
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32
    };
    let flag = |key| {
        value
            .get(key)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    player.balance = BalanceState {
        deaths_since_kill: count("deathsSinceKill"),
        kills_since_death: count("killsSinceDeath"),
        overshield_active: flag("overshieldActive"),
        bounty: flag("bounty"),
    };
    player.overshield = value
        .get("overshield")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    player.bounty = player.balance.bounty;
}

fn equipment_from_checkpoint(eq: &CheckpointEquipment) -> PlayerEquipment {
    let slot = |n: u32| u8::try_from(n).unwrap_or(u8::MAX);
    PlayerEquipment {
        head: slot(eq.head),
        visor: slot(eq.visor),
        shoulder: slot(eq.shoulder),
        body: slot(eq.body),
        leg: slot(eq.leg),
        hue: eq.hue,
        gun_hue: eq.gun_hue,
        bullet_hue: eq.bullet_hue,
        crosshair_color: eq.crosshair_color,
        name_hue: eq.name_hue,
        pistol: slot(eq.pistol),
        rifle: slot(eq.rifle),
        shotgun: slot(eq.shotgun),
        scope: slot(eq.scope),
        crosshair: slot(eq.crosshair),
    }
}

#[cfg(test)]
mod tests {
    /// Checkpoint types read back inside an internally tagged enum (replay
    /// events spill to disk this way), and floats parse exactly.
    #[test]
    fn checkpoint_types_round_trip_inside_a_tagged_enum() {
        use super::CheckpointEquipment;
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(tag = "kind")]
        enum Tagged {
            Join { equipment: CheckpointEquipment },
        }
        let json = r#"{"kind":"Join","equipment":{"head":0,"visor":0,"shoulder":0,"body":0,"leg":0,"hue":0.1,"gunHue":0.7000000000000001,"bulletHue":2.2250738585072011e-308,"crosshairColor":-1,"nameHue":0.30000000000000004,"pistol":0,"rifle":0,"shotgun":0,"scope":0,"crosshair":0}}"#;
        let Tagged::Join { equipment } = serde_json::from_str::<Tagged>(json).expect("tagged read");
        assert_eq!(equipment.hue, "0.1".parse::<f64>().unwrap());
        assert_eq!(equipment.gun_hue, "0.7000000000000001".parse::<f64>().unwrap());
        assert_eq!(equipment.bullet_hue, "2.2250738585072011e-308".parse::<f64>().unwrap());
        let again = serde_json::to_string(&Tagged::Join { equipment: equipment.clone() }).unwrap();
        assert_eq!(serde_json::from_str::<Tagged>(&again).unwrap(), Tagged::Join { equipment });
    }

    use super::float64_hex;

    #[test]
    fn negative_zero_stays_distinct_from_zero() {
        assert_eq!(float64_hex(0.0), "0000000000000000");
        assert_eq!(float64_hex(-0.0), "0000000000000080");
    }
}
