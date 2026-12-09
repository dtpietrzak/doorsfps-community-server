//! Command line for the community server (`doors-server`).

use std::path::PathBuf;

pub const DEFAULT_PORT: u16 = 3000;
pub const DEFAULT_NAME: &str = "Doors Server";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommunityArgs {
    pub port: u16,
    pub host: String,
    pub name: String,
    pub help: bool,
    pub accept_terms: bool,
    /// `--config <path>`: read only this file (no discovery).
    pub config: Option<PathBuf>,
    /// `--maps <dir>`: the maps root (holds `arena/`).
    pub maps: Option<PathBuf>,
    /// `--brain "<command>"`: an external bot brain for fill bots; wins over
    /// `config.json` `bots.brain`.
    pub brain: Option<Vec<String>>,
    pub tls: Option<(String, String)>,
    /// Self-signed WebTransport for localhost testing.
    pub dev: bool,
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Parse argv (without the program name) and the environment.
///
/// Like the TS server: an unusable port falls back to the default and
/// unknown flags are ignored. TLS needs both a cert and a key, or neither.
pub fn parse_args(
    args: &[String],
    env: impl Fn(&str) -> Option<String>,
) -> Result<CommunityArgs, String> {
    let mut port = env("PORT").and_then(|p| p.trim().parse::<u16>().ok());
    let mut host = non_empty(env("LISTEN_HOST")).or_else(|| non_empty(env("HOST")));
    let mut name = env("SERVER_NAME");
    let mut cert = non_empty(env("TLS_CERT"));
    let mut key = non_empty(env("TLS_KEY"));
    let mut out = CommunityArgs {
        port: DEFAULT_PORT,
        host: String::new(),
        name: String::new(),
        help: false,
        accept_terms: false,
        config: None,
        maps: None,
        brain: None,
        tls: None,
        dev: false,
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = args.get(i + 1).cloned();
        let mut took_value = true;
        match (a, next) {
            ("--help" | "-h", _) => {
                out.help = true;
                took_value = false;
            }
            ("--accept-terms", _) => {
                out.accept_terms = true;
                took_value = false;
            }
            ("--dev", _) => {
                out.dev = true;
                took_value = false;
            }
            ("--port" | "-p", Some(v)) => port = Some(v.trim().parse().unwrap_or(0)),
            ("--host" | "--listen", Some(v)) => host = non_empty(Some(v)),
            ("--name" | "-n", Some(v)) => name = Some(v),
            ("--config", Some(v)) => out.config = Some(PathBuf::from(v)),
            ("--maps", Some(v)) => out.maps = Some(PathBuf::from(v)),
            ("--brain", Some(v)) => {
                let parts: Vec<String> = v.split_whitespace().map(str::to_owned).collect();
                out.brain = (!parts.is_empty()).then_some(parts);
            }
            ("--tls-cert", Some(v)) => cert = non_empty(Some(v)),
            ("--tls-key", Some(v)) => key = non_empty(Some(v)),
            _ => took_value = false,
        }
        i += if took_value { 2 } else { 1 };
    }
    out.port = match port {
        Some(p) if p >= 1 => p,
        _ => DEFAULT_PORT,
    };
    out.host = host.unwrap_or_else(|| "0.0.0.0".to_owned());
    out.name = name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| DEFAULT_NAME.to_owned());
    out.tls = match (cert, key) {
        (Some(c), Some(k)) => Some((c, k)),
        (None, None) => None,
        _ => {
            return Err(
                "TLS needs both a certificate and a key (--tls-cert/--tls-key or TLS_CERT/TLS_KEY), or neither for plain HTTP"
                    .to_owned(),
            );
        }
    };
    Ok(out)
}

/// `--help` output. The README's flag table mirrors this.
pub fn help_text(version: &str) -> String {
    format!(
        r#"Doors community server {version}

Usage:
  doors-server [options]

Options:
  -p, --port <n>        TCP port (default {DEFAULT_PORT}, or PORT); UDP too with TLS
  --host <addr>         Bind address (default 0.0.0.0, or LISTEN_HOST)
  -n, --name <text>     Server name players see (default "{DEFAULT_NAME}", or SERVER_NAME)
  --config <file>       Read this config.json (default: ./config.json, then
                        config.json next to the binary)
  --maps <dir>          Maps folder holding arena/ (default: ./maps, then
                        maps/ next to the binary)
  --brain "<command>"   Run fill bots with your own bot brain, e.g.
                        --brain "python3 examples/bots/walk_to_door.py"
                        (see docs/bot-protocol.md)
  --tls-cert <pem>      HTTPS/WSS certificate (or TLS_CERT). Needs --tls-key.
  --tls-key <pem>       Its private key (or TLS_KEY)
  --accept-terms        Accept the Terms of Use (TERMS.md) without the prompt.
                        Needed with no terminal (a service), or set
                        DOORS_ACCEPT_TERMS=1. A terminal is asked every start.
  -h, --help            Show this help

config.json:
  password              Required. Friends need your IP:port and this secret.
  maxPlayers            Humans + bots, 1-64 (default 8)
  matchDurationSeconds  30-10800 (default 900)
  map                   Starting map name (default: random)
  mapRotation           Map names to play (default: every map in maps/arena)
  bots.autofillBots     Fill the roster to this many with bots (default 4)
  bots.difficulty       easy | medium | hard (default easy)
  bots.noBotsOnEmptyServer  true (default): no bots while nobody is connected
  bots.brain            "builtin" or a command array, like --brain

Players join from doorsfps.com through the official relay with your IP:port
and password. Nothing here talks to DoorsFPS accounts: no XP, coins or cards,
and the server is not listed anywhere.
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn defaults() {
        let a = parse_args(&[], no_env).unwrap();
        assert_eq!(a.port, DEFAULT_PORT);
        assert_eq!(a.host, "0.0.0.0");
        assert_eq!(a.name, DEFAULT_NAME);
        assert!(!a.help && !a.accept_terms && !a.dev);
        assert_eq!(a.tls, None);
        assert_eq!(a.brain, None);
    }

    #[test]
    fn flags_and_short_forms() {
        let a = parse_args(
            &args(&[
                "-p", "4001", "--listen", "127.0.0.1", "-n", "Friday", "--config", "c.json",
                "--maps", "m", "--brain", "python3 bot.py --fast", "--accept-terms", "-h",
            ]),
            no_env,
        )
        .unwrap();
        assert_eq!(a.port, 4001);
        assert_eq!(a.host, "127.0.0.1");
        assert_eq!(a.name, "Friday");
        assert_eq!(a.config, Some(PathBuf::from("c.json")));
        assert_eq!(a.maps, Some(PathBuf::from("m")));
        assert_eq!(a.brain, Some(args(&["python3", "bot.py", "--fast"])));
        assert!(a.accept_terms && a.help);
    }

    #[test]
    fn env_then_flags_win() {
        let env = |k: &str| match k {
            "PORT" => Some("5000".to_owned()),
            "HOST" => Some("10.0.0.2".to_owned()),
            "SERVER_NAME" => Some("From env".to_owned()),
            _ => None,
        };
        let a = parse_args(&[], env).unwrap();
        assert_eq!((a.port, a.host.as_str(), a.name.as_str()), (5000, "10.0.0.2", "From env"));
        let b = parse_args(&args(&["--port", "6000", "--host", "::"]), env).unwrap();
        assert_eq!((b.port, b.host.as_str()), (6000, "::"));
    }

    #[test]
    fn bad_port_falls_back_like_the_ts_server() {
        for p in ["0", "70000", "abc", ""] {
            assert_eq!(parse_args(&args(&["--port", p]), no_env).unwrap().port, DEFAULT_PORT);
        }
    }

    #[test]
    fn tls_needs_both_halves() {
        let a = parse_args(&args(&["--tls-cert", "c.pem", "--tls-key", "k.pem"]), no_env).unwrap();
        assert_eq!(a.tls, Some(("c.pem".to_owned(), "k.pem".to_owned())));
        assert!(parse_args(&args(&["--tls-cert", "c.pem"]), no_env).is_err());
        let env = |k: &str| (k == "TLS_KEY").then(|| "k.pem".to_owned());
        assert!(parse_args(&[], env).is_err());
        let blank = |k: &str| matches!(k, "TLS_CERT" | "TLS_KEY").then(|| "  ".to_owned());
        assert_eq!(parse_args(&[], blank).unwrap().tls, None);
    }

    #[test]
    fn help_lists_every_flag() {
        let text = help_text("1.2.3");
        for flag in [
            "--port", "--host", "--name", "--config", "--maps", "--brain", "--tls-cert",
            "--tls-key", "--accept-terms", "--help", "DOORS_ACCEPT_TERMS",
        ] {
            assert!(text.contains(flag), "{flag} missing from --help");
        }
    }
}
