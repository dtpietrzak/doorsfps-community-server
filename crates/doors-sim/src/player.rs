//! Authoritative player/entity state matching `server-community/players/Player.ts`.

use crate::balance::{BalanceState, balance_on_death, balance_on_kill, overshield_on_spawn};
use crate::combat::{AimMovementState, PingFilter, PoseHistory, PoseSample};
use crate::constants::{
    DT, HIT_SLOW_DURATION_MS, HIT_SLOW_MAX_STACKS, MOVE_CROUCH_EYE, MOVE_GRAVITY, MOVE_STAND_EYE,
    SPAWN_INVULN_TICKS, TICK_HZ, hit_slow_move_speed_scale, ms_to_ticks, player_landing_hit_amount,
};
use crate::hit_volumes::PlayerHitPose;
use crate::move_step::{MoveCollision, MoveInput, MoveState, MoveStepOptions, step_move};
use crate::skills::{ACTIVATABLE_SKILLS, SKILL_COUNT, SkillId, ability_door_regen_ticks};
use crate::weapons::{
    WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN, WEAPON_SWITCH_MS, get_weapon, is_weapon_id,
    spare_clips_for_weapon,
};
use doors_math::{floor, max, min, round};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_INPUT_QUEUE: usize = 64;

pub const MAX_HEALTH: f64 = 100.0;
pub const DAMAGE_VARIATION_MAX_POINTS: i32 = 5;
pub const CRITICAL_DAMAGE_ROLL_CHANCE: f64 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Team {
    A,
    B,
}

impl Team {
    #[inline]
    pub const fn opposite(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRole {
    Human,
    Bot,
    Agent,
    RaidBot,
    Zombie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponAmmo {
    pub in_mag: u32,
    pub spare_clips: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamageRoll {
    pub damage: i32,
    pub offset: i32,
    pub critical: bool,
}

/// Matches `rollDamageVariation` in `server-community/shared/sim/game.ts`.
pub fn roll_damage_variation(base_damage: f64, random_sample: f64) -> DamageRoll {
    let base = if base_damage.is_finite() {
        max(0.0, round(base_damage)) as i32
    } else {
        0
    };
    let sample = if random_sample.is_finite() {
        max(0.0, min(1.0, random_sample))
    } else {
        0.5
    };
    let critical_threshold = 1.0 - CRITICAL_DAMAGE_ROLL_CHANCE;
    let critical = sample >= critical_threshold;
    let offset = if critical {
        DAMAGE_VARIATION_MAX_POINTS
    } else {
        let bucket =
            floor(sample / (critical_threshold / f64::from(DAMAGE_VARIATION_MAX_POINTS * 2)))
                as i32;
        -DAMAGE_VARIATION_MAX_POINTS + bucket.min(DAMAGE_VARIATION_MAX_POINTS * 2 - 1)
    };
    DamageRoll {
        damage: (base + offset).max(1),
        offset,
        critical,
    }
}

/// TS `PlayerEquipment` (`shared/sim/game.ts`): 15 cosmetic slots. Values are
/// already normalized (see doors-server `profile`). Default = TS
/// `defaultPlayerEquipment()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerEquipment {
    pub head: u8,
    pub visor: u8,
    pub shoulder: u8,
    pub body: u8,
    pub leg: u8,
    pub hue: f64,
    pub gun_hue: f64,
    pub bullet_hue: f64,
    /// Packed crosshair color; -1 = default (`EQUIPMENT_COLOR_DEFAULT`).
    pub crosshair_color: i32,
    pub name_hue: f64,
    pub pistol: u8,
    pub rifle: u8,
    pub shotgun: u8,
    pub scope: u8,
    pub crosshair: u8,
}

impl Default for PlayerEquipment {
    fn default() -> Self {
        Self {
            head: 0,
            visor: 0,
            shoulder: 0,
            body: 0,
            leg: 0,
            hue: 0.0,
            gun_hue: 0.0,
            bullet_hue: 0.0,
            crosshair_color: -1,
            name_hue: 0.0,
            pistol: 0,
            rifle: 0,
            shotgun: 0,
            scope: 0,
            crosshair: 0,
        }
    }
}

/// Why a tick selected its input (mirrors `server-community/players/tickAssociation.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TickAssociationKind {
    Fresh,
    Hold,
    RepeatMissing,
    Neutral,
    Dead,
    ConnectionIssue,
}

/// Wire `PlayerInput` snapshot captured at tick start (pre edge-consume).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedPlayerInput {
    pub sequence: u32,
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub sprint: bool,
    pub crouch: bool,
    pub melee_lunge: bool,
    pub yaw: f64,
    pub pitch: f64,
}

impl RecordedPlayerInput {
    pub fn from_move(sequence: u32, input: MoveInput, pitch: f64) -> Self {
        Self {
            sequence,
            forward: input.forward,
            backward: input.backward,
            left: input.left,
            right: input.right,
            jump: input.jump,
            sprint: input.sprint,
            crouch: input.crouch,
            melee_lunge: input.melee_lunge,
            yaw: input.yaw,
            pitch,
        }
    }
}

/// Per-tick input selection exposed for replay recording (8.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickSelectedInput {
    pub tick: u32,
    pub player_id: String,
    pub selected_input: Option<RecordedPlayerInput>,
    pub association: TickAssociationKind,
    pub applied_sequence: u32,
    pub input_hold_ticks: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_input: Option<RecordedPlayerInput>,
}

pub fn classify_tick_association(
    alive: bool,
    connection_issue: bool,
    selected_input: Option<&RecordedPlayerInput>,
    arrival_since_last_step: bool,
    sequence_changed: bool,
) -> TickAssociationKind {
    if !alive {
        return TickAssociationKind::Dead;
    }
    if connection_issue {
        return TickAssociationKind::ConnectionIssue;
    }
    match selected_input {
        Some(inp) if inp.sequence > 0 => {
            if sequence_changed {
                TickAssociationKind::Fresh
            } else if arrival_since_last_step {
                TickAssociationKind::Hold
            } else {
                TickAssociationKind::RepeatMissing
            }
        }
        _ => TickAssociationKind::Neutral,
    }
}

#[derive(Debug, Clone)]
pub struct Player {
    pub id: String,
    pub name: String,
    pub team: Team,
    pub role: EntityRole,
    pub alive: bool,
    pub health: f64,
    pub max_health: f64,
    pub overshield: f64,
    pub scale: f64,
    pub scale_y: f64,
    /// Raid bot pace. Not checkpointed. `1.0` keeps competitive hashes.
    pub move_speed_scale: f64,

    // Mobility & look
    pub move_state: MoveState,
    pub yaw: f64,
    pub pitch: f64,
    pub velocity_x: f64,
    pub velocity_z: f64,
    pub landing_amount: f64,
    pub last_landed_at_tick: Option<u32>,

    // Input sequencing
    pub input_queue: VecDeque<(u32, MoveInput, f64)>,
    pub last_input: Option<MoveInput>,
    pub last_input_seq: u32,
    pub last_input_pitch: f64,
    pub last_processed_input_seq: u32,
    pub applied_sequence: u32,
    pub input_hold_ticks: u8,
    arrival_since_last_step: bool,
    last_arrival_input: Option<RecordedPlayerInput>,
    last_tick_selection: Option<TickSelectedInput>,

    // Weapons
    pub active_weapon: u8,
    pub ammo: [WeaponAmmo; 3],
    pub chambered: [bool; 3],
    pub last_shot_tick: Option<u32>,
    pub last_melee_tick: Option<u32>,
    pub reload_ends_at_tick: Option<u32>,
    pub switch_ends_at_tick: Option<u32>,
    /// TS `pausedReloadRemainingTicks`: a magazine reload interrupted by a weapon
    /// switch resumes with its remaining ticks when that gun is drawn again.
    pub paused_reload_ticks: [Option<u32>; 3],
    pub pumping_ends_at_tick: Option<u32>,
    /// Shell insert cursor. Checkpoint omits this when `None`.
    pub shell_reload_next_at_tick: Option<u32>,

    // Combat status & abilities
    pub invulnerable_until_tick: u32,
    pub respawn_at_tick: Option<u32>,
    /// Sim tick of death. `None` while alive. Distinct from `respawn_at_tick`.
    pub died_at_tick: Option<u32>,
    pub hit_slow_stacks: u8,
    pub hit_slow_ends_at_tick: u32,
    /// Checkpoint charge maps. Index is `SkillId as u8`.
    pub ability_ends_at_tick: [Option<u32>; SKILL_COUNT],
    pub ability_fx_origin: [Option<[f64; 3]>; SKILL_COUNT],
    pub ability_no_spend_on_end: [bool; SKILL_COUNT],
    pub ability_global_lock_ends_at_tick: Option<u32>,
    pub ability_bar_regen_ends_at_tick: Option<u32>,
    pub ability_door_regen_ends_at_tick: Option<u32>,

    // Door capture & scoring
    /// Absolute tick the current enemy-door dwell started. Not `door_dwell_ticks`.
    pub enemy_door_since_tick: Option<u32>,
    /// Set by the move phase when player clip leaves this body inside another.
    pub last_overlap_oof: bool,
    /// Zombots humans. Overlap is not fatal while this is set (Milestone B4).
    pub down_on_death: bool,
    /// `None` arms every gun. `Some(0)` is fists. Bits are `1 << weaponId`.
    pub armed_weapons: Option<u8>,
    pub melee_damage_override: Option<f64>,
    /// Downed humans wait for a revive. Not a competitive death.
    pub downed: bool,
    /// Zombie bodies climb windows and are not competitively respawned.
    pub climbs_windows: bool,
    pub window_crawl: Option<crate::zombots::WindowCrawlState>,
    pub door_dwell_ticks: u32,
    pub score_cooldown_until_tick: u32,
    pub score: i32,
    pub kills: i32,
    pub deaths: i32,

    // Lag-comp & Rewind ring (211 ticks = 3.5s)
    pub pose_history: PoseHistory,
    pub ping_filter: PingFilter,
    pub ping_ms: f64,
    pub spawned_at_tick: u32,

    // Profile, session & debug metadata
    pub bot_dec: u32,
    /// Wire flag. Mirrors `balance.bounty` when the balance rules run.
    pub bounty: bool,
    /// Open-match overshield / bounty. Initial until the rules note a kill or death.
    pub balance: BalanceState,
    /// Equipped look (TS `setEquipment` / `snapshotLook`). Non-sim; full rows only.
    pub equipment: PlayerEquipment,
    /// TS `unlimitedAmmo` (grey agents): shots never drain the mag, reloads
    /// never spend spares. Server-only; not on the wire.
    pub unlimited_ammo: bool,
    pub xp: u32,
    pub mms_rank_id: Option<String>,
    pub founder_badge: bool,
    pub connection_issue: bool,
    pub afk: bool,
    pub afk_kick_in: Option<u8>,
    /// Join-token account. Not checkpointed. Raid credits key on this.
    pub account_user_id: Option<String>,
    /// TS `poolAccount`: a pool pawn whose identity carried an account id.
    /// Such a pawn counts as a match player (`is_match_player`). Not checkpointed.
    pub pool_account: bool,
    /// Join-token party. Not checkpointed. Load-timeout block keys on this.
    pub party_id: Option<String>,
    /// Raid AFK accumulator in milliseconds. Not checkpointed.
    pub raid_afk_accum_ms: f64,
    pub ability_spent: Vec<String>,
    /// `None` = unrestricted equip (checkpoint `null`). `Some` = the 4 slots.
    pub skill_loadout: Option<Vec<Option<String>>>,
    /// `None` = unrestricted ownership (checkpoint `null`). `Some([])` = guest.
    pub owned_abilities: Option<Vec<String>>,
}

impl Player {
    /// TS `isMatchPlayer`: humans, and pool pawns whose identity carried an
    /// account. Fill bots, agents, raid bots and zombies are not.
    pub fn is_match_player(&self) -> bool {
        match self.role {
            EntityRole::Human => true,
            EntityRole::Bot => self.pool_account,
            _ => false,
        }
    }

    pub fn new(id: String, name: String, team: Team, role: EntityRole, tick: u32) -> Self {
        let mut player = Self {
            id,
            name,
            team,
            role,
            alive: true,
            health: MAX_HEALTH,
            max_health: MAX_HEALTH,
            overshield: 0.0,
            scale: 1.0,
            scale_y: 1.0,
            move_speed_scale: 1.0,
            move_state: MoveState::default(),
            yaw: 0.0,
            pitch: 0.0,
            velocity_x: 0.0,
            velocity_z: 0.0,
            landing_amount: 0.0,
            last_landed_at_tick: None,
            input_queue: VecDeque::new(),
            last_input: None,
            last_input_seq: 0,
            last_input_pitch: 0.0,
            last_processed_input_seq: 0,
            applied_sequence: 0,
            input_hold_ticks: 0,
            arrival_since_last_step: false,
            last_arrival_input: None,
            last_tick_selection: None,
            active_weapon: WEAPON_PISTOL,
            ammo: Self::fresh_ammo(),
            chambered: [true, true, true],
            last_shot_tick: None,
            last_melee_tick: None,
            reload_ends_at_tick: None,
            switch_ends_at_tick: None,
            paused_reload_ticks: [None; 3],
            pumping_ends_at_tick: None,
            shell_reload_next_at_tick: None,
            invulnerable_until_tick: 0,
            respawn_at_tick: None,
            died_at_tick: None,
            hit_slow_stacks: 0,
            hit_slow_ends_at_tick: 0,
            ability_ends_at_tick: [None; SKILL_COUNT],
            ability_fx_origin: [None; SKILL_COUNT],
            ability_no_spend_on_end: [false; SKILL_COUNT],
            ability_global_lock_ends_at_tick: None,
            ability_bar_regen_ends_at_tick: None,
            ability_door_regen_ends_at_tick: None,
            enemy_door_since_tick: None,
            last_overlap_oof: false,
            down_on_death: false,
            armed_weapons: None,
            melee_damage_override: None,
            downed: false,
            climbs_windows: false,
            window_crawl: None,
            door_dwell_ticks: 0,
            score_cooldown_until_tick: 0,
            score: 0,
            kills: 0,
            deaths: 0,
            pose_history: PoseHistory::new(),
            ping_filter: PingFilter::default(),
            ping_ms: 0.0,
            spawned_at_tick: tick,
            bot_dec: 0,
            bounty: false,
            balance: BalanceState::INITIAL,
            xp: 0,
            equipment: PlayerEquipment::default(),
            unlimited_ammo: false,
            // TS `Player.mmsRankId` defaults to "scrap" for every entity.
            mms_rank_id: Some("scrap".to_owned()),
            founder_badge: false,
            connection_issue: false,
            afk: false,
            afk_kick_in: None,
            account_user_id: None,
            pool_account: false,
            party_id: None,
            raid_afk_accum_ms: 0.0,
            ability_spent: Vec::new(),
            skill_loadout: None,
            owned_abilities: None,
        };
        player.lock_ability_charges();
        player
    }

    /// Gate every activatable charge until the next door capture.
    /// Passives are equip-only and are not charged. Matches
    /// `Player.lockAbilityChargesUntilDoor`.
    pub fn lock_ability_charges(&mut self) {
        self.ability_ends_at_tick = [None; SKILL_COUNT];
        self.ability_fx_origin = [None; SKILL_COUNT];
        self.ability_no_spend_on_end = [false; SKILL_COUNT];
        self.ability_global_lock_ends_at_tick = None;
        self.ability_bar_regen_ends_at_tick = None;
        self.ability_door_regen_ends_at_tick = None;
        self.ability_spent = ACTIVATABLE_SKILLS
            .iter()
            .map(|id| id.as_str().to_owned())
            .collect();
    }

    /// Unrestricted ownership includes Rewind at max tier, so the checkpoint
    /// keeps the whole pose ring. A restricted list keeps it only when a rewind
    /// product is owned.
    pub fn owns_rewind(&self) -> bool {
        match &self.owned_abilities {
            None => true,
            Some(owned) => owned
                .iter()
                .any(|id| id == "rewind" || id == "rewind2" || id == "rewind3"),
        }
    }

    pub fn checkpoint_pose_history(&self) -> Vec<PoseSample> {
        let depth = if self.owns_rewind() {
            crate::constants::POSE_HISTORY_CAPACITY
        } else {
            usize::try_from(crate::constants::LAG_COMP_MAX_REWIND_TICKS).unwrap_or(15) + 3
        };
        self.pose_history.tail(depth)
    }

    /// Full mags, spare clips, and a chambered round. Cancels reload and switch.
    /// Matches `Player.restoreLoadouts`.
    pub fn restore_loadouts(&mut self) {
        self.ammo = Self::fresh_ammo();
        self.chambered = [true, true, true];
        self.cancel_reload();
        self.switch_ends_at_tick = None;
        self.shell_reload_next_at_tick = None;
    }

    pub fn fresh_ammo() -> [WeaponAmmo; 3] {
        [
            WeaponAmmo {
                in_mag: get_weapon(WEAPON_PISTOL).mag_size,
                spare_clips: spare_clips_for_weapon(WEAPON_PISTOL),
            },
            WeaponAmmo {
                in_mag: get_weapon(WEAPON_RIFLE).mag_size,
                spare_clips: spare_clips_for_weapon(WEAPON_RIFLE),
            },
            WeaponAmmo {
                in_mag: get_weapon(WEAPON_SHOTGUN).mag_size,
                spare_clips: spare_clips_for_weapon(WEAPON_SHOTGUN),
            },
        ]
    }

    pub fn reset_for_spawn(&mut self, x: f64, z: f64, yaw: f64, tick: u32) {
        self.alive = true;
        self.health = self.max_health;
        self.overshield = overshield_on_spawn(self.balance, self.max_health);
        self.move_state = MoveState {
            x,
            y: MOVE_STAND_EYE,
            z,
            ..MoveState::default()
        };
        self.yaw = yaw;
        self.pitch = 0.0;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        self.landing_amount = 0.0;
        self.last_landed_at_tick = None;
        self.input_queue.clear();
        self.last_input = None;
        self.active_weapon = WEAPON_PISTOL;
        self.ammo = Self::fresh_ammo();
        self.chambered = [true, true, true];
        self.cancel_reload();
        self.switch_ends_at_tick = None;
        self.respawn_at_tick = None;
        self.died_at_tick = None;
        self.enemy_door_since_tick = None;
        self.shell_reload_next_at_tick = None;
        self.hit_slow_stacks = 0;
        self.hit_slow_ends_at_tick = 0;
        self.door_dwell_ticks = 0;
        self.spawned_at_tick = tick;
        self.pose_history.clear();
        self.record_pose(tick);
    }

    /// Door capture: return to own door, preserving health & sprint stamina, granting
    /// spawn protection, clearing queued input, and replenishing spare clips.
    pub fn send_home_after_score(&mut self, x: f64, z: f64, yaw: f64, tick: u32) {
        let preserved_health = self.health;
        let preserved_stamina = self.move_state.sprint_stamina;
        self.alive = true;
        self.move_state = MoveState {
            x,
            y: MOVE_STAND_EYE,
            z,
            sprint_stamina: preserved_stamina,
            ..MoveState::default()
        };
        self.health = preserved_health;
        self.yaw = yaw;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        self.landing_amount = 0.0;
        self.last_landed_at_tick = None;
        self.input_queue.clear();
        self.last_input = None;
        self.respawn_at_tick = None;
        self.door_dwell_ticks = 0;
        self.spawned_at_tick = tick;
        for wid in [WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN] {
            let max_spare = spare_clips_for_weapon(wid);
            let slot = &mut self.ammo[usize::from(wid)];
            if slot.spare_clips < max_spare {
                slot.spare_clips = max_spare;
            }
        }
        self.pose_history.clear();
        self.record_pose(tick);
        self.enemy_door_since_tick = None;
        self.died_at_tick = None;
        self.begin_ability_door_regen(tick);
    }

    /// Stuck inside another body after clip. Bypasses spawn protect and Force
    /// Field. Matches `Player.dieFromOverlap` / `becomeDead`.
    pub fn die_from_overlap(&mut self, tick: u32) -> bool {
        if !self.alive {
            return false;
        }
        self.alive = false;
        self.health = 0.0;
        self.overshield = 0.0;
        self.died_at_tick = Some(tick);
        self.input_queue.clear();
        self.last_input = None;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        self.move_state.velocity_y = 0.0;
        self.cancel_reload();
        self.switch_ends_at_tick = None;
        self.lock_ability_charges();
        self.move_state.slide_remaining = 0.0;
        self.move_state.slide_dir_x = 0.0;
        self.move_state.slide_dir_z = 0.0;
        self.move_state.slide_force_crouch = false;
        self.move_state.crouch_held_ticks = 0;
        self.hit_slow_stacks = 0;
        self.hit_slow_ends_at_tick = 0;
        self.window_crawl = None;
        if self.down_on_death {
            self.downed = true;
        }
        if self.move_state.crouch {
            self.move_state.y += MOVE_STAND_EYE - MOVE_CROUCH_EYE;
            self.move_state.crouch = false;
        }
        true
    }

    /// Clear the balance state (match start, rules turned off).
    pub fn reset_balance(&mut self) {
        self.balance = BalanceState::INITIAL;
        self.overshield = 0.0;
        self.bounty = false;
    }

    /// This player got a kill. A kill removes the overshield now.
    pub fn note_balance_kill(&mut self) {
        self.balance = balance_on_kill(self.balance);
        if !self.balance.overshield_active {
            self.overshield = 0.0;
        }
        self.bounty = self.balance.bounty;
    }

    /// This player died. The pool refills at the next spawn.
    pub fn note_balance_death(&mut self) {
        self.balance = balance_on_death(self.balance);
        self.bounty = self.balance.bounty;
    }

    /// Door capture starts a 1s charge restore. Spent skills come back when the
    /// window ends. Matches `Player.beginAbilityDoorRegen`.
    pub fn begin_ability_door_regen(&mut self, tick: u32) {
        let has_active = self
            .ability_ends_at_tick
            .iter()
            .any(|end| end.is_some_and(|ends| tick < ends));
        if self.ability_spent.is_empty() && !has_active {
            return;
        }
        self.ability_bar_regen_ends_at_tick = None;
        self.ability_door_regen_ends_at_tick =
            Some(tick.saturating_add(ability_door_regen_ticks()));
        for index in 0..SKILL_COUNT {
            if self.ability_ends_at_tick[index].is_some_and(|ends| tick < ends) {
                self.ability_no_spend_on_end[index] = true;
            }
        }
    }

    pub fn queue_input(&mut self, sequence: u32, input: MoveInput, pitch: f64) {
        let floor_seq = self
            .input_queue
            .back()
            .map_or(self.last_processed_input_seq, |(s, _, _)| *s);
        if sequence <= floor_seq && floor_seq > 0 {
            return;
        }
        if self.input_queue.len() >= MAX_INPUT_QUEUE {
            self.input_queue.pop_front();
        }
        self.input_queue.push_back((sequence, input, pitch));
        self.arrival_since_last_step = true;
        self.last_arrival_input = Some(RecordedPlayerInput::from_move(sequence, input, pitch));
    }

    /// Per-tick input selection captured during the most recent `step_physics`.
    pub fn last_tick_input_selection(&self) -> Option<&TickSelectedInput> {
        self.last_tick_selection.as_ref()
    }

    fn record_tick_selection(
        &mut self,
        tick: u32,
        selected_input: Option<RecordedPlayerInput>,
        sequence_changed: bool,
        arrival_since_last_step: bool,
    ) {
        let association = classify_tick_association(
            self.alive,
            self.connection_issue,
            selected_input.as_ref(),
            arrival_since_last_step,
            sequence_changed,
        );
        let queued_input = if selected_input.is_none() {
            self.last_arrival_input.take()
        } else {
            self.last_arrival_input = None;
            None
        };
        self.last_tick_selection = Some(TickSelectedInput {
            tick,
            player_id: self.id.clone(),
            selected_input,
            association,
            applied_sequence: self.applied_sequence,
            input_hold_ticks: self.input_hold_ticks,
            queued_input,
        });
        self.arrival_since_last_step = false;
    }

    #[inline]
    pub fn has_active_skill(&self, skill: SkillId, tick: u32) -> bool {
        self.ability_ends_at_tick[skill.index()].is_some_and(|ends| tick < ends)
    }

    #[inline]
    pub fn is_invulnerable(&self, tick: u32) -> bool {
        tick.saturating_sub(self.spawned_at_tick) < SPAWN_INVULN_TICKS
            || tick < self.invulnerable_until_tick
            || self.has_active_skill(SkillId::ForceField, tick)
    }

    pub fn apply_hit_slow(&mut self, tick: u32) {
        let active = if self.hit_slow_stacks > 0 && tick < self.hit_slow_ends_at_tick {
            i32::from(self.hit_slow_stacks)
        } else {
            0
        };
        self.hit_slow_stacks = (active + 1).min(HIT_SLOW_MAX_STACKS) as u8;
        self.hit_slow_ends_at_tick = tick.saturating_add(ms_to_ticks(HIT_SLOW_DURATION_MS));
    }

    pub fn start_pump(&mut self, tick: u32) {
        let w = get_weapon(self.active_weapon);
        let Some(shell) = w.shell_reload else {
            return;
        };
        self.chambered[usize::from(self.active_weapon)] = false;
        let pump_ticks = self.weapon_ms_ticks(shell.pump_ms, tick);
        self.pumping_ends_at_tick = Some(tick.saturating_add(pump_ticks));
    }

    pub fn tick_pump(&mut self, tick: u32) {
        if let Some(end_tick) = self.pumping_ends_at_tick
            && tick >= end_tick
        {
            self.pumping_ends_at_tick = None;
            self.chambered[usize::from(self.active_weapon)] = true;
        }
    }

    /// Shell guns: a fire press during shell loading stops loading and starts the pump
    /// without firing. Returns true when the fire press was consumed.
    pub fn try_interrupt_shell_reload(&mut self, tick: u32) -> bool {
        if !self.alive || self.reload_ends_at_tick.is_none() {
            return false;
        }
        if get_weapon(self.active_weapon).shell_reload.is_none() {
            return false;
        }
        self.reload_ends_at_tick = None;
        self.start_pump(tick);
        true
    }

    pub fn start_reload(&mut self, tick: u32) -> bool {
        if !self.alive
            || self.connection_issue
            || self.switch_ends_at_tick.is_some()
            || self.reload_ends_at_tick.is_some()
        {
            return false;
        }
        let w = get_weapon(self.active_weapon);
        let slot = self.ammo[usize::from(self.active_weapon)];
        if slot.in_mag >= w.mag_size || (!self.unlimited_ammo && slot.spare_clips == 0) {
            return false;
        }
        let reload_ticks = if let Some(shell) = w.shell_reload {
            // Open the gun; a pump in progress is dropped (loading ends with its own).
            self.pumping_ends_at_tick = None;
            if self.has_active_skill(SkillId::RapidFire, tick) {
                self.weapon_ms_ticks(shell.start_ms, tick)
                    .saturating_add(self.weapon_ms_ticks(shell.per_shell_ms, tick))
            } else {
                ms_to_ticks(shell.start_ms + shell.per_shell_ms)
            }
        } else {
            // Fresh reload: drop stale paused progress for this slot.
            self.paused_reload_ticks[usize::from(self.active_weapon)] = None;
            self.weapon_ms_ticks(w.reload_ms, tick)
        };
        self.reload_ends_at_tick = Some(tick.saturating_add(reload_ticks));
        true
    }

    /// TS `cancelReload`: drop active and paused reloads (death / resupply).
    pub fn cancel_reload(&mut self) {
        self.reload_ends_at_tick = None;
        self.pumping_ends_at_tick = None;
        self.paused_reload_ticks = [None; 3];
    }

    /// TS `pauseActiveReload`: park the active magazine reload's remaining ticks.
    /// Shell loading is not paused (loaded shells stay, the slot stays uncocked).
    fn pause_active_reload(&mut self, tick: u32) {
        let Some(end) = self.reload_ends_at_tick.take() else {
            return;
        };
        let wid = usize::from(self.active_weapon);
        let w = get_weapon(self.active_weapon);
        if w.shell_reload.is_some() {
            return;
        }
        if end <= tick {
            // Would complete this tick: finish now instead of dropping it.
            let slot = &mut self.ammo[wid];
            slot.in_mag = w.mag_size;
            slot.spare_clips = slot.spare_clips.saturating_sub(1);
            self.paused_reload_ticks[wid] = None;
        } else {
            self.paused_reload_ticks[wid] = Some(end - tick);
        }
    }

    /// TS `resumePausedReload`, run when a draw finishes.
    fn resume_paused_reload(&mut self, tick: u32) {
        let wid = usize::from(self.active_weapon);
        let Some(remaining) = self.paused_reload_ticks[wid].take() else {
            return;
        };
        let w = get_weapon(self.active_weapon);
        let slot = self.ammo[wid];
        if remaining == 0
            || (!self.unlimited_ammo && slot.spare_clips == 0)
            || slot.in_mag >= w.mag_size
        {
            return;
        }
        self.reload_ends_at_tick = Some(tick.saturating_add(remaining));
    }

    /// TS `Player.autoReloadIfDry`: an empty magazine starts a reload by itself
    /// once nothing else is in the way (every mode, bots included). Runs each tick
    /// after the switch / reload / pump timers, so a gun emptied in this tick's
    /// Weapons phase starts reloading this same tick (shell guns once their pump
    /// finishes). Not while Bullets (free ammo) is active. Clients predict this;
    /// without it the server keeps snapping them back to a dry, idle gun.
    pub fn auto_reload_if_dry(&mut self, tick: u32) -> bool {
        if !self.alive || self.connection_issue {
            return false;
        }
        if self.ammo[usize::from(self.active_weapon)].in_mag > 0 {
            return false;
        }
        if self.has_free_ammo(tick) {
            return false;
        }
        if self.reload_ends_at_tick.is_some()
            || self.pumping_ends_at_tick.is_some()
            || self.switch_ends_at_tick.is_some()
        {
            return false;
        }
        self.start_reload(tick)
    }

    /// TS `trySwitchWeapon`: the new gun is equipped at once (snapshots report it
    /// during the draw); a magazine reload on the old gun is paused, shell loading
    /// and any pump stop. A paused reload on the new gun resumes when the draw ends.
    pub fn start_weapon_switch(&mut self, weapon_id: u8, tick: u32) -> bool {
        if !self.alive
            || self.connection_issue
            || !is_weapon_id(weapon_id)
            || weapon_id == self.active_weapon
            || self.switch_ends_at_tick.is_some_and(|end| tick < end)
            || !self.is_weapon_armed(weapon_id)
        {
            return false;
        }
        self.pause_active_reload(tick);
        self.reload_ends_at_tick = None;
        self.pumping_ends_at_tick = None;
        self.active_weapon = weapon_id;
        self.switch_ends_at_tick = Some(tick.saturating_add(ms_to_ticks(WEAPON_SWITCH_MS)));
        true
    }

    /// TS `hasFreeAmmo`: permanent unlimited ammo or an active Bullets window.
    pub fn has_free_ammo(&self, tick: u32) -> bool {
        self.unlimited_ammo || self.has_active_skill(SkillId::Bullets, tick)
    }

    pub fn is_weapon_armed(&self, weapon_id: u8) -> bool {
        self.armed_weapons.is_none_or(|mask| mask & (1 << weapon_id) != 0)
    }

    pub fn armed_mask(&self) -> u8 {
        self.armed_weapons.unwrap_or(0b111)
    }

    /// Arm one gun. `None` (everything already armed) refuses. A first take
    /// refills that gun and draws it.
    pub fn arm_weapon(&mut self, weapon_id: u8, tick: u32, refill: bool) -> bool {
        if !crate::weapons::is_weapon_id(weapon_id) {
            return false;
        }
        let Some(mask) = self.armed_weapons else {
            return false;
        };
        let holding_nothing = !self.is_weapon_armed(self.active_weapon);
        self.armed_weapons = Some(mask | (1 << weapon_id));
        if refill {
            self.reset_weapon_loadout(weapon_id);
        }
        self.equip_rack_weapon(weapon_id, tick, holding_nothing);
        true
    }

    fn reset_weapon_loadout(&mut self, weapon_id: u8) {
        let index = usize::from(weapon_id);
        let weapon = get_weapon(weapon_id);
        self.ammo[index].in_mag = weapon.mag_size;
        self.ammo[index].spare_clips = spare_clips_for_weapon(weapon_id);
        self.chambered[index] = true;
        self.paused_reload_ticks[index] = None;
        if weapon_id == self.active_weapon {
            self.reload_ends_at_tick = None;
            self.shell_reload_next_at_tick = None;
            self.pumping_ends_at_tick = None;
        }
    }

    fn equip_rack_weapon(&mut self, weapon_id: u8, tick: u32, holding_nothing: bool) {
        if !holding_nothing && self.active_weapon == weapon_id {
            return;
        }
        if self.alive {
            if holding_nothing {
                self.cancel_reload();
            } else {
                self.pause_active_reload(tick);
            }
            self.shell_reload_next_at_tick = None;
            self.pumping_ends_at_tick = None;
            self.active_weapon = weapon_id;
            self.switch_ends_at_tick = Some(tick.saturating_add(ms_to_ticks(WEAPON_SWITCH_MS)));
        } else {
            self.active_weapon = weapon_id;
        }
    }

    /// Stand a downed player up in place. Ammo and the armed set stay.
    pub fn revive_in_place(&mut self, health_fraction: f64, tick: u32) -> bool {
        if !self.downed {
            return false;
        }
        let fraction = if health_fraction.is_finite() {
            health_fraction.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.downed = false;
        self.alive = true;
        self.health = doors_math::round(self.max_health * fraction).max(1.0);
        self.died_at_tick = None;
        self.input_queue.clear();
        self.last_input = None;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        self.hit_slow_stacks = 0;
        self.hit_slow_ends_at_tick = 0;
        self.record_pose(tick);
        true
    }

    pub fn spare_clips_of(&self, weapon_id: u8) -> u32 {
        if !crate::weapons::is_weapon_id(weapon_id) {
            return 0;
        }
        self.ammo[usize::from(weapon_id)].spare_clips
    }

    /// Armed and already at the full spare count, so a rack refill would add nothing.
    pub fn has_full_spare_clips(&self, weapon_id: u8) -> bool {
        if !self.is_weapon_armed(weapon_id) {
            return false;
        }
        self.spare_clips_of(weapon_id) >= spare_clips_for_weapon(weapon_id)
    }

    /// A power rack would restore something: a skill is spent, and door regen is not running.
    pub fn can_power_recharge(&self, tick: u32) -> bool {
        if self
            .ability_door_regen_ends_at_tick
            .is_some_and(|end| tick < end)
        {
            return false;
        }
        !self.ability_spent.is_empty()
    }

    /// Spare clips up to the full count. Does not refill the magazine.
    /// Selects the gun when it is not already equipped.
    pub fn refill_weapon(&mut self, weapon_id: u8, tick: u32) -> bool {
        if !crate::weapons::is_weapon_id(weapon_id) || !self.is_weapon_armed(weapon_id) {
            return false;
        }
        let index = usize::from(weapon_id);
        let spares = spare_clips_for_weapon(weapon_id);
        if self.ammo[index].spare_clips < spares {
            self.ammo[index].spare_clips = spares;
        }
        if self.active_weapon != weapon_id {
            let holding_nothing = !self.is_weapon_armed(self.active_weapon);
            self.equip_rack_weapon(weapon_id, tick, holding_nothing);
        }
        true
    }

    pub fn set_melee_damage_override(&mut self, damage: Option<f64>) {
        self.melee_damage_override = damage.filter(|n| n.is_finite()).map(|n| n.max(0.0));
    }

    /// Move to a point without touching ammo, health, or the armed set.
    /// Matches `Player.applySpawn` for a zombie arrival or a stuck relocate.
    pub fn place_at(&mut self, x: f64, z: f64, yaw: f64, tick: u32) {
        self.enemy_door_since_tick = None;
        self.move_state = crate::move_step::MoveState {
            x,
            y: MOVE_STAND_EYE,
            z,
            ..crate::move_step::MoveState::default()
        };
        self.yaw = yaw;
        self.pitch = 0.0;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        self.landing_amount = 0.0;
        self.last_landed_at_tick = None;
        self.window_crawl = None;
        self.spawned_at_tick = tick;
        self.pose_history.clear();
        self.record_pose(tick);
    }

    pub fn can_shoot(&self, tick: u32) -> bool {
        if !self.alive
            || !self.is_weapon_armed(self.active_weapon)
            || self.switch_ends_at_tick.is_some()
            || self.reload_ends_at_tick.is_some()
            || self.pumping_ends_at_tick.is_some()
            || self.has_active_skill(SkillId::Glitch, tick)
        {
            return false;
        }
        let wid = usize::from(self.active_weapon);
        if !self.chambered[wid] {
            return false;
        }
        let w = get_weapon(self.active_weapon);
        let has_ammo = self.has_free_ammo(tick) || self.ammo[wid].in_mag > 0;
        if !has_ammo {
            return false;
        }
        let cd_ticks = self.weapon_ms_ticks(w.fire_cooldown_ms, tick);
        self.last_shot_tick
            .is_none_or(|last| tick.saturating_sub(last) >= cd_ticks)
    }

    #[inline]
    pub fn is_crouch_sliding(&self) -> bool {
        self.move_state.slide_remaining > 0.0 && self.move_state.slide_force_crouch
    }

    pub fn aim_movement_state(&self) -> AimMovementState {
        let moving = self
            .last_input
            .is_some_and(|i| i.forward || i.backward || i.left || i.right);
        let sprint = self.last_input.is_some_and(|i| i.sprint) && !self.move_state.crouch;
        AimMovementState {
            on_ground: self.move_state.on_ground,
            crouch: self.move_state.crouch,
            moving,
            sprint,
            sliding: self.is_crouch_sliding(),
        }
    }

    fn tall_pace_factor(&self, tick: u32) -> f64 {
        if !crate::zombots::is_tall_zombot_id(&self.id) {
            return 1.0;
        }
        let elapsed_ms = f64::from(tick.saturating_sub(self.spawned_at_tick)) * DT * 1000.0;
        crate::zombots::tall_zombot_speed_factor(elapsed_ms.max(0.0))
    }

    /// Weapon timers, then movement. Returns true when a window crawl scripted
    /// the pose and the caller must skip player clip.
    pub fn step_physics<C: MoveCollision + ?Sized>(
        &mut self,
        tick: u32,
        collision: &C,
        crawl_portals: &[crate::zombots::WindowCrawlPortal],
    ) -> bool {
        if self.hit_slow_stacks > 0 && tick >= self.hit_slow_ends_at_tick {
            self.hit_slow_stacks = 0;
        }

        // TS order: tickWeaponSwitch, tickReload, tickPump, autoReloadIfDry.
        if let Some(end_tick) = self.switch_ends_at_tick
            && tick >= end_tick
        {
            self.switch_ends_at_tick = None;
            self.resume_paused_reload(tick);
            // A shell gun holstered uncocked pumps at the end of the draw.
            let wid = usize::from(self.active_weapon);
            if get_weapon(self.active_weapon).shell_reload.is_some() && !self.chambered[wid] {
                self.start_pump(tick);
            }
        }

        // Complete reload
        if let Some(end_tick) = self.reload_ends_at_tick
            && tick >= end_tick
        {
            let w = get_weapon(self.active_weapon);
            let wid = usize::from(self.active_weapon);
            let unlimited = self.unlimited_ammo;
            let per_shell = w
                .shell_reload
                .map(|shell| self.weapon_ms_ticks(shell.per_shell_ms, tick));
            let slot = &mut self.ammo[wid];
            if let Some(_shell) = w.shell_reload {
                if slot.in_mag < w.mag_size && (unlimited || slot.spare_clips > 0) {
                    slot.in_mag += 1;
                    if !unlimited {
                        slot.spare_clips -= 1;
                    }
                }
                if slot.in_mag < w.mag_size && (unlimited || slot.spare_clips > 0) {
                    self.reload_ends_at_tick = Some(tick.saturating_add(per_shell.unwrap_or(0)));
                } else {
                    // Loading always ends with its own pump.
                    self.reload_ends_at_tick = None;
                    self.start_pump(tick);
                }
            } else {
                if unlimited {
                    slot.in_mag = w.mag_size;
                } else if slot.spare_clips > 0 {
                    slot.in_mag = w.mag_size;
                    slot.spare_clips -= 1;
                }
                self.reload_ends_at_tick = None;
                self.paused_reload_ticks[wid] = None;
            }
        }

        self.tick_pump(tick);

        self.auto_reload_if_dry(tick);
        // After weapon timers, before movement. Dead bodies reach this too.
        self.tick_ability_charges(tick);

        if !self.alive {
            self.input_queue.clear();
            self.move_state.velocity_y -= MOVE_GRAVITY * DT;
            self.move_state.y += self.move_state.velocity_y * DT;
            if self.move_state.y <= MOVE_STAND_EYE {
                self.move_state.y = MOVE_STAND_EYE;
                self.move_state.velocity_y = 0.0;
                self.move_state.on_ground = true;
            }
            self.velocity_x = 0.0;
            self.velocity_z = 0.0;
            self.record_pose(tick);
            self.record_tick_selection(tick, None, false, false);
            return false;
        }

        let (from_queue, seq_opt, input, arrival_since_last_step, recorded_input) =
            if let Some((seq, inp, pitch)) = self.input_queue.pop_front() {
                self.last_processed_input_seq = seq;
                self.yaw = inp.yaw;
                self.pitch = pitch;
                self.last_input = Some(inp);
                self.last_input_seq = seq;
                self.last_input_pitch = pitch;
                let rec = RecordedPlayerInput::from_move(seq, inp, pitch);
                (true, Some(seq), Some(inp), true, Some(rec))
            } else {
                let rec = self
                    .last_input
                    .map(|inp| RecordedPlayerInput::from_move(self.last_input_seq, inp, self.last_input_pitch));
                (false, None, self.last_input, self.arrival_since_last_step, rec)
            };

        if self.script_window_crawl(tick, crawl_portals, input) {
            let mut sequence_changed = false;
            if let Some(seq) = seq_opt
                && seq != self.applied_sequence
            {
                self.applied_sequence = seq;
                sequence_changed = true;
            }
            self.record_tick_selection(tick, recorded_input, sequence_changed, arrival_since_last_step);
            return true;
        }

        let before_on_ground = self.move_state.on_ground;
        let prev_x = self.move_state.x;
        let prev_z = self.move_state.z;
        let weapon_mult = get_weapon(self.active_weapon).move_speed_mult;
        let slow_scale = hit_slow_move_speed_scale(f64::from(self.hit_slow_stacks));
        let quick_scale = if self.has_active_skill(SkillId::Quick, tick) {
            1.25
        } else {
            1.0
        };

        let res = step_move(
            self.move_state,
            input,
            collision,
            MoveStepOptions {
                dt: DT,
                weapon_move_mult: weapon_mult,
                move_speed_scale: slow_scale
                    * quick_scale
                    * self.move_speed_scale.max(0.1)
                    * self.tall_pace_factor(tick),
                stall_stamina_spend: self.has_active_skill(SkillId::Quick, tick),
                hold_crouch_timer: false,
            },
        );
        self.move_state = res.state;
        if !before_on_ground && self.move_state.on_ground {
            self.last_landed_at_tick = Some(tick);
        }
        self.landing_amount = self.last_landed_at_tick.map_or(0.0, |landed| {
            let secs = f64::from(tick.saturating_sub(landed)) / f64::from(TICK_HZ);
            player_landing_hit_amount(secs)
        });

        let mut sequence_changed = false;
        if let Some(seq) = seq_opt {
            if seq != self.applied_sequence {
                self.applied_sequence = seq;
                self.input_hold_ticks = 1;
                sequence_changed = true;
            } else {
                self.input_hold_ticks = self.input_hold_ticks.saturating_add(1);
            }
        } else if self.last_input.is_some() {
            self.input_hold_ticks = self.input_hold_ticks.saturating_add(1);
        }

        // Consume one-shot jump / melee_lunge edges: queued commands clear unconditionally,
        // held commands clear only when the edge actually fired.
        if let Some(last) = self.last_input.as_mut() {
            if from_queue {
                last.jump = false;
                last.melee_lunge = false;
            } else {
                if res.jumped {
                    last.jump = false;
                }
                if res.melee_lunge_started {
                    last.melee_lunge = false;
                }
            }
        }

        // Pre-clip velocity. `step_tick` adds the clip delta and then records
        // the pose, matching `Player.update` (velocity is measured after clip).
        self.velocity_x = (self.move_state.x - prev_x) / DT;
        self.velocity_z = (self.move_state.z - prev_z) / DT;
        self.record_tick_selection(
            tick,
            if self.connection_issue {
                None
            } else {
                recorded_input
            },
            sequence_changed,
            arrival_since_last_step,
        );
        false
    }

    fn script_window_crawl(
        &mut self,
        tick: u32,
        portals: &[crate::zombots::WindowCrawlPortal],
        input: Option<MoveInput>,
    ) -> bool {
        if self.window_crawl.is_none()
            && self.climbs_windows
            && self.move_state.on_ground
            && self.tall_pace_factor(tick) > 0.0
            && let Some(input) = input
        {
            let wish = crate::zombots::window_crawl_wish_direction(&crate::zombots::WindowCrawlWish {
                forward: input.forward,
                backward: input.backward,
                left: input.left,
                right: input.right,
                yaw: input.yaw,
            });
            if let Some(crawl) = crate::zombots::try_start_window_crawl(
                portals,
                self.move_state.x,
                self.move_state.z,
                wish,
                &self.id,
                tick,
            ) {
                self.move_state.slide_remaining = 0.0;
                self.move_state.slide_dir_x = 0.0;
                self.move_state.slide_dir_z = 0.0;
                self.move_state.slide_force_crouch = false;
                self.move_state.velocity_y = 0.0;
                if self.move_state.crouch {
                    self.move_state.y += MOVE_STAND_EYE - MOVE_CROUCH_EYE;
                    self.move_state.crouch = false;
                }
                self.window_crawl = Some(crawl);
            }
        }
        let Some(crawl) = self.window_crawl.as_mut() else {
            return false;
        };
        let (done, _progress, pose) = crate::zombots::step_window_crawl(crawl);
        self.move_state.x = pose.x;
        self.move_state.y = pose.y;
        self.move_state.z = pose.z;
        self.yaw = pose.yaw;
        self.pitch = pose.pitch;
        self.move_state.on_ground = pose.on_ground;
        self.velocity_x = 0.0;
        self.velocity_z = 0.0;
        if done {
            self.window_crawl = None;
        }
        true
    }

    pub fn current_pose_sample(&self, tick: u32) -> PoseSample {
        PoseSample {
            tick,
            x: self.move_state.x,
            y: self.move_state.y,
            z: self.move_state.z,
            yaw: self.yaw,
            pitch: self.pitch,
            velocity_x: self.velocity_x,
            velocity_y: self.move_state.velocity_y,
            velocity_z: self.velocity_z,
            landing_amount: self.landing_amount,
            crouch: self.move_state.crouch,
            slide: self.is_crouch_sliding(),
            on_ground: self.move_state.on_ground,
            alive: self.alive,
        }
    }

    pub fn record_pose(&mut self, tick: u32) {
        let sample = self.current_pose_sample(tick);
        self.pose_history.push(sample);
    }

    pub fn hit_pose_at(&self, tick: u32) -> Option<PlayerHitPose> {
        let s = self
            .pose_history
            .sample_at_or(tick, self.current_pose_sample(tick));
        if !s.alive {
            return None;
        }
        Some(PlayerHitPose {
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
            on_ground: Some(s.on_ground),
            landing_amount: s.landing_amount,
            scale: self.scale,
            scale_y: self.scale_y,
            slide_lead: -1.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `deterministic_damage_death_test.ts`: overlap death bypasses protection.
    #[test]
    fn overlap_death_bypasses_protection_and_resets_death_state() {
        let mut player = Player::new(
            "overlap".into(),
            "Overlap".into(),
            Team::A,
            EntityRole::Human,
            0,
        );
        player.spawned_at_tick = 100;
        player.ability_ends_at_tick[SkillId::ForceField.index()] = Some(200);
        player.health = 75.0;
        player.move_state.crouch = true;
        player.move_state.y = MOVE_CROUCH_EYE;
        player.velocity_x = 3.0;
        player.move_state.velocity_y = 2.0;
        player.velocity_z = -4.0;

        assert!(player.is_invulnerable(100));
        assert!(player.die_from_overlap(100));
        assert!(!player.alive);
        assert_eq!(player.health, 0.0);
        assert_eq!(player.overshield, 0.0);
        assert_eq!(player.died_at_tick, Some(100));
        assert_eq!(player.velocity_x, 0.0);
        assert_eq!(player.move_state.velocity_y, 0.0);
        assert_eq!(player.velocity_z, 0.0);
        assert!(!player.move_state.crouch);
        assert!((player.move_state.y - MOVE_STAND_EYE).abs() < 1e-9);
        assert!(!player.die_from_overlap(101));
    }
}
