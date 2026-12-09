//! `doors-server`: the DoorsFPS community server. One password-protected
//! room for friends, with bots, map rotation and an intermission map vote.
//! See `doors-server --help`, README.md and TERMS.md.
//!
//! DO NOT REMOVE OR BYPASS THE TERMS OF USE CHECK (`require_terms_acceptance`
//! below). See `community::terms` for why.

use doors_bot_builtin::BuiltinBotBrain;
use doors_bot_protocol::{BotBrain, SubprocessBrain};
use doors_server::community::cli::{help_text, parse_args};
use doors_server::community::console::{join_address, primary_ip, run_console};
use doors_server::community::host_info::{banner, lookup_public_ip};
use doors_server::community::terms::{
    TERMS_ACCEPT_ENV, TERMS_VERSION, require_terms_acceptance,
};
use doors_server::community::{
    COMMUNITY_JOIN_PASSWORD_REQUIRED, MapPlanError, brain_command, community_room_config,
    config_path_candidates, config_summary, find_maps_root, map_dir_candidates, plan_maps,
};
use doors_server::brain_router::RoleRoutedBrain;
use doors_server::config::{ServerConfig, load_server_config_file};
use doors_server::lifecycle::shutdown_signal;
use doors_server::maps::{COMMUNITY_MAP_POOLS, MapStore};
use doors_server::tls::{TlsListener, server_config_from_pem};
use doors_server::{OpenCommunityVerifier, RoomRegistry, RunningRoom, build_http_ws_router, serve_webtransport};
use std::io::{BufRead, IsTerminal, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn exit_with(message: impl AsRef<str>) -> ! {
    eprintln!("{}", message.as_ref());
    std::process::exit(1);
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

fn seed() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| (d.as_nanos() as u64 ^ (d.as_secs() << 20)) as u32)
        .unwrap_or(0x2026_1206)
}

/// First readable config.json, or defaults (with where we looked).
fn load_config(candidates: &[PathBuf]) -> (ServerConfig, Option<PathBuf>) {
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        match load_server_config_file(path) {
            Ok(cfg) => return (cfg, Some(path.clone())),
            Err(e) => eprintln!("config: {e}"),
        }
    }
    (ServerConfig::default(), None)
}

fn list(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| format!("  - {}", p.display())).collect::<Vec<_>>().join("\n")
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_args(&argv, |k| std::env::var(k).ok()).unwrap_or_else(|e| exit_with(e));
    if args.help {
        print!("{}", help_text(VERSION));
        return Ok(());
    }

    println!("Doors community server {VERSION}");
    let terms = require_terms_acceptance(
        args.accept_terms,
        std::env::var(TERMS_ACCEPT_ENV).ok().as_deref(),
        std::io::stdin().is_terminal(),
        |prompt| {
            print!("{prompt}");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            std::io::stdin().lock().read_line(&mut line).ok()?;
            Some(line)
        },
    )
    .unwrap_or_else(|e| exit_with(e));
    println!("Terms of Use {TERMS_VERSION} accepted ({}).", terms.label());

    let exe_dir = exe_dir();
    let config_candidates = config_path_candidates(args.config.as_deref(), exe_dir.as_deref());
    let (config, config_path) = load_config(&config_candidates);
    if config.password.is_none() {
        let where_ = match &config_path {
            Some(p) => format!("Config file: {}", p.display()),
            None => format!("Looked for config.json in:\n{}", list(&config_candidates)),
        };
        exit_with(format!("{COMMUNITY_JOIN_PASSWORD_REQUIRED}\n{where_}"));
    }
    match &config_path {
        Some(p) => println!("Config: {} ({})", p.display(), config_summary(&config)),
        None => println!("Config: defaults ({})", config_summary(&config)),
    }

    let map_candidates = map_dir_candidates(args.maps.as_deref(), exe_dir.as_deref());
    let maps_root = find_maps_root(&map_candidates).unwrap_or_else(|| {
        exit_with(format!(
            "No maps found (a maps folder holds arena/*.doors.json). Searched:\n{}",
            list(&map_candidates)
        ))
    });
    let store = MapStore::load_pools(&maps_root, COMMUNITY_MAP_POOLS)?;
    let pick_seed = seed();
    let plan = plan_maps(&store, &config, |n| (pick_seed as usize) % n).unwrap_or_else(|e| {
        exit_with(match e {
            MapPlanError::NoMaps => format!(
                "No map files in {}",
                maps_root.join("arena").display()
            ),
            MapPlanError::RotationEmpty { requested, available } => format!(
                "No maps from mapRotation could be resolved.\nRequested: {}. Available: {}",
                requested.join(", "),
                available.join(", ")
            ),
        })
    });
    for name in &plan.missing {
        println!("map: {name} not found in {}", maps_root.display());
    }
    println!(
        "Maps: {} (starting on {})",
        plan.catalog.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "),
        plan.start.name
    );

    let brain: Box<dyn BotBrain> = match brain_command(args.brain.as_deref(), &config) {
        Some(cmd) => {
            println!("Bot brain: {}", cmd.join(" "));
            let rest: Vec<&str> = cmd[1..].iter().map(String::as_str).collect();
            let command = SubprocessBrain::spawn(&cmd[0], &rest, "doors-server")
                .unwrap_or_else(|e| exit_with(format!("could not start the bot brain: {e}")));
            Box::new(RoleRoutedBrain::command(Box::new(command), Box::new(BuiltinBotBrain::new())))
        }
        None => Box::new(BuiltinBotBrain::new()),
    };

    let room_config = community_room_config(&config, &args.name, &plan, seed());
    let room = RunningRoom::spawn(room_config, Arc::clone(&plan.start.collision), Some(brain));
    let handle = room.handle.clone();
    let registry = RoomRegistry::new(Arc::new(OpenCommunityVerifier));
    registry.insert(room.handle.clone(), true);

    let ip: IpAddr = args
        .host
        .parse()
        .unwrap_or_else(|_| exit_with(format!("--host {} is not an IP address", args.host)));
    let addr = SocketAddr::new(ip, args.port);

    // WebTransport needs a certificate browsers trust: a real one (--tls-*),
    // or --dev's self-signed localhost identity for local testing.
    // A real certificate is re-read on renewal, like the WSS listener's.
    let wt_tls = match &args.tls {
        Some((cert, key)) => Some(
            doors_server::tls::webtransport_tls_from_pem(cert, key)
                .unwrap_or_else(|e| exit_with(format!("WebTransport TLS: {e}"))),
        ),
        None if args.dev => Some(doors_server::tls::webtransport_tls_from_identity(
            wtransport::Identity::self_signed(["localhost", "127.0.0.1"])?,
        )),
        None => None,
    };
    let webtransport = wt_tls.is_some();
    if let Some(tls) = wt_tls {
        let wt_reg = registry.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_webtransport(addr, tls, wt_reg).await {
                eprintln!("[doors-server] WebTransport stopped: {e}");
            }
        });
    }

    let app = build_http_ws_router(registry);
    let tcp = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| exit_with(format!("could not listen on {addr}: {e}")));
    let scheme = if args.tls.is_some() { "https" } else { "http" };
    let wt = if webtransport { format!(", WebTransport on udp/{}", args.port) } else { String::new() };
    println!("Listening on {scheme}://{addr} (/api/status, /ws{wt})");

    let bind_ip: IpAddr = args.host.parse().expect("parsed above");
    let lan = if bind_ip.is_unspecified() { primary_ip() } else { Some(bind_ip) };
    let public = lookup_public_ip(Duration::from_secs(4)).await;
    println!("{}", banner(&args.name, args.port, lan, public));
    let join_at = match public {
        Some(ip) if bind_ip.is_unspecified() => format!("{ip}:{}", args.port),
        _ => join_address(&args.host, args.port),
    };
    let terminal = std::io::stdout().is_terminal();
    std::thread::spawn(move || run_console(handle, join_at, terminal));

    match &args.tls {
        Some((cert, key)) => {
            let config = server_config_from_pem(cert, key).unwrap_or_else(|e| exit_with(e));
            axum::serve(TlsListener::new(tcp, config)?, app)
                .with_graceful_shutdown(shutdown_signal())
                .await?;
        }
        None => {
            axum::serve(tcp, app).with_graceful_shutdown(shutdown_signal()).await?;
        }
    }
    println!("\nStopping…");
    drop(room);
    Ok(())
}
