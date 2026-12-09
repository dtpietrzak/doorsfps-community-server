//! Port of `server-community/host/channel/protocol.ts`: the messages between
//! a match room and the process (or, in the official host, the in-process task)
//! that directs its official population.
//!
//! In TS the two ends talk JSON lines over `DOORS_HOST_CHANNEL`. In
//! the official host they talk through channels with these enums, but the line
//! codec and the sanitizers are kept so an identity is held to the same
//! rules either way ([`PoolIdentity::sanitized`]) and the TS director can
//! still be pointed at a Rust room. Community builds never create a channel.

use crate::profile::normalize_equipment;
use doors_sim::PlayerEquipment;
use serde_json::{Map, Value, json};

/// Max base64 length of `profileData`.
pub const PROFILE_DATA_MAX: usize = 65_536;
const ID_MAX: usize = 128;
const NAME_MAX: usize = 64;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// `ChurnPolicy`: roster stays within autofill center ± `band`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChurnPolicy {
    pub band: i64,
    /// Chance a human join or leave mirrors inside the band.
    pub human_mirror_chance: f64,
    pub min_delay_ms: i64,
    pub max_delay_ms: i64,
}

/// `VoteSeedPolicy`: inclusive share of pool pawns that cast a map vote.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoteSeedPolicy {
    pub min_share: f64,
    pub max_share: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdentityDropReason {
    NameTaken,
    PoolFull,
    Invalid,
}

impl IdentityDropReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NameTaken => "name-taken",
            Self::PoolFull => "pool-full",
            Self::Invalid => "invalid",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "name-taken" => Some(Self::NameTaken),
            "pool-full" => Some(Self::PoolFull),
            "invalid" => Some(Self::Invalid),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PawnRemoveReason {
    Churn,
    Eviction,
    Rebalance,
    MatchEnd,
}

impl PawnRemoveReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Churn => "churn",
            Self::Eviction => "eviction",
            Self::Rebalance => "rebalance",
            Self::MatchEnd => "match-end",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "churn" => Some(Self::Churn),
            "eviction" => Some(Self::Eviction),
            "rebalance" => Some(Self::Rebalance),
            "match-end" => Some(Self::MatchEnd),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PoolIdentitySkills {
    pub owned_abilities: Vec<String>,
    pub skill_loadout: Vec<Option<String>>,
}

/// `PoolIdentity`: one catalog identity a room may give to a fill pawn.
#[derive(Debug, Clone, PartialEq)]
pub struct PoolIdentity {
    pub id: String,
    pub name: String,
    pub account_id: Option<String>,
    pub equipment: Option<PlayerEquipment>,
    pub skills: Option<PoolIdentitySkills>,
    pub xp: Option<i64>,
    pub rank_id: Option<String>,
    pub founder_badge: bool,
    pub initial_ping_ms: Option<i64>,
    pub profile: String,
    /// Opaque base64. The room stores it and hands it to the pool brain.
    pub profile_data: Option<String>,
}

/// Director → room.
#[derive(Debug, Clone, PartialEq)]
pub enum DirectorToHost {
    SetPolicy {
        churn: Option<ChurnPolicy>,
        seed_map_votes: Option<VoteSeedPolicy>,
    },
    PutIdentities(Vec<PoolIdentity>),
    SetPing {
        pawn_id: String,
        ping_ms: f64,
    },
}

/// Room → director.
#[derive(Debug, Clone, PartialEq)]
pub enum HostToDirector {
    Hello {
        runtime_id: String,
        map: String,
        max_players: i64,
    },
    PawnTook {
        identity_id: String,
        pawn_id: String,
    },
    PawnRemoved {
        identity_id: String,
        pawn_id: String,
        reason: PawnRemoveReason,
    },
    IdentityDropped {
        identity_id: String,
        reason: IdentityDropReason,
    },
    IdentitiesAccepted {
        accepted: Vec<String>,
        dropped: Vec<(String, IdentityDropReason)>,
    },
    MapChanged {
        map: String,
    },
    MatchOver,
}

/// The room's end of an in-process director channel (the official host). The room
/// sends on an unbounded tokio sender and polls a std receiver once a tick,
/// so neither direction blocks the room thread. Dropping the room drops the
/// sender, which ends the director task.
pub struct RoomHostChannel {
    pub to_director: tokio::sync::mpsc::UnboundedSender<HostToDirector>,
    pub from_director: std::sync::mpsc::Receiver<DirectorToHost>,
}

/// `IdentityAccept`: the room's answer to a put.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IdentityAccept {
    pub accepted: Vec<String>,
    pub dropped: Vec<(String, IdentityDropReason)>,
}

// --- base64 (`btoa` / `atob`) ---------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `encodeProfileData`: standard padded base64.
pub fn encode_profile_data(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0_u32, |acc, (i, &b)| acc | (u32::from(b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `decodeProfileData`: `None` when empty, over [`PROFILE_DATA_MAX`], or not
/// forgiving-base64 (`atob` drops ASCII whitespace; padding is optional).
pub fn decode_profile_data(encoded: &str) -> Option<Vec<u8>> {
    if encoded.is_empty() || encoded.encode_utf16().count() > PROFILE_DATA_MAX {
        return None;
    }
    let mut s: Vec<u8> = encoded
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
        .collect();
    if s.len().is_multiple_of(4) {
        for _ in 0..2 {
            if s.last() == Some(&b'=') {
                s.pop();
            }
        }
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0_u32, 0);
    for &c in &s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

// --- sanitizers ---------------------------------------------------------------

/// JS `.length` (UTF-16 code units).
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// JS `.slice(0, n)` on UTF-16 code units, never splitting a scalar value.
fn js_slice(s: &str, n: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in s.chars() {
        units += ch.len_utf16();
        if units > n {
            break;
        }
        out.push(ch);
    }
    out
}

/// `finiteInt`: `Math.floor` of a finite number.
fn finite_int(v: Option<&Value>) -> Option<i64> {
    let n = v?.as_f64()?;
    n.is_finite().then(|| n.floor() as i64)
}

fn finite_number(v: Option<&Value>) -> Option<f64> {
    let n = v?.as_f64()?;
    n.is_finite().then_some(n)
}

impl ChurnPolicy {
    /// `sanitizeChurn` clamps.
    pub fn sanitized(self) -> Self {
        Self {
            band: self.band.clamp(0, 8),
            human_mirror_chance: self.human_mirror_chance.clamp(0.0, 1.0),
            min_delay_ms: self.min_delay_ms.clamp(0, DAY_MS),
            max_delay_ms: self.max_delay_ms.clamp(0, DAY_MS),
        }
    }

    fn from_json(raw: &Value) -> Option<Self> {
        let o = raw.as_object()?;
        Some(
            Self {
                band: finite_int(o.get("band"))?,
                human_mirror_chance: finite_number(o.get("humanMirrorChance"))?,
                min_delay_ms: finite_int(o.get("minDelayMs"))?,
                max_delay_ms: finite_int(o.get("maxDelayMs"))?,
            }
            .sanitized(),
        )
    }

    fn to_json(self) -> Value {
        json!({
            "band": self.band,
            "humanMirrorChance": self.human_mirror_chance,
            "minDelayMs": self.min_delay_ms,
            "maxDelayMs": self.max_delay_ms,
        })
    }
}

impl VoteSeedPolicy {
    /// `sanitizeVotes`: both shares in [0, 1], max ≥ min.
    pub fn sanitized(self) -> Self {
        let min = self.min_share.clamp(0.0, 1.0);
        Self { min_share: min, max_share: self.max_share.min(1.0).max(min) }
    }

    fn from_json(raw: &Value) -> Option<Self> {
        let o = raw.as_object()?;
        Some(
            Self {
                min_share: finite_number(o.get("minShare"))?,
                max_share: finite_number(o.get("maxShare"))?,
            }
            .sanitized(),
        )
    }

    fn to_json(self) -> Value {
        json!({ "minShare": self.min_share, "maxShare": self.max_share })
    }
}

impl PoolIdentity {
    /// `sanitizeIdentity` over an already-typed identity: trims id and name,
    /// enforces the length caps and a decodable `profileData`, trims and caps
    /// `accountId`, caps `rankId` at 32, and clamps `initialPingMs` to
    /// 0..=9999. `None` rejects the row.
    pub fn sanitized(self) -> Option<Self> {
        let id = self.id.trim().to_owned();
        let name = self.name.trim().to_owned();
        if id.is_empty() || js_len(&id) > ID_MAX || name.is_empty() || js_len(&name) > NAME_MAX {
            return None;
        }
        if self.profile.is_empty() || js_len(&self.profile) > ID_MAX {
            return None;
        }
        if let Some(data) = &self.profile_data
            && decode_profile_data(data).is_none()
        {
            return None;
        }
        let account_id = self
            .account_id
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty())
            .map(|a| js_slice(&a, ID_MAX));
        Some(Self {
            id,
            name,
            account_id,
            xp: self.xp.filter(|&xp| xp >= 0),
            rank_id: self.rank_id.filter(|r| !r.is_empty()).map(|r| js_slice(&r, 32)),
            initial_ping_ms: self.initial_ping_ms.filter(|&p| p >= 0).map(|p| p.min(9999)),
            ..self
        })
    }

    fn from_json(raw: &Value) -> Option<Self> {
        let o = raw.as_object()?;
        let id = o.get("id")?.as_str()?;
        let name = o.get("name")?.as_str()?;
        let profile = o.get("profile")?.as_str()?;
        let profile_data = match o.get("profileData") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return None,
        };
        let skills = o.get("skills").and_then(|s| {
            let s = s.as_object()?;
            let owned = s.get("ownedAbilities")?.as_array()?;
            let loadout = s.get("skillLoadout")?.as_array()?;
            Some(PoolIdentitySkills {
                owned_abilities: owned.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
                skill_loadout: loadout.iter().map(|v| v.as_str().map(str::to_owned)).collect(),
            })
        });
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            account_id: o.get("accountId").and_then(Value::as_str).map(str::to_owned),
            equipment: o.get("equipment").and_then(Value::as_object).map(normalize_equipment),
            skills,
            xp: finite_int(o.get("xp")),
            rank_id: o.get("rankId").and_then(Value::as_str).map(str::to_owned),
            founder_badge: o.get("founderBadge") == Some(&Value::Bool(true)),
            initial_ping_ms: finite_int(o.get("initialPingMs")),
            profile: profile.to_owned(),
            profile_data,
        }
        .sanitized()
    }

    fn to_json(&self) -> Value {
        let mut o = Map::new();
        o.insert("id".into(), json!(self.id));
        o.insert("name".into(), json!(self.name));
        if let Some(a) = &self.account_id {
            o.insert("accountId".into(), json!(a));
        }
        if let Some(e) = &self.equipment {
            o.insert(
                "equipment".into(),
                json!({
                    "head": e.head, "visor": e.visor, "shoulder": e.shoulder, "body": e.body,
                    "leg": e.leg, "hue": e.hue, "gunHue": e.gun_hue, "bulletHue": e.bullet_hue,
                    "crosshairColor": e.crosshair_color, "nameHue": e.name_hue, "pistol": e.pistol,
                    "rifle": e.rifle, "shotgun": e.shotgun, "scope": e.scope, "crosshair": e.crosshair,
                }),
            );
        }
        if let Some(s) = &self.skills {
            o.insert(
                "skills".into(),
                json!({ "ownedAbilities": s.owned_abilities, "skillLoadout": s.skill_loadout }),
            );
        }
        if let Some(xp) = self.xp {
            o.insert("xp".into(), json!(xp));
        }
        if let Some(r) = &self.rank_id {
            o.insert("rankId".into(), json!(r));
        }
        if self.founder_badge {
            o.insert("founderBadge".into(), json!(true));
        }
        if let Some(p) = self.initial_ping_ms {
            o.insert("initialPingMs".into(), json!(p));
        }
        o.insert("profile".into(), json!(self.profile));
        if let Some(d) = &self.profile_data {
            o.insert("profileData".into(), json!(d));
        }
        Value::Object(o)
    }
}

// --- line codec -------------------------------------------------------------

fn line(v: Value) -> String {
    let mut s = v.to_string();
    s.push('\n');
    s
}

/// `encodeHostMessage` for a director message.
pub fn encode_director_message(m: &DirectorToHost) -> String {
    line(match m {
        DirectorToHost::SetPolicy { churn, seed_map_votes } => json!({
            "type": "set-policy",
            "churn": churn.map_or(Value::Null, ChurnPolicy::to_json),
            "seedMapVotes": seed_map_votes.map_or(Value::Null, VoteSeedPolicy::to_json),
        }),
        DirectorToHost::PutIdentities(rows) => json!({
            "type": "put-identities",
            "identities": rows.iter().map(PoolIdentity::to_json).collect::<Vec<_>>(),
        }),
        DirectorToHost::SetPing { pawn_id, ping_ms } => {
            json!({ "type": "set-ping", "pawnId": pawn_id, "pingMs": ping_ms })
        }
    })
}

/// `encodeHostMessage` for a room message.
pub fn encode_host_message(m: &HostToDirector) -> String {
    let drop_rows = |d: &[(String, IdentityDropReason)]| -> Vec<Value> {
        d.iter().map(|(id, r)| json!({ "id": id, "reason": r.as_str() })).collect()
    };
    line(match m {
        HostToDirector::Hello { runtime_id, map, max_players } => {
            json!({ "type": "hello", "runtimeId": runtime_id, "map": map, "maxPlayers": max_players })
        }
        HostToDirector::PawnTook { identity_id, pawn_id } => {
            json!({ "type": "pawn-took", "identityId": identity_id, "pawnId": pawn_id })
        }
        HostToDirector::PawnRemoved { identity_id, pawn_id, reason } => json!({
            "type": "pawn-removed", "identityId": identity_id, "pawnId": pawn_id, "reason": reason.as_str(),
        }),
        HostToDirector::IdentityDropped { identity_id, reason } => {
            json!({ "type": "identity-dropped", "identityId": identity_id, "reason": reason.as_str() })
        }
        HostToDirector::IdentitiesAccepted { accepted, dropped } => {
            json!({ "type": "identities-accepted", "accepted": accepted, "dropped": drop_rows(dropped) })
        }
        HostToDirector::MapChanged { map } => json!({ "type": "map-changed", "map": map }),
        HostToDirector::MatchOver => json!({ "type": "match-over" }),
    })
}

fn parse_object(line: &str) -> Option<Map<String, Value>> {
    match serde_json::from_str::<Value>(line).ok()? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

fn str_field(o: &Map<String, Value>, k: &str) -> Option<String> {
    o.get(k)?.as_str().map(str::to_owned)
}

/// `parseDirectorMessage`. Invalid identities are dropped from a put; a
/// malformed policy knob reads as off (null).
pub fn parse_director_message(line: &str) -> Option<DirectorToHost> {
    let o = parse_object(line)?;
    match o.get("type")?.as_str()? {
        "set-policy" => {
            let churn = o.get("churn")?;
            let votes = o.get("seedMapVotes")?;
            Some(DirectorToHost::SetPolicy {
                churn: ChurnPolicy::from_json(churn),
                seed_map_votes: VoteSeedPolicy::from_json(votes),
            })
        }
        "put-identities" => {
            let rows = o.get("identities")?.as_array()?;
            Some(DirectorToHost::PutIdentities(rows.iter().filter_map(PoolIdentity::from_json).collect()))
        }
        "set-ping" => {
            let pawn_id = str_field(&o, "pawnId").filter(|p| !p.is_empty())?;
            let ping_ms = finite_number(o.get("pingMs"))?;
            Some(DirectorToHost::SetPing { pawn_id, ping_ms })
        }
        _ => None,
    }
}

/// `parseHostMessage`.
pub fn parse_host_message(line: &str) -> Option<HostToDirector> {
    let o = parse_object(line)?;
    let reason_drop = |k: &str| o.get(k).and_then(Value::as_str).and_then(IdentityDropReason::parse);
    Some(match o.get("type")?.as_str()? {
        "hello" => {
            let max_players = finite_int(o.get("maxPlayers")).filter(|&n| n >= 1)?;
            HostToDirector::Hello {
                runtime_id: str_field(&o, "runtimeId")?,
                map: str_field(&o, "map")?,
                max_players,
            }
        }
        "pawn-took" => HostToDirector::PawnTook {
            identity_id: str_field(&o, "identityId")?,
            pawn_id: str_field(&o, "pawnId")?,
        },
        "pawn-removed" => HostToDirector::PawnRemoved {
            identity_id: str_field(&o, "identityId")?,
            pawn_id: str_field(&o, "pawnId")?,
            reason: o.get("reason").and_then(Value::as_str).and_then(PawnRemoveReason::parse)?,
        },
        "identity-dropped" => HostToDirector::IdentityDropped {
            identity_id: str_field(&o, "identityId")?,
            reason: reason_drop("reason")?,
        },
        "identities-accepted" => {
            let accepted = o.get("accepted")?.as_array()?;
            let dropped = o.get("dropped")?.as_array()?;
            HostToDirector::IdentitiesAccepted {
                accepted: accepted.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
                dropped: dropped
                    .iter()
                    .filter_map(|row| {
                        let row = row.as_object()?;
                        let id = row.get("id")?.as_str()?.to_owned();
                        let reason = IdentityDropReason::parse(row.get("reason")?.as_str()?)?;
                        Some((id, reason))
                    })
                    .collect(),
            }
        }
        "map-changed" => HostToDirector::MapChanged { map: str_field(&o, "map")? },
        "match-over" => HostToDirector::MatchOver,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    //! protocol_test.ts, plus round trips for every message.
    use super::*;

    const CHURN: ChurnPolicy = ChurnPolicy {
        band: 1,
        human_mirror_chance: 0.3,
        min_delay_ms: 1_000,
        max_delay_ms: 2_000,
    };
    const VOTES: VoteSeedPolicy = VoteSeedPolicy { min_share: 0.2, max_share: 0.8 };

    fn identity(id: &str, name: &str) -> PoolIdentity {
        PoolIdentity {
            id: id.into(),
            name: name.into(),
            account_id: None,
            equipment: None,
            skills: None,
            xp: None,
            rank_id: None,
            founder_badge: false,
            initial_ping_ms: None,
            profile: "easy".into(),
            profile_data: None,
        }
    }

    #[test]
    fn policy_round_trips_and_null_turns_knobs_off() {
        let m = DirectorToHost::SetPolicy { churn: Some(CHURN), seed_map_votes: Some(VOTES) };
        assert_eq!(parse_director_message(&encode_director_message(&m)), Some(m));
        assert_eq!(
            parse_director_message(r#"{"type":"set-policy","churn":null,"seedMapVotes":null}"#),
            Some(DirectorToHost::SetPolicy { churn: None, seed_map_votes: None })
        );
        // Both keys are required.
        assert_eq!(parse_director_message(r#"{"type":"set-policy","churn":null}"#), None);
    }

    #[test]
    fn bad_lines_and_unknown_types_are_ignored() {
        assert_eq!(parse_director_message(""), None);
        assert_eq!(parse_director_message("{"), None);
        assert_eq!(parse_director_message("[]"), None);
        assert_eq!(parse_director_message(r#"{"type":"nope"}"#), None);
        assert_eq!(parse_host_message(r#"{"type":"hello"}"#), None);
        assert_eq!(parse_host_message(r#"{"type":"match-over"}"#), Some(HostToDirector::MatchOver));
    }

    #[test]
    fn put_keeps_valid_rows_and_drops_a_bad_profile_data() {
        let ok = encode_profile_data(br#"{"id":"easy"}"#);
        let line = json!({
            "type": "put-identities",
            "identities": [
                { "id": "a", "name": "Ada", "profile": "easy", "profileData": ok },
                { "id": "b", "name": "Bea", "profile": "easy", "profileData": "@@@" },
                { "id": "", "name": "Cara", "profile": "easy" },
            ],
        })
        .to_string();
        let Some(DirectorToHost::PutIdentities(rows)) = parse_director_message(&line) else {
            panic!("put did not parse");
        };
        assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["a"]);
        assert!(decode_profile_data(rows[0].profile_data.as_deref().unwrap()).is_some());
    }

    #[test]
    fn profile_data_over_the_cap_is_rejected() {
        assert_eq!(decode_profile_data(""), None);
        assert_eq!(decode_profile_data(&"a".repeat(65_537)), None);
    }

    #[test]
    fn churn_and_votes_are_clamped() {
        let line = r#"{"type":"set-policy","churn":{"band":20.7,"humanMirrorChance":3,"minDelayMs":-5,"maxDelayMs":1e12},"seedMapVotes":{"minShare":0.9,"maxShare":0.1}}"#;
        assert_eq!(
            parse_director_message(line),
            Some(DirectorToHost::SetPolicy {
                churn: Some(ChurnPolicy { band: 8, human_mirror_chance: 1.0, min_delay_ms: 0, max_delay_ms: DAY_MS }),
                seed_map_votes: Some(VoteSeedPolicy { min_share: 0.9, max_share: 0.9 }),
            })
        );
    }

    #[test]
    fn identity_fields_are_sanitized() {
        let mut raw = identity("  x  ", " Ada ");
        raw.account_id = Some("  ".into());
        raw.xp = Some(-1);
        raw.initial_ping_ms = Some(20_000);
        raw.rank_id = Some("r".repeat(40));
        let s = raw.sanitized().unwrap();
        assert_eq!((s.id.as_str(), s.name.as_str()), ("x", "Ada"));
        assert_eq!(s.account_id, None);
        assert_eq!(s.xp, None);
        assert_eq!(s.initial_ping_ms, Some(9999));
        assert_eq!(s.rank_id.unwrap().len(), 32);
        assert!(identity("a", &"n".repeat(65)).sanitized().is_none());
        let mut no_profile = identity("a", "b");
        no_profile.profile.clear();
        assert!(no_profile.sanitized().is_none());
    }

    #[test]
    fn full_identity_round_trips() {
        let mut row = identity("pool-3-1", "Ghost");
        row.account_id = Some("acct_test_01".into());
        row.equipment = Some(PlayerEquipment::default());
        row.skills = Some(PoolIdentitySkills {
            owned_abilities: vec!["quick-1".into()],
            skill_loadout: vec![Some("quick".into()), None, None, None],
        });
        row.xp = Some(12);
        row.rank_id = Some("steel".into());
        row.founder_badge = true;
        row.initial_ping_ms = Some(42);
        row.profile_data = Some(encode_profile_data(br#"{"id":"easy"}"#));
        let m = DirectorToHost::PutIdentities(vec![row]);
        assert_eq!(parse_director_message(&encode_director_message(&m)), Some(m));
    }

    #[test]
    fn host_messages_round_trip() {
        for m in [
            HostToDirector::Hello { runtime_id: "rt".into(), map: "Courtyard".into(), max_players: 8 },
            HostToDirector::PawnTook { identity_id: "i".into(), pawn_id: "p".into() },
            HostToDirector::PawnRemoved { identity_id: "i".into(), pawn_id: "p".into(), reason: PawnRemoveReason::MatchEnd },
            HostToDirector::IdentityDropped { identity_id: "i".into(), reason: IdentityDropReason::PoolFull },
            HostToDirector::IdentitiesAccepted {
                accepted: vec!["a".into()],
                dropped: vec![("b".into(), IdentityDropReason::NameTaken)],
            },
            HostToDirector::MapChanged { map: "Hourglass".into() },
            HostToDirector::MatchOver,
        ] {
            assert_eq!(parse_host_message(&encode_host_message(&m)), Some(m));
        }
        let ping = DirectorToHost::SetPing { pawn_id: "p".into(), ping_ms: 41.0 };
        assert_eq!(parse_director_message(&encode_director_message(&ping)), Some(ping));
        assert_eq!(parse_host_message(r#"{"type":"hello","runtimeId":"r","map":"m","maxPlayers":0}"#), None);
    }

    #[test]
    fn base64_round_trips() {
        for bytes in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0xff, 0x00, 0x7f]] {
            let enc = encode_profile_data(bytes);
            if bytes.is_empty() {
                assert_eq!(decode_profile_data(&enc), None);
            } else {
                assert_eq!(decode_profile_data(&enc).as_deref(), Some(bytes));
            }
        }
    }
}
