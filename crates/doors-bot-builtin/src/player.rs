//! Port of `runtime/player.ts` + `players/Player.ts`: a plain runtime view over
//! a wire snapshot.

use doors_bot_protocol::{
    BodyKind, BotTeam, GlitchVisibility, MoveYaw, PlayerSnapshot, SkillSnapshot,
    WeaponInventorySnapshot,
};
use doors_math::yaw_from_world_direction;
use doors_sim::weapons::{WeaponDef, get_weapon};

#[derive(Debug, Clone)]
pub struct Player {
    pub id: String,
    pub team: BotTeam,
    pub alive: bool,
    pub health: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub crouch: bool,
    pub on_ground: bool,
    pub spawned_at_tick: u32,
    pub sprint_stamina: f64,
    pub velocity_x: f64,
    pub velocity_y: f64,
    pub velocity_z: f64,
    /// `null` (absent / wire null) ⇒ `None`.
    pub move_yaw: Option<f64>,
    pub last_shot_at_tick: f64,
    pub is_agent: bool,
    pub is_bot: bool,
    pub match_player: bool,
    /// `inactive` ⇒ `GlitchVisibility::None`.
    pub glitch_state: GlitchVisibility,
    pub weapon_id: u16,
    pub weapon: &'static WeaponDef,
    pub ammo_in_mag: i32,
    pub spare_clips: i32,
    pub reloading: bool,
    pub weapons: Vec<WeaponInventorySnapshot>,
    pub skills: Vec<SkillSnapshot>,
    pub unlimited_ammo: bool,
    pub is_downed: bool,
}

impl Player {
    pub fn from_snapshot(source: &PlayerSnapshot) -> Self {
        let weapon_id = source.weapon.id;
        Self {
            id: source.id.clone(),
            team: source.team,
            alive: source.alive,
            health: source.health,
            x: source.x,
            y: source.y,
            z: source.z,
            yaw: source.yaw,
            pitch: source.pitch,
            crouch: source.crouch,
            on_ground: source.on_ground,
            spawned_at_tick: source.spawned_at_tick,
            sprint_stamina: source.sprint_stamina.unwrap_or(0.0),
            velocity_x: source.velocity_x,
            velocity_y: source.velocity_y,
            velocity_z: source.velocity_z,
            move_yaw: match source.move_yaw {
                MoveYaw::Value(v) => Some(v),
                MoveYaw::Absent | MoveYaw::Null => None,
            },
            last_shot_at_tick: source.weapon.last_shot_tick,
            is_agent: source.kind == BodyKind::Agent,
            is_bot: source.kind != BodyKind::Human,
            match_player: source.match_player == Some(true),
            glitch_state: source.glitch_state.unwrap_or(GlitchVisibility::None),
            weapon_id,
            weapon: get_weapon(u8::try_from(weapon_id).unwrap_or(0)),
            ammo_in_mag: source.weapon.ammo_in_magazine,
            spare_clips: source.weapon.spare_clips,
            reloading: source.weapon.reloading,
            weapons: source.weapons.clone().unwrap_or_default(),
            skills: source.skills.clone(),
            unlimited_ammo: source.unlimited_ammo == Some(true),
            is_downed: false,
        }
    }
}

/// `playerMoveYawForFov`.
pub fn player_move_yaw_for_fov(player: &Player) -> Option<f64> {
    if let Some(authored) = player.move_yaw
        && authored.is_finite()
    {
        return Some(authored);
    }
    let vx = player.velocity_x;
    let vz = player.velocity_z;
    if vx * vx + vz * vz <= 0.0004 {
        return None;
    }
    Some(yaw_from_world_direction(vx, vz))
}

pub fn player_ammo_in_mag_for(player: &Player, weapon_id: u16) -> i32 {
    for weapon in &player.weapons {
        if weapon.id == weapon_id {
            return weapon.ammo_in_magazine;
        }
    }
    if weapon_id == player.weapon_id {
        player.ammo_in_mag
    } else {
        0
    }
}

pub fn player_spare_clips_for(player: &Player, weapon_id: u16) -> i32 {
    for weapon in &player.weapons {
        if weapon.id == weapon_id {
            return weapon.spare_clips;
        }
    }
    if weapon_id == player.weapon_id {
        player.spare_clips
    } else {
        0
    }
}

pub fn player_can_activate_ability(player: &Player, skill: &str) -> bool {
    for item in &player.skills {
        if item.id == skill {
            return item.equipped && item.can_activate == Some(true);
        }
    }
    false
}

pub fn player_is_ability_active(player: &Player, skill: &str, tick: f64) -> bool {
    for item in &player.skills {
        if item.id == skill {
            return item.active_until_tick.is_some_and(|until| f64::from(until) > tick);
        }
    }
    false
}
