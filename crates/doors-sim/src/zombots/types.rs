//! Intents and events the wave machine returns. The rules never spawn bots.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZombotsPhase {
    Waiting,
    Intermission,
    Wave,
    Over,
}

impl ZombotsPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Intermission => "intermission",
            Self::Wave => "wave",
            Self::Over => "over",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Xz {
    pub x: f64,
    pub z: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ZombotsSpawnPoint {
    pub id: String,
    pub p: Xz,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZombotsRackWeapon {
    Pistol,
    Rifle,
    Shotgun,
}

impl ZombotsRackWeapon {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pistol => "pistol",
            Self::Rifle => "rifle",
            Self::Shotgun => "shotgun",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZombotsPointsReason {
    Hit,
    Kill,
    WaveSurvived,
    Door,
    RevivePress,
    PowerRecharge,
    GunRack,
    Distractor,
    Start,
}

impl ZombotsPointsReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Kill => "kill",
            Self::WaveSurvived => "waveSurvived",
            Self::Door => "door",
            Self::RevivePress => "revivePress",
            Self::PowerRecharge => "powerRecharge",
            Self::GunRack => "gunRack",
            Self::Distractor => "distractor",
            Self::Start => "start",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ZombotsIntent {
    WaveStart {
        wave: u32,
        zombie_count: u32,
    },
    SpawnZombie {
        wave: u32,
        spawn_id: String,
        p: Xz,
        health: f64,
        speed_scale: f64,
        model_scale: f64,
        grandpa: bool,
        tall: bool,
        melee_damage: f64,
    },
    WaveCleared {
        wave: u32,
    },
    PlayerDowned {
        player_id: String,
    },
    PlayerRevived {
        player_id: String,
        by: String,
        health: f64,
    },
    PointsChanged {
        player_id: String,
        points: i32,
        delta: i32,
        reason: ZombotsPointsReason,
    },
    DoorOpened {
        door_id: String,
        by: String,
    },
    WeaponTaken {
        player_id: String,
        rack_id: String,
        weapon: ZombotsRackWeapon,
    },
    RackRefused {
        player_id: String,
        rack_id: String,
    },
    RunOver {
        wave_reached: u32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ZombotsEvent {
    PlayerJoined {
        player_id: String,
    },
    PlayerLeft {
        player_id: String,
    },
    ZombieHit {
        by: String,
        zombie_id: String,
    },
    ZombieKilled {
        by: Option<String>,
        zombie_id: String,
    },
    ZombieSpawned {
        zombie_id: String,
        spawn_id: String,
    },
    PlayerDowned {
        player_id: String,
    },
}
