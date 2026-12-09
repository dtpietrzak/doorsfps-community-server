//! The community server's console. On a terminal, one status line redrawn in
//! place every second (players, map, phase and clock, address). Otherwise
//! (a service, a pipe) the address is logged once at boot and nothing more.

use crate::room::{RoomHandle, RoomStatus};
use std::io::Write;
use std::net::{IpAddr, UdpSocket};
use std::time::Duration;

/// This machine's address on its default route, for the "join at" line. No
/// packet is sent: connecting a UDP socket only picks the outgoing interface.
pub fn primary_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?; // TEST-NET-1, never routed anywhere
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// `ip:port` players type. A bind address of 0.0.0.0 / :: shows the
/// machine's own address instead.
pub fn join_address(bind_host: &str, port: u16) -> String {
    let host = match bind_host.parse::<IpAddr>() {
        Ok(ip) if ip.is_unspecified() => primary_ip()
            .map(|ip| ip.to_string())
            .unwrap_or_else(|| "127.0.0.1".to_owned()),
        _ => bind_host.to_owned(),
    };
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn clock(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The status line (no ANSI codes).
pub fn status_line(status: &RoomStatus, join_at: &str) -> String {
    let timer = match status.restart_seconds_remaining {
        Some(s) if status.match_over => format!("next match in {}", clock(s)),
        _ => clock(status.match_seconds_remaining),
    };
    format!(
        "{} | {} | {}/{} players ({} bots) | {} {} | A {} - {} B | join {join_at}",
        status.server_name,
        status.map_name,
        status.humans,
        status.max_players,
        status.bots,
        status.phase,
        timer,
        status.score_a,
        status.score_b,
    )
}

/// Run the console until the process exits (spawn it on its own thread).
pub fn run_console(handle: RoomHandle, join_at: String, terminal: bool) {
    if !terminal {
        println!("Join at {join_at} (password in config.json)");
        return;
    }
    let mut out = std::io::stdout();
    loop {
        let line = status_line(&handle.status(), &join_at);
        // \r + erase line: room logs printed in between push the line down,
        // and the next redraw puts it back at the bottom.
        let _ = write!(out, "\r\x1b[2K{line}");
        let _ = out.flush();
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_address_keeps_explicit_hosts() {
        assert_eq!(join_address("192.168.1.20", 3000), "192.168.1.20:3000");
        assert_eq!(join_address("::1", 3000), "[::1]:3000");
        let any = join_address("0.0.0.0", 3000);
        assert!(any.ends_with(":3000") && !any.starts_with("0.0.0.0"), "{any}");
    }

    #[test]
    fn clock_format() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(905), "15:05");
    }
}
