//! Charge model for `Player.tryActivateAbility` / `tickAbilityCharges`.
//! Team heal stays on `PlayerManager` because it walks the roster.

use crate::constants::{
    CROUCH_HOLD_TICKS, MOVE_PLAYER_RADIUS, move_collision_height, move_eye_height, ms_to_ticks,
    ms_to_ticks_ceil,
};
use crate::move_step::{MoveCollision, blink_along_yaw};
use crate::player::{EntityRole, Player, Team};
use crate::player_clip::{BodyObstacle, ObstacleCollision};
use crate::skills::{
    GlitchSnap, INSTANT_SKILL_FLASH_TICKS, SKILL_COUNT, SkillId, SkillKind,
    ability_bar_regen_ticks, default_skill_loadout, instant_skill_lock_ticks,
    is_glitch_forced_visible, is_skill_equipped, normalize_owned_products, normalize_skill_loadout,
    owns_skill, seconds_to_ticks, skill_kind, skill_value_for_owned, timed_skill_duration_ticks,
};
use crate::weapons::{RAPID_FIRE_BONUS_SHELLS, get_weapon};
use doors_math::{max, min};
use doors_world::{DoorsMap, door_segment};

impl Player {
    /// Wall-clock milliseconds to ticks. Rapid Fire halves the stat, then ceils.
    /// A timer that already started keeps the end it was given.
    pub fn weapon_ms_ticks(&self, ms: u32, tick: u32) -> u32 {
        if self.has_active_skill(SkillId::RapidFire, tick) {
            ms_to_ticks_ceil(f64::from(ms) * 0.5).max(1)
        } else {
            ms_to_ticks(ms)
        }
    }

    /// Clear spent charges and the door-regen window. Does not touch actives.
    pub fn restore_ability_charges(&mut self) {
        self.ability_spent.clear();
        self.ability_door_regen_ends_at_tick = None;
    }

    /// Drop active windows only. Spent charges and locks stay.
    pub fn clear_active_ability_windows(&mut self) {
        self.ability_ends_at_tick = [None; SKILL_COUNT];
        self.ability_fx_origin = [None; SKILL_COUNT];
        self.ability_no_spend_on_end = [false; SKILL_COUNT];
    }

    pub fn set_owned_abilities(&mut self, owned: Option<&[String]>) {
        match owned {
            None => {
                self.owned_abilities = None;
                if let Some(loadout) = self.skill_loadout.clone() {
                    self.skill_loadout = Some(normalize_skill_loadout(&loadout, None));
                }
            }
            Some(list) => {
                let next = normalize_owned_products(list);
                if self.skill_loadout.is_some() {
                    let raw = self.skill_loadout.clone().unwrap_or_default();
                    self.skill_loadout = Some(normalize_skill_loadout(&raw, Some(&next)));
                } else {
                    self.skill_loadout = Some(default_skill_loadout(Some(&next)));
                }
                self.owned_abilities = Some(next);
            }
        }
    }

    /// No skills: owns nothing, every slot empty. TS bots spawn this way
    /// (`ownedAbilities: []`, `emptySkillLoadout()`). Left at `None`, both
    /// fields mean unrestricted, so every passive (Leech included) is on.
    pub fn clear_skills(&mut self) {
        self.set_owned_abilities(Some(&[]));
    }

    pub fn set_skill_loadout(&mut self, raw: Option<&[Option<String>]>) {
        self.skill_loadout = match raw {
            None => None,
            Some(slots) => {
                let owned = self.owned_abilities.clone();
                Some(normalize_skill_loadout(slots, owned.as_deref()))
            }
        };
    }

    pub fn skill_value(&self, skill: SkillId) -> f64 {
        skill_value_for_owned(skill, self.owned_abilities.as_deref())
    }

    pub fn can_activate_ability(&self, skill: SkillId, tick: u32) -> bool {
        if !skill.is_activatable() || !self.alive || self.connection_issue {
            return false;
        }
        if !owns_skill(skill, self.owned_abilities.as_deref()) {
            return false;
        }
        if !is_skill_equipped(skill, self.skill_loadout.as_deref()) {
            return false;
        }
        if self.has_active_skill(skill, tick) || self.is_ability_spent(skill) {
            return false;
        }
        if self.is_ability_bar_busy(tick) {
            return false;
        }
        if skill == SkillId::SelfHeal && self.health >= self.max_health {
            return false;
        }
        true
    }

    /// `None` when Glitch is inactive or the body is dead.
    /// No map, or an agent, is `hidden`. Otherwise the enemy door within 5u.
    pub fn glitch_snap_state(&self, tick: u32, map: Option<&DoorsMap>) -> Option<GlitchSnap> {
        if !self.has_active_skill(SkillId::Glitch, tick) || !self.alive {
            return None;
        }
        let Some(map) = map else {
            return Some(GlitchSnap::Hidden);
        };
        if self.role == EntityRole::Agent {
            return Some(GlitchSnap::Hidden);
        }
        let enemy = match self.team {
            Team::A => map.team_b,
            Team::B => map.team_a,
        };
        let seg = door_segment(map.bounds, enemy);
        if is_glitch_forced_visible(
            self.move_state.x,
            self.move_state.z,
            seg[0].x,
            seg[0].z,
            seg[1].x,
            seg[1].z,
        ) {
            Some(GlitchSnap::Revealed)
        } else {
            Some(GlitchSnap::Hidden)
        }
    }

    pub fn try_activate_ability<C: MoveCollision + ?Sized>(
        &mut self,
        skill: SkillId,
        tick: u32,
        collision: &C,
        obstacles: &[BodyObstacle],
    ) -> bool {
        if !self.can_activate_ability(skill, tick) {
            return false;
        }
        match skill_kind(skill) {
            SkillKind::Passive => false,
            SkillKind::Timed => self.activate_timed_skill(skill, tick),
            SkillKind::Instant => self.activate_instant_skill(skill, tick, collision, obstacles),
        }
    }

    /// Spend an instant whose effect was applied outside the player (team heal).
    pub fn commit_instant_skill(&mut self, skill: SkillId, tick: u32) -> bool {
        if skill_kind(skill) != SkillKind::Instant || !self.can_activate_ability(skill, tick) {
            return false;
        }
        self.apply_instant_spend(skill, tick, None);
        true
    }

    /// Restore HP, clamped to max. Returns the amount actually restored.
    pub fn heal(&mut self, amount: f64) -> f64 {
        if !self.alive || !amount.is_finite() || amount <= 0.0 || self.health >= self.max_health {
            return 0.0;
        }
        let before = self.health;
        self.health = min(self.max_health, before + amount);
        self.health - before
    }

    pub fn tick_ability_charges(&mut self, tick: u32) {
        let door_end = self.ability_door_regen_ends_at_tick;
        let mut any_expired = false;
        for index in 0..SKILL_COUNT {
            let Some(ends) = self.ability_ends_at_tick[index] else {
                continue;
            };
            if tick < ends {
                continue;
            }
            self.ability_ends_at_tick[index] = None;
            self.ability_fx_origin[index] = None;
            if self.ability_no_spend_on_end[index] {
                self.ability_no_spend_on_end[index] = false;
                continue;
            }
            if door_end.is_some_and(|end| tick < end) {
                continue;
            }
            self.mark_ability_spent_at(index);
            any_expired = true;
        }

        if any_expired
            && self.ability_door_regen_ends_at_tick.is_none()
            && self
                .ability_bar_regen_ends_at_tick
                .is_none_or(|end| tick >= end)
        {
            self.ability_bar_regen_ends_at_tick =
                Some(tick.saturating_add(ability_bar_regen_ticks()));
        }
        if self
            .ability_global_lock_ends_at_tick
            .is_some_and(|end| tick >= end)
        {
            self.ability_global_lock_ends_at_tick = None;
        }
        if self
            .ability_bar_regen_ends_at_tick
            .is_some_and(|end| tick >= end)
        {
            self.ability_bar_regen_ends_at_tick = None;
        }
        if self
            .ability_door_regen_ends_at_tick
            .is_some_and(|end| tick >= end)
        {
            self.ability_door_regen_ends_at_tick = None;
            self.restore_ability_charges();
        }
    }

    fn activate_timed_skill(&mut self, skill: SkillId, tick: u32) -> bool {
        let duration = timed_skill_duration_ticks(skill, self.owned_abilities.as_deref());
        if duration == 0 {
            return false;
        }
        let ends = tick.saturating_add(duration);
        self.ability_ends_at_tick[skill.index()] = Some(ends);
        self.ability_global_lock_ends_at_tick = Some(ends);
        if skill == SkillId::RapidFire {
            self.grant_spare_clip();
        }
        true
    }

    fn activate_instant_skill<C: MoveCollision + ?Sized>(
        &mut self,
        skill: SkillId,
        tick: u32,
        collision: &C,
        obstacles: &[BodyObstacle],
    ) -> bool {
        let mut fx_from = None;
        match skill {
            SkillId::SelfHeal => {
                if !self.apply_self_heal() {
                    return false;
                }
            }
            SkillId::TeamHeal => return false,
            SkillId::Rewind => {
                fx_from = Some(self.eye_xyz());
                if !self.apply_rewind(tick) {
                    return false;
                }
            }
            SkillId::Teleport => {
                fx_from = Some(self.eye_xyz());
                if !self.apply_teleport(collision, tick, obstacles) {
                    return false;
                }
            }
            _ => {}
        }
        self.apply_instant_spend(skill, tick, fx_from);
        true
    }

    fn apply_self_heal(&mut self) -> bool {
        let amount = self.skill_value(SkillId::SelfHeal);
        amount > 0.0 && self.heal(amount) > 0.0
    }

    fn apply_rewind(&mut self, tick: u32) -> bool {
        let window_s = self.skill_value(SkillId::Rewind);
        if !(window_s > 0.0) || !window_s.is_finite() {
            return false;
        }
        let window_ticks = seconds_to_ticks(window_s).max(1);
        let when = tick.saturating_sub(window_ticks);
        let pose = self
            .pose_history
            .sample_at_or(when, self.current_pose_sample(tick));
        self.move_state.x = pose.x;
        self.move_state.y = pose.y;
        self.move_state.z = pose.z;
        self.move_state.crouch = pose.crouch;
        self.move_state.velocity_y = 0.0;
        clear_slide_state(&mut self.move_state);
        self.move_state.crouch_held_ticks = if pose.crouch { CROUCH_HOLD_TICKS } else { 0 };
        let ground_eye = move_eye_height(self.move_state.crouch);
        self.move_state.on_ground = self.move_state.y <= ground_eye + 0.05;
        self.last_landed_at_tick = None;
        self.record_pose(tick);
        true
    }

    fn apply_teleport<C: MoveCollision + ?Sized>(
        &mut self,
        collision: &C,
        tick: u32,
        obstacles: &[BodyObstacle],
    ) -> bool {
        let dist = self.skill_value(SkillId::Teleport);
        if !(dist > 0.0) || !dist.is_finite() {
            return false;
        }
        let crouch = self.move_state.crouch;
        let eye = move_eye_height(crouch);
        let feet_y = max(0.0, self.move_state.y - eye);
        let head_y = feet_y + move_collision_height(crouch);
        let mover_id = self.id.clone();
        let dest = if obstacles.is_empty() {
            blink_along_yaw(
                collision,
                self.move_state.x,
                self.move_state.z,
                self.yaw,
                dist,
                feet_y,
                head_y,
                MOVE_PLAYER_RADIUS,
            )
        } else {
            let wrapped = ObstacleCollision {
                base: collision,
                mover_id: &mover_id,
                obstacles,
            };
            blink_along_yaw(
                &wrapped,
                self.move_state.x,
                self.move_state.z,
                self.yaw,
                dist,
                feet_y,
                head_y,
                MOVE_PLAYER_RADIUS,
            )
        };
        self.move_state.x = dest.x;
        self.move_state.z = dest.z;
        self.move_state.velocity_y = 0.0;
        clear_slide_state(&mut self.move_state);
        let ground_eye = move_eye_height(self.move_state.crouch);
        self.move_state.on_ground = self.move_state.y <= ground_eye + 0.05;
        self.last_landed_at_tick = None;
        self.record_pose(tick);
        true
    }

    fn apply_instant_spend(&mut self, skill: SkillId, tick: u32, fx_from: Option<[f64; 3]>) {
        self.mark_ability_spent(skill);
        let lock_ends = tick.saturating_add(instant_skill_lock_ticks());
        self.ability_global_lock_ends_at_tick = Some(lock_ends);
        self.ability_bar_regen_ends_at_tick =
            Some(lock_ends.saturating_add(ability_bar_regen_ticks()));
        if INSTANT_SKILL_FLASH_TICKS > 0 {
            let index = skill.index();
            self.ability_ends_at_tick[index] = Some(tick.saturating_add(INSTANT_SKILL_FLASH_TICKS));
            self.ability_no_spend_on_end[index] = true;
            if let Some(from) = fx_from {
                self.ability_fx_origin[index] = Some(from);
            }
        }
    }

    fn grant_spare_clip(&mut self) {
        let weapon = get_weapon(self.active_weapon);
        let grant = if weapon.shell_reload.is_some() {
            RAPID_FIRE_BONUS_SHELLS
        } else {
            1
        };
        let slot = &mut self.ammo[usize::from(self.active_weapon)];
        slot.spare_clips = slot.spare_clips.saturating_add(grant);
    }

    fn eye_xyz(&self) -> [f64; 3] {
        [self.move_state.x, self.move_state.y, self.move_state.z]
    }

    pub fn is_ability_spent(&self, skill: SkillId) -> bool {
        let name = skill.as_str();
        self.ability_spent.iter().any(|id| id == name)
    }

    pub fn is_ability_bar_busy(&self, tick: u32) -> bool {
        self.ability_global_lock_ends_at_tick
            .is_some_and(|end| tick < end)
            || self
                .ability_bar_regen_ends_at_tick
                .is_some_and(|end| tick < end)
            || self
                .ability_door_regen_ends_at_tick
                .is_some_and(|end| tick < end)
    }

    fn mark_ability_spent(&mut self, skill: SkillId) {
        if !self.is_ability_spent(skill) {
            self.ability_spent.push(skill.as_str().to_owned());
        }
    }

    fn mark_ability_spent_at(&mut self, index: usize) {
        let Some(skill) = skill_at(index) else {
            return;
        };
        self.mark_ability_spent(skill);
    }
}

fn skill_at(index: usize) -> Option<SkillId> {
    crate::skills::SKILL_ORDER.get(index).copied()
}

fn clear_slide_state(state: &mut crate::move_step::MoveState) {
    state.slide_remaining = 0.0;
    state.slide_dir_x = 0.0;
    state.slide_dir_z = 0.0;
    state.slide_force_crouch = false;
}
