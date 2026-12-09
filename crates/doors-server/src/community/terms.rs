//! Terms of Use acceptance at boot (TERMS.md Section 3).
//!
//! DO NOT REMOVE OR BYPASS THIS CHECK. The MIT License lets you change this
//! code; it does not release you or your players from the DoorsFPS Community
//! Server Terms of Use (TERMS.md). Removing or bypassing acceptance, or
//! shipping builds without it, is treated as bad faith when deciding
//! enforcement (TERMS.md Sections 3 and 8), which can include permanent bans
//! and blocking your addresses from official DoorsFPS services.
//!
//! A terminal is asked on every start. A service or pipe accepts with
//! `--accept-terms` or `DOORS_ACCEPT_TERMS=1`; otherwise the server exits.

/// The `**Version:**` line of TERMS.md, baked in by build.rs.
pub const TERMS_VERSION: &str = env!("DOORS_TERMS_VERSION");
pub const TERMS_ACCEPT_FLAG: &str = "--accept-terms";
pub const TERMS_ACCEPT_ENV: &str = "DOORS_ACCEPT_TERMS";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermsAcceptance {
    Flag,
    Env,
    Prompt,
}

impl TermsAcceptance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Flag => TERMS_ACCEPT_FLAG,
            Self::Env => TERMS_ACCEPT_ENV,
            Self::Prompt => "prompt",
        }
    }
}

pub fn is_truthy_accept_env(value: Option<&str>) -> bool {
    matches!(
        value.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "true" | "yes")
    )
}

/// Typed answers that count as acceptance at the prompt.
pub fn is_accept_answer(answer: Option<&str>) -> bool {
    matches!(
        answer.map(|a| a.trim().to_ascii_lowercase()).as_deref(),
        Some("accept" | "i accept" | "yes" | "y")
    )
}

/// Acceptance given up front (flag, then env), before any prompt.
pub fn preset_terms_acceptance(
    flag_given: bool,
    env_value: Option<&str>,
) -> Option<TermsAcceptance> {
    if flag_given {
        Some(TermsAcceptance::Flag)
    } else if is_truthy_accept_env(env_value) {
        Some(TermsAcceptance::Env)
    } else {
        None
    }
}

pub fn terms_notice() -> String {
    format!(
        r#"
DoorsFPS Community Server Terms of Use (version {TERMS_VERSION})

The full text is TERMS.md next to this server (or in the source).
In short, by running this server you agree that:
  - You may change and run this software as the MIT License allows.
  - You will not attack, break into, cheat on, or impersonate official
    DoorsFPS servers or services, or abuse other players.
  - You are responsible for your server, its files, and any player data.
  - Violations can lead to permanent bans and IP / network blocks from
    official DoorsFPS services.
"#
    )
}

/// Resolve acceptance. `ask` prints the prompt and reads one answer (only
/// called on a terminal). `Err` is the message to print before exiting 1.
pub fn require_terms_acceptance(
    flag_given: bool,
    env_value: Option<&str>,
    stdin_is_terminal: bool,
    ask: impl FnOnce(&str) -> Option<String>,
) -> Result<TermsAcceptance, String> {
    if let Some(preset) = preset_terms_acceptance(flag_given, env_value) {
        return Ok(preset);
    }
    if !stdin_is_terminal {
        return Err(format!(
            "{}\nNo terminal to accept the Terms. Re-run with {TERMS_ACCEPT_FLAG} or set {TERMS_ACCEPT_ENV}=1 to accept them.",
            terms_notice()
        ));
    }
    let answer = ask(&format!(
        "{}\nType \"accept\" to agree and start the server: ",
        terms_notice()
    ));
    if is_accept_answer(answer.as_deref()) {
        Ok(TermsAcceptance::Prompt)
    } else {
        Err("Terms not accepted. The server will not start.".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_wins_then_env_else_prompt() {
        assert_eq!(preset_terms_acceptance(true, Some("0")), Some(TermsAcceptance::Flag));
        assert_eq!(preset_terms_acceptance(false, Some("1")), Some(TermsAcceptance::Env));
        assert_eq!(preset_terms_acceptance(false, None), None);
    }

    #[test]
    fn only_explicit_yes_env_values() {
        for v in ["1", "true", "YES", " yes "] {
            assert!(is_truthy_accept_env(Some(v)), "{v}");
        }
        for v in ["0", "false", "no", "", "accept"] {
            assert!(!is_truthy_accept_env(Some(v)), "{v}");
        }
        assert!(!is_truthy_accept_env(None));
    }

    #[test]
    fn blank_or_other_answers_decline() {
        for a in ["accept", "I Accept", "yes", "y", " Accept "] {
            assert!(is_accept_answer(Some(a)), "{a}");
        }
        for a in ["", "no", "nope", "acept"] {
            assert!(!is_accept_answer(Some(a)), "{a}");
        }
        assert!(!is_accept_answer(None));
    }

    #[test]
    fn no_terminal_and_no_preset_refuses_without_asking() {
        let err = require_terms_acceptance(false, None, false, |_| panic!("must not ask")).unwrap_err();
        assert!(err.contains(TERMS_ACCEPT_FLAG) && err.contains(TERMS_ACCEPT_ENV));
    }

    #[test]
    fn terminal_prompt_accepts_or_refuses() {
        assert_eq!(
            require_terms_acceptance(false, None, true, |_| Some("accept\n".into())),
            Ok(TermsAcceptance::Prompt)
        );
        assert!(require_terms_acceptance(false, None, true, |_| Some("no".into())).is_err());
        assert!(require_terms_acceptance(false, None, true, |_| None).is_err());
    }

    #[test]
    fn version_is_the_terms_md_version_line() {
        assert!(!TERMS_VERSION.is_empty());
        let year: u32 = TERMS_VERSION[..4].parse().expect("YYYY-MM-DD");
        assert!(year >= 2026, "{TERMS_VERSION}");
    }
}
