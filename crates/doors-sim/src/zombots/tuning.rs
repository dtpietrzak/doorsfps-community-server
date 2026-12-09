//! The one zombots tuning table. Runtimes read these fields. They do not
//! copy a number out into their own constant.

pub struct ZombotsPlayersTuning {
    pub min: i32,
    pub max: i32,
}

pub struct ZombotsTimingTuning {
    pub first_intermission_ms: f64,
    pub intermission_ms: f64,
    pub spawn_interval_ms: f64,
}

pub struct ZombotsWavesTuning {
    pub base_count: f64,
    pub growth_per_wave: f64,
    pub player_count_multiplier: [f64; 4],
    pub max_alive: i32,
    pub step_every_waves: f64,
}

pub struct ZombotsZombieTuning {
    pub base_health: f64,
    pub health_per_step: f64,
    pub base_speed_scale: f64,
    pub speed_scale_per_step: f64,
    pub max_speed_scale: f64,
    pub base_melee_damage: f64,
    pub melee_damage_per_step: f64,
    pub melee_range: f64,
    pub mini_every: i32,
    pub mini_model_scale: f64,
    pub mini_speed_multiplier: f64,
    pub grandpa_every: i32,
    pub grandpa_speed_multiplier: f64,
    pub grandpa_health_multiplier: f64,
    pub tall_every: i32,
    pub tall_height_scale: f64,
    pub tall_walk_speed_multiplier: f64,
    pub tall_sprint_speed_multiplier: f64,
    pub tall_cycle_ms: f64,
    pub tall_sprint_duration_ms: f64,
    pub tall_pause_duration_ms: f64,
}

pub struct ZombotsPointsTuning {
    pub start: i32,
    pub hit: i32,
    pub head_hit: i32,
    pub kill: i32,
    pub wave_survived: i32,
}

pub struct ZombotsReviveTuning {
    pub presses: i32,
    pub cost_per_press: i32,
    pub reach: f64,
    pub health_fraction: f64,
}

pub struct ZombotsDoorsTuning {
    pub charge_size: i32,
}

pub struct ZombotsRacksTuning {
    pub reach: f64,
    pub gun_cost_per_mag: i32,
    pub power_cost: i32,
    pub distractor_base_cost: i32,
    pub distractor_cost_step: i32,
    pub distractor_duration_ms: f64,
}

pub struct ZombotsStuckTuning {
    pub progress_radius: f64,
    pub relocate_after_ms: f64,
    pub max_relocates: i32,
    pub kill_after_ms: f64,
    pub max_lifetime_ms: f64,
    pub lure_hold_radius: f64,
    pub relocate_clear_radius: f64,
}

pub struct ZombotsTuning {
    pub players: ZombotsPlayersTuning,
    pub timing: ZombotsTimingTuning,
    pub waves: ZombotsWavesTuning,
    pub zombie: ZombotsZombieTuning,
    pub points: ZombotsPointsTuning,
    pub revive: ZombotsReviveTuning,
    pub doors: ZombotsDoorsTuning,
    pub racks: ZombotsRacksTuning,
    pub stuck: ZombotsStuckTuning,
}

pub const ZOMBOTS_TUNING: ZombotsTuning = ZombotsTuning {
    players: ZombotsPlayersTuning { min: 1, max: 4 },
    timing: ZombotsTimingTuning {
        first_intermission_ms: 10_000.0,
        intermission_ms: 15_000.0,
        spawn_interval_ms: 900.0,
    },
    waves: ZombotsWavesTuning {
        base_count: 6.0,
        growth_per_wave: 2.0,
        player_count_multiplier: [1.0, 1.6, 2.2, 2.8],
        max_alive: 14,
        step_every_waves: 2.0,
    },
    zombie: ZombotsZombieTuning {
        base_health: 70.0,
        health_per_step: 35.0,
        base_speed_scale: 0.45,
        speed_scale_per_step: 0.08,
        max_speed_scale: 0.85,
        base_melee_damage: 10.0,
        melee_damage_per_step: 6.0,
        melee_range: 0.7,
        mini_every: 10,
        mini_model_scale: 0.75,
        mini_speed_multiplier: 2.0,
        grandpa_every: 7,
        grandpa_speed_multiplier: 0.5,
        grandpa_health_multiplier: 1.5,
        tall_every: 17,
        tall_height_scale: 1.25,
        tall_walk_speed_multiplier: 0.85,
        tall_sprint_speed_multiplier: 2.5,
        tall_cycle_ms: 7_500.0,
        tall_sprint_duration_ms: 2_000.0,
        tall_pause_duration_ms: 750.0,
    },
    points: ZombotsPointsTuning {
        start: 100,
        hit: 5,
        head_hit: 10,
        kill: 50,
        wave_survived: 250,
    },
    revive: ZombotsReviveTuning {
        presses: 20,
        cost_per_press: 10,
        reach: 2.0,
        health_fraction: 0.5,
    },
    doors: ZombotsDoorsTuning { charge_size: 1000 },
    racks: ZombotsRacksTuning {
        reach: 2.5,
        gun_cost_per_mag: 20,
        power_cost: 300,
        distractor_base_cost: 2000,
        distractor_cost_step: 500,
        distractor_duration_ms: 60_000.0,
    },
    stuck: ZombotsStuckTuning {
        progress_radius: 2.0,
        relocate_after_ms: 15_000.0,
        max_relocates: 2,
        kill_after_ms: 45_000.0,
        max_lifetime_ms: 240_000.0,
        lure_hold_radius: 4.5,
        relocate_clear_radius: 1.5,
    },
};

/// Humans required to press Let's Go. Local dev may start with one.
pub const ZOMBOTS_PARTY_MIN_PLAYERS: i32 = 2;

pub const ZOMBOTS_MODE_ID: &str = "zombots";

/// Sim switches a zombots match turns on. Shots do not gain a friendly-fire exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZombotsSimRules {
    pub armed_weapons: bool,
    pub downed_state: bool,
}

pub const ZOMBOTS_SIM_RULES: ZombotsSimRules = ZombotsSimRules {
    armed_weapons: true,
    downed_state: true,
};

/// `dev_solo` is localhost only. Production always uses the party minimum.
#[inline]
pub const fn zombots_start_min_players(dev_solo: bool) -> i32 {
    if dev_solo {
        1
    } else {
        ZOMBOTS_PARTY_MIN_PLAYERS
    }
}
