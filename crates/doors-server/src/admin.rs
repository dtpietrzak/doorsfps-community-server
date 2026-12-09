//! Admin console commands, ported from TS `runtime/adminCommands.ts`,
//! `authority/adminAuth.ts` and `shared/admin/adminCommands.ts`.
//!
//! The network layer runs [`admin_gate`] (token verify, account match, jti
//! consume) because it holds the verifier and the session's account; the
//! room executes the verified command and replies with `AdminCommandResult`.

// Admin results are rare, cold-path values; boxing them buys nothing.
#![allow(clippy::result_large_err)]

use crate::auth::JoinVerifier;
use doors_net::{AdminCommandResultPayload, ByteWriter, encode_admin_command_result};
use serde_json::Value;

/// `ADMIN_ACTION_TYP` claim value.
pub const ADMIN_ACTION_TYP: &str = "admin_action";
const MAP_NAME_MAX: usize = 64;
const KICK_NAME_MAX: usize = 24;

/// Parsed, normalized command args (`parseAdminCommandRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminArgs {
    ChangeMap { map_name: String },
    Kick { name: String },
    TrackBots,
    ForceDoors { enabled: Option<bool> },
    Spectate,
    Unlock { target: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminActionClaims {
    pub sub: String,
    /// Lowercase allowlisted command name.
    pub cmd: String,
    pub args: AdminArgs,
    pub exp: u64,
    pub jti: String,
    pub server_id: Option<String>,
}

/// Owned `AdminCommandResultPacket`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminResult {
    pub ok: bool,
    pub command: Option<String>,
    pub message: Option<String>,
    pub error: Option<String>,
    pub code: Option<String>,
    pub jti: Option<String>,
    /// `data` as a JSON object string.
    pub data_json: Option<String>,
}

impl AdminResult {
    pub fn err(error: impl Into<String>, code: &str) -> Self {
        Self {
            ok: false,
            error: Some(error.into()),
            code: Some(code.to_owned()),
            ..Self::default()
        }
    }

    /// Error that echoes the command + jti (post-verify failures).
    pub fn err_for(claims: &AdminActionClaims, error: impl Into<String>, code: &str) -> Self {
        Self {
            command: Some(claims.cmd.clone()),
            jti: Some(claims.jti.clone()),
            ..Self::err(error, code)
        }
    }

    pub fn ok_for(
        claims: &AdminActionClaims,
        message: impl Into<String>,
        data_json: String,
    ) -> Self {
        Self {
            ok: true,
            command: Some(claims.cmd.clone()),
            message: Some(message.into()),
            jti: Some(claims.jti.clone()),
            data_json: Some(data_json),
            ..Self::default()
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::with_capacity(160);
        encode_admin_command_result(
            &mut w,
            &AdminCommandResultPayload {
                ok: self.ok,
                command: self.command.as_deref(),
                message: self.message.as_deref(),
                error: self.error.as_deref(),
                code: self.code.as_deref(),
                jti: self.jti.as_deref(),
                data_json: self.data_json.as_deref(),
            },
        );
        w.into_vec()
    }
}

/// JSON string literal (for hand-ordered `data` objects matching TS key order).
pub fn js(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_owned())
}

pub const UNAVAILABLE: &str =
    "Admin commands are unavailable on this server (not an official authentic instance).";

/// TS `sanitizeMapName`: `^[A-Za-z0-9][A-Za-z0-9._-]*$`, max 64.
fn sanitize_map_name(raw: Option<&Value>) -> Option<String> {
    let name = raw?.as_str()?.trim();
    if name.is_empty() || name.chars().count() > MAP_NAME_MAX {
        return None;
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    chars
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .then(|| name.to_owned())
}

/// TS `sanitizeKickName`: trimmed, 1..=24 UTF-16 units, no control chars.
fn sanitize_kick_name(raw: Option<&Value>) -> Option<String> {
    let name = raw?.as_str()?.trim();
    if name.is_empty() || name.encode_utf16().count() > KICK_NAME_MAX {
        return None;
    }
    if name.encode_utf16().any(|u| u <= 0x1f || u == 0x7f) {
        return None;
    }
    Some(name.to_owned())
}

const ADMIN_COMMANDS: [&str; 6] = [
    "change_map",
    "kick",
    "track_bots",
    "force_doors",
    "spectate",
    "unlock",
];
const UNLOCK_TARGETS: [&str; 1] = ["raids"];

/// TS `parseAdminCommandRequest`. TS `.trim()` / `.toLowerCase()` on ASCII
/// command names.
pub fn parse_admin_command_request(
    command: Option<&Value>,
    args: Option<&Value>,
) -> Result<(String, AdminArgs), String> {
    let Some(raw) = command
        .and_then(Value::as_str)
        .filter(|c| !c.trim().is_empty())
    else {
        return Err("Missing command name.".to_owned());
    };
    let cmd = raw.trim().to_lowercase();
    if !ADMIN_COMMANDS.contains(&cmd.as_str()) {
        return Err(format!("Unknown admin command: {cmd}"));
    }
    let empty = serde_json::Map::new();
    let bag = args.and_then(Value::as_object).unwrap_or(&empty);
    let parsed = match cmd.as_str() {
        "change_map" => {
            let Some(map_name) = sanitize_map_name(bag.get("mapName")) else {
                return Err(
                    "change_map requires a valid mapName (letters, numbers, . _ -; max 64)."
                        .to_owned(),
                );
            };
            AdminArgs::ChangeMap { map_name }
        }
        "kick" => {
            let Some(name) = sanitize_kick_name(bag.get("name")) else {
                return Err("kick requires a player name (max 24 characters).".to_owned());
            };
            AdminArgs::Kick { name }
        }
        "track_bots" => AdminArgs::TrackBots,
        "force_doors" => match bag.get("enabled") {
            None => AdminArgs::ForceDoors { enabled: None },
            Some(Value::Bool(b)) => AdminArgs::ForceDoors { enabled: Some(*b) },
            Some(_) => return Err("force_doors enabled must be a boolean.".to_owned()),
        },
        "spectate" => AdminArgs::Spectate,
        _ => {
            let target = bag
                .get("target")
                .and_then(Value::as_str)
                .map(|t| t.trim().to_lowercase())
                .filter(|t| UNLOCK_TARGETS.contains(&t.as_str()));
            let Some(target) = target else {
                return Err(format!(
                    "unlock requires a target ({}).",
                    UNLOCK_TARGETS.join(", ")
                ));
            };
            AdminArgs::Unlock { target }
        }
    };
    Ok((cmd, parsed))
}

/// Claim checks of TS `verifyAdminActionToken` over a signature-verified
/// payload. `is_used` reports an already-consumed jti.
pub fn admin_claims_from_payload(
    raw: &Value,
    expected_server_id: Option<&str>,
    now_s: u64,
    is_used: impl Fn(&str) -> bool,
) -> Result<AdminActionClaims, AdminResult> {
    let invalid = |msg: &str| AdminResult::err(msg, "admin_token_invalid");
    let Some(o) = raw.as_object() else {
        return Err(invalid("Invalid admin token payload."));
    };
    if o.get("typ").and_then(Value::as_str) != Some(ADMIN_ACTION_TYP) {
        return Err(invalid("Token is not an admin action token."));
    }
    let Some(sub) = o
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(invalid("Invalid admin token subject."));
    };
    if o.get("cmd")
        .and_then(Value::as_str)
        .is_none_or(|c| c.trim().is_empty())
    {
        return Err(invalid("Invalid admin token command."));
    }
    let Some(exp) = o
        .get("exp")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
    else {
        return Err(invalid("Invalid admin token expiry."));
    };
    let Some(jti) = o
        .get("jti")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(invalid("Invalid admin token id."));
    };
    if exp < now_s as f64 {
        return Err(AdminResult::err(
            "Admin token expired.",
            "admin_token_expired",
        ));
    }
    let server_id = o
        .get("serverId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let (Some(want), Some(got)) = (expected_server_id, server_id.as_deref())
        && want != got
    {
        return Err(AdminResult::err(
            "Admin token is for a different server.",
            "admin_server_mismatch",
        ));
    }
    let (cmd, args) = parse_admin_command_request(o.get("cmd"), o.get("args"))
        .map_err(|e| AdminResult::err(e, "admin_args_invalid"))?;
    if is_used(jti) {
        return Err(AdminResult::err(
            "Admin token already used.",
            "admin_token_replay",
        ));
    }
    Ok(AdminActionClaims {
        sub: sub.to_owned(),
        cmd,
        args,
        exp: exp.max(0.0) as u64,
        jti: jti.to_owned(),
        server_id,
    })
}

/// TS `handleAdminCommandPacket` up to execution: verify, account match,
/// consume the jti. `account_id` is the connected session's join `sub`.
pub fn admin_gate(
    verifier: &dyn JoinVerifier,
    account_id: Option<&str>,
    token: &str,
) -> Result<AdminActionClaims, AdminResult> {
    let claims = verifier.verify_admin_action(token)?;
    let Some(account) = account_id.filter(|a| !a.is_empty()) else {
        return Err(AdminResult::err_for(
            &claims,
            "Join with your account (ranked / official account join) before using admin commands.",
            "admin_account_required",
        ));
    };
    if account != claims.sub {
        return Err(AdminResult::err_for(
            &claims,
            "Admin token does not match the connected account.",
            "admin_identity_mismatch",
        ));
    }
    if !verifier.consume_admin_jti(&claims.jti, claims.exp) {
        return Err(AdminResult::err_for(
            &claims,
            "Admin token already used.",
            "admin_token_replay",
        ));
    }
    Ok(claims)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(cmd: Value, args: Value) -> Result<(String, AdminArgs), String> {
        parse_admin_command_request(Some(&cmd), Some(&args))
    }

    #[test]
    fn parse_matches_ts_allowlist_and_messages() {
        assert_eq!(
            parse(json!(" Change_Map "), json!({ "mapName": " Crossroads " })),
            Ok((
                "change_map".into(),
                AdminArgs::ChangeMap {
                    map_name: "Crossroads".into()
                }
            ))
        );
        assert_eq!(
            parse(json!("change_map"), json!({ "mapName": "../etc" })).unwrap_err(),
            "change_map requires a valid mapName (letters, numbers, . _ -; max 64)."
        );
        assert_eq!(
            parse(json!("kick"), json!({ "name": "  Bot 3 " })),
            Ok((
                "kick".into(),
                AdminArgs::Kick {
                    name: "Bot 3".into()
                }
            ))
        );
        assert!(parse(json!("kick"), json!({ "name": "a\u{7}" })).is_err());
        assert_eq!(
            parse(json!("force_doors"), json!({})),
            Ok((
                "force_doors".into(),
                AdminArgs::ForceDoors { enabled: None }
            ))
        );
        assert_eq!(
            parse(json!("force_doors"), json!({ "enabled": "yes" })).unwrap_err(),
            "force_doors enabled must be a boolean."
        );
        assert_eq!(
            parse(json!("nuke"), json!({})).unwrap_err(),
            "Unknown admin command: nuke"
        );
        assert_eq!(
            parse(json!(""), json!({})).unwrap_err(),
            "Missing command name."
        );
        assert_eq!(
            parse(json!("unlock"), json!({ "target": "Raids" })),
            Ok((
                "unlock".into(),
                AdminArgs::Unlock {
                    target: "raids".into()
                }
            ))
        );
    }

    #[test]
    fn claim_checks_follow_ts_order() {
        let good = json!({
            "typ": "admin_action", "sub": "user_1", "cmd": "track_bots",
            "exp": 2_000_000_000u64, "jti": "j1", "serverId": "easy"
        });
        let ok = admin_claims_from_payload(&good, Some("easy"), 1_000, |_| false).unwrap();
        assert_eq!((ok.cmd.as_str(), ok.jti.as_str()), ("track_bots", "j1"));

        let code = |v: Value, sid: Option<&str>, used: bool| {
            admin_claims_from_payload(&v, sid, 1_000, |_| used)
                .unwrap_err()
                .code
                .unwrap()
        };
        let mut v = good.clone();
        v["typ"] = json!("join");
        assert_eq!(code(v, None, false), "admin_token_invalid");
        let mut v = good.clone();
        v["exp"] = json!(10);
        assert_eq!(code(v, None, false), "admin_token_expired");
        assert_eq!(
            code(good.clone(), Some("hard"), false),
            "admin_server_mismatch"
        );
        let mut v = good.clone();
        v["cmd"] = json!("kick");
        assert_eq!(code(v, None, false), "admin_args_invalid");
        assert_eq!(code(good, None, true), "admin_token_replay");
    }
}
