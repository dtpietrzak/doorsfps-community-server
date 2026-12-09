//! Join authentication (`OpenCommunityVerifier` + `Ed25519AuthorityVerifier`).
//!
//! Mirrors TS `server-community/runtime/joinAuth.ts`,
//! `server-community/authority/openAdmission.ts`,
//! `server-community/authority/rankedAuth.ts`, and
//! `server-community/shared/authority/authorityTokens.ts`.
//!
//! ## Scope of `jti` anti-replay stores
//!
//! In the Deno deployment each runtime is a separate OS process, so the
//! open-admission and admin-action `jti` maps are per-runtime-process. In
//! the official host, one `Ed25519AuthorityVerifier` is shared across every room on
//! the host (`RoomRegistry`). Because authority-issued `jti` values are
//! globally unique per token, host-wide deduplication is strictly stronger:
//! a token's `jti` cannot be replayed against a different slot on the same
//! host, while same-subject reconnect reclaim still works within the token TTL.

use crate::admin::{AdminActionClaims, AdminResult, admin_claims_from_payload};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const ED25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

/// Wire/handshake join rejection codes (`server-community/shared/sim/game.ts` `JoinErrors`).
pub mod join_errors {
    pub const NAME_REQUIRED: &str = "NAME_REQUIRED";
    pub const NAME_INVALID: &str = "NAME_INVALID";
    pub const NAME_NOT_ALLOWED: &str = "NAME_NOT_ALLOWED";
    pub const NAME_TAKEN: &str = "NAME_TAKEN";
    pub const SERVER_FULL: &str = "SERVER_FULL";
    pub const AUTH_REQUIRED: &str = "AUTH_REQUIRED";
    pub const AUTH_INVALID: &str = "AUTH_INVALID";
    pub const ASSIGNMENT_REQUIRED: &str = "ASSIGNMENT_REQUIRED";
    pub const ASSIGNMENT_INVALID: &str = "ASSIGNMENT_INVALID";
    pub const ADMISSION_REPLAY: &str = "ADMISSION_REPLAY";
    pub const SPECTATE_DENIED: &str = "SPECTATE_DENIED";
    pub const SERVER_DRAINING: &str = "SERVER_DRAINING";
    pub const PROTOCOL_MISMATCH: &str = "PROTOCOL_MISMATCH";
    pub const PASSWORD_REQUIRED: &str = "PASSWORD_REQUIRED";
    pub const PASSWORD_INVALID: &str = "PASSWORD_INVALID";
}

pub const PLAYER_NAME_MIN: usize = 1;
pub const PLAYER_NAME_MAX: usize = 24;
pub const ACCOUNT_USERNAME_MIN: usize = 3;
pub const ACCOUNT_USERNAME_MAX: usize = 24;
pub const JOIN_TOKEN_TYPE: &str = "doors-join+jwt";
pub const ADMIN_TOKEN_TYPE: &str = "doors-admin+jwt";

/// Official open authentic difficulty ids (`rankedAuth.ts` `OPEN_OFFICIAL_SERVER_IDS`).
pub const OPEN_OFFICIAL_SERVER_IDS: [&str; 3] = ["easy", "medium", "hard"];

fn is_valid_name_chars(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// TS `normalizePlayerName` (`shared/sim/game.ts`).
pub fn normalize_player_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.len() < PLAYER_NAME_MIN || name.len() > PLAYER_NAME_MAX {
        return None;
    }
    if !is_valid_name_chars(name) {
        return None;
    }
    Some(name.to_owned())
}

/// TS `normalizeAccountUsername` (`shared/sim/game.ts`).
pub fn normalize_account_username(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.len() < ACCOUNT_USERNAME_MIN || name.len() > ACCOUNT_USERNAME_MAX {
        return None;
    }
    if !is_valid_name_chars(name) {
        return None;
    }
    Some(name.to_owned())
}

/// Constant-time-ish compare so join passwords are not leaked by timing
/// (`joinAuth.ts` `joinPasswordsMatch`).
pub fn join_passwords_match(expected: &str, provided: &str) -> bool {
    let a = expected.as_bytes();
    let b = provided.as_bytes();
    let n = a.len().max(b.len());
    let mut diff: u8 = if a.len() == b.len() { 0 } else { 1 };
    for i in 0..n {
        let ab = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= ab ^ bb;
    }
    diff == 0
}

/// TS `isOfficialModeId` (`shared/progression/modeUnlocks.ts`).
pub fn is_official_mode_id(id: &str) -> bool {
    matches!(id, "easy" | "medium" | "hard" | "ranked")
}

/// TS `officialModeFromServerId` (`shared/progression/modeUnlocks.ts`).
pub fn official_mode_from_server_id(server_id: Option<&str>) -> Option<&'static str> {
    let normalized = server_id.unwrap_or("").trim().to_ascii_lowercase();
    let candidate = normalized
        .split('/')
        .find(|seg| is_official_mode_id(seg))
        .unwrap_or(normalized.as_str());
    match candidate {
        "easy" => Some("easy"),
        "medium" => Some("medium"),
        "hard" => Some("hard"),
        "ranked" => Some("ranked"),
        _ => None,
    }
}

/// TS `resolveOfficialMode` (`shared/progression/modeUnlocks.ts`).
pub fn resolve_official_mode(
    mode_id: Option<&str>,
    server_id: Option<&str>,
) -> Option<&'static str> {
    if let Some(raw_mode) = mode_id {
        let normalized = raw_mode.trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            match normalized.as_str() {
                "easy" => return Some("easy"),
                "medium" => return Some("medium"),
                "hard" => return Some("hard"),
                "ranked" => return Some("ranked"),
                _ => {}
            }
        }
    }
    official_mode_from_server_id(server_id)
}

/// TS `isOpenOfficialServerId` (`authority/rankedAuth.ts`).
pub fn is_open_official_server_id(id: Option<&str>, mode_id: Option<&str>) -> bool {
    let occupancy = mode_id.unwrap_or("").trim().to_ascii_lowercase();
    let bare_id = id.unwrap_or("").trim().to_ascii_lowercase();
    if occupancy == "raid" || occupancy == "zombots" || bare_id == "raid" || bare_id == "zombots" {
        return true;
    }
    matches!(
        resolve_official_mode(mode_id, id),
        Some("easy" | "medium" | "hard")
    )
}

/// Parse `OPEN_ASSIGNMENT_REQUIRED` (`rankedAuth.ts` `loadOpenAssignmentRequiredFromEnv`).
pub fn parse_open_assignment_required(raw: Option<&str>) -> Result<bool, String> {
    let Some(val) = raw else {
        return Ok(false);
    };
    match val.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err("OPEN_ASSIGNMENT_REQUIRED must be true or false".to_owned()),
    }
}

/// Load `OPEN_ASSIGNMENT_REQUIRED` from process environment. Defaults to `false`.
pub fn load_open_assignment_required_from_env() -> Result<bool, String> {
    let raw = std::env::var("OPEN_ASSIGNMENT_REQUIRED").ok();
    parse_open_assignment_required(raw.as_deref())
}

/// Result of consuming an open-admission `jti` (`openAdmission.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAdmissionConsumeResult {
    Accepted,
    Reclaim,
    Replay,
}

/// Stable subject key for account or guest admissions (`openAdmission.ts` `openAdmissionSubjectKey`).
pub fn open_admission_subject_key(account_user_id: Option<&str>, name: &str) -> String {
    if let Some(account) = account_user_id.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("account:{account}");
    }
    format!("guest:{}", name.trim().to_lowercase())
}

struct StoredAdmission {
    subject_key: String,
    exp: u64,
    #[allow(dead_code)]
    seat_consumed: bool,
}

const OPEN_ADMISSION_PRUNE_EVERY: u64 = 64;

/// In-memory open-admission `jti` anti-replay store (`openAdmission.ts`).
///
/// Hosted on `Ed25519AuthorityVerifier`, so one store covers every room on a
/// the official host (TS keeps one per runtime process). Replay by another subject is
/// refused host-wide, which is stricter than TS.
///
/// This store is anti-replay only. Whether a join fills a reservation seat
/// (`member_connected`) is the room's call: it acks each `jti` the first time it
/// seats it (`room.rs` `seat_acked`). So the `Accepted` / `Reclaim` split here
/// does not decide seat acks, and refusals that run after this consume (raid
/// gates, party cap, full, draining) cannot swallow a later ack.
#[derive(Default)]
pub struct OpenAdmissionStore {
    used: HashMap<String, StoredAdmission>,
    ops: u64,
}

impl OpenAdmissionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now_sec: u64) {
        self.ops = self.ops.wrapping_add(1);
        if !self.ops.is_multiple_of(OPEN_ADMISSION_PRUNE_EVERY) {
            return;
        }
        self.used.retain(|_, row| row.exp >= now_sec);
    }

    /// Consume or reclaim an open admission `jti` (`openAdmission.ts` `consumeOpenAdmissionJti`).
    pub fn consume(
        &mut self,
        jti: &str,
        exp: u64,
        subject_key: &str,
        now_sec: u64,
    ) -> OpenAdmissionConsumeResult {
        let id = jti.trim();
        let subject = subject_key.trim();
        if id.is_empty() || subject.is_empty() {
            return OpenAdmissionConsumeResult::Replay;
        }
        self.prune(now_sec);
        if exp < now_sec {
            return OpenAdmissionConsumeResult::Replay;
        }
        if let Some(existing) = self.used.get_mut(id) {
            if existing.subject_key != subject {
                return OpenAdmissionConsumeResult::Replay;
            }
            // Same subject presenting it again (reconnect, retry, another room).
            existing.exp = existing.exp.max(exp);
            return OpenAdmissionConsumeResult::Reclaim;
        }
        self.used.insert(
            id.to_owned(),
            StoredAdmission {
                subject_key: subject.to_owned(),
                exp,
                seat_consumed: true,
            },
        );
        OpenAdmissionConsumeResult::Accepted
    }

    pub fn len(&self) -> usize {
        self.used.len()
    }

    pub fn is_empty(&self) -> bool {
        self.used.is_empty()
    }

    pub fn clear(&mut self) {
        self.used.clear();
        self.ops = 0;
    }
}

/// Open-placement assignment fields (`authorityTokens.ts` `OpenAssignmentClaims`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAssignmentClaims {
    pub assignment_id: String,
    pub jti: String,
}

/// Outcome of `parse_open_assignment_claims` (`authorityTokens.ts` `parseOpenAssignmentClaims`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedOpenAssignment {
    /// Both `assignmentId` and `jti` absent (allowed when `required == false`).
    Absent,
    /// Both `assignmentId` and `jti` present and valid.
    Present(OpenAssignmentClaims),
    /// Partial, over-length, or missing when required.
    Invalid,
}

/// Parse optional open-assignment fields: both present or both absent.
/// Partial assignment claims are always invalid (`authorityTokens.ts`).
pub fn parse_open_assignment_claims(
    payload: &Map<String, Value>,
    required: bool,
) -> ParsedOpenAssignment {
    let assignment_raw = payload
        .get("assignmentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let jti_raw = payload
        .get("jti")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let has_assignment = !assignment_raw.is_empty();
    let has_jti = !jti_raw.is_empty();
    if required && (!has_assignment || !has_jti) {
        return ParsedOpenAssignment::Invalid;
    }
    if !has_assignment && !has_jti {
        return ParsedOpenAssignment::Absent;
    }
    if has_assignment != has_jti {
        return ParsedOpenAssignment::Invalid;
    }
    if assignment_raw.len() > 128 || jti_raw.len() > 128 {
        return ParsedOpenAssignment::Invalid;
    }
    ParsedOpenAssignment::Present(OpenAssignmentClaims {
        assignment_id: assignment_raw.to_owned(),
        jti: jti_raw.to_owned(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerJoinMode {
    Open,
    Ranked,
}

/// Per-room context supplied to `JoinVerifier::verify_for_room`.
#[derive(Debug, Clone, Default)]
pub struct JoinRoomContext {
    /// Expected `serverId` for this room (overrides verifier default if set).
    pub server_id: Option<String>,
    /// Room occupancy mode (`easy`, `medium`, `hard`, `ranked`, `raid`, `zombots`).
    pub mode_id: Option<String>,
    /// Join mode (`Ranked` vs `Open`). Inferred from `mode_id == "ranked"` when `None`.
    pub join_mode: Option<ServerJoinMode>,
    /// Override `OPEN_ASSIGNMENT_REQUIRED` for this room (falls back to verifier setting).
    pub open_assignment_required: Option<bool>,
    /// True when this room is a raid runtime (`mode_id == "raid"`).
    pub is_raid_runtime: bool,
    /// Optional community join password.
    pub join_password: Option<String>,
}

impl JoinRoomContext {
    pub fn effective_join_mode(&self) -> ServerJoinMode {
        if let Some(m) = self.join_mode {
            return m;
        }
        if self.mode_id.as_deref() == Some("ranked") {
            ServerJoinMode::Ranked
        } else {
            ServerJoinMode::Open
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
struct TokenHeader {
    alg: String,
    kid: String,
    #[serde(default)]
    typ: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JoinClaims {
    pub sub: String,
    #[serde(alias = "name")]
    pub username: String,
    #[serde(default)]
    pub jti: Option<String>,
    #[serde(default)]
    pub exp: u64,
    #[serde(default)]
    pub server_id: Option<String>,
    #[serde(default)]
    pub synthetic: bool,
    #[serde(default)]
    pub admin: bool,
    /// True when verified via an official authority token (not community/dev).
    /// Controls skill-claim defaulting (`Some([])` for official vs `None` unrestricted for dev/community).
    #[serde(skip)]
    pub official: bool,
    /// True when this is an admin-spectate join (`cmd == "spectate"`).
    #[serde(skip)]
    pub spectator: bool,
    /// Result of open-admission `jti` anti-replay consumption, if applicable.
    /// Only `Accepted` should count toward a reservation seat (`member_connected`).
    #[serde(skip)]
    pub admission_consume: Option<OpenAdmissionConsumeResult>,
    /// Every other claim (look, progression, ...), read by
    /// [`crate::profile::profile_from_claims`].
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandshakeAuth {
    #[serde(default, alias = "name")]
    pub username: Option<String>,
    #[serde(default, alias = "joinToken")]
    pub token: Option<String>,
    #[serde(default)]
    pub admin_token: Option<String>,
    #[serde(default)]
    pub spectate_token: Option<String>,
    #[serde(default)]
    pub proto: Option<u8>,
    #[serde(default)]
    pub password: Option<String>,
    /// The client sends `"1"` (a query string on WS, a JSON string on WT).
    #[serde(default, deserialize_with = "deserialize_flag")]
    pub spectate: Option<bool>,
}

/// TS `joinAuth.ts` reads `true`, `1`, `"1"` and `"true"` as set.
fn deserialize_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(Option::<Value>::deserialize(d)?.map(|v| match v {
        Value::Bool(b) => b,
        Value::Number(n) => n.as_u64() == Some(1),
        Value::String(s) => s == "1" || s == "true",
        _ => false,
    }))
}

#[allow(clippy::result_large_err)]
pub trait JoinVerifier: Send + Sync {
    fn verify(&self, auth: &HandshakeAuth) -> Result<JoinClaims, String> {
        self.verify_for_room(auth, &JoinRoomContext::default())
    }

    fn verify_for_room(
        &self,
        auth: &HandshakeAuth,
        room_ctx: &JoinRoomContext,
    ) -> Result<JoinClaims, String>;

    /// TS `verifyAdminActionToken` (does not consume the jti). The default is a
    /// server without authority keys: admin commands are unavailable.
    fn verify_admin_action(&self, _token: &str) -> Result<AdminActionClaims, AdminResult> {
        Err(AdminResult::err(
            crate::admin::UNAVAILABLE,
            "admin_unavailable",
        ))
    }

    /// TS `consumeAdminActionJti`: false when already used.
    fn consume_admin_jti(&self, _jti: &str, _exp: u64) -> bool {
        false
    }
}

/// Community / LAN mode: accepts plain username without an authority token.
pub struct OpenCommunityVerifier;

impl JoinVerifier for OpenCommunityVerifier {
    fn verify_for_room(
        &self,
        auth: &HandshakeAuth,
        room_ctx: &JoinRoomContext,
    ) -> Result<JoinClaims, String> {
        if let Some(proto) = auth.proto
            && proto != doors_net::GAME_PROTO
        {
            return Err(join_errors::PROTOCOL_MISMATCH.to_owned());
        }
        if let Some(expected_pw) = room_ctx.join_password.as_deref() {
            let provided = auth.password.as_deref().unwrap_or("");
            if expected_pw.is_empty() || provided.is_empty() {
                return Err(join_errors::PASSWORD_REQUIRED.to_owned());
            }
            if !join_passwords_match(expected_pw, provided) {
                return Err(join_errors::PASSWORD_INVALID.to_owned());
            }
        }
        if auth.spectate == Some(true) {
            return Err(join_errors::SPECTATE_DENIED.to_owned());
        }
        let raw = auth.username.as_deref().unwrap_or("Player").trim();
        let name = if raw.is_empty() {
            "Player".to_owned()
        } else {
            raw.chars().take(PLAYER_NAME_MAX).collect()
        };
        Ok(JoinClaims {
            // Case-insensitive like TS `findSessionConflict`: "bob" reclaims "Bob".
            sub: format!("comm:{}", name.to_lowercase()),
            username: name,
            jti: None,
            exp: u64::MAX,
            server_id: None,
            synthetic: false,
            admin: false,
            official: false,
            spectator: false,
            admission_consume: None,
            extra: Map::new(),
        })
    }
}

/// Parse an Ed25519 verifying key from SPKI PEM, standard/url-safe base64 SPKI DER,
/// or raw 32-byte base64.
pub fn parse_ed25519_public_key(input: &str) -> Result<VerifyingKey, String> {
    let trimmed = input.trim();
    let b64: String = if trimmed.contains("BEGIN PUBLIC KEY") {
        trimmed
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .map(str::trim)
            .collect()
    } else {
        trimmed.to_owned()
    };
    let bytes = STANDARD
        .decode(&b64)
        .or_else(|_| URL_SAFE_NO_PAD.decode(&b64))
        .map_err(|e| format!("invalid public key base64: {e}"))?;
    let raw: &[u8] = if bytes.len() == 44 && bytes.starts_with(&ED25519_SPKI_PREFIX) {
        &bytes[12..]
    } else if bytes.len() == 32 {
        &bytes[..]
    } else {
        return Err(format!(
            "unsupported Ed25519 public key length {} (expected 32 raw or 44 SPKI)",
            bytes.len()
        ));
    };
    let arr: [u8; 32] = raw
        .try_into()
        .map_err(|_| "invalid Ed25519 key slice".to_owned())?;
    VerifyingKey::from_bytes(&arr).map_err(|e| e.to_string())
}

/// Official mode: verifies short-lived Ed25519 JWTs
/// (`base64url(header).base64url(payload).base64url(sig)`), enforces `alg`, `typ`, `exp`,
/// `serverId`, username normalization, open-assignment claim pairing (`assignmentId` + `jti`),
/// raid token/runtime matching, and host-scoped `jti` anti-replay with same-subject reclaim.
pub struct Ed25519AuthorityVerifier {
    keys: HashMap<String, VerifyingKey>,
    expected_server_id: Option<String>,
    open_assignment_required: bool,
    /// Host-scoped open-admission `jti` anti-replay store (strictly stronger than
    /// TS's per-runtime-process store; `jti` is globally unique per authority token).
    open_admissions: Mutex<OpenAdmissionStore>,
    /// Host-scoped admin action `jti -> exp` store (TS `adminAuth.usedJti`, separate from joins).
    used_admin_jtis: Mutex<HashMap<String, u64>>,
}

impl Ed25519AuthorityVerifier {
    pub fn new(keys: HashMap<String, VerifyingKey>) -> Self {
        Self {
            keys,
            expected_server_id: None,
            open_assignment_required: false,
            open_admissions: Mutex::new(OpenAdmissionStore::new()),
            used_admin_jtis: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_server_id(mut self, server_id: impl Into<String>) -> Self {
        self.expected_server_id = Some(server_id.into());
        self
    }

    pub fn with_open_assignment_required(mut self, required: bool) -> Self {
        self.open_assignment_required = required;
        self
    }

    pub fn from_raw_key(kid: impl Into<String>, pubkey_bytes: [u8; 32]) -> Result<Self, String> {
        let vk = VerifyingKey::from_bytes(&pubkey_bytes).map_err(|e| e.to_string())?;
        let mut keys = HashMap::new();
        keys.insert(kid.into(), vk);
        Ok(Self::new(keys))
    }

    /// Parse `AUTHORITY_TOKEN_PUBLIC_KEYS` JSON (`{"kid": "pem_or_b64", ...}`).
    pub fn from_keyring_json(raw: &str) -> Result<Self, String> {
        let map: HashMap<String, String> =
            serde_json::from_str(raw).map_err(|e| format!("invalid keyring json: {e}"))?;
        if map.is_empty() {
            return Err("empty authority keyring".to_owned());
        }
        let mut keys = HashMap::with_capacity(map.len());
        for (kid, key_str) in map {
            keys.insert(kid, parse_ed25519_public_key(&key_str)?);
        }
        Ok(Self::new(keys))
    }

    /// Header (`alg` EdDSA, `typ`, known `kid`) + signature check; returns the
    /// raw payload bytes (TS `verifyAuthorityToken`).
    fn verify_signed(&self, token: &str, expected_typ: &str) -> Result<Vec<u8>, String> {
        let mut parts = token.split('.');
        let header_b64 = parts.next().ok_or_else(|| "malformed token".to_owned())?;
        let payload_b64 = parts.next().ok_or_else(|| "malformed token".to_owned())?;
        let sig_b64 = parts.next().ok_or_else(|| "malformed token".to_owned())?;
        if parts.next().is_some()
            || header_b64.is_empty()
            || payload_b64.is_empty()
            || sig_b64.is_empty()
        {
            return Err("malformed token".to_owned());
        }

        let header_bytes = URL_SAFE_NO_PAD
            .decode(header_b64)
            .map_err(|_| "invalid token header encoding".to_owned())?;
        let header: TokenHeader = serde_json::from_slice(&header_bytes)
            .map_err(|_| "invalid token header json".to_owned())?;
        if header.alg != "EdDSA" {
            return Err(format!("unsupported token alg '{}'", header.alg));
        }
        if header.typ.as_deref() != Some(expected_typ) {
            return Err(format!("unexpected token typ '{:?}'", header.typ));
        }
        if header.kid.trim().is_empty() {
            return Err("missing token kid".to_owned());
        }

        let vk = self
            .keys
            .get(&header.kid)
            .ok_or_else(|| format!("unknown token kid '{}'", header.kid))?;
        let sig_bytes = URL_SAFE_NO_PAD
            .decode(sig_b64)
            .map_err(|_| "invalid signature encoding".to_owned())?;
        let sig = Signature::from_slice(&sig_bytes)
            .map_err(|_| "invalid ed25519 signature length".to_owned())?;
        let signing_input = format!("{header_b64}.{payload_b64}");
        vk.verify(signing_input.as_bytes(), &sig)
            .map_err(|_| "invalid token signature".to_owned())?;

        URL_SAFE_NO_PAD
            .decode(payload_b64)
            .map_err(|_| "invalid payload encoding".to_owned())
    }

    /// Direct Rust counterpart of TS `verifyRankedJoinToken` (`authority/rankedAuth.ts`).
    /// Does not consume `jti`; validates signature, required fields, expiry, serverId,
    /// username format, and open-assignment pairing.
    pub fn verify_ranked_join_token(
        &self,
        token: &str,
        expected_server_id: Option<&str>,
        require_open_assignment: bool,
        now_sec: u64,
    ) -> Result<JoinClaims, String> {
        let payload_bytes = self.verify_signed(token, JOIN_TOKEN_TYPE)?;
        let raw_val: Value = serde_json::from_slice(&payload_bytes)
            .map_err(|_| "invalid token claims json".to_owned())?;
        let Some(mut obj) = raw_val.as_object().cloned() else {
            return Err("invalid token claims json".to_owned());
        };

        let Some(sub) = obj.get("sub").and_then(Value::as_str).map(str::to_owned) else {
            return Err("missing sub claim".to_owned());
        };
        let Some(raw_username) = obj.get("username").and_then(Value::as_str) else {
            return Err("missing username claim".to_owned());
        };
        let Some(server_id) = obj
            .get("serverId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Err("missing serverId claim".to_owned());
        };
        let Some(exp_f) = obj
            .get("exp")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite() && *n >= 0.0)
        else {
            return Err("missing exp claim".to_owned());
        };
        let exp = exp_f.floor() as u64;
        if exp < now_sec {
            return Err("join token expired".to_owned());
        }
        if let Some(expected_sid) = expected_server_id
            && !expected_sid.is_empty()
            && server_id != expected_sid
        {
            return Err("token serverId mismatch".to_owned());
        }

        let Some(username) = normalize_account_username(raw_username) else {
            return Err("invalid username claim".to_owned());
        };

        let assignment = match parse_open_assignment_claims(&obj, require_open_assignment) {
            ParsedOpenAssignment::Invalid => {
                return Err(if require_open_assignment {
                    join_errors::ASSIGNMENT_REQUIRED.to_owned()
                } else {
                    join_errors::AUTH_INVALID.to_owned()
                });
            }
            ParsedOpenAssignment::Absent => None,
            ParsedOpenAssignment::Present(a) => Some(a),
        };

        let synthetic = obj.get("synthetic") == Some(&Value::Bool(true));

        // Normalize `partySize` (1..=8), `partyId`, `modeId`, `raidId`, `assignmentId`, `jti`
        // inside `extra` so `profile_from_join_claims` sees canonical values.
        obj.remove("sub");
        obj.remove("username");
        obj.remove("serverId");
        obj.remove("exp");
        obj.remove("jti");
        obj.remove("synthetic");
        if let Some(a) = &assignment {
            obj.insert(
                "assignmentId".into(),
                Value::String(a.assignment_id.clone()),
            );
        } else {
            obj.remove("assignmentId");
        }
        if let Some(ps) = obj
            .get("partySize")
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
        {
            let clamped = ps.floor().clamp(1.0, 8.0) as u64;
            obj.insert("partySize".into(), Value::Number(clamped.into()));
        } else {
            obj.remove("partySize");
        }
        if let Some(pid) = obj
            .get("partyId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        {
            obj.insert("partyId".into(), Value::String(pid));
        } else {
            obj.remove("partyId");
        }

        Ok(JoinClaims {
            sub,
            username,
            jti: assignment.map(|a| a.jti),
            exp,
            server_id: Some(server_id),
            synthetic,
            admin: false,
            official: true,
            spectator: false,
            admission_consume: None,
            extra: obj,
        })
    }

    /// Consume or reclaim an open-admission `jti` on this host-scoped verifier.
    pub fn consume_open_admission_jti(
        &self,
        jti: &str,
        exp: u64,
        subject_key: &str,
        now_sec: u64,
    ) -> OpenAdmissionConsumeResult {
        let mut guard = self
            .open_admissions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.consume(jti, exp, subject_key, now_sec)
    }

    pub fn open_admission_jti_count(&self) -> usize {
        self.open_admissions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[allow(clippy::result_large_err)]
impl JoinVerifier for Ed25519AuthorityVerifier {
    fn verify_for_room(
        &self,
        auth: &HandshakeAuth,
        room_ctx: &JoinRoomContext,
    ) -> Result<JoinClaims, String> {
        if let Some(proto) = auth.proto
            && proto != doors_net::GAME_PROTO
        {
            return Err(join_errors::PROTOCOL_MISMATCH.to_owned());
        }

        let expected_server_id = room_ctx
            .server_id
            .as_deref()
            .or(self.expected_server_id.as_deref());

        // Admin spectate path (`joinAuth.ts` lines 361-385).
        if auth.spectate == Some(true) {
            let admin_token = auth
                .admin_token
                .as_deref()
                .or(auth.spectate_token.as_deref())
                .or(auth.token.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| join_errors::SPECTATE_DENIED.to_owned())?;
            let bytes = self
                .verify_signed(admin_token, ADMIN_TOKEN_TYPE)
                .map_err(|_| join_errors::SPECTATE_DENIED.to_owned())?;
            let raw: Value = serde_json::from_slice(&bytes)
                .map_err(|_| join_errors::SPECTATE_DENIED.to_owned())?;
            let used = self
                .used_admin_jtis
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let admin_claims =
                admin_claims_from_payload(&raw, expected_server_id, now_secs(), |jti| {
                    used.contains_key(jti)
                })
                .map_err(|_| join_errors::SPECTATE_DENIED.to_owned())?;
            drop(used);
            if admin_claims.cmd != "spectate" {
                return Err(join_errors::SPECTATE_DENIED.to_owned());
            }
            if !self.consume_admin_jti(&admin_claims.jti, admin_claims.exp) {
                return Err(join_errors::SPECTATE_DENIED.to_owned());
            }
            return Ok(JoinClaims {
                sub: admin_claims.sub,
                username: "Spectator".to_owned(),
                jti: None,
                exp: admin_claims.exp,
                server_id: admin_claims.server_id,
                synthetic: false,
                admin: true,
                official: true,
                spectator: true,
                admission_consume: None,
                extra: Map::new(),
            });
        }

        let join_mode = room_ctx.effective_join_mode();
        let require_open_assignment = room_ctx
            .open_assignment_required
            .unwrap_or(self.open_assignment_required);

        let token = auth
            .token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(token) = token else {
            return Err(
                if join_mode == ServerJoinMode::Open && require_open_assignment {
                    join_errors::ASSIGNMENT_REQUIRED.to_owned()
                } else {
                    join_errors::AUTH_REQUIRED.to_owned()
                },
            );
        };

        let now_s = now_secs();
        let req_assign = join_mode == ServerJoinMode::Open && require_open_assignment;
        let mut claims = self
            .verify_ranked_join_token(token, expected_server_id, req_assign, now_s)
            .map_err(|_| {
                if req_assign {
                    join_errors::ASSIGNMENT_REQUIRED.to_owned()
                } else {
                    join_errors::AUTH_INVALID.to_owned()
                }
            })?;

        if join_mode == ServerJoinMode::Ranked {
            // Ranked identity ignores open-assignment claims (`joinAuth.ts` lines 405-412).
            claims.jti = None;
            claims.extra.remove("assignmentId");
            return Ok(claims);
        }

        // Raid token vs runtime match (`joinAuth.ts` lines 433-437).
        if room_ctx.mode_id.is_some() || room_ctx.is_raid_runtime {
            let token_is_raid = claims.extra.get("matchKind").and_then(Value::as_str)
                == Some("raid")
                || claims.extra.get("modeId").and_then(Value::as_str) == Some("raid");
            if token_is_raid != room_ctx.is_raid_runtime {
                return Err(join_errors::AUTH_INVALID.to_owned());
            }
        }

        // Open-admission jti anti-replay with `account:<id>` / `guest:<name>` subject key.
        if let Some(jti) = claims.jti.as_deref() {
            let subject = open_admission_subject_key(Some(&claims.sub), &claims.username);
            let outcome = self.consume_open_admission_jti(jti, claims.exp, &subject, now_s);
            if outcome == OpenAdmissionConsumeResult::Replay {
                return Err(join_errors::ADMISSION_REPLAY.to_owned());
            }
            claims.admission_consume = Some(outcome);
        } else if require_open_assignment {
            return Err(join_errors::ASSIGNMENT_REQUIRED.to_owned());
        }

        Ok(claims)
    }

    fn verify_admin_action(&self, token: &str) -> Result<AdminActionClaims, AdminResult> {
        let invalid = || AdminResult::err("Invalid admin token payload.", "admin_token_invalid");
        let bytes = self
            .verify_signed(token, ADMIN_TOKEN_TYPE)
            .map_err(|_| invalid())?;
        let raw: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let used = self
            .used_admin_jtis
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        admin_claims_from_payload(
            &raw,
            self.expected_server_id.as_deref(),
            now_secs(),
            |jti| used.contains_key(jti),
        )
    }

    fn consume_admin_jti(&self, jti: &str, exp: u64) -> bool {
        let now = now_secs();
        let mut used = self
            .used_admin_jtis
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        used.retain(|_, until| *until >= now);
        if used.contains_key(jti) {
            return false;
        }
        used.insert(jti.to_owned(), exp);
        true
    }
}
