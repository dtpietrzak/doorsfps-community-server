//! Combat half of `server-community/shared/sim/skills.ts` and `abilities.ts`.
//! Coin costs, blurbs, glyphs, and the shop tree stay out of the sim.

use crate::constants::TICK_HZ;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum SkillId {
    Quick = 0,
    Glitch = 1,
    Rewind = 2,
    Teleport = 3,
    SelfHeal = 4,
    TeamHeal = 5,
    Leech = 6,
    ForceField = 7,
    Bullets = 8,
    Hawkeyes = 9,
    RapidFire = 10,
    OneShot = 11,
}

impl SkillId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Glitch => "glitch",
            Self::Rewind => "rewind",
            Self::Teleport => "teleport",
            Self::SelfHeal => "selfHeal",
            Self::TeamHeal => "teamHeal",
            Self::Leech => "leech",
            Self::ForceField => "forceField",
            Self::Bullets => "bullets",
            Self::Hawkeyes => "hawkeyes",
            Self::RapidFire => "rapidFire",
            Self::OneShot => "oneShot",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "quick" => Some(Self::Quick),
            "glitch" => Some(Self::Glitch),
            "rewind" => Some(Self::Rewind),
            "teleport" => Some(Self::Teleport),
            "selfHeal" => Some(Self::SelfHeal),
            "teamHeal" => Some(Self::TeamHeal),
            "leech" => Some(Self::Leech),
            "forceField" => Some(Self::ForceField),
            "bullets" => Some(Self::Bullets),
            "hawkeyes" => Some(Self::Hawkeyes),
            "rapidFire" => Some(Self::RapidFire),
            "oneShot" => Some(Self::OneShot),
            _ => None,
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        self as u8 as usize
    }

    /// Passives never activate. Leech is the only passive.
    #[inline]
    pub const fn is_activatable(self) -> bool {
        !matches!(self, Self::Leech)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillKind {
    Timed,
    Instant,
    Passive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlitchSnap {
    Hidden,
    Revealed,
}

pub const SKILL_COUNT: usize = 12;

/// Category chain order. Matches `SKILL_ORDER` and the `SkillId` discriminants.
pub const SKILL_ORDER: [SkillId; SKILL_COUNT] = [
    SkillId::Quick,
    SkillId::Glitch,
    SkillId::Rewind,
    SkillId::Teleport,
    SkillId::SelfHeal,
    SkillId::TeamHeal,
    SkillId::Leech,
    SkillId::ForceField,
    SkillId::Bullets,
    SkillId::Hawkeyes,
    SkillId::RapidFire,
    SkillId::OneShot,
];

/// `SKILL_ORDER` minus passive Leech. Checkpoint `abilitySpent` uses these ids.
pub const ACTIVATABLE_SKILLS: [SkillId; 11] = [
    SkillId::Quick,
    SkillId::Glitch,
    SkillId::Rewind,
    SkillId::Teleport,
    SkillId::SelfHeal,
    SkillId::TeamHeal,
    SkillId::ForceField,
    SkillId::Bullets,
    SkillId::Hawkeyes,
    SkillId::RapidFire,
    SkillId::OneShot,
];

/// Every shipped skill has a match effect. `abilities.ts` `LIVE_ABILITY_SKILL_IDS`.
pub fn is_live_ability_skill(skill: SkillId) -> bool {
    let _ = skill;
    true
}

pub const SKILL_LOADOUT_SLOTS: usize = 4;

/// Instant activate lock. `INSTANT_SKILL_LOCK_S`.
pub const INSTANT_SKILL_LOCK_S: f64 = 1.0;
/// Instant VFX flash. Charge is already spent; expiry must not spend again.
pub const INSTANT_SKILL_FLASH_TICKS: u32 = 6;
/// Default global-lock length (`ABILITY_MAX_DURATION_S`, Quick III). Timed skills
/// lock for their own window instead of this constant.
pub const ABILITY_GLOBAL_LOCK_S: f64 = 2.5;
/// Post-use bar reverse-fill. `abilities.ts` uses 1s, not a 12s stub.
pub const ABILITY_BAR_REGEN_S: f64 = 1.0;
/// Door-capture charge restore.
pub const ABILITY_DOOR_REGEN_S: f64 = 1.0;
/// Enemy-door reveal radius while Glitch is active. Tier values are durations.
pub const GLITCH_DOOR_FORCE_VISIBLE_U: f64 = 5.0;

struct SkillRow {
    kind: SkillKind,
    /// Tier I..max. `null` ownership uses the last entry.
    values: &'static [f64],
    min_levels: &'static [u8],
    requires: Option<SkillId>,
}

const ROWS: [SkillRow; SKILL_COUNT] = [
    SkillRow {
        kind: SkillKind::Timed,
        values: &[1.5, 2.0, 2.5],
        min_levels: &[2, 6, 10],
        requires: None,
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[2.0, 3.0, 4.0],
        min_levels: &[5, 8, 12],
        requires: Some(SkillId::Quick),
    },
    SkillRow {
        kind: SkillKind::Instant,
        values: &[1.5, 2.25, 3.0],
        min_levels: &[9, 13, 16],
        requires: Some(SkillId::Glitch),
    },
    SkillRow {
        kind: SkillKind::Instant,
        values: &[3.0, 5.0, 7.0],
        min_levels: &[15, 17, 19],
        requires: Some(SkillId::Rewind),
    },
    SkillRow {
        kind: SkillKind::Instant,
        values: &[15.0, 25.0],
        min_levels: &[3, 11],
        requires: None,
    },
    SkillRow {
        kind: SkillKind::Instant,
        values: &[15.0, 25.0],
        min_levels: &[7, 17],
        requires: Some(SkillId::SelfHeal),
    },
    SkillRow {
        kind: SkillKind::Passive,
        values: &[0.1, 0.15],
        min_levels: &[14, 19],
        requires: Some(SkillId::TeamHeal),
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[1.5, 3.0],
        min_levels: &[18, 20],
        requires: Some(SkillId::Leech),
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[3.0, 5.0, 7.0],
        min_levels: &[4, 6, 10],
        requires: None,
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[3.0, 4.0, 5.0],
        min_levels: &[5, 8, 12],
        requires: Some(SkillId::Bullets),
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[3.0, 5.0, 7.0],
        min_levels: &[9, 13, 16],
        requires: Some(SkillId::Hawkeyes),
    },
    SkillRow {
        kind: SkillKind::Timed,
        values: &[2.0, 3.0, 4.0],
        min_levels: &[15, 17, 19],
        requires: Some(SkillId::RapidFire),
    },
];

#[inline]
fn row(skill: SkillId) -> &'static SkillRow {
    &ROWS[skill.index()]
}

#[inline]
pub fn skill_kind(skill: SkillId) -> SkillKind {
    row(skill).kind
}

#[inline]
pub fn skill_max_tier(skill: SkillId) -> u8 {
    row(skill).values.len() as u8
}

/// `Math.ceil(seconds * hz)`. Non-positive or non-finite seconds are 0.
pub fn seconds_to_ticks(seconds: f64) -> u32 {
    if !(seconds.is_finite() && seconds > 0.0) {
        return 0;
    }
    let ticks = (seconds * f64::from(TICK_HZ)).ceil();
    if ticks <= 0.0 {
        0
    } else if ticks >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        ticks as u32
    }
}

#[inline]
pub fn instant_skill_lock_ticks() -> u32 {
    seconds_to_ticks(INSTANT_SKILL_LOCK_S)
}

#[inline]
pub fn ability_bar_regen_ticks() -> u32 {
    seconds_to_ticks(ABILITY_BAR_REGEN_S)
}

#[inline]
pub fn ability_door_regen_ticks() -> u32 {
    seconds_to_ticks(ABILITY_DOOR_REGEN_S)
}

/// Tier 1 is the skill id. Higher tiers are `quick2`, `selfHeal2`, …
pub fn skill_product_id(skill: SkillId, tier: u8) -> String {
    if tier <= 1 {
        skill.as_str().to_owned()
    } else {
        format!("{}{tier}", skill.as_str())
    }
}

pub fn parse_skill_product(id: &str) -> Option<(SkillId, u8)> {
    if let Some(skill) = SkillId::parse(id) {
        return Some((skill, 1));
    }
    let (prefix, tier) = if let Some(rest) = id.strip_suffix('3') {
        (rest, 3u8)
    } else {
        (id.strip_suffix('2')?, 2u8)
    };
    let skill = SkillId::parse(prefix)?;
    if tier == 0 || tier > skill_max_tier(skill) {
        return None;
    }
    Some((skill, tier))
}

/// Highest owned tier, or 0. `None` ownership is not "unowned" — callers treat
/// that as unrestricted before asking for a tier.
pub fn highest_owned_skill_tier(skill: SkillId, owned: &[String]) -> u8 {
    let mut max = 0u8;
    for id in owned {
        let Some((family, tier)) = parse_skill_product(id) else {
            continue;
        };
        if family == skill && tier > max {
            max = tier;
        }
    }
    max
}

/// `null` / omitted owned → unrestricted. Empty → guest, nothing owned.
pub fn owns_skill(skill: SkillId, owned: Option<&[String]>) -> bool {
    match owned {
        None => true,
        Some(list) => highest_owned_skill_tier(skill, list) > 0,
    }
}

/// `null` loadout → unrestricted equip. Otherwise the skill id must occupy a slot.
pub fn is_skill_equipped(skill: SkillId, loadout: Option<&[Option<String>]>) -> bool {
    match loadout {
        None => true,
        Some(slots) => slots
            .iter()
            .any(|slot| slot.as_deref() == Some(skill.as_str())),
    }
}

fn tier_value(skill: SkillId, tier: u8) -> f64 {
    let values = row(skill).values;
    let idx = usize::from(tier.saturating_sub(1)).min(values.len().saturating_sub(1));
    values[idx]
}

/// Product `value` for the highest owned tier.
/// `None` → max tier. Empty or unowned → 0.
pub fn skill_value_for_owned(skill: SkillId, owned: Option<&[String]>) -> f64 {
    let values = row(skill).values;
    if values.is_empty() {
        return 0.0;
    }
    match owned {
        None => values[values.len() - 1],
        Some(list) => {
            let tier = highest_owned_skill_tier(skill, list);
            if tier == 0 {
                0.0
            } else {
                tier_value(skill, tier)
            }
        }
    }
}

/// Timed-skill window in seconds. Instants and passives are 0.
pub fn timed_skill_duration_s_for_owned(skill: SkillId, owned: Option<&[String]>) -> f64 {
    if skill_kind(skill) != SkillKind::Timed {
        return 0.0;
    }
    skill_value_for_owned(skill, owned)
}

pub fn timed_skill_duration_ticks(skill: SkillId, owned: Option<&[String]>) -> u32 {
    seconds_to_ticks(timed_skill_duration_s_for_owned(skill, owned))
}

/// Known products only, in catalog order.
pub fn normalize_owned_products(raw: &[String]) -> Vec<String> {
    let mut have = [[false; 3]; SKILL_COUNT];
    for id in raw {
        let Some((skill, tier)) = parse_skill_product(id) else {
            continue;
        };
        let slot = usize::from(tier - 1);
        if slot < 3 {
            have[skill.index()][slot] = true;
        }
    }
    let mut out = Vec::new();
    for skill in SKILL_ORDER {
        for tier in 1..=skill_max_tier(skill) {
            if have[skill.index()][usize::from(tier - 1)] {
                out.push(skill_product_id(skill, tier));
            }
        }
    }
    out
}

pub fn normalize_skill_loadout(
    raw: &[Option<String>],
    owned: Option<&[String]>,
) -> Vec<Option<String>> {
    let mut out = vec![None; SKILL_LOADOUT_SLOTS];
    let mut seen = [false; SKILL_COUNT];
    for (i, item) in raw.iter().take(SKILL_LOADOUT_SLOTS).enumerate() {
        let Some(text) = item.as_deref() else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let Some(skill) = SkillId::parse(text) else {
            continue;
        };
        if seen[skill.index()] || !owns_skill(skill, owned) {
            continue;
        }
        out[i] = Some(skill.as_str().to_owned());
        seen[skill.index()] = true;
    }
    out
}

/// First owned skills in tree order, packed into the leading slots.
pub fn default_skill_loadout(owned: Option<&[String]>) -> Vec<Option<String>> {
    let mut out = vec![None; SKILL_LOADOUT_SLOTS];
    let mut i = 0;
    for skill in SKILL_ORDER {
        if !owns_skill(skill, owned) {
            continue;
        }
        out[i] = Some(skill.as_str().to_owned());
        i += 1;
        if i >= SKILL_LOADOUT_SLOTS {
            break;
        }
    }
    out
}

fn can_unlock_product(id: &str, level: i32, owned: &[String]) -> bool {
    let Some((skill, tier)) = parse_skill_product(id) else {
        return false;
    };
    let levels = row(skill).min_levels;
    let need = i32::from(levels[usize::from(tier - 1)]);
    if level < need {
        return false;
    }
    if highest_owned_skill_tier(skill, owned) >= tier && owned.iter().any(|p| p == id) {
        return false;
    }
    if tier > 1
        && !owned
            .iter()
            .any(|p| p == &skill_product_id(skill, tier - 1))
    {
        return false;
    }
    if let Some(prev) = row(skill).requires
        && !owns_skill(prev, Some(owned))
    {
        return false;
    }
    true
}

/// Products legal at `level` when walking the tree in order.
pub fn owned_skills_for_level(level: i32) -> Vec<String> {
    let level = level.max(1);
    let mut owned = Vec::new();
    for skill in SKILL_ORDER {
        for tier in 1..=skill_max_tier(skill) {
            let id = skill_product_id(skill, tier);
            if can_unlock_product(&id, level, &owned) {
                owned.push(id);
            }
        }
    }
    owned
}

pub fn dist_point_to_segment_2d(px: f64, pz: f64, ax: f64, az: f64, bx: f64, bz: f64) -> f64 {
    let abx = bx - ax;
    let abz = bz - az;
    let ab2 = abx * abx + abz * abz;
    if ab2 < 1e-12 {
        let ex = px - ax;
        let ez = pz - az;
        return (ex * ex + ez * ez).sqrt();
    }
    let mut t = ((px - ax) * abx + (pz - az) * abz) / ab2;
    t = t.clamp(0.0, 1.0);
    let fx = px - (ax + abx * t);
    let fz = pz - (az + abz * t);
    (fx * fx + fz * fz).sqrt()
}

pub fn is_glitch_forced_visible(px: f64, pz: f64, ax: f64, az: f64, bx: f64, bz: f64) -> bool {
    dist_point_to_segment_2d(px, pz, ax, az, bx, bz) <= GLITCH_DOOR_FORCE_VISIBLE_U
}
