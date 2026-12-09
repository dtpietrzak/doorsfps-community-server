//! Port of `pipeline/state.ts`: the closed per-bot latch bag. Absent numbers
//! are NaN, absent strings empty, absent flags false.

use doors_world::OrderedF64Map;

pub const UNSET: f64 = f64::NAN;

#[inline]
pub fn is_set_number(v: f64) -> bool {
    v.is_finite()
}

#[derive(Debug, Clone)]
pub struct BotBrainState {
    pub hunt_active: bool,
    pub hunt_door_bias: &'static str,
    pub hunt_door_bias_dist: f64,
    pub hunt_last_agent_x: f64,
    pub hunt_last_agent_z: f64,
    pub hunt_doors_open: bool,
    pub hunt_doors_sampled: bool,
    pub door_camp_active: bool,
    pub door_camp_plant_x: f64,
    pub door_camp_plant_z: f64,
    pub door_camp_want_lip: bool,
    pub door_camp_look_index: f64,
    pub door_camp_via_own: bool,
    pub door_camp_next_switch_at: f64,
    pub dwell_break_key: String,
    pub dwell_break_since_tick: f64,
    pub dwell_force_hunt_until_tick: f64,
    pub path_strafe_dir: &'static str,
    pub path_strafe_ticks_left: f64,
    pub path_strafe_first: &'static str,
    pub half_wall_vault_ticks_left: f64,
    pub half_wall_vault_face_yaw: f64,
    pub half_wall_vault_option: f64,
    pub half_wall_vault_jump_hold_ticks_left: f64,
    pub half_wall_vault_consec_count: f64,
    pub half_wall_vault_consec_x: f64,
    pub half_wall_vault_consec_z: f64,
    pub half_wall_vault_consec_tick: f64,
    pub float_wall_duck_ticks_left: f64,
    pub float_wall_duck_face_yaw: f64,
    pub float_wall_duck_option: f64,
    pub float_wall_duck_start_x: f64,
    pub float_wall_duck_start_z: f64,
    pub float_wall_duck_elapsed: f64,
    pub float_wall_duck_cooldown_until_tick: f64,
    pub stuck_w_last_x: f64,
    pub stuck_w_last_z: f64,
    pub stuck_w_elapsed: f64,
    pub stuck_w_turn_ticks_left: f64,
    pub stuck_w_turn_face_yaw: f64,
    pub stuck_w_cooldown_until_tick: f64,
    pub sticky_yaw_pole_x: f64,
    pub sticky_yaw_pole_z: f64,
    pub yaw_pole_commit_keys: Vec<String>,
    pub yaw_pole_ignore: OrderedF64Map,
    pub yaw_pole_noise: OrderedF64Map,
    pub yaw_pole_noise_ready: bool,
    pub yaw_pole_noise_spawned_at_tick: f64,
    pub cadence_nav_goal_valid: bool,
    pub cadence_nav_goal_mode: &'static str,
    pub cadence_nav_goal_x: f64,
    pub cadence_nav_goal_z: f64,
    pub cadence_nav_goal_has_door_dist: bool,
    pub cadence_nav_goal_door_dist_x: f64,
    pub cadence_nav_goal_door_dist_z: f64,
    pub cadence_nav_goal_camp_arrived: bool,
    pub cadence_nav_goal_force_noise_reroll: bool,
    pub cadence_yaw_pole_valid: bool,
    pub cadence_yaw_pole_mode: &'static str,
    pub cadence_yaw_pole_goal_x: f64,
    pub cadence_yaw_pole_goal_z: f64,
    pub cadence_yaw_pole_camp_arrived: bool,
    pub cadence_yaw_pole_has_target: bool,
    pub cadence_yaw_pole_target_x: f64,
    pub cadence_yaw_pole_target_z: f64,
    pub cadence_yaw_pole_has_next: bool,
    pub cadence_yaw_pole_next_x: f64,
    pub cadence_yaw_pole_next_z: f64,
    pub smoothed_desired_yaw: f64,
    pub sprint_chance_latched: bool,
    pub sprint_chance_has_latch: bool,
    pub open_sprint_chance_latched: bool,
    pub open_sprint_chance_has_latch: bool,
    pub door_rush_sprint_latched: bool,
    pub door_rush_sprint_has_latch: bool,
    pub door_rush_winded: bool,
    pub target_enemy_id: String,
    pub target_enemy_stand_ground: bool,
    /// "close" / "medium" / "far" under range tactics, else empty.
    pub target_enemy_range_band: &'static str,
    pub target_enemy_strafe_phase: &'static str,
    pub target_enemy_strafe_ticks_left: f64,
    pub target_enemy_strafe_dir: &'static str,
    pub target_enemy_strafe_depth: &'static str,
    pub target_enemy_strafe_depth_duty: f64,
    pub target_enemy_strafe_stopped: bool,
    pub target_enemy_pwm_acc: f64,
    pub target_enemy_pwm_on: bool,
    pub target_enemy_pwm_dwell: f64,
    pub target_enemy_pwm_sec: &'static str,
    pub target_enemy_sample_x: f64,
    pub target_enemy_sample_z: f64,
    pub target_enemy_vx: f64,
    pub target_enemy_vz: f64,
    pub target_enemy_vy: f64,
    pub target_enemy_separating: bool,
    pub combat_pitch_micro: f64,
    pub combat_pitch_track: f64,
    pub combat_aim_height_for_id: String,
    pub combat_aim_height: &'static str,
    pub yaw_humanize_vel: f64,
    pub yaw_humanize_micro: f64,
    pub yaw_humanize_aim_err: f64,
    pub yaw_humanize_overshoot: f64,
    pub yaw_humanize_last_desired: f64,
    pub yaw_humanize_last_x: f64,
    pub yaw_humanize_last_z: f64,
    pub yaw_humanize_v_lat_ring: Vec<f64>,
    pub yaw_humanize_phase: &'static str,
    pub yaw_humanize_plan_target: f64,
    pub yaw_humanize_plan_anchor: f64,
    pub yaw_humanize_deadband: f64,
    pub yaw_humanize_overshoot_used: bool,
    pub look_reaction_for_enemy_id: String,
    pub look_reaction_ready_at_tick: f64,
    pub look_overshoot_pending: bool,
    pub yaw_humanize_spawned_at_tick: f64,
    pub yaw_humanize_servo_yaw: f64,
    pub yaw_humanize_noise_out: f64,
    pub look_plan_pitch: f64,
    pub aim_move_active: bool,
    pub aim_move_elapsed: f64,
    pub aim_move_dur: f64,
    pub aim_move_from_yaw: f64,
    pub aim_move_from_pitch: f64,
    pub aim_move_to_yaw: f64,
    pub aim_move_to_pitch: f64,
    pub aim_move_arc_yaw: f64,
    pub aim_move_arc_pitch: f64,
    pub aim_dwell: f64,
    pub aim_corrections: f64,
    /// Current perception lag behind a mover, the roll it is easing to, and
    /// how long that roll has left.
    pub aim_trail_sec: f64,
    pub aim_trail_target_sec: f64,
    pub aim_trail_hold_sec: f64,
    pub aim_perceived_yaw: f64,
    pub aim_perceived_pitch: f64,
    pub aim_perceived_vel_yaw: f64,
    pub aim_perceived_vel_pitch: f64,
    pub aim_plan_target_yaw: f64,
    pub aim_plan_target_pitch: f64,
    pub reaction_for_enemy_id: String,
    pub reaction_ready_at_tick: f64,
    pub hit_chance_miss_until_tick: f64,
    pub click_last_shot_tick: f64,
    pub click_cadence_ticks: f64,
    pub click_settle_ready_at_tick: f64,
    pub raid_stopper_has_latch: bool,
    pub raid_is_stopper: bool,
    pub raid_next_stop_tick: f64,
    pub raid_stop_until_tick: f64,
}

impl Default for BotBrainState {
    fn default() -> Self {
        Self {
            hunt_active: false,
            hunt_door_bias: "",
            hunt_door_bias_dist: UNSET,
            hunt_last_agent_x: UNSET,
            hunt_last_agent_z: UNSET,
            hunt_doors_open: false,
            hunt_doors_sampled: false,
            door_camp_active: false,
            door_camp_plant_x: UNSET,
            door_camp_plant_z: UNSET,
            door_camp_want_lip: false,
            door_camp_look_index: 0.0,
            door_camp_via_own: false,
            door_camp_next_switch_at: UNSET,
            dwell_break_key: String::new(),
            dwell_break_since_tick: UNSET,
            dwell_force_hunt_until_tick: UNSET,
            path_strafe_dir: "none",
            path_strafe_ticks_left: UNSET,
            path_strafe_first: "",
            half_wall_vault_ticks_left: UNSET,
            half_wall_vault_face_yaw: UNSET,
            half_wall_vault_option: UNSET,
            half_wall_vault_jump_hold_ticks_left: UNSET,
            half_wall_vault_consec_count: UNSET,
            half_wall_vault_consec_x: UNSET,
            half_wall_vault_consec_z: UNSET,
            half_wall_vault_consec_tick: UNSET,
            float_wall_duck_ticks_left: UNSET,
            float_wall_duck_face_yaw: UNSET,
            float_wall_duck_option: UNSET,
            float_wall_duck_start_x: UNSET,
            float_wall_duck_start_z: UNSET,
            float_wall_duck_elapsed: UNSET,
            float_wall_duck_cooldown_until_tick: UNSET,
            stuck_w_last_x: UNSET,
            stuck_w_last_z: UNSET,
            stuck_w_elapsed: UNSET,
            stuck_w_turn_ticks_left: UNSET,
            stuck_w_turn_face_yaw: UNSET,
            stuck_w_cooldown_until_tick: UNSET,
            sticky_yaw_pole_x: UNSET,
            sticky_yaw_pole_z: UNSET,
            yaw_pole_commit_keys: Vec::new(),
            yaw_pole_ignore: OrderedF64Map::new(),
            yaw_pole_noise: OrderedF64Map::new(),
            yaw_pole_noise_ready: false,
            yaw_pole_noise_spawned_at_tick: UNSET,
            cadence_nav_goal_valid: false,
            cadence_nav_goal_mode: "",
            cadence_nav_goal_x: UNSET,
            cadence_nav_goal_z: UNSET,
            cadence_nav_goal_has_door_dist: false,
            cadence_nav_goal_door_dist_x: UNSET,
            cadence_nav_goal_door_dist_z: UNSET,
            cadence_nav_goal_camp_arrived: false,
            cadence_nav_goal_force_noise_reroll: false,
            cadence_yaw_pole_valid: false,
            cadence_yaw_pole_mode: "",
            cadence_yaw_pole_goal_x: UNSET,
            cadence_yaw_pole_goal_z: UNSET,
            cadence_yaw_pole_camp_arrived: false,
            cadence_yaw_pole_has_target: false,
            cadence_yaw_pole_target_x: UNSET,
            cadence_yaw_pole_target_z: UNSET,
            cadence_yaw_pole_has_next: false,
            cadence_yaw_pole_next_x: UNSET,
            cadence_yaw_pole_next_z: UNSET,
            smoothed_desired_yaw: UNSET,
            sprint_chance_latched: false,
            sprint_chance_has_latch: false,
            open_sprint_chance_latched: false,
            open_sprint_chance_has_latch: false,
            door_rush_sprint_latched: false,
            door_rush_sprint_has_latch: false,
            door_rush_winded: false,
            target_enemy_id: String::new(),
            target_enemy_stand_ground: false,
            target_enemy_range_band: "",
            target_enemy_strafe_phase: "",
            target_enemy_strafe_ticks_left: UNSET,
            target_enemy_strafe_dir: "",
            target_enemy_strafe_depth: "",
            target_enemy_strafe_depth_duty: UNSET,
            target_enemy_strafe_stopped: false,
            target_enemy_pwm_acc: UNSET,
            target_enemy_pwm_on: false,
            target_enemy_pwm_dwell: UNSET,
            target_enemy_pwm_sec: "",
            target_enemy_sample_x: UNSET,
            target_enemy_sample_z: UNSET,
            target_enemy_vx: UNSET,
            target_enemy_vz: UNSET,
            target_enemy_vy: UNSET,
            target_enemy_separating: false,
            combat_pitch_micro: UNSET,
            combat_pitch_track: UNSET,
            combat_aim_height_for_id: String::new(),
            combat_aim_height: "",
            yaw_humanize_vel: UNSET,
            yaw_humanize_micro: UNSET,
            yaw_humanize_aim_err: UNSET,
            yaw_humanize_overshoot: UNSET,
            yaw_humanize_last_desired: UNSET,
            yaw_humanize_last_x: UNSET,
            yaw_humanize_last_z: UNSET,
            yaw_humanize_v_lat_ring: Vec::new(),
            yaw_humanize_phase: "",
            yaw_humanize_plan_target: UNSET,
            yaw_humanize_plan_anchor: UNSET,
            yaw_humanize_deadband: UNSET,
            yaw_humanize_overshoot_used: false,
            look_reaction_for_enemy_id: String::new(),
            look_reaction_ready_at_tick: UNSET,
            look_overshoot_pending: false,
            yaw_humanize_spawned_at_tick: UNSET,
            yaw_humanize_servo_yaw: UNSET,
            yaw_humanize_noise_out: UNSET,
            look_plan_pitch: UNSET,
            aim_move_active: false,
            aim_move_elapsed: UNSET,
            aim_move_dur: UNSET,
            aim_move_from_yaw: UNSET,
            aim_move_from_pitch: UNSET,
            aim_move_to_yaw: UNSET,
            aim_move_to_pitch: UNSET,
            aim_move_arc_yaw: UNSET,
            aim_move_arc_pitch: UNSET,
            aim_dwell: UNSET,
            aim_corrections: UNSET,
            aim_trail_sec: UNSET,
            aim_trail_target_sec: UNSET,
            aim_trail_hold_sec: UNSET,
            aim_perceived_yaw: UNSET,
            aim_perceived_pitch: UNSET,
            aim_perceived_vel_yaw: UNSET,
            aim_perceived_vel_pitch: UNSET,
            aim_plan_target_yaw: UNSET,
            aim_plan_target_pitch: UNSET,
            reaction_for_enemy_id: String::new(),
            reaction_ready_at_tick: UNSET,
            hit_chance_miss_until_tick: UNSET,
            click_last_shot_tick: UNSET,
            click_cadence_ticks: UNSET,
            click_settle_ready_at_tick: UNSET,
            raid_stopper_has_latch: false,
            raid_is_stopper: false,
            raid_next_stop_tick: UNSET,
            raid_stop_until_tick: UNSET,
        }
    }
}

impl BotBrainState {
    pub fn has_door_camp_plant(&self) -> bool {
        is_set_number(self.door_camp_plant_x) && is_set_number(self.door_camp_plant_z)
    }

    pub fn has_sticky_yaw_pole(&self) -> bool {
        is_set_number(self.sticky_yaw_pole_x) && is_set_number(self.sticky_yaw_pole_z)
    }
}

impl BotBrainState {
    /// `clearTargetEnemyState`.
    pub fn clear_target_enemy(&mut self) {
        self.target_enemy_id.clear();
        self.target_enemy_stand_ground = false;
        self.target_enemy_range_band = "";
        self.target_enemy_strafe_phase = "";
        self.target_enemy_strafe_ticks_left = UNSET;
        self.target_enemy_strafe_dir = "";
        self.target_enemy_strafe_depth = "";
        self.target_enemy_strafe_depth_duty = UNSET;
        self.target_enemy_strafe_stopped = false;
        self.target_enemy_pwm_acc = UNSET;
        self.target_enemy_pwm_on = false;
        self.target_enemy_pwm_dwell = UNSET;
        self.target_enemy_pwm_sec = "";
        self.target_enemy_sample_x = UNSET;
        self.target_enemy_sample_z = UNSET;
        self.target_enemy_vx = UNSET;
        self.target_enemy_vz = UNSET;
        self.target_enemy_vy = UNSET;
        self.target_enemy_separating = false;
    }

    /// `clearPathStrafeState`.
    pub fn clear_path_strafe(&mut self) {
        self.path_strafe_dir = "none";
        self.path_strafe_ticks_left = UNSET;
        self.path_strafe_first = "";
    }

    /// `clearDoorCampState`.
    pub fn clear_door_camp(&mut self) {
        self.door_camp_active = false;
        self.door_camp_plant_x = UNSET;
        self.door_camp_plant_z = UNSET;
        self.door_camp_want_lip = false;
        self.door_camp_look_index = 0.0;
        self.door_camp_via_own = false;
        self.door_camp_next_switch_at = UNSET;
    }

    /// `clearHuntState`.
    pub fn clear_hunt(&mut self) {
        self.hunt_active = false;
        self.hunt_door_bias = "";
        self.hunt_door_bias_dist = UNSET;
        self.hunt_last_agent_x = UNSET;
        self.hunt_last_agent_z = UNSET;
    }

    /// `readStickyYawPole`.
    pub fn read_sticky(&self) -> Option<doors_world::Vec2> {
        if self.sticky_yaw_pole_x.is_finite() && self.sticky_yaw_pole_z.is_finite() {
            Some(doors_world::Vec2::new(self.sticky_yaw_pole_x, self.sticky_yaw_pole_z))
        } else {
            None
        }
    }

    /// `writeStickyYawPole`.
    pub fn write_sticky(&mut self, pole: Option<doors_world::Vec2>) {
        match pole {
            Some(p) if p.x.is_finite() && p.z.is_finite() => {
                self.sticky_yaw_pole_x = p.x;
                self.sticky_yaw_pole_z = p.z;
            }
            _ => {
                self.sticky_yaw_pole_x = UNSET;
                self.sticky_yaw_pole_z = UNSET;
            }
        }
    }

    /// `clearStickyYawPole` (sticky + ping-pong memory).
    pub fn clear_sticky(&mut self) {
        self.write_sticky(None);
        self.yaw_pole_commit_keys.clear();
        self.yaw_pole_ignore.clear();
    }
}
