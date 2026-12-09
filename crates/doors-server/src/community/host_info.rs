//! The startup banner: this machine's public IP (what friends type in the
//! game) and how to open the port. The public IP is a best-effort HTTPS
//! lookup at boot, the only request the community server makes on its own.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

/// Plain-text "what is my IP" services, tried in order.
const PUBLIC_IP_ENDPOINTS: [(&str, &str); 3] =
    [("api.ipify.org", "/"), ("ifconfig.me", "/ip"), ("icanhazip.com", "/")];

pub const PORT_FORWARD_GUIDE: &str = "https://portforward.com/";
pub const PORT_FORWARD_EXPLAIN: &str =
    "https://www.noip.com/support/knowledgebase/general-port-forwarding-guide/";

/// The body of an HTTP/1.0 response when it is `200` and one IPv4 address.
pub fn parse_ip_response(raw: &[u8]) -> Option<Ipv4Addr> {
    let text = std::str::from_utf8(raw).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.lines().next()?;
    let mut parts = status.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") || parts.next()? != "200" {
        return None;
    }
    body.trim().parse().ok()
}

async fn fetch_ip(connector: &TlsConnector, host: &'static str, path: &str) -> Option<Ipv4Addr> {
    let tcp = TcpStream::connect((host, 443)).await.ok()?;
    let mut tls = connector.connect(ServerName::try_from(host).ok()?, tcp).await.ok()?;
    // HTTP/1.0: no chunked bodies, the server closes when done.
    let request = format!(
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: doors-server\r\nAccept: text/plain\r\n\r\n"
    );
    tls.write_all(request.as_bytes()).await.ok()?;
    let mut raw = Vec::new();
    // A close without TLS close_notify still leaves a full body in `raw`.
    let _ = (&mut tls).take(16 * 1024).read_to_end(&mut raw).await;
    parse_ip_response(&raw)
}

/// This machine's public IPv4 address, or `None` after `timeout` (offline,
/// blocked, or every service down).
pub async fn lookup_public_ip(timeout: Duration) -> Option<Ipv4Addr> {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = ClientConfig::builder_with_provider(Arc::new(crate::tls::ring_crypto_provider()))
    .with_safe_default_protocol_versions()
    .ok()?
    .with_root_certificates(roots)
    .with_no_client_auth();
    let connector = TlsConnector::from(Arc::new(config));
    tokio::time::timeout(timeout, async {
        for (host, path) in PUBLIC_IP_ENDPOINTS {
            if let Some(ip) = fetch_ip(&connector, host, path).await {
                return Some(ip);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

/// What to print once the server listens. `lan` is this machine's address
/// on its network; `public` the looked-up public IP.
pub fn banner(server_name: &str, port: u16, lan: Option<IpAddr>, public: Option<Ipv4Addr>) -> String {
    let line = "─".repeat(56);
    let public_line = match public {
        Some(ip) => format!("  Public IP ......  {ip}:{port}"),
        None => "  Public IP ......  (could not detect; search \"what is my IP\")".to_owned(),
    };
    let lan_line = lan.map_or(String::new(), |ip| format!("\n  This computer ..  {ip}:{port}"));
    format!(
        "\n{line}\n  DOORS  ·  {server_name}\n{line}\n  Server is running. Share your public IP with friends:\n\n{public_line}{lan_line}\n\n  ── How friends join ──────────────────────────────\n  • On doorsfps.com: Find → Custom server, then this\n    public IP:port and the password from config.json.\n    Community servers are not listed in the game.\n  • The game reaches you through the official relay, so\n    everyone (even on your own network) uses the public IP.\n  • Forward TCP port {port} on your router to this computer.\n\n  ── Port forwarding ───────────────────────────────\n  Port forwarding tells your router to send game traffic\n  on this port to your computer. Without it, nobody can\n  connect from the game.\n\n  Guides:  {PORT_FORWARD_GUIDE}\n           {PORT_FORWARD_EXPLAIN}\n\n  Tip: In your router, create a rule for TCP\n  external port {port} → this computer, port {port}.\n\n  Press Ctrl+C to stop the server.\n{line}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_a_200_with_one_ipv4_body() {
        let ok = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\n203.0.113.7\n";
        assert_eq!(parse_ip_response(ok), Some(Ipv4Addr::new(203, 0, 113, 7)));
        let http11 = b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n203.0.113.7";
        assert_eq!(parse_ip_response(http11), Some(Ipv4Addr::new(203, 0, 113, 7)));
        assert_eq!(parse_ip_response(b"HTTP/1.0 403 Forbidden\r\n\r\n203.0.113.7"), None);
        assert_eq!(parse_ip_response(b"HTTP/1.0 200 OK\r\n\r\n<html>nope</html>"), None);
        assert_eq!(parse_ip_response(b"HTTP/1.0 200 OK\r\n\r\n2001:db8::1"), None);
        assert_eq!(parse_ip_response(b"203.0.113.7"), None);
        assert_eq!(parse_ip_response(b""), None);
    }

    #[test]
    fn banner_names_the_public_address_port_and_forwarding() {
        let lan: IpAddr = "192.168.1.5".parse().unwrap();
        let b = banner("Friday", 3000, Some(lan), Some(Ipv4Addr::new(203, 0, 113, 7)));
        assert!(b.contains("DOORS  ·  Friday"));
        assert!(b.contains("Public IP ......  203.0.113.7:3000"));
        assert!(b.contains("This computer ..  192.168.1.5:3000"));
        assert!(b.contains("Forward TCP port 3000"));
        assert!(b.contains(PORT_FORWARD_GUIDE));

        let offline = banner("Friday", 3001, None, None);
        assert!(offline.contains("could not detect"));
        assert!(!offline.contains("This computer"));
        assert!(offline.contains("external port 3001"));
    }
}
