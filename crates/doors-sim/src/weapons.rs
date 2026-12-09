//! Weapon definitions, falloff, shell reload, and aim spread tables
//! matching `server-community/shared/sim/weapons.ts`.

pub const WEAPON_PISTOL: u8 = 0;
pub const WEAPON_RIFLE: u8 = 1;
pub const WEAPON_SHOTGUN: u8 = 2;
pub const WEAPON_ORDER: [u8; 3] = [WEAPON_PISTOL, WEAPON_RIFLE, WEAPON_SHOTGUN];

pub const WEAPON_SWITCH_MS: u32 = 550;
pub const HAWKEYES_PELLET_CONE_SCALE: f64 = 0.5;
pub const RAPID_FIRE_BONUS_SHELLS: u32 = 5;
pub const AIM_SPREAD_CROSSHAIR_REF_DEG: f64 = 1.15;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponFalloff {
    pub full_damage_range: f64,
    pub min_damage_range: f64,
    pub min_mult: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponMelee {
    pub base_damage: f64,
    pub range: f64,
    pub cooldown_ms: u32,
    pub swing_ms: u32,
    pub hit_moment_t: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellReload {
    pub start_ms: u32,
    pub per_shell_ms: u32,
    pub pump_ms: u32,
    pub spare_shells: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeaponDef {
    pub id: u8,
    pub name: &'static str,
    pub body_damage: f64,
    pub head_damage: f64,
    pub fire_cooldown_ms: u32,
    pub max_range: f64,
    pub mag_size: u32,
    pub total_clips: u32,
    pub reload_ms: u32,
    pub move_speed_mult: f64,
    pub falloff: Option<WeaponFalloff>,
    pub pellets: u32,
    pub pellet_spread_deg: f64,
    pub shell_reload: Option<ShellReload>,
    pub melee: Option<WeaponMelee>,
}

pub const PISTOL: WeaponDef = WeaponDef {
    id: WEAPON_PISTOL,
    name: "Pistol",
    body_damage: 12.0,
    head_damage: 25.0,
    fire_cooldown_ms: 75,
    max_range: 500.0,
    mag_size: 12,
    total_clips: 3,
    reload_ms: 1200,
    move_speed_mult: 1.0,
    falloff: Some(WeaponFalloff {
        full_damage_range: 25.0,
        min_damage_range: 50.0,
        min_mult: 0.45,
    }),
    pellets: 1,
    pellet_spread_deg: 0.0,
    shell_reload: None,
    melee: Some(WeaponMelee {
        base_damage: 50.0,
        range: 2.4,
        cooldown_ms: 700,
        swing_ms: 450,
        hit_moment_t: 0.45,
    }),
};

pub const RIFLE: WeaponDef = WeaponDef {
    id: WEAPON_RIFLE,
    name: "Rifle",
    body_damage: 90.0,
    head_damage: 150.0,
    fire_cooldown_ms: 750,
    max_range: 1000.0,
    mag_size: 3,
    total_clips: 3,
    reload_ms: 2400,
    move_speed_mult: 0.80,
    falloff: None,
    pellets: 1,
    pellet_spread_deg: 0.0,
    shell_reload: None,
    melee: None,
};

pub const SHOTGUN: WeaponDef = WeaponDef {
    id: WEAPON_SHOTGUN,
    name: "Shotgun",
    body_damage: 20.0,
    head_damage: 22.0,
    fire_cooldown_ms: 850,
    max_range: 500.0,
    mag_size: 7,
    total_clips: 3,
    reload_ms: 2950,
    move_speed_mult: 0.92,
    falloff: Some(WeaponFalloff {
        full_damage_range: 8.0,
        min_damage_range: 50.0,
        min_mult: 0.25,
    }),
    pellets: 7,
    pellet_spread_deg: 7.0,
    shell_reload: Some(ShellReload {
        start_ms: 300,
        per_shell_ms: 450,
        pump_ms: 400,
        spare_shells: 14,
    }),
    melee: Some(WeaponMelee {
        base_damage: 55.0,
        range: 2.6,
        cooldown_ms: 800,
        swing_ms: 500,
        hit_moment_t: 0.5,
    }),
};

#[inline]
pub const fn get_weapon(id: u8) -> &'static WeaponDef {
    match id {
        WEAPON_RIFLE => &RIFLE,
        WEAPON_SHOTGUN => &SHOTGUN,
        _ => &PISTOL,
    }
}

#[inline]
pub const fn is_weapon_id(id: u8) -> bool {
    id <= WEAPON_SHOTGUN
}

#[inline]
pub const fn spare_clips_for_weapon(id: u8) -> u32 {
    let w = get_weapon(id);
    if let Some(shell) = w.shell_reload {
        shell.spare_shells
    } else {
        w.total_clips.saturating_sub(1)
    }
}

pub fn damage_falloff_mult(weapon: &WeaponDef, distance: f64) -> f64 {
    let Some(f) = weapon.falloff else {
        return 1.0;
    };
    let floor_mult = f.min_mult.clamp(0.0, 1.0);
    if distance.is_nan() || distance <= f.full_damage_range {
        return 1.0;
    }
    if distance >= f.min_damage_range {
        return floor_mult;
    }
    let span = f.min_damage_range - f.full_damage_range;
    if span <= 0.0 {
        return floor_mult;
    }
    let t = (distance - f.full_damage_range) / span;
    1.0 + (floor_mult - 1.0) * t
}

#[inline]
pub fn shot_base_damage(weapon: &WeaponDef, head: bool, distance: f64) -> f64 {
    let base = if head {
        weapon.head_damage
    } else {
        weapon.body_damage
    };
    base * damage_falloff_mult(weapon, distance)
}

#[inline]
pub fn clamp_hit_damage(damage: f64) -> f64 {
    if damage.is_finite() {
        damage.max(1.0)
    } else {
        1.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AimSpreadStance {
    Still,
    Walk,
    Sprint,
    Air,
}

#[inline]
pub const fn aim_spread_deg_for_weapon(weapon_id: u8, stance: AimSpreadStance) -> f64 {
    match (weapon_id, stance) {
        (WEAPON_RIFLE, AimSpreadStance::Still) => 0.0,
        (WEAPON_RIFLE, AimSpreadStance::Walk) => 1.15,
        (WEAPON_RIFLE, AimSpreadStance::Sprint) => 2.0,
        (WEAPON_RIFLE, AimSpreadStance::Air) => 3.2,
        (WEAPON_SHOTGUN, AimSpreadStance::Still) => 1.2,
        (WEAPON_SHOTGUN, AimSpreadStance::Walk) => 1.6,
        (WEAPON_SHOTGUN, AimSpreadStance::Sprint) => 2.2,
        (WEAPON_SHOTGUN, AimSpreadStance::Air) => 2.8,
        (_, AimSpreadStance::Still) => 1.0,
        (_, AimSpreadStance::Walk) => 1.4,
        (_, AimSpreadStance::Sprint) => 1.7,
        (_, AimSpreadStance::Air) => 2.1,
    }
}
