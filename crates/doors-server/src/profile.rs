//! Join-token look, skills, and progression, ported from TS `authority/rankedAuth.ts`
//! (`verifyRankedJoinToken`), `shared/sim/game.ts` (`normalizePlayerEquipment`),
//! `runtime/joinAuth.ts` (`profileFromClaims` / `applyReclaimProfile`), and
//! `Player.setEquipment` / `setOwnedAbilities` / `setSkillLoadout` / `setProgression`.

use doors_sim::{Player, PlayerEquipment, Team, normalize_owned_products, normalize_skill_loadout};
use serde_json::{Map, Value};

pub const HEAD_TYPE_COUNT: u8 = 25;
pub const VISOR_TYPE_COUNT: u8 = 9;
pub const SHOULDER_TYPE_COUNT: u8 = 9;
pub const BODY_TYPE_COUNT: u8 = 19;
pub const LEG_TYPE_COUNT: u8 = 12;
pub const PISTOL_TYPE_COUNT: u8 = 5;
pub const RIFLE_TYPE_COUNT: u8 = 5;
pub const SHOTGUN_TYPE_COUNT: u8 = 5;
pub const SCOPE_TYPE_COUNT: u8 = 5;
pub const CROSSHAIR_TYPE_COUNT: u8 = 5;

const EQUIPMENT_HUE_MIN: f64 = -2.0;
const EQUIPMENT_HUE_MAX: f64 = 2.0;
/// `EQUIPMENT_HUE_STEPS`, in TS order (ties keep the earlier step).
const EQUIPMENT_HUE_STEPS: [f64; 9] = [-1.0, -0.5, 0.0, 0.5, 1.0, -2.0, -1.5, 1.5, 2.0];
pub const EQUIPMENT_COLOR_DEFAULT: i32 = -1;
const CROSSHAIR_OPACITY_MIN: i32 = 10;

/// `MMS_RANKS` ids (`shared/progression/mmsRanks.ts`).
pub const MMS_RANK_IDS: [&str; 10] = [
    "scrap",
    "iron",
    "steel",
    "alloy",
    "titanium",
    "vanguard",
    "sentinel",
    "elite",
    "overlord",
    "singularity",
];

/// What a join token sets on the player. `None` progression fields leave the
/// player's value alone (TS `setProgression(undefined)`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JoinProfile {
    pub equipment: PlayerEquipment,
    /// Owned skill product ids (`ownedAbilities` claim).
    /// - `None`: unrestricted (only for `--dev` / community joins without an official token).
    /// - `Some([])`: official token omitting `ownedAbilities` (guest; owns no abilities).
    /// - `Some(ids)`: normalized owned skill products.
    pub owned_abilities: Option<Vec<String>>,
    /// Persisted Ability 1–4 bar (`skillLoadout` claim). `None` when absent or not an array.
    pub skill_loadout: Option<Vec<Option<String>>>,
    pub xp: Option<u32>,
    pub mms_rank_id: Option<String>,
    pub founder_badge: Option<bool>,
    /// Raid token fields. Empty on a community join: the room then uses
    /// crossroads, team A, a party of 2, and no solo unlock.
    pub raid_team: Option<Team>,
    pub raid_id: Option<String>,
    pub party_size: Option<u32>,
    pub solo_raid: bool,
    pub party_id: Option<String>,
    /// Open placement reservation id (`assignmentId` claim).
    pub assignment_id: Option<String>,
    /// Admission token `jti` for reservation ack correlation.
    pub jti: Option<String>,
    /// Token `exp` (epoch seconds) when `jti` is set. The room keeps a seat-ack
    /// record per `jti` until then.
    pub admission_exp: Option<u64>,
    /// True when the join claim marked this actor synthetic (or `itest_` sub).
    pub synthetic: bool,
}

fn num(o: &Map<String, Value>, key: &str) -> Option<f64> {
    o.get(key).and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// TS `clampVariant`.
fn clamp_variant(raw: Option<f64>, count: u8, fallback: u8) -> u8 {
    raw.map_or(fallback, |n| {
        n.floor().clamp(0.0, f64::from(count - 1)) as u8
    })
}

/// TS `snapEquipmentHue`.
pub fn snap_equipment_hue(raw: f64) -> f64 {
    if !raw.is_finite() {
        return 0.0;
    }
    let clamped = raw.clamp(EQUIPMENT_HUE_MIN, EQUIPMENT_HUE_MAX);
    let mut best = EQUIPMENT_HUE_STEPS[2];
    let mut best_dist = f64::INFINITY;
    for step in EQUIPMENT_HUE_STEPS {
        let d = (clamped - step).abs();
        if d < best_dist {
            best_dist = d;
            best = step;
        }
    }
    best
}

/// TS `normalizeCrosshairColor` (`unpackCrosshairColor` + `packCrosshairColor`).
pub fn normalize_crosshair_color(raw: Option<&Value>) -> i32 {
    let Some(n) = raw.and_then(Value::as_f64) else {
        return EQUIPMENT_COLOR_DEFAULT;
    };
    if !n.is_finite() || n.fract() != 0.0 || n < 0.0 {
        return EQUIPMENT_COLOR_DEFAULT;
    }
    // JS bitwise ops apply ToInt32.
    let packed = (n as i64) as u32 as i32;
    let hue = packed & 0x1ff;
    let brightness = (packed >> 9) & 0x7f;
    let opacity = (packed >> 16) & 0x7f;
    if hue > 359 || brightness > 100 || !(CROSSHAIR_OPACITY_MIN..=100).contains(&opacity) {
        return EQUIPMENT_COLOR_DEFAULT;
    }
    hue | (brightness << 9) | (opacity << 16)
}

/// TS `normalizeNameHue` (`Math.round(clamped * 100) / 100`).
pub fn normalize_name_hue(raw: Option<f64>) -> f64 {
    raw.map_or(0.0, |n| {
        let c = n.clamp(EQUIPMENT_HUE_MIN, EQUIPMENT_HUE_MAX);
        (c * 100.0 + 0.5).floor() / 100.0
    })
}

/// TS `normalizePlayerEquipment` over the canonical join-claim keys.
pub fn normalize_equipment(o: &Map<String, Value>) -> PlayerEquipment {
    let d = PlayerEquipment::default();
    let hue = |key: &str, fallback: f64| num(o, key).map_or(fallback, snap_equipment_hue);
    PlayerEquipment {
        head: clamp_variant(num(o, "head"), HEAD_TYPE_COUNT, d.head),
        visor: clamp_variant(num(o, "visor"), VISOR_TYPE_COUNT, d.visor),
        shoulder: clamp_variant(num(o, "shoulder"), SHOULDER_TYPE_COUNT, d.shoulder),
        body: clamp_variant(num(o, "body"), BODY_TYPE_COUNT, d.body),
        leg: clamp_variant(num(o, "leg"), LEG_TYPE_COUNT, d.leg),
        hue: hue("hue", d.hue),
        gun_hue: hue("gunHue", d.gun_hue),
        bullet_hue: hue("bulletHue", d.bullet_hue),
        crosshair_color: normalize_crosshair_color(o.get("crosshairColor")),
        name_hue: normalize_name_hue(num(o, "nameHue")),
        pistol: clamp_variant(num(o, "pistol"), PISTOL_TYPE_COUNT, d.pistol),
        rifle: clamp_variant(num(o, "rifle"), RIFLE_TYPE_COUNT, d.rifle),
        shotgun: clamp_variant(num(o, "shotgun"), SHOTGUN_TYPE_COUNT, d.shotgun),
        scope: clamp_variant(num(o, "scope"), SCOPE_TYPE_COUNT, d.scope),
        crosshair: clamp_variant(num(o, "crosshair"), CROSSHAIR_TYPE_COUNT, d.crosshair),
    }
}

fn parse_owned_abilities(o: &Map<String, Value>, official: bool) -> Option<Vec<String>> {
    if let Some(Value::Array(arr)) = o.get("ownedAbilities") {
        let raw: Vec<String> = arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        return Some(normalize_owned_products(&raw));
    }
    if official { Some(Vec::new()) } else { None }
}

fn parse_skill_loadout(
    o: &Map<String, Value>,
    owned: Option<&[String]>,
) -> Option<Vec<Option<String>>> {
    let Value::Array(arr) = o.get("skillLoadout")? else {
        return None;
    };
    let raw: Vec<Option<String>> = arr.iter().map(|v| v.as_str().map(str::to_owned)).collect();
    Some(normalize_skill_loadout(&raw, owned))
}

fn profile_from_claims_inner(o: &Map<String, Value>, official: bool) -> JoinProfile {
    let owned_abilities = parse_owned_abilities(o, official);
    let skill_loadout = parse_skill_loadout(o, owned_abilities.as_deref());
    JoinProfile {
        equipment: normalize_equipment(o),
        owned_abilities,
        skill_loadout,
        xp: num(o, "xp").map(|n| n.trunc().clamp(0.0, f64::from(u32::MAX)) as u32),
        mms_rank_id: o
            .get("mmsRankId")
            .and_then(Value::as_str)
            .filter(|id| MMS_RANK_IDS.contains(id))
            .map(str::to_owned),
        // TS copies `founderBadge` only when `=== true`.
        founder_badge: (o.get("founderBadge") == Some(&Value::Bool(true))).then_some(true),
        raid_team: match o.get("team").and_then(Value::as_str) {
            Some("B") => Some(Team::B),
            Some("A") => Some(Team::A),
            _ => None,
        },
        raid_id: o
            .get("raidId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        party_size: num(o, "partySize").map(|n| n.floor().clamp(1.0, 8.0) as u32),
        solo_raid: o.get("soloRaid") == Some(&Value::Bool(true)),
        party_id: o
            .get("partyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        assignment_id: o
            .get("assignmentId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        jti: o
            .get("jti")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        admission_exp: None,
        synthetic: o.get("synthetic") == Some(&Value::Bool(true)),
    }
}

/// Look + skills + progression off verified join claims (`verifyRankedJoinToken` →
/// `profileFromClaims`). Empty claims (community guests) give defaults with
/// unrestricted abilities (`None`); use [`profile_from_join_claims`] for
/// official tokens so omitted `ownedAbilities` becomes `Some([])`.
pub fn profile_from_claims(o: &Map<String, Value>) -> JoinProfile {
    profile_from_claims_inner(o, false)
}

/// Build a full `JoinProfile` from verified `JoinClaims`, including top-level
/// `jti`, `official`, `admission_exp`, and `synthetic` fields.
pub fn profile_from_join_claims(claims: &crate::auth::JoinClaims) -> JoinProfile {
    let mut profile = profile_from_claims_inner(&claims.extra, claims.official);
    if profile.jti.is_none() {
        profile.jti = claims
            .jti
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    if profile.jti.is_some() {
        profile.admission_exp = Some(claims.exp);
    }
    profile.synthetic = profile.synthetic
        || claims.synthetic
        || crate::match_reports::is_synthetic_user_id(&claims.sub);
    profile
}

/// TS `setEquipment` + `setOwnedAbilities` + `setSkillLoadout` + `setProgression`
/// (join and reclaim).
pub fn apply_profile(p: &mut Player, profile: &JoinProfile) {
    p.equipment = profile.equipment;
    p.set_owned_abilities(profile.owned_abilities.as_deref());
    if let Some(loadout) = &profile.skill_loadout {
        p.set_skill_loadout(Some(loadout));
    }
    if let Some(xp) = profile.xp {
        p.xp = xp;
    }
    if let Some(rank) = &profile.mms_rank_id {
        p.mms_rank_id = Some(rank.clone());
    }
    if let Some(founder) = profile.founder_badge {
        p.founder_badge = founder;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn empty_claims_are_ts_default_equipment() {
        let p = profile_from_claims(&Map::new());
        assert_eq!(p.equipment, PlayerEquipment::default());
        assert_eq!(p.equipment.crosshair_color, -1);
        assert_eq!((p.xp, p.mms_rank_id, p.founder_badge), (None, None, None));
    }

    #[test]
    fn a_solo_raid_join_token_keeps_solo_raid_and_party_size() {
        let claims: crate::auth::JoinClaims = serde_json::from_value(json!({
            "sub": "user_1",
            "username": "Ada",
            "exp": 1_700_000_000u64,
            "serverId": "raid",
            "jti": "jti-1",
            "partyId": "pty_1",
            "partySize": 1,
            "raidId": "crossroads",
            "team": "A",
            "matchKind": "raid",
            "soloRaid": true
        }))
        .expect("claims");
        let profile = profile_from_join_claims(&claims);
        assert!(profile.solo_raid);
        assert_eq!(profile.party_size, Some(1));
        assert_eq!(profile.raid_id.as_deref(), Some("crossroads"));
        assert_eq!(profile.raid_team, Some(Team::A));
        assert_eq!(profile.party_id.as_deref(), Some("pty_1"));
        assert_eq!(profile.jti.as_deref(), Some("jti-1"));
    }

    #[test]
    fn equipment_clamps_snaps_and_rejects_like_ts() {
        let e = normalize_equipment(&obj(json!({
            "head": 99, "visor": -3, "body": 4.9, "leg": "7",
            "hue": 0.7, "gunHue": 0.25, "bulletHue": 9,
            "nameHue": 1.234_5,
            "crosshairColor": 120 | (50 << 9) | (80 << 16),
            "scope": 2, "crosshair": 4
        })));
        assert_eq!(e.head, 24);
        assert_eq!(e.visor, 0);
        assert_eq!(e.body, 4);
        assert_eq!(e.leg, 0, "non-number falls back");
        assert_eq!(e.hue, 0.5);
        assert_eq!(e.gun_hue, 0.0, "tie keeps the earlier step (0 before 0.5)");
        assert_eq!(e.bullet_hue, 2.0);
        assert_eq!(e.name_hue, 1.23);
        assert_eq!(e.crosshair_color, 120 | (50 << 9) | (80 << 16));
        assert_eq!((e.scope, e.crosshair), (2, 4));

        // Out-of-range opacity / non-integer -> default color.
        let bad = normalize_equipment(&obj(json!({ "crosshairColor": 5 | (50 << 9) })));
        assert_eq!(bad.crosshair_color, -1);
        let frac = normalize_equipment(&obj(json!({ "crosshairColor": 1.5 })));
        assert_eq!(frac.crosshair_color, -1);
    }

    #[test]
    fn progression_claims_follow_ts_rules() {
        let p = profile_from_claims(&obj(json!({
            "xp": 1234.9, "mmsRankId": "elite", "founderBadge": true
        })));
        assert_eq!(p.xp, Some(1234));
        assert_eq!(p.mms_rank_id.as_deref(), Some("elite"));
        assert_eq!(p.founder_badge, Some(true));
        let q = profile_from_claims(&obj(json!({
            "xp": -5, "mmsRankId": "bogus", "founderBadge": "yes"
        })));
        assert_eq!(q.xp, Some(0));
        assert_eq!(q.mms_rank_id, None);
        assert_eq!(q.founder_badge, None);
    }
}
