//! Port of `bots/spec/src/config.ts`: brain config shape plus the public configs.

use std::borrow::Cow;

/// Weights for how far an aim trails a moving target at any moment. All zero
/// means it never trails. Read by brains whose look step models perception.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AimTrailOdds {
    pub dead_on: f64,
    pub slight: f64,
    pub average: f64,
    pub far: f64,
}

impl AimTrailOdds {
    pub const NONE: Self = Self { dead_on: 0.0, slight: 0.0, average: 0.0, far: 0.0 };
}

/// Footwork by distance to the target. Far: stand and shoot. Medium: ADAD and
/// stop for each shot. Close: ADAD or keep running, never stopping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeTactics {
    pub medium_from: f64,
    pub far_from: f64,
    /// Time from one stop-and-shoot to the next at medium range.
    pub stop_shot_every_ms: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BotBrainConfig {
    pub id: Cow<'static, str>,
    pub sprint: bool,
    pub sprint_chance: f64,
    pub reaction_base_ms: f64,
    pub reaction_variance_ms: f64,
    pub shot_interval_ms: f64,
    pub hit_chance: f64,
    pub head_aim: f64,
    pub skill_use_chance: f64,
    pub human_heat_weight: f64,
    pub min_separation: f64,
    pub door_aggression: f64,
    pub camp_bias: f64,
    pub target_enemy_stand_ground_chance: f64,
    pub target_enemy_strafe_avg_ms: f64,
    pub target_enemy_strafe_pause_avg_ms: f64,
    pub target_enemy_strafe_variation: f64,
    pub agent_aggression: f64,
    pub camping_anxiety: f64,
    pub path_strafe: f64,
    pub nudge_strafe: Option<f64>,
    pub corner_round: f64,
    pub yaw_nav_tau_sec: f64,
    pub yaw_look_tau_sec: f64,
    pub look_reaction_base_ms: f64,
    pub look_reaction_variance_ms: f64,
    pub yaw_overshoot_min_frac: f64,
    pub yaw_overshoot_max_frac: f64,
    pub yaw_micro_noise_amp: f64,
    pub yaw_track_error_amp: f64,
    pub pitch_micro_noise_amp: f64,
    pub pitch_track_error_amp: f64,
    pub shoot_aim_half_angle_deg: f64,
    pub aim_fitts_a_sec: f64,
    pub aim_fitts_b_sec: f64,
    pub aim_path_width_deg: f64,
    pub aim_primary_gain_mean: f64,
    pub aim_primary_gain_spread: f64,
    pub aim_correction_delay_ms: f64,
    pub aim_max_corrections: f64,
    pub aim_curvature: f64,
    pub aim_trail_odds: AimTrailOdds,
    pub click_cadence_ms: f64,
    pub click_settle_ms: f64,
    pub yaw_pole_noise_min: f64,
    pub yaw_pole_noise_max: f64,
    pub hunt_yaw_pole_noise_min: f64,
    pub hunt_yaw_pole_noise_max: f64,
    pub yaw_pole_door_fov_score: Option<f64>,
    pub yaw_pole_door_dist_max: Option<f64>,
    pub yaw_pole_map_center_max: Option<f64>,
    pub raid_allow_random_stops: Option<bool>,
    pub zombie: bool,
    /// `None`: footwork ignores distance and shots never stop the feet.
    pub range_tactics: Option<RangeTactics>,
    /// Click this far off the target, for bots whose shots are aim assisted.
    /// `None`: `shoot_aim_half_angle_deg`, which also stays the aim motor's width.
    pub trigger_half_angle_deg: Option<f64>,
}

const DUMB_BOT_BASE: BotBrainConfig = BotBrainConfig {
    id: Cow::Borrowed("dumb"),
    sprint: true,
    sprint_chance: 0.25,
    reaction_base_ms: 500.0,
    reaction_variance_ms: 500.0,
    shot_interval_ms: 100.0,
    hit_chance: 0.5,
    head_aim: 0.5,
    skill_use_chance: 0.5,
    human_heat_weight: 0.0,
    min_separation: 1.0,
    door_aggression: 0.5,
    camp_bias: 0.2,
    target_enemy_stand_ground_chance: 0.5,
    target_enemy_strafe_avg_ms: 0.0,
    target_enemy_strafe_pause_avg_ms: 0.0,
    target_enemy_strafe_variation: 0.0,
    agent_aggression: 1.0,
    camping_anxiety: 0.5,
    path_strafe: 0.0,
    nudge_strafe: Some(0.0),
    corner_round: 0.0,
    yaw_nav_tau_sec: 0.0,
    yaw_look_tau_sec: 0.0,
    look_reaction_base_ms: 0.0,
    look_reaction_variance_ms: 0.0,
    yaw_overshoot_min_frac: 0.0,
    yaw_overshoot_max_frac: 0.0,
    yaw_micro_noise_amp: 0.0,
    yaw_track_error_amp: 0.0,
    pitch_micro_noise_amp: 0.0,
    pitch_track_error_amp: 0.0,
    shoot_aim_half_angle_deg: 5.0,
    aim_fitts_a_sec: 0.0,
    aim_fitts_b_sec: 0.0,
    aim_path_width_deg: 0.0,
    aim_primary_gain_mean: 1.0,
    aim_primary_gain_spread: 0.0,
    aim_correction_delay_ms: 0.0,
    aim_max_corrections: 0.0,
    aim_curvature: 0.0,
    aim_trail_odds: AimTrailOdds::NONE,
    click_cadence_ms: 0.0,
    click_settle_ms: 0.0,
    yaw_pole_noise_min: -30.0,
    yaw_pole_noise_max: 30.0,
    hunt_yaw_pole_noise_min: -30.0,
    hunt_yaw_pole_noise_max: 30.0,
    yaw_pole_door_fov_score: Some(5.0),
    yaw_pole_door_dist_max: Some(0.0),
    yaw_pole_map_center_max: Some(0.0),
    raid_allow_random_stops: None,
    zombie: false,
    range_tactics: None,
    trigger_half_angle_deg: None,
};

pub const COMMUNITY_BOT_CONFIG: BotBrainConfig = BotBrainConfig {
    id: Cow::Borrowed("community"),
    ..DUMB_BOT_BASE
};

pub const BALANCE_BOT_CONFIG: BotBrainConfig = BotBrainConfig {
    id: Cow::Borrowed("balance-bot"),
    ..DUMB_BOT_BASE
};

const fn agent_config_for_tier(reaction_base_ms: f64, shot_interval_ms: f64) -> BotBrainConfig {
    BotBrainConfig {
        id: Cow::Borrowed("agent"),
        sprint: false,
        sprint_chance: 0.35,
        reaction_base_ms,
        reaction_variance_ms: 200.0,
        shot_interval_ms,
        hit_chance: 0.5,
        head_aim: 0.1,
        skill_use_chance: 0.0,
        human_heat_weight: 0.0,
        min_separation: 1.2,
        door_aggression: 0.5,
        camp_bias: 0.2,
        target_enemy_stand_ground_chance: 1.0,
        target_enemy_strafe_avg_ms: 0.0,
        target_enemy_strafe_pause_avg_ms: 0.0,
        target_enemy_strafe_variation: 0.0,
        agent_aggression: 1.0,
        camping_anxiety: 0.5,
        path_strafe: 0.0,
        nudge_strafe: Some(0.65),
        corner_round: 0.0,
        yaw_nav_tau_sec: 0.0,
        yaw_look_tau_sec: 0.0,
        look_reaction_base_ms: 0.0,
        look_reaction_variance_ms: 0.0,
        yaw_overshoot_min_frac: 0.0,
        yaw_overshoot_max_frac: 0.0,
        yaw_micro_noise_amp: 0.0,
        yaw_track_error_amp: 0.0,
        pitch_micro_noise_amp: 0.0,
        pitch_track_error_amp: 0.0,
        shoot_aim_half_angle_deg: 3.0,
        aim_fitts_a_sec: 0.0,
        aim_fitts_b_sec: 0.0,
        aim_path_width_deg: 0.0,
        aim_primary_gain_mean: 1.0,
        aim_primary_gain_spread: 0.0,
        aim_correction_delay_ms: 0.0,
        aim_max_corrections: 0.0,
        aim_curvature: 0.0,
        aim_trail_odds: AimTrailOdds::NONE,
        click_cadence_ms: 260.0,
        click_settle_ms: 120.0,
        yaw_pole_noise_min: -12.0,
        yaw_pole_noise_max: 12.0,
        hunt_yaw_pole_noise_min: -18.0,
        hunt_yaw_pole_noise_max: 18.0,
        yaw_pole_door_fov_score: None,
        yaw_pole_door_dist_max: None,
        yaw_pole_map_center_max: None,
        raid_allow_random_stops: None,
        zombie: false,
        range_tactics: None,
        trigger_half_angle_deg: None,
    }
}

pub const AGENT_BOT_CONFIG_EASY: BotBrainConfig = agent_config_for_tier(1400.0, 700.0);
pub const AGENT_BOT_CONFIG_MEDIUM: BotBrainConfig = agent_config_for_tier(650.0, 350.0);
pub const AGENT_BOT_CONFIG_HARD: BotBrainConfig = agent_config_for_tier(300.0, 200.0);

pub const RAID_BOT_CONFIG: BotBrainConfig = BotBrainConfig {
    raid_allow_random_stops: Some(true),
    ..BALANCE_BOT_CONFIG
};

pub const RAID_NO_STOPS_BOT_CONFIG: BotBrainConfig = BotBrainConfig {
    raid_allow_random_stops: Some(false),
    ..BALANCE_BOT_CONFIG
};

pub const ZOMBIE_BOT_CONFIG: BotBrainConfig = BotBrainConfig {
    id: Cow::Borrowed("zombie"),
    zombie: true,
    ..BALANCE_BOT_CONFIG
};

/// `publicResolveConfig`: the profile is all the engine has over the wire.
pub fn public_resolve_config(profile: &str) -> BotBrainConfig {
    match profile {
        "agent" | "agent-easy" => AGENT_BOT_CONFIG_EASY,
        "agent-medium" => AGENT_BOT_CONFIG_MEDIUM,
        "agent-hard" => AGENT_BOT_CONFIG_HARD,
        "balance-bot" => BALANCE_BOT_CONFIG,
        "raid" => RAID_BOT_CONFIG,
        "raid-no-stops" => RAID_NO_STOPS_BOT_CONFIG,
        "zombie" => ZOMBIE_BOT_CONFIG,
        _ => COMMUNITY_BOT_CONFIG,
    }
}
