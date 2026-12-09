//! 64-slot `PlayerManager` with ascending-id system ordering, deferred `PendingWeapon` flush,
//! lag-comp hitscan/melee, door cycle, and deterministic state digest.

use crate::balance::scale_balance_damage;
use crate::combat::{
    LagCompWindowInput, aim_spread_rad, apply_aim_spread, build_lag_comp_ticks, pellet_directions,
    resolve_lag_comp_window,
};
use crate::constants::{
    DOOR_CAPTURE_DWELL_MS, MOVE_PLAYER_RADIUS, RAID_RESPAWN_DELAY_MS, RESPAWN_DELAY_CLOSED_MS,
    RESPAWN_DELAY_MS, SCORE_COOLDOWN_MS, SHOOT_ORIGIN_MAX_ERROR, SNAPSHOT_EVERY_TICKS, TICK_HZ,
    ms_to_ticks,
};
use crate::hit_volumes::{HitZone, PlayerHitPose, direction_from_yaw_pitch, hitscan_poses};
use crate::move_step::{BodyMoveCollision, MoveCollision};
use crate::player::{EntityRole, Player, Team, roll_damage_variation};
use crate::player_clip::{
    BodyObstacle, PlayerClipPose, apply_player_clip, mover_center_inside,
};
use crate::raid::{RAID_BOT_DAMAGE_MIN_SCALE, RAID_BOT_DAMAGE_SCALE_SPREAD, RaidProgress};
use crate::skills::{SkillId, is_skill_equipped};
use crate::weapons::{HAWKEYES_PELLET_CONE_SCALE, clamp_hit_damage, get_weapon, shot_base_damage};
use doors_math::{MatchSimRngStreams, exact_sqrt, floor};
use doors_world::{DOOR_CAPTURE_RADIUS, MapCollision, Vec2, Vec3};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

pub const MAX_ROOM_ENTITIES: usize = 64;
pub const WIN_SCORE: i32 = 21;
pub const WIN_BY_MARGIN: i32 = 2;
pub const DOOR_OPEN_MS: u32 = 30_000;
pub const DOOR_CLOSED_MS: u32 = 15_000;
pub const DOOR_OPEN_TICKS: u32 = ms_to_ticks(DOOR_OPEN_MS);
pub const DOOR_CLOSED_TICKS: u32 = ms_to_ticks(DOOR_CLOSED_MS);
pub const DOOR_FULL_CYCLE_TICKS: u32 = DOOR_OPEN_TICKS + DOOR_CLOSED_TICKS;

fn melee_for_loadout(player: &Player) -> Option<crate::weapons::WeaponMelee> {
    let weapon = get_weapon(player.active_weapon);
    if player.is_weapon_armed(player.active_weapon) {
        weapon.melee
    } else {
        get_weapon(crate::weapons::WEAPON_PISTOL).melee
    }
}

/// A non-tall zombie whose center sits inside a tall zombot is being shoved.
fn pinned_by_tall(
    mover_id: &str,
    x: f64,
    y: f64,
    z: f64,
    crouch: bool,
    obstacles: &[PlayerClipPose<'_>],
) -> bool {
    if !crate::zombots::is_zombot_zombie_id(mover_id) || crate::zombots::is_tall_zombot_id(mover_id)
    {
        return false;
    }
    let tall: Vec<PlayerClipPose<'_>> = obstacles
        .iter()
        .copied()
        .filter(|other| crate::zombots::is_tall_zombot_id(other.id))
        .collect();
    if tall.is_empty() {
        return false;
    }
    let mover = PlayerClipPose {
        id: mover_id,
        x,
        y,
        z,
        crouch,
    };
    mover_center_inside(&mover, &tall)
}

fn leech_fraction(player: &Player) -> f64 {
    if is_skill_equipped(SkillId::Leech, player.skill_loadout.as_deref()) {
        player.skill_value(SkillId::Leech)
    } else {
        0.0
    }
}

/// Per-room view over a shared `Arc<MapCollision>` that carries the room's door walk-in flag
/// without mutating the shared collision structure across rooms.
struct RoomCollisionView<'a> {
    inner: &'a MapCollision,
    door_walk_in_enabled: bool,
}

impl MoveCollision for RoomCollisionView<'_> {
    fn resolve_position(
        &self,
        x: f64,
        z: f64,
        radius: Option<f64>,
        feet_y: f64,
        head_y: f64,
    ) -> Vec2 {
        self.inner.resolve_position_with_walk_in(
            x,
            z,
            radius.unwrap_or(MOVE_PLAYER_RADIUS),
            feet_y,
            head_y,
            0.0,
            self.door_walk_in_enabled,
        )
    }

    fn has_headroom(&self, x: f64, z: f64, feet_y: f64, head_y: f64, radius: Option<f64>) -> bool {
        let r = radius.unwrap_or(MOVE_PLAYER_RADIUS);
        let resolved = self.resolve_position(x, z, Some(r), feet_y, head_y);
        let dx = resolved.x - x;
        let dz = resolved.z - z;
        dx * dx + dz * dz < 1e-4
    }

    fn floor_y_at(&self, x: f64, z: f64, feet_y: f64) -> Option<f64> {
        self.inner.floor_y_at(x, z, feet_y)
    }

    fn ceiling_y_at(&self, x: f64, z: f64, feet_y: f64) -> Option<f64> {
        self.inner.ceiling_y_at(x, z, feet_y)
    }

    fn below_ground(&self) -> bool {
        self.inner.below_ground()
    }
}

/// Pure door phase as a function of `tick - origin_tick`, matching `doorCycleAt` in `PlayerManager.ts`.
pub const fn door_cycle_at(tick: u32, origin_tick: u32) -> (bool, u32) {
    let elapsed = tick.saturating_sub(origin_tick);
    let cycle_index = elapsed / DOOR_FULL_CYCLE_TICKS;
    let cycle_start = origin_tick.saturating_add(cycle_index.saturating_mul(DOOR_FULL_CYCLE_TICKS));
    let into_cycle = tick.saturating_sub(cycle_start);
    if into_cycle < DOOR_OPEN_TICKS {
        (true, cycle_start.saturating_add(DOOR_OPEN_TICKS))
    } else {
        (false, cycle_start.saturating_add(DOOR_FULL_CYCLE_TICKS))
    }
}

fn resolve_shoot_origin(server_eye: Vec3, client_origin: Option<Vec3>) -> Vec3 {
    let Some(co) = client_origin else {
        return server_eye;
    };
    if !co.x.is_finite() || !co.y.is_finite() || !co.z.is_finite() {
        return server_eye;
    }
    let dx = co.x - server_eye.x;
    let dy = co.y - server_eye.y;
    let dz = co.z - server_eye.z;
    let err = exact_sqrt(dx * dx + dy * dy + dz * dz);
    if err <= SHOOT_ORIGIN_MAX_ERROR {
        return co;
    }
    if err < 1e-8 {
        return server_eye;
    }
    let s = SHOOT_ORIGIN_MAX_ERROR / err;
    Vec3::new(
        server_eye.x + dx * s,
        server_eye.y + dy * s,
        server_eye.z + dz * s,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingWeaponKind {
    Shoot,
    Melee,
}

#[derive(Debug, Clone)]
pub struct PendingWeapon {
    pub kind: PendingWeaponKind,
    pub shooter_id: String,
    pub yaw: f64,
    pub pitch: f64,
    pub origin: Option<Vec3>,
    pub client_tick: Option<u32>,
    pub last_applied_snapshot_tick: Option<u32>,
    pub vol_drop_pct: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DamageEvent {
    pub victim_id: String,
    pub attacker_id: String,
    pub damage: i32,
    pub zone: HitZone,
    pub critical: bool,
    pub remaining_health: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeathEvent {
    pub victim_id: String,
    pub attacker_id: String,
    pub zone: HitZone,
    pub respawn_at_tick: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PelletOutcome {
    pub direction: Vec3,
    pub hit_id: Option<String>,
    pub hit_zone: Option<HitZone>,
    pub hit_point: Option<Vec3>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShootOutcome {
    pub shooter_id: String,
    pub weapon: u8,
    pub origin: Vec3,
    pub direction: Vec3,
    pub hit_id: Option<String>,
    pub hit_zone: Option<HitZone>,
    pub hit_point: Option<Vec3>,
    pub melee: bool,
    pub pellets: Vec<PelletOutcome>,
    pub damages: Vec<DamageEvent>,
    pub deaths: Vec<DeathEvent>,
    pub leech: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScoreEvent {
    pub scorer_id: String,
    pub team: Team,
    pub score_a: i32,
    pub score_b: i32,
    /// Raid captures send every living teammate home, the scorer included,
    /// in ascending id order. Empty outside a raid (TS `resetPlayers`).
    pub reset_player_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespawnEvent {
    pub player_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct SimTickResult {
    pub tick: u32,
    pub combat_burst: Vec<ShootOutcome>,
    pub scores: Vec<ScoreEvent>,
    pub game_over: bool,
    pub game_over_winner: Option<Team>,
    pub respawns: Vec<RespawnEvent>,
}

pub struct PlayerManager {
    pub collision: Arc<MapCollision>,
    pub players: Vec<Player>,
    pub rng: MatchSimRngStreams,
    pub pending_weapons: Vec<PendingWeapon>,
    pub score_a: i32,
    pub score_b: i32,
    pub doors_open: bool,
    pub door_change_tick: u32,
    pub door_cycle_origin_tick: u32,
    pub is_raid: bool,
    pub match_over: bool,
    pub match_duration_ticks: u32,
    /// Admin `force_doors` (TS `debugForceDoorsOpen`): doors never close.
    /// Sticky across matches until turned off.
    pub debug_force_doors_open: bool,
    /// Post-agent power-up: doors stay closed until this tick, then a fresh
    /// open phase starts there (TS `doorsPowerUpUntilTick`).
    pub doors_power_up_until_tick: Option<u32>,
    /// Next agent door after the first coin flip (TS `nextAgentDoor`).
    pub(crate) next_agent_door: Option<Team>,
    /// Door state seen by the last agent-drop check (TS `prevDoorsOpen`).
    pub(crate) prev_doors_open: Option<bool>,
    /// Unique-suffix counter for agent ids (non-sim).
    pub(crate) agent_seq: u32,
    pub match_end_tick: u32,
    pub last_snap_tick: u32,
    /// Ranked lobby. Open rooms stay false. Checkpoint `inPrematch`.
    pub in_prematch: bool,
    /// Construct flag. Stays true after going live so Welcome and status
    /// still attach the lobby. Not a checkpoint field.
    pub prematch_enabled: bool,
    /// Ready votes in insertion order (JS `Set`). Not a checkpoint field.
    pub(crate) ready_votes: Vec<String>,
    /// First live abandon. Not a checkpoint field. Restore clears it.
    pub(crate) live_match_voided: bool,
    pub(crate) abandoned_by: Option<String>,
    /// Intermission restart tick. Checkpoint `restartAtTick`.
    pub restart_at_tick: Option<u32>,
    pub raid_door_policy: RaidDoorPolicy,
    /// Dynamic raid progress for checkpoint capture. `None` is `{ active: false }`.
    pub raid_progress: Option<RaidProgress>,
    /// Scored end while `match_over`. `None` means no game-over card.
    /// `Some(None)` is a draw. Cleared by the next match.
    pub game_over_winner: Option<Option<Team>>,
    /// Open matches only. Ranked, raid, and zombots leave this off.
    pub balance_rules: bool,
    /// Zombots sim switches. `None` omits `match.zombots` from the checkpoint.
    pub zombots_rules: Option<crate::zombots::ZombotsSimRules>,
    /// Window-crawl portals for the current map. Rebuilt when rules or the
    /// collision change. Empty while zombots is off.
    crawl_portals: Vec<crate::zombots::WindowCrawlPortal>,
    /// Sit after a scored or timed competitive end (TS `endMatch` default).
    intermission_seconds: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidDoorPolicy {
    Off,
    Idle,
    Open,
}

impl RaidDoorPolicy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Idle => "idle",
            Self::Open => "open",
        }
    }
}

pub const MATCH_DURATION_SECONDS: u32 = 15 * 60;
pub const MATCH_DURATION_TICKS: u32 = MATCH_DURATION_SECONDS * crate::constants::TICK_HZ;
/// `MATCH_RESTART_SECONDS`. Intermission length when a caller omits one.
pub const MATCH_RESTART_SECONDS: u32 = 30;

/// Scored end from `force_end_match`. `winner` `None` is a draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForcedMatchEnd {
    pub winner: Option<Team>,
    pub restart_in_seconds: u32,
    pub restart_at_tick: Option<u32>,
}

/// `PREMATCH_CONFIG` in `shared/sim/game.ts`. Ranked warm-up only.
pub const PREMATCH_MIN_HUMANS: usize = 4;
pub const PREMATCH_REQUIRE_EVEN_TEAMS: bool = true;
pub const PREMATCH_REQUIRE_UNANIMOUS_READY: bool = true;
pub const PREMATCH_CLEAR_READY_ON_ROSTER_CHANGE: bool = true;
pub const PREMATCH_UNLIMITED_AMMO: bool = true;
pub const PREMATCH_DOORS_LOCKED_CLOSED: bool = true;
pub const PREMATCH_UNSCORED: bool = true;

/// Lobby snapshot the room turns into `PrematchPayload`. Sim-owned so
/// `doors-sim` does not depend on `doors-net`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrematchState {
    pub phase: &'static str,
    pub human_count: u32,
    pub humans_ready: u32,
    pub min_humans: u32,
    pub can_vote: bool,
    pub ready_player_ids: Vec<String>,
    pub team_humans_a: u32,
    pub team_humans_b: u32,
    pub require_even_teams: bool,
}

/// One random `u32`, then `MatchSimRngStreams::new` normalizes 0.
/// Matches `generateMatchSeed` (`crypto.getRandomValues` of 4 bytes).
fn fresh_match_seed() -> u32 {
    let mut bytes = [0u8; 4];
    let mut file = std::fs::File::open("/dev/urandom").expect("/dev/urandom");
    file.read_exact(&mut bytes).expect("/dev/urandom");
    u32::from_le_bytes(bytes)
}

impl PlayerManager {
    pub fn new(collision: Arc<MapCollision>, match_seed: u32) -> Self {
        let (doors_open, door_change_tick) = door_cycle_at(0, 0);
        let mut pm = Self {
            collision,
            players: Vec::with_capacity(MAX_ROOM_ENTITIES),
            rng: MatchSimRngStreams::new(match_seed),
            pending_weapons: Vec::new(),
            score_a: 0,
            score_b: 0,
            doors_open,
            door_change_tick,
            door_cycle_origin_tick: 0,
            is_raid: false,
            match_over: false,
            match_duration_ticks: MATCH_DURATION_TICKS,
            debug_force_doors_open: false,
            doors_power_up_until_tick: None,
            next_agent_door: None,
            prev_doors_open: None,
            agent_seq: 0,
            match_end_tick: MATCH_DURATION_TICKS,
            last_snap_tick: 0,
            in_prematch: false,
            prematch_enabled: false,
            ready_votes: Vec::new(),
            live_match_voided: false,
            abandoned_by: None,
            restart_at_tick: None,
            raid_door_policy: RaidDoorPolicy::Off,
            raid_progress: None,
            game_over_winner: None,
            balance_rules: false,
            zombots_rules: None,
            crawl_portals: Vec::new(),
            intermission_seconds: MATCH_RESTART_SECONDS,
        };
        // TS `reseedSimRng` hands the spawn stream to MapCollision, so the two
        // cursors are one cursor. The collision default `0x9e3779b9` is not it.
        pm.mirror_spawn_cursor();
        pm
    }

    /// Copy `rng.spawn` onto this room's collision. Clones the map when the
    /// `Arc` is still shared with the host template or another room.
    fn mirror_spawn_cursor(&mut self) {
        let state = self.rng.spawn.get_state();
        std::sync::Arc::make_mut(&mut self.collision).set_spawn_rng_state(state);
    }

    fn spawn_on_team(&mut self, team: Team) -> doors_world::Pose2D {
        let side = match team {
            Team::A => self.collision.map.team_a,
            Team::B => self.collision.map.team_b,
        };
        let pose = self
            .collision
            .random_spawn_with_rng(side, &mut self.rng.spawn);
        self.mirror_spawn_cursor();
        pose
    }

    /// Open-server start, or prematch → live. Respawns the roster and re-locks
    /// ability charges. Matches `PlayerManager.beginLiveMatch`.
    ///
    /// Reseeds only when a finished open match restarts (`!in_prematch &&
    /// match_over`), checked before those flags are cleared. Going live from
    /// prematch keeps the prematch seed. Fixtures call this on a match that
    /// has not ended, which keeps the construct seed.
    pub fn begin_live_match(&mut self, tick: u32) {
        if !self.in_prematch && self.match_over {
            self.reseed_sim_rng(None);
        }
        self.match_over = false;
        self.restart_at_tick = None;
        self.game_over_winner = None;
        self.in_prematch = false;
        self.clear_live_match_void();
        self.clear_ready_votes();
        self.score_a = 0;
        self.score_b = 0;
        self.door_cycle_origin_tick = tick;
        self.doors_power_up_until_tick = None;
        let (doors_open, door_change_tick) = self.door_cycle_state(tick);
        self.doors_open = doors_open;
        self.door_change_tick = door_change_tick;
        self.match_end_tick = tick.saturating_add(self.match_duration_ticks);
        self.apply_unlimited_ammo(false);
        self.respawn_roster(tick);
    }

    /// Ranked warm-up. Does not reseed: the room's construct seed is the first
    /// prematch seed. Call after `set_match_duration_seconds`, which would
    /// otherwise overwrite `match_end_tick`.
    pub fn enable_prematch(&mut self) {
        self.prematch_enabled = true;
        self.in_prematch = true;
        self.match_over = false;
        self.match_end_tick = u32::MAX;
        self.apply_unlimited_ammo(PREMATCH_UNLIMITED_AMMO);
        self.refresh_doors(0);
    }

    /// Fresh prematch after intermission or an empty ranked instance.
    /// Always reseeds. Doors lock, ammo is unlimited, votes and the void clear.
    pub fn enter_prematch(&mut self, tick: u32) {
        self.reseed_sim_rng(None);
        self.match_over = false;
        self.restart_at_tick = None;
        self.game_over_winner = None;
        self.in_prematch = true;
        self.clear_live_match_void();
        self.clear_ready_votes();
        self.score_a = 0;
        self.score_b = 0;
        self.door_cycle_origin_tick = tick;
        self.doors_power_up_until_tick = None;
        self.match_end_tick = u32::MAX;
        self.apply_unlimited_ammo(PREMATCH_UNLIMITED_AMMO);
        self.refresh_doors(tick);
        self.respawn_roster(tick);
    }

    /// Ranked returns to prematch. Open starts live. An already-ended open
    /// match reseeds inside `begin_live_match`.
    pub fn start_new_match(&mut self, tick: u32) {
        if self.prematch_enabled {
            self.enter_prematch(tick);
        } else {
            self.begin_live_match(tick);
        }
    }

    pub fn match_seed(&self) -> u32 {
        self.rng.match_seed
    }

    pub fn is_prematch_enabled(&self) -> bool {
        self.prematch_enabled
    }

    pub fn is_prematch(&self) -> bool {
        self.in_prematch && !self.match_over
    }

    pub fn is_live(&self) -> bool {
        !self.match_over && !self.in_prematch
    }

    pub fn is_live_match_voided(&self) -> bool {
        self.live_match_voided
    }

    pub fn abandoned_by_player_id(&self) -> Option<&str> {
        self.abandoned_by.as_deref()
    }

    /// First live abandon only. Prematch and intermission refuse it.
    /// Open live can mark void; the room gates on ranked.
    pub fn mark_live_match_voided(&mut self, leaver_id: &str) -> bool {
        if !self.is_live() || self.live_match_voided {
            return false;
        }
        self.live_match_voided = true;
        self.abandoned_by = Some(leaver_id.to_owned());
        true
    }

    /// `prematch` | `live` | `intermission`.
    pub fn match_phase(&self) -> &'static str {
        if self.match_over {
            "intermission"
        } else if self.in_prematch {
            "prematch"
        } else {
            "live"
        }
    }

    /// Seconds left on the live clock. Zero during prematch and intermission
    /// so a `u32::MAX` end tick is never shown.
    pub fn match_seconds_remaining(&self, tick: u32) -> u32 {
        if self.match_over || self.in_prematch {
            return 0;
        }
        self.match_end_tick
            .saturating_sub(tick)
            .div_ceil(crate::constants::TICK_HZ)
    }

    pub fn human_count(&self) -> usize {
        self.players
            .iter()
            .filter(|p| p.role == EntityRole::Human)
            .count()
    }

    pub fn human_team_counts(&self) -> (usize, usize) {
        let mut a = 0;
        let mut b = 0;
        for player in self.players.iter().filter(|p| p.role == EntityRole::Human) {
            match player.team {
                Team::A => a += 1,
                Team::B => b += 1,
            }
        }
        (a, b)
    }

    pub fn clear_ready_votes(&mut self) {
        self.ready_votes.clear();
    }

    /// Toggle a human's ready vote. True only when the lobby changed.
    /// Bots and agents are not voters. A duplicate ready is a no-op.
    pub fn set_match_ready(&mut self, player_id: &str, ready: bool) -> bool {
        if !self.is_prematch() {
            return false;
        }
        let Some(player) = self.get_player(player_id) else {
            return false;
        };
        if player.role != EntityRole::Human {
            return false;
        }
        let had = self.ready_votes.iter().any(|id| id == player_id);
        if ready {
            if had {
                return false;
            }
            self.ready_votes.push(player_id.to_owned());
            return true;
        }
        if !had {
            return false;
        }
        self.ready_votes.retain(|id| id != player_id);
        true
    }

    /// Enough humans, and even teams when required. Bots never count.
    pub fn can_start_from_prematch(&self) -> bool {
        if !self.is_prematch() {
            return false;
        }
        if self.human_count() < PREMATCH_MIN_HUMANS {
            return false;
        }
        if PREMATCH_REQUIRE_EVEN_TEAMS {
            let (a, b) = self.human_team_counts();
            if a != b || a == 0 {
                return false;
            }
        }
        true
    }

    /// Unanimous ready starts the live match. Returns whether it started.
    pub fn try_start_live_from_ready(&mut self, tick: u32) -> bool {
        if !self.can_start_from_prematch() {
            return false;
        }
        if PREMATCH_REQUIRE_UNANIMOUS_READY {
            let humans: Vec<String> = self
                .players
                .iter()
                .filter(|p| p.role == EntityRole::Human)
                .map(|p| p.id.clone())
                .collect();
            if humans.is_empty() {
                return false;
            }
            for id in &humans {
                if !self.ready_votes.iter().any(|vote| vote == id) {
                    return false;
                }
            }
        }
        self.begin_live_match(tick);
        true
    }

    /// Welcome / PrematchState body. Drops stale ids without mutating.
    pub fn prematch_state(&self) -> PrematchState {
        let ready_player_ids: Vec<String> = self
            .ready_votes
            .iter()
            .filter(|id| {
                self.get_player(id)
                    .is_some_and(|p| p.role == EntityRole::Human)
            })
            .cloned()
            .collect();
        let (a, b) = self.human_team_counts();
        PrematchState {
            phase: self.match_phase(),
            human_count: self.human_count() as u32,
            humans_ready: ready_player_ids.len() as u32,
            min_humans: PREMATCH_MIN_HUMANS as u32,
            can_vote: self.can_start_from_prematch(),
            ready_player_ids,
            team_humans_a: a as u32,
            team_humans_b: b as u32,
            require_even_teams: PREMATCH_REQUIRE_EVEN_TEAMS,
        }
    }

    /// Live draw. No-op during prematch and intermission. Does not clear a void.
    pub fn force_draw(&mut self) -> bool {
        if self.match_over || self.is_prematch() {
            return false;
        }
        self.match_over = true;
        self.in_prematch = false;
        self.restart_at_tick = None;
        self.game_over_winner = Some(None);
        self.clear_ready_votes();
        self.apply_unlimited_ammo(false);
        true
    }

    /// Raid door policy. Refreshes the published door state so a Welcome
    /// before the next tick already shows locked doors.
    pub fn set_raid_door_policy(&mut self, policy: RaidDoorPolicy, tick: u32) {
        self.raid_door_policy = policy;
        self.refresh_doors(tick);
    }

    /// Dynamic raid block for the checkpoint. `None` captures `{ active: false }`.
    pub fn set_raid_progress(&mut self, progress: Option<crate::raid::RaidProgress>) {
        self.raid_progress = progress;
    }

    /// Arm the live clock from this tick. Does not change `match_duration_ticks`.
    pub fn set_match_clock(&mut self, tick: u32, duration_seconds: u32) {
        let seconds = duration_seconds.max(1);
        let ticks = seconds.saturating_mul(TICK_HZ).max(1);
        self.match_end_tick = tick.saturating_add(ticks);
    }

    pub fn is_match_time_expired(&self, tick: u32) -> bool {
        if self.match_over || self.in_prematch {
            return false;
        }
        tick >= self.match_end_tick
    }

    /// Force a scored end. Already-over matches return `None`.
    /// `schedule_restart` false leaves `restart_at_tick` clear.
    /// Omitted seconds use `MATCH_RESTART_SECONDS`.
    pub fn force_end_match(
        &mut self,
        tick: u32,
        winner: Option<Team>,
        schedule_restart: bool,
        restart_seconds: Option<u32>,
    ) -> Option<ForcedMatchEnd> {
        if self.match_over {
            return None;
        }
        let restart_seconds = restart_seconds.unwrap_or(MATCH_RESTART_SECONDS);
        let restart_at_tick = if schedule_restart {
            let ticks = restart_seconds.saturating_mul(TICK_HZ).max(1);
            Some(tick.saturating_add(ticks))
        } else {
            None
        };
        self.match_over = true;
        self.in_prematch = false;
        self.clear_ready_votes();
        self.apply_unlimited_ammo(false);
        self.restart_at_tick = restart_at_tick;
        self.game_over_winner = Some(winner);
        Some(ForcedMatchEnd {
            winner,
            restart_in_seconds: if schedule_restart { restart_seconds } else { 0 },
            restart_at_tick,
        })
    }

    pub fn is_restart_due(&self, tick: u32) -> bool {
        if !self.match_over {
            return false;
        }
        self.restart_at_tick.is_some_and(|at| tick >= at)
    }

    /// Intermission after a score win or the clock. 0 keeps `MATCH_RESTART_SECONDS`.
    pub fn set_intermission_seconds(&mut self, seconds: u32) {
        self.intermission_seconds = if seconds > 0 {
            seconds
        } else {
            MATCH_RESTART_SECONDS
        };
    }

    /// TS `endMatch` with a scheduled restart: score win or time limit.
    fn end_match(&mut self, tick: u32, winner: Option<Team>) {
        self.match_over = true;
        self.in_prematch = false;
        self.clear_ready_votes();
        self.apply_unlimited_ammo(false);
        let ticks = self.intermission_seconds.saturating_mul(TICK_HZ).max(1);
        self.restart_at_tick = Some(tick.saturating_add(ticks));
        self.game_over_winner = Some(winner);
    }

    /// Drop the sit timer. The match stays over.
    pub fn clear_scheduled_restart(&mut self) {
        self.restart_at_tick = None;
    }

    /// `None` while the match is live. `Some(None)` is a draw.
    pub fn ended_winner(&self) -> Option<Option<Team>> {
        if !self.match_over {
            return None;
        }
        self.game_over_winner
    }

    /// Re-seat living non-agents on their team spawn. Raid stage changes.
    pub fn relocate_raid_survivors(&mut self, tick: u32) -> Vec<String> {
        let roster: Vec<(String, Team)> = self
            .players
            .iter()
            .filter(|player| player.alive && player.role != EntityRole::Agent)
            .map(|player| (player.id.clone(), player.team))
            .collect();
        let mut moved = Vec::with_capacity(roster.len());
        for (id, team) in roster {
            let pose = self.spawn_on_team(team);
            if let Some(player) = self.get_player_mut(&id) {
                player.send_home_after_score(pose.x, pose.z, pose.yaw, tick);
                moved.push(id);
            }
        }
        moved
    }

    /// Swap the map without resetting scores, the clock, or the raid.
    pub fn swap_collision(&mut self, collision: Arc<MapCollision>) {
        self.collision = collision;
        self.mirror_spawn_cursor();
        self.rebuild_crawl_portals();
    }

    pub fn zombots_rules(&self) -> Option<crate::zombots::ZombotsSimRules> {
        self.zombots_rules
    }

    /// Turn zombots rules on, or off with `None`. Existing players get the
    /// join state: empty hands when `armed_weapons`, humans down on death
    /// when `downed_state`. Off restores the defaults. Does not touch ammo.
    pub fn set_zombots_rules(&mut self, rules: Option<crate::zombots::ZombotsSimRules>) {
        self.zombots_rules = rules;
        for player in &mut self.players {
            let human = player.role == EntityRole::Human;
            player.armed_weapons = None;
            player.down_on_death = false;
            if let Some(rules) = rules {
                if rules.armed_weapons {
                    player.armed_weapons = Some(0);
                }
                player.down_on_death = rules.downed_state && human;
            }
        }
        self.rebuild_crawl_portals();
    }

    /// Arm one gun. Refuses an unknown player, a bad id, or an unrestricted
    /// loadout (`armed_weapons` is `None`).
    pub fn arm_player(&mut self, id: &str, weapon_id: u8, tick: u32, refill: bool) -> bool {
        let Some(player) = self.get_player_mut(id) else {
            return false;
        };
        player.arm_weapon(weapon_id, tick, refill)
    }

    /// Window crawl portals zombies can use right now.
    pub fn crawl_portals(&self) -> &[crate::zombots::WindowCrawlPortal] {
        &self.crawl_portals
    }

    /// Zombots door buy: open it on the authoritative collision, then unseal
    /// the windows of every closure it joins to phase 1 (TS `openSlidingDoor`
    /// clearing `sealedWindows` and `openCrawlPortalsCache`).
    pub fn open_zombots_door(&mut self, door_id: &str) -> bool {
        let opened = Arc::make_mut(&mut self.collision).open_sliding_door(door_id);
        if opened {
            self.rebuild_crawl_portals();
        }
        opened
    }

    /// Crawl portals plus window seals (TS MapCollision `windowCrawlPortals`
    /// and `sealedZombieWindowIds`): windows into a closure no opened door
    /// reaches yet are solid to zombie bodies and are not crawl portals.
    pub(crate) fn rebuild_crawl_portals(&mut self) {
        if self.zombots_rules.is_none() {
            self.crawl_portals.clear();
            return;
        }
        let layout = crate::zombots::zombots_layout(&self.collision.map);
        let sealed = crate::zombots::zombots_sealed_window_ids(&layout, &|id| {
            self.collision.is_sliding_door_open(id)
        });
        let mut portals =
            crate::zombots::build_window_crawl_portals(&self.collision.map, &layout);
        portals.retain(|p| !sealed.contains(&p.window_id));
        self.crawl_portals = portals;
        Arc::make_mut(&mut self.collision).set_sealed_zombie_windows(&sealed);
    }

    fn clear_live_match_void(&mut self) {
        self.live_match_voided = false;
        self.abandoned_by = None;
    }

    fn reseed_sim_rng(&mut self, seed: Option<u32>) {
        let seed = seed.unwrap_or_else(fresh_match_seed);
        self.rng = MatchSimRngStreams::new(seed);
        self.mirror_spawn_cursor();
    }

    fn refresh_doors(&mut self, tick: u32) {
        let (doors_open, door_change_tick) = self.door_cycle_state(tick);
        self.doors_open = doors_open;
        self.door_change_tick = door_change_tick;
    }

    fn apply_unlimited_ammo(&mut self, enabled: bool) {
        for player in &mut self.players {
            player.unlimited_ammo = player.role == EntityRole::Agent || enabled;
            if enabled {
                player.restore_loadouts();
            }
        }
    }

    fn respawn_roster(&mut self, tick: u32) {
        let teams: Vec<(String, Team)> = self
            .players
            .iter()
            .map(|p| (p.id.clone(), p.team))
            .collect();
        for (id, team) in teams {
            let pose = self.spawn_on_team(team);
            if let Some(p) = self.get_player_mut(&id) {
                p.score = 0;
                p.kills = 0;
                p.deaths = 0;
                // TS `lastScoreAtTick = -Infinity`: a new match has no cooldown.
                p.score_cooldown_until_tick = 0;
                p.reset_balance();
                p.lock_ability_charges();
                p.reset_for_spawn(pose.x, pose.z, pose.yaw, tick);
            }
        }
    }

    /// Open-match overshield and bounty. Off clears every player's balance
    /// state so a shield does not carry into a mode without the rules.
    pub fn set_balance_rules(&mut self, on: bool) {
        if self.balance_rules == on {
            return;
        }
        self.balance_rules = on;
        if !on {
            for player in &mut self.players {
                player.reset_balance();
            }
        }
    }

    pub fn set_match_duration_seconds(&mut self, seconds: u32, start_tick: u32) {
        let clamped = seconds.clamp(30, 3 * 60 * 60);
        self.match_duration_ticks = clamped.saturating_mul(crate::constants::TICK_HZ);
        // Door lock uses the duration. The prematch clock stays at `u32::MAX`.
        if !self.in_prematch {
            self.match_end_tick = start_tick.saturating_add(self.match_duration_ticks);
        }
    }

    pub fn add_player(
        &mut self,
        id: String,
        name: String,
        team: Team,
        role: EntityRole,
        tick: u32,
    ) -> Option<&mut Player> {
        if self.players.len() >= MAX_ROOM_ENTITIES || self.players.iter().any(|p| p.id == id) {
            return None;
        }
        let key = id.clone();
        let human = role == EntityRole::Human;
        let mut p = Player::new(id, name, team, role, tick);
        let pose = self.spawn_on_team(team);
        p.reset_for_spawn(pose.x, pose.z, pose.yaw, tick);
        if let Some(rules) = self.zombots_rules {
            if rules.armed_weapons {
                p.armed_weapons = Some(0);
            }
            p.down_on_death = rules.downed_state && human;
        }
        // Agents set unlimited after `add_player` in `spawn_agent`.
        if self.is_prematch() && role != EntityRole::Agent && PREMATCH_UNLIMITED_AMMO {
            p.unlimited_ammo = true;
        }
        self.players.push(p);
        // Keep roster sorted by ascending id for deterministic iteration everywhere.
        self.players.sort_by(|a, b| a.id.cmp(&b.id));
        if human && self.is_prematch() && PREMATCH_CLEAR_READY_ON_ROSTER_CHANGE {
            self.clear_ready_votes();
        }
        let idx = self
            .players
            .binary_search_by(|p| p.id.as_str().cmp(key.as_str()))
            .ok()?;
        Some(&mut self.players[idx])
    }

    pub fn remove_player(&mut self, id: &str) -> bool {
        let was_human = self
            .get_player(id)
            .is_some_and(|p| p.role == EntityRole::Human);
        let before = self.players.len();
        self.players.retain(|p| p.id != id);
        let removed = self.players.len() != before;
        if removed {
            self.ready_votes.retain(|vote| vote != id);
            if was_human && self.is_prematch() && PREMATCH_CLEAR_READY_ON_ROSTER_CHANGE {
                self.clear_ready_votes();
            }
        }
        removed
    }

    pub fn get_player(&self, id: &str) -> Option<&Player> {
        self.players
            .binary_search_by(|p| p.id.as_str().cmp(id))
            .ok()
            .map(|i| &self.players[i])
    }

    pub fn get_player_mut(&mut self, id: &str) -> Option<&mut Player> {
        self.players
            .binary_search_by(|p| p.id.as_str().cmp(id))
            .ok()
            .map(|i| &mut self.players[i])
    }

    /// Closest downed body under the viewer's look, within `reach`, cut short by a wall.
    pub fn downed_body_in_sight(&self, viewer_id: &str, reach: f64, _tick: u32) -> Option<String> {
        let viewer = self.get_player(viewer_id)?;
        if !viewer.alive || !(reach > 0.0) {
            return None;
        }
        let origin = Vec3::new(viewer.move_state.x, viewer.move_state.y, viewer.move_state.z);
        let direction = direction_from_yaw_pitch(viewer.yaw, viewer.pitch);
        let range = self
            .collision
            .raycast_solid(origin, direction, reach)
            .unwrap_or(reach);
        let mut ids = Vec::new();
        let mut poses = Vec::new();
        for player in &self.players {
            if player.id == viewer_id || !player.downed {
                continue;
            }
            ids.push(player.id.clone());
            poses.push(PlayerHitPose {
                x: player.move_state.x,
                y: player.move_state.y,
                z: player.move_state.z,
                crouch: player.move_state.crouch,
                slide: player.is_crouch_sliding(),
                yaw: player.yaw,
                pitch: player.pitch,
                velocity_x: player.velocity_x,
                velocity_y: player.move_state.velocity_y,
                velocity_z: player.velocity_z,
                on_ground: Some(player.move_state.on_ground),
                landing_amount: player.landing_amount,
                scale: player.scale,
                scale_y: player.scale_y,
                slide_lead: -1.0,
            });
        }
        if poses.is_empty() {
            return None;
        }
        let hit = hitscan_poses(origin, direction, range, &poses)?;
        ids.get(hit.target_index).cloned()
    }

    pub fn enqueue_weapon(&mut self, req: PendingWeapon) {
        self.pending_weapons.push(req);
    }

    /// Activate a skill. Passives are rejected. Team heal walks teammates first.
    pub fn handle_ability(&mut self, player_id: &str, ability: &str, tick: u32) -> bool {
        let Some(skill) = SkillId::parse(ability) else {
            return false;
        };
        if self.get_player(player_id).is_none() {
            return false;
        }
        if skill == SkillId::TeamHeal {
            return self.try_activate_team_heal(player_id, tick);
        }
        let obstacles = self.clip_obstacles_except(player_id);
        let collision = Arc::clone(&self.collision);
        let view = RoomCollisionView {
            inner: collision.as_ref(),
            door_walk_in_enabled: self.doors_open,
        };
        let Some(player) = self.get_player_mut(player_id) else {
            return false;
        };
        player.try_activate_ability(skill, tick, &view, &obstacles)
    }

    fn try_activate_team_heal(&mut self, caster_id: &str, tick: u32) -> bool {
        let Some(caster_idx) = self
            .players
            .binary_search_by(|p| p.id.as_str().cmp(caster_id))
            .ok()
        else {
            return false;
        };
        if !self.players[caster_idx].can_activate_ability(SkillId::TeamHeal, tick) {
            return false;
        }
        let amount = self.players[caster_idx].skill_value(SkillId::TeamHeal);
        if amount <= 0.0 {
            return false;
        }
        let team = self.players[caster_idx].team;
        let mut healed_any = false;
        for (index, player) in self.players.iter_mut().enumerate() {
            if index == caster_idx || player.team != team || !player.alive {
                continue;
            }
            if player.role == EntityRole::Agent {
                continue;
            }
            if player.heal(amount) > 0.0 {
                healed_any = true;
            }
        }
        if !healed_any {
            return false;
        }
        self.players[caster_idx].commit_instant_skill(SkillId::TeamHeal, tick)
    }

    /// Alive peers except `id`. Tall-zombot ignore is Milestone B4.
    fn clip_obstacles_except(&self, id: &str) -> Vec<BodyObstacle> {
        self.players
            .iter()
            .filter(|player| {
                player.alive
                    && player.id != id
                    && !crate::zombots::tall_zombot_ignores_body(id, &player.id)
            })
            .map(|player| BodyObstacle {
                id: player.id.clone(),
                x: player.move_state.x,
                y: player.move_state.y,
                z: player.move_state.z,
                crouch: player.move_state.crouch,
            })
            .collect()
    }

    /// Move phase only: door cycle, physics, player clip, one pose sample.
    /// Scoring and respawns stay in [`Self::step_scores`] and [`Self::step_respawns`]
    /// so a fixture can pin a pose after the sample is recorded.
    pub fn step_movement(&mut self, tick: u32) {
        if !self.collision.map.is_zombots() {
            self.commit_door_power_up(tick);
            let (open, change_tick) = self.door_cycle_state(tick);
            self.doors_open = open;
            self.door_change_tick = change_tick;
        }

        let collision = Arc::clone(&self.collision);
        let view = RoomCollisionView {
            inner: collision.as_ref(),
            door_walk_in_enabled: self.doors_open,
        };
        let crawl_portals = std::mem::take(&mut self.crawl_portals);
        for i in 0..self.players.len() {
            let crawled = if self.players[i].climbs_windows {
                let body = BodyMoveCollision {
                    map: collision.as_ref(),
                    zombie_climb: true,
                };
                self.players[i].step_physics(tick, &body, &crawl_portals)
            } else {
                self.players[i].step_physics(tick, &view, &crawl_portals)
            };
            if crawled {
                self.players[i].record_pose(tick);
                continue;
            }
            if !self.players[i].alive {
                self.players[i].last_overlap_oof = false;
                continue;
            }
            let mover_id = self.players[i].id.clone();
            let mover = PlayerClipPose {
                id: mover_id.as_str(),
                x: self.players[i].move_state.x,
                y: self.players[i].move_state.y,
                z: self.players[i].move_state.z,
                crouch: self.players[i].move_state.crouch,
            };
            let obstacles: Vec<PlayerClipPose<'_>> = self
                .players
                .iter()
                .enumerate()
                .filter(|(j, other)| {
                    *j != i
                        && other.alive
                        && !crate::zombots::tall_zombot_ignores_body(&mover_id, &other.id)
                })
                .map(|(_, other)| PlayerClipPose {
                    id: other.id.as_str(),
                    x: other.move_state.x,
                    y: other.move_state.y,
                    z: other.move_state.z,
                    crouch: other.move_state.crouch,
                })
                .collect();
            let pre_x = self.players[i].move_state.x;
            let pre_z = self.players[i].move_state.z;
            let pin_y = self.players[i].move_state.y;
            let pin_crouch = self.players[i].move_state.crouch;
            let clipped = apply_player_clip(&view, &mover, &obstacles);
            let pinned = clipped.inside
                && pinned_by_tall(&mover_id, clipped.x, pin_y, clipped.z, pin_crouch, &obstacles);
            self.players[i].move_state.x = clipped.x;
            self.players[i].move_state.z = clipped.z;
            self.players[i].last_overlap_oof = clipped.inside;
            let dx = clipped.x - pre_x;
            let dz = clipped.z - pre_z;
            if dx != 0.0 || dz != 0.0 {
                self.players[i].velocity_x += dx / crate::constants::DT;
                self.players[i].velocity_z += dz / crate::constants::DT;
            }
            self.players[i].record_pose(tick);
            // Overlap failsafe runs after the pose sample, matching `update`.
            // Humans with down-on-death share a spawn pad; overlap is not fatal.
            if self.players[i].down_on_death {
                continue;
            }
            if pinned {
                continue;
            }
            if self.players[i].last_overlap_oof && self.players[i].die_from_overlap(tick) {
                self.players[i].deaths += 1;
                if self.balance_rules {
                    self.players[i].note_balance_death();
                }
            }
        }
        self.crawl_portals = crawl_portals;
    }

    /// Door captures. The dwell anchor is `enemy_door_since_tick` (the first
    /// tick in the enemy zone), matching `PlayerManager.processScores`.
    /// Returns score events and, when this call ends the match, the winner.
    pub fn step_scores(&mut self, tick: u32) -> (Vec<ScoreEvent>, Option<Team>) {
        let mut scores = Vec::new();
        let mut winner = None;
        if self.collision.map.is_zombots()
            || self.match_over
            || (self.in_prematch && PREMATCH_UNSCORED)
        {
            return (scores, winner);
        }
        if !self.doors_open {
            for player in &mut self.players {
                player.enemy_door_since_tick = None;
            }
            return (scores, winner);
        }

        let dwell_req = ms_to_ticks(DOOR_CAPTURE_DWELL_MS);
        let cooldown = ms_to_ticks(SCORE_COOLDOWN_MS);
        let team_a_side = self.collision.map.team_a;
        let team_b_side = self.collision.map.team_b;
        let mut index = 0;
        while index < self.players.len() {
            if self.players[index].role == EntityRole::Agent {
                index += 1;
                continue;
            }
            if !self.players[index].alive
                || self.players[index].connection_issue
                || tick < self.players[index].score_cooldown_until_tick
            {
                self.players[index].enemy_door_since_tick = None;
                index += 1;
                continue;
            }
            let team = self.players[index].team;
            let (own_side, enemy_side) = match team {
                Team::A => (team_a_side, team_b_side),
                Team::B => (team_b_side, team_a_side),
            };
            let in_zone = self.collision.is_in_door_zone(
                self.players[index].move_state.x,
                self.players[index].move_state.z,
                enemy_side,
                DOOR_CAPTURE_RADIUS,
            );
            if !in_zone {
                self.players[index].enemy_door_since_tick = None;
                index += 1;
                continue;
            }
            if self.players[index].enemy_door_since_tick.is_none() {
                self.players[index].enemy_door_since_tick = Some(tick);
            }
            let since = self.players[index].enemy_door_since_tick.unwrap_or(tick);
            if tick.saturating_sub(since) < dwell_req {
                index += 1;
                continue;
            }

            self.players[index].enemy_door_since_tick = None;
            self.players[index].door_dwell_ticks = 0;
            self.players[index].score += 1;
            self.players[index].score_cooldown_until_tick = tick.saturating_add(cooldown);
            match team {
                Team::A => self.score_a += 1,
                Team::B => self.score_b += 1,
            }
            let yaw = self.players[index].yaw;
            let x = self.players[index].move_state.x;
            let z = self.players[index].move_state.z;
            let scorer_id = self.players[index].id.clone();
            let mut reset_player_ids = Vec::new();
            if self.raid_door_policy != RaidDoorPolicy::Off {
                let teammates: Vec<(String, f64, f64, f64)> = self
                    .players
                    .iter()
                    .filter(|teammate| {
                        teammate.team == team
                            && teammate.role != EntityRole::Agent
                            && teammate.alive
                    })
                    .map(|teammate| {
                        (
                            teammate.id.clone(),
                            teammate.move_state.x,
                            teammate.move_state.z,
                            teammate.yaw,
                        )
                    })
                    .collect();
                for (id, tx, tz, tyaw) in teammates {
                    let home = self.collision.home_from_enemy_door(
                        tx,
                        tz,
                        own_side,
                        enemy_side,
                        Some(tyaw),
                    );
                    if let Some(teammate) = self.get_player_mut(&id) {
                        teammate.enemy_door_since_tick = None;
                        teammate.send_home_after_score(home.x, home.z, home.yaw, tick);
                        reset_player_ids.push(id);
                    }
                }
            } else {
                let home =
                    self.collision
                        .home_from_enemy_door(x, z, own_side, enemy_side, Some(yaw));
                self.players[index].send_home_after_score(home.x, home.z, home.yaw, tick);
            }
            scores.push(ScoreEvent {
                scorer_id,
                team,
                score_a: self.score_a,
                score_b: self.score_b,
                reset_player_ids,
            });
            index += 1;
        }
        // TS `checkMatchEnd` runs once, after every capture this tick.
        if !scores.is_empty() && self.raid_door_policy == RaidDoorPolicy::Off {
            winner = if self.score_a >= WIN_SCORE && self.score_a - self.score_b >= WIN_BY_MARGIN {
                Some(Team::A)
            } else if self.score_b >= WIN_SCORE && self.score_b - self.score_a >= WIN_BY_MARGIN {
                Some(Team::B)
            } else {
                None
            };
            if let Some(team) = winner {
                self.end_match(tick, Some(team));
            }
        }
        (scores, winner)
    }

    /// Respawn from `died_at_tick` plus the delay that applies at this tick.
    /// Open doors and prematch use the short delay. Closed doors use the long
    /// one. A raid door policy uses the raid delay. Agents never respawn.
    pub fn step_respawns(&mut self, tick: u32) -> Vec<RespawnEvent> {
        let mut events = Vec::new();
        let delay = if self.raid_door_policy != RaidDoorPolicy::Off {
            ms_to_ticks(RAID_RESPAWN_DELAY_MS)
        } else if self.doors_open || self.in_prematch {
            ms_to_ticks(RESPAWN_DELAY_MS)
        } else {
            ms_to_ticks(RESPAWN_DELAY_CLOSED_MS)
        };
        let team_a_side = self.collision.map.team_a;
        let team_b_side = self.collision.map.team_b;
        for player in &mut self.players {
            if player.role == EntityRole::Agent
                || player.connection_issue
                || player.alive
                || player.downed
                || player.climbs_windows
            {
                continue;
            }
            let Some(died) = player.died_at_tick else {
                continue;
            };
            if tick.saturating_sub(died) < delay {
                continue;
            }
            let side = match player.team {
                Team::A => team_a_side,
                Team::B => team_b_side,
            };
            let pose = self
                .collision
                .random_spawn_with_rng(side, &mut self.rng.spawn);
            player.reset_for_spawn(pose.x, pose.z, pose.yaw, tick);
            events.push(RespawnEvent {
                player_id: player.id.clone(),
            });
        }
        self.mirror_spawn_cursor();
        events
    }

    /// Weapons phase. Sets the snapshot anchor, then flushes queued shots and swings.
    /// A zombots room calls this, then the runtime, then `step_world`.
    pub fn step_weapons(&mut self, tick: u32) -> Vec<ShootOutcome> {
        if tick.is_multiple_of(SNAPSHOT_EVERY_TICKS) {
            self.last_snap_tick = tick;
        }
        let mut combat_burst = Vec::new();
        if self.pending_weapons.is_empty() {
            return combat_burst;
        }
        let mut batch = core::mem::take(&mut self.pending_weapons);
        batch.sort_by(|a, b| a.shooter_id.cmp(&b.shooter_id));
        for req in batch {
            let outcome = match req.kind {
                PendingWeaponKind::Shoot => self.resolve_shoot(&req, tick),
                PendingWeaponKind::Melee => self.resolve_melee(&req, tick),
            };
            if let Some(oc) = outcome {
                combat_burst.push(oc);
            }
        }
        combat_burst
    }

    /// Movement, scoring, respawns, and the match clock. Does not flush weapons
    /// and does not move the snapshot anchor (`step_weapons` owns that).
    pub fn step_world(&mut self, tick: u32) -> SimTickResult {
        let mut result = self.step_world_rules(tick);
        result.respawns = self.step_respawns(tick);
        result
    }

    /// [`Self::step_world`] without the respawn phase. A raid room runs its
    /// wave and fail rules next, then [`Self::step_respawns`], matching the TS
    /// `stepSimBody` order (raid scores before `processRespawns`).
    pub fn step_world_rules(&mut self, tick: u32) -> SimTickResult {
        let mut result = SimTickResult {
            tick,
            ..SimTickResult::default()
        };

        // MovePhysics + clip. Door phase updates first so walk-in matches.
        self.step_movement(tick);

        // Door capture scoring (ascending id order)
        let (scores, winner) = self.step_scores(tick);
        result.scores = scores;
        if let Some(winner) = winner {
            result.game_over = true;
            result.game_over_winner = Some(winner);
        }

        // Match timer expiry (if not already game over), before respawns as
        // in TS. Prematch never ends on the clock. A raid policy owns its own
        // timeout. Zombots runs are endless.
        if !self.match_over
            && !self.in_prematch
            && self.raid_door_policy == RaidDoorPolicy::Off
            && self.zombots_rules.is_none()
            && self.match_end_tick > 0
            && tick >= self.match_end_tick
        {
            result.game_over = true;
            let winner = if self.score_a > self.score_b {
                Some(Team::A)
            } else if self.score_b > self.score_a {
                Some(Team::B)
            } else {
                None
            };
            self.end_match(tick, winner);
            result.game_over_winner = winner;
        }

        result
    }

    /// Execute one full 60 Hz deterministic simulation tick in pinned phase order:
    /// `Weapons` -> `MovePhysics` + `PlayerClip` -> `Doors & Scoring` -> `Respawn`.
    pub fn step_tick(&mut self, tick: u32) -> SimTickResult {
        let combat = self.step_weapons(tick);
        let mut result = self.step_world(tick);
        result.combat_burst = combat;
        result
    }

    /// New match on this map or the next one. Ranked returns to prematch.
    /// An already-ended open match reseeds. Does not force `match_over` first:
    /// a live cut must set that before calling so the open seed rotates.
    pub fn reset_match(&mut self, new_collision: Option<Arc<MapCollision>>, tick: u32) {
        if let Some(col) = new_collision {
            self.collision = col;
            self.mirror_spawn_cursor();
        }
        self.pending_weapons.clear();
        for player in &mut self.players {
            player.hit_slow_stacks = 0;
            player.hit_slow_ends_at_tick = 0;
            player.clear_active_ability_windows();
        }
        self.start_new_match(tick);
    }

    fn collect_lag_comp_targets(
        &self,
        shooter_idx: usize,
        shooter_team: Team,
        shooter_role: EntityRole,
        lc_ticks: &[u32],
    ) -> (Vec<usize>, Vec<PlayerHitPose>) {
        let mut candidate_indices = Vec::new();
        let mut candidate_poses = Vec::new();
        // Player-major (ascending id), then rewind ticks newest-first, matching collectLagCompTargets.
        for (i, target) in self.players.iter().enumerate() {
            if i == shooter_idx || !target.alive {
                continue;
            }
            if shooter_role != EntityRole::Agent
                && target.role != EntityRole::Agent
                && target.team == shooter_team
            {
                continue;
            }
            for &sample_tick in lc_ticks {
                if let Some(pose) = target.hit_pose_at(sample_tick) {
                    candidate_indices.push(i);
                    candidate_poses.push(pose);
                }
            }
        }
        (candidate_indices, candidate_poses)
    }

    fn resolve_shoot(&mut self, req: &PendingWeapon, tick: u32) -> Option<ShootOutcome> {
        let shooter_idx = self
            .players
            .binary_search_by(|p| p.id.as_str().cmp(req.shooter_id.as_str()))
            .ok()?;

        // Commit packet look onto shooter in the weapons phase before movement.
        if req.yaw.is_finite() {
            self.players[shooter_idx].yaw = req.yaw;
        }
        if req.pitch.is_finite() {
            self.players[shooter_idx].pitch = req.pitch;
        }

        // Shell guns: a fire press during shell loading interrupts loading and starts a pump.
        if self.players[shooter_idx].try_interrupt_shell_reload(tick) {
            return None;
        }
        if !self.players[shooter_idx].can_shoot(tick) {
            return None;
        }

        let weapon_id = self.players[shooter_idx].active_weapon;
        let weapon = get_weapon(weapon_id);
        let shooter_team = self.players[shooter_idx].team;
        let shooter_role = self.players[shooter_idx].role;
        let hawkeyes = self.players[shooter_idx].has_active_skill(SkillId::Hawkeyes, tick);
        let one_shot = self.players[shooter_idx].has_active_skill(SkillId::OneShot, tick);
        let leech_fraction = leech_fraction(&self.players[shooter_idx]);
        let aim_state = self.players[shooter_idx].aim_movement_state();
        let ping_filter = self.players[shooter_idx].ping_filter;

        // Consume ammo, stamp last_shot_tick, and pump shell weapons.
        {
            let shooter = &mut self.players[shooter_idx];
            if !shooter.has_free_ammo(tick) {
                shooter.ammo[usize::from(weapon_id)].in_mag = shooter.ammo[usize::from(weapon_id)]
                    .in_mag
                    .saturating_sub(1);
            }
            shooter.last_shot_tick = Some(tick);
            if weapon.shell_reload.is_some() {
                shooter.start_pump(tick);
            }
        }

        let server_eye = {
            let p = &self.players[shooter_idx];
            Vec3::new(p.move_state.x, p.move_state.y, p.move_state.z)
        };
        let origin = resolve_shoot_origin(server_eye, req.origin);

        let raw_dir = direction_from_yaw_pitch(req.yaw, req.pitch);
        let spread_rad = aim_spread_rad(aim_state, weapon_id, hawkeyes);
        let aim_dir = apply_aim_spread(raw_dir, spread_rad, &mut self.rng.spread);
        let cone_scale = if hawkeyes {
            HAWKEYES_PELLET_CONE_SCALE
        } else {
            1.0
        };
        let pellets =
            pellet_directions(aim_dir, weapon, hawkeyes, cone_scale, &mut self.rng.spread);

        let lc = resolve_lag_comp_window(&LagCompWindowInput {
            sim_tick: tick,
            client_tick: req.client_tick,
            last_snap_tick: self.last_snap_tick,
            last_applied_snapshot_tick: req.last_applied_snapshot_tick,
            ping_ewma_ms: ping_filter.ewma_ms,
            ping_jitter_ms: ping_filter.jitter_ms,
            ping_ready: ping_filter.is_ready(),
            vol_drop_pct: req.vol_drop_pct,
            interp_delay_ms: None,
        });
        let (lc_ticks, lc_len) = build_lag_comp_ticks(tick, lc.tick);
        let (candidate_indices, candidate_poses) = self.collect_lag_comp_targets(
            shooter_idx,
            shooter_team,
            shooter_role,
            &lc_ticks[..lc_len],
        );

        // Sum pellet base damage per victim in ascending victim index order (players is sorted by id).
        let mut per_victim: BTreeMap<usize, (f64, HitZone)> = BTreeMap::new();
        let mut pellet_outcomes: Vec<PelletOutcome> = Vec::with_capacity(pellets.len());
        let mut primary_hit_id: Option<String> = None;
        let mut primary_hit_zone: Option<HitZone> = None;
        let mut primary_hit_point: Option<Vec3> = None;
        for (pi, pellet_dir) in pellets.iter().enumerate() {
            let wall_dist = self
                .collision
                .raycast_solid(origin, *pellet_dir, weapon.max_range)
                .unwrap_or(weapon.max_range);
            let mut p_hit_id = None;
            let mut p_hit_zone = None;
            let mut p_hit_point = Some(Vec3::new(
                origin.x + pellet_dir.x * wall_dist,
                origin.y + pellet_dir.y * wall_dist,
                origin.z + pellet_dir.z * wall_dist,
            ));
            if let Some(hit) = hitscan_poses(origin, *pellet_dir, wall_dist, &candidate_poses) {
                let victim_idx = candidate_indices[hit.target_index];
                let hit_pt = Vec3::new(
                    origin.x + pellet_dir.x * hit.distance,
                    origin.y + pellet_dir.y * hit.distance,
                    origin.z + pellet_dir.z * hit.distance,
                );
                p_hit_id = Some(self.players[victim_idx].id.clone());
                p_hit_zone = Some(hit.zone);
                p_hit_point = Some(hit_pt);
                if !self.players[victim_idx].is_invulnerable(tick) {
                    let base = shot_base_damage(weapon, hit.zone == HitZone::Head, hit.distance);
                    per_victim
                        .entry(victim_idx)
                        .and_modify(|(sum, zone)| {
                            *sum += base;
                            if hit.zone == HitZone::Head {
                                *zone = HitZone::Head;
                            }
                        })
                        .or_insert((base, hit.zone));
                }
            }
            if pi == 0 {
                primary_hit_id = p_hit_id.clone();
                primary_hit_zone = p_hit_zone;
                primary_hit_point = p_hit_point;
            }
            if pellets.len() > 1 {
                pellet_outcomes.push(PelletOutcome {
                    direction: *pellet_dir,
                    hit_id: p_hit_id,
                    hit_zone: p_hit_zone,
                    hit_point: p_hit_point,
                });
            }
        }

        let mut damages = Vec::new();
        let mut deaths = Vec::new();
        let mut total_leech_heal = 0.0;

        for (victim_idx, (base_sum, zone)) in per_victim {
            if !self.players[victim_idx].alive || self.players[victim_idx].is_invulnerable(tick) {
                continue;
            }
            let roll = roll_damage_variation(base_sum, self.rng.damage.next_f64());
            let rolled = self.raid_scaled_damage(shooter_idx, f64::from(roll.damage));
            let mut dmg = self.scaled_hit_damage(shooter_idx, victim_idx, clamp_hit_damage(rolled))
                as i32;
            if one_shot && dmg > 0 {
                let lethal = (self.players[victim_idx].health + self.players[victim_idx].overshield)
                    .ceil() as i32;
                dmg = dmg.max(lethal);
            }
            let (remaining, applied, killed, respawn_at) =
                self.apply_damage(victim_idx, shooter_idx, dmg, tick);
            if leech_fraction > 0.0 && applied > 0.0 && self.players[shooter_idx].alive {
                let gain = floor(applied * leech_fraction);
                if gain > 0.0 {
                    self.players[shooter_idx].heal(gain);
                    total_leech_heal += gain;
                }
            }
            let victim_id = self.players[victim_idx].id.clone();
            damages.push(DamageEvent {
                victim_id: victim_id.clone(),
                attacker_id: req.shooter_id.clone(),
                damage: dmg,
                zone,
                critical: roll.critical,
                remaining_health: remaining,
            });
            if killed {
                deaths.push(DeathEvent {
                    victim_id,
                    attacker_id: req.shooter_id.clone(),
                    zone,
                    respawn_at_tick: respawn_at,
                });
            }
        }

        if total_leech_heal > 0.0 && self.players[shooter_idx].alive {
            let p = &mut self.players[shooter_idx];
            p.health = (p.health + total_leech_heal).min(p.max_health);
        }

        Some(ShootOutcome {
            shooter_id: req.shooter_id.clone(),
            weapon: weapon_id,
            origin,
            direction: aim_dir,
            hit_id: primary_hit_id,
            hit_zone: primary_hit_zone,
            hit_point: primary_hit_point,
            melee: false,
            pellets: pellet_outcomes,
            damages,
            deaths,
            leech: total_leech_heal > 0.0,
        })
    }

    fn resolve_melee(&mut self, req: &PendingWeapon, tick: u32) -> Option<ShootOutcome> {
        let shooter_idx = self
            .players
            .binary_search_by(|p| p.id.as_str().cmp(req.shooter_id.as_str()))
            .ok()?;
        if req.yaw.is_finite() {
            self.players[shooter_idx].yaw = req.yaw;
        }
        if req.pitch.is_finite() {
            self.players[shooter_idx].pitch = req.pitch;
        }
        let shooter = &self.players[shooter_idx];
        if !shooter.alive
            || shooter.switch_ends_at_tick.is_some()
            || shooter.has_active_skill(SkillId::Glitch, tick)
        {
            return None;
        }
        let one_shot = shooter.has_active_skill(SkillId::OneShot, tick);
        let leech_fraction = leech_fraction(shooter);
        let weapon_id = shooter.active_weapon;
        // Unarmed zombots hands use the pistol whip. An armed gun uses its own
        // melee, and a rifle (no melee) does not swing.
        let melee = melee_for_loadout(shooter)?;
        if shooter
            .last_melee_tick
            .is_some_and(|last| tick.saturating_sub(last) < ms_to_ticks(melee.cooldown_ms))
        {
            return None;
        }
        let shooter_team = shooter.team;
        let shooter_role = shooter.role;
        let ping_filter = shooter.ping_filter;
        self.players[shooter_idx].last_melee_tick = Some(tick);

        let server_eye = {
            let p = &self.players[shooter_idx];
            Vec3::new(p.move_state.x, p.move_state.y, p.move_state.z)
        };
        let origin = resolve_shoot_origin(server_eye, req.origin);
        let dir = direction_from_yaw_pitch(req.yaw, req.pitch);
        let wall_dist = self
            .collision
            .raycast_solid(origin, dir, melee.range)
            .unwrap_or(melee.range);

        let lc = resolve_lag_comp_window(&LagCompWindowInput {
            sim_tick: tick,
            client_tick: req.client_tick,
            last_snap_tick: self.last_snap_tick,
            last_applied_snapshot_tick: req.last_applied_snapshot_tick,
            ping_ewma_ms: ping_filter.ewma_ms,
            ping_jitter_ms: ping_filter.jitter_ms,
            ping_ready: ping_filter.is_ready(),
            vol_drop_pct: req.vol_drop_pct,
            interp_delay_ms: None,
        });
        let (lc_ticks, lc_len) = build_lag_comp_ticks(tick, lc.tick);
        let (candidate_indices, candidate_poses) = self.collect_lag_comp_targets(
            shooter_idx,
            shooter_team,
            shooter_role,
            &lc_ticks[..lc_len],
        );

        let mut damages = Vec::new();
        let mut deaths = Vec::new();
        let mut leeched = false;
        let mut hit_id = None;
        let mut hit_zone = None;
        let mut hit_point = None;
        if let Some(hit) = hitscan_poses(origin, dir, wall_dist, &candidate_poses) {
            let victim_idx = candidate_indices[hit.target_index];
            let mut bite_miss = false;
            if self.players[shooter_idx].climbs_windows {
                let reach = crate::zombots::ZOMBOTS_TUNING.zombie.melee_range;
                let dx = self.players[shooter_idx].move_state.x
                    - self.players[victim_idx].move_state.x;
                let dz = self.players[shooter_idx].move_state.z
                    - self.players[victim_idx].move_state.z;
                bite_miss = dx * dx + dz * dz > reach * reach;
            }
            if !bite_miss {
                hit_id = Some(self.players[victim_idx].id.clone());
                hit_zone = Some(hit.zone);
                hit_point = Some(Vec3::new(
                    origin.x + dir.x * hit.distance,
                    origin.y + dir.y * hit.distance,
                    origin.z + dir.z * hit.distance,
                ));
            }
            if bite_miss || self.players[victim_idx].is_invulnerable(tick) {
                // Swing for the animation. No damage.
            } else {
                let base = self.players[shooter_idx]
                    .melee_damage_override
                    .unwrap_or(melee.base_damage);
                let roll = roll_damage_variation(base, self.rng.damage.next_f64());
                let rolled = self.raid_scaled_damage(shooter_idx, f64::from(roll.damage));
                let mut dmg = self.scaled_hit_damage(shooter_idx, victim_idx, clamp_hit_damage(rolled))
                    as i32;
                if one_shot && dmg > 0 {
                    let lethal = (self.players[victim_idx].health
                        + self.players[victim_idx].overshield)
                        .ceil() as i32;
                    dmg = dmg.max(lethal);
                }
                let (remaining, applied, killed, respawn_at) =
                    self.apply_damage(victim_idx, shooter_idx, dmg, tick);
                if leech_fraction > 0.0 && applied > 0.0 && self.players[shooter_idx].alive {
                    let gain = floor(applied * leech_fraction);
                    if gain > 0.0 {
                        self.players[shooter_idx].heal(gain);
                        leeched = true;
                    }
                }
                let victim_id = self.players[victim_idx].id.clone();
                damages.push(DamageEvent {
                    victim_id: victim_id.clone(),
                    attacker_id: req.shooter_id.clone(),
                    damage: dmg,
                    zone: hit.zone,
                    critical: roll.critical,
                    remaining_health: remaining,
                });
                if killed {
                    deaths.push(DeathEvent {
                        victim_id,
                        attacker_id: req.shooter_id.clone(),
                        zone: hit.zone,
                        respawn_at_tick: respawn_at,
                    });
                }
            }
        }

        Some(ShootOutcome {
            shooter_id: req.shooter_id.clone(),
            weapon: weapon_id,
            origin,
            direction: dir,
            hit_id,
            hit_zone,
            hit_point,
            melee: true,
            pellets: Vec::new(),
            damages,
            deaths,
            leech: leeched,
        })
    }

    /// Raid bot damage drop, before the clamp. Only a raid bot shooter takes
    /// the extra damage-stream draw.
    fn raid_scaled_damage(&mut self, shooter_idx: usize, damage: f64) -> f64 {
        if self.players[shooter_idx].role != EntityRole::RaidBot {
            return damage;
        }
        let sample = self.rng.damage.next_f64().clamp(0.0, 1.0);
        (damage * (RAID_BOT_DAMAGE_MIN_SCALE + sample * RAID_BOT_DAMAGE_SCALE_SPREAD)).round()
    }

    /// Bounty scale after the clamp and before One-shot. No-op while the rules are off.
    fn scaled_hit_damage(&self, shooter_idx: usize, victim_idx: usize, damage: f64) -> f64 {
        if !self.balance_rules {
            return damage;
        }
        scale_balance_damage(
            damage,
            self.players[shooter_idx].balance.bounty,
            self.players[victim_idx].balance.bounty,
        )
    }

    fn apply_damage(
        &mut self,
        victim_idx: usize,
        attacker_idx: usize,
        damage: i32,
        tick: u32,
    ) -> (f64, f64, bool, u32) {
        let mut rem = f64::from(damage.max(0));
        let doors_open = self.doors_open;
        let in_prematch = self.in_prematch;
        let raid_respawn = self.raid_door_policy != RaidDoorPolicy::Off;
        let victim = &mut self.players[victim_idx];
        let before_total = victim.health + victim.overshield;
        if victim.overshield > 0.0 {
            let absorbed = victim.overshield.min(rem);
            victim.overshield -= absorbed;
            rem -= absorbed;
        }
        victim.health = (victim.health - rem).max(0.0);
        let applied = (before_total - (victim.health + victim.overshield)).max(0.0);
        victim.apply_hit_slow(tick);
        if victim.health <= 0.0 {
            victim.alive = false;
            victim.deaths += 1;
            victim.died_at_tick = Some(tick);
            // TS `becomeDead`: cancelReload + cancelWeaponSwitch + lock charges.
            victim.cancel_reload();
            victim.switch_ends_at_tick = None;
            victim.lock_ability_charges();
            victim.overshield = 0.0;
            let down_on_death = victim.down_on_death;
            if down_on_death {
                victim.downed = true;
                victim.window_crawl = None;
                victim.respawn_at_tick = None;
                victim.move_state.slide_remaining = 0.0;
                victim.move_state.slide_dir_x = 0.0;
                victim.move_state.slide_dir_z = 0.0;
                victim.move_state.slide_force_crouch = false;
                victim.move_state.crouch_held_ticks = 0;
                if victim.move_state.crouch {
                    victim.move_state.y +=
                        crate::constants::MOVE_STAND_EYE - crate::constants::MOVE_CROUCH_EYE;
                    victim.move_state.crouch = false;
                }
            }
            let respawn_at = if down_on_death {
                0
            } else {
                let delay_ms = if raid_respawn {
                    RAID_RESPAWN_DELAY_MS
                } else if doors_open || in_prematch {
                    RESPAWN_DELAY_MS
                } else {
                    RESPAWN_DELAY_CLOSED_MS
                };
                let at = tick.saturating_add(ms_to_ticks(delay_ms));
                victim.respawn_at_tick = Some(at);
                at
            };
            self.players[attacker_idx].kills += 1;
            if self.balance_rules {
                if attacker_idx != victim_idx {
                    self.players[attacker_idx].note_balance_kill();
                }
                self.players[victim_idx].note_balance_death();
            }
            return (0.0, applied, true, respawn_at);
        }
        (victim.health, applied, false, 0)
    }

    /// `fnv1a64:<16 hex>` digest of `capture_checkpoint`. Replaces the old local
    /// `u64` mix. `runtime_match_id` is not part of the live room; callers that
    /// only need equality can pass any non-empty id.
    pub fn checkpoint_hash(&self, tick: u32) -> String {
        crate::checkpoint::hash_checkpoint(&crate::checkpoint::capture_checkpoint(
            self, tick, "live",
        ))
    }
}
