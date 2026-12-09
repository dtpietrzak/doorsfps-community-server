//! `doors_server::tls`: HTTPS + WSS on the TCP game listener, and certificate
//! reload when the PEM files change.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::routing::get;
use doors_server::tls::{
    ReloadingCertResolver, TlsListener, server_config_from_pem, webtransport_tls_from_pem,
    webtransport_tls_with_resolver,
};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

struct Pem {
    dir: std::path::PathBuf,
    cert: std::path::PathBuf,
    key: std::path::PathBuf,
    der: CertificateDer<'static>,
}

fn write_self_signed(dir: &std::path::Path, tag: &str) -> Pem {
    std::fs::create_dir_all(dir).unwrap();
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "127.0.0.1".to_owned()]).unwrap();
    let cert = dir.join(format!("{tag}.crt"));
    let key = dir.join(format!("{tag}.key"));
    std::fs::write(&cert, ck.cert.pem()).unwrap();
    std::fs::write(&key, ck.key_pair.serialize_pem()).unwrap();
    Pem {
        dir: dir.to_owned(),
        cert,
        key,
        der: ck.cert.der().clone(),
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("doors-tls-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn client_trusting(der: &CertificateDer<'static>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(der.clone()).unwrap();
    let provider = Arc::new(doors_server::tls::ring_crypto_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    TlsConnector::from(Arc::new(config))
}

async fn echo_ws(ws: WebSocketUpgrade) -> axum::response::Response {
    ws.on_upgrade(|mut socket| async move {
        while let Some(Ok(msg)) = socket.recv().await {
            if let Message::Binary(b) = msg {
                let _ = socket.send(Message::Binary(b)).await;
            }
        }
    })
}

async fn serve(pem: &Pem) -> std::net::SocketAddr {
    let config = server_config_from_pem(&pem.cert, &pem.key).unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listener = TlsListener::new(tcp, config).unwrap();
    let addr = axum::serve::Listener::local_addr(&listener).unwrap();
    let app = Router::new()
        .route("/api/status", get(|| async { "{\"online\":true}" }))
        .route("/ws", get(echo_ws));
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    addr
}

#[tokio::test]
async fn https_status_and_wss_echo() {
    let pem = write_self_signed(&scratch("serve"), "a");
    let addr = serve(&pem).await;
    let connector = client_trusting(&pem.der);

    // A plain-TCP client (no TLS) is dropped without stalling the listener.
    let mut plain = tokio::net::TcpStream::connect(addr).await.unwrap();
    plain
        .write_all(b"GET /api/status HTTP/1.1\r\n\r\n")
        .await
        .unwrap();

    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut tls = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    tls.write_all(b"GET /api/status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut body = String::new();
    tls.read_to_string(&mut body).await.unwrap();
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
    assert!(body.ends_with("{\"online\":true}"), "{body}");

    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let tls = connector
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap();
    let (mut ws, _) =
        tokio_tungstenite::client_async(format!("wss://localhost:{}/ws", addr.port()), tls)
            .await
            .unwrap();
    ws.send(tokio_tungstenite::tungstenite::Message::Binary(
        vec![1, 2, 3].into(),
    ))
    .await
    .unwrap();
    let echoed = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(echoed.into_data().to_vec(), vec![1, 2, 3]);
    drop(plain);
    let _ = std::fs::remove_dir_all(&pem.dir);
}

#[test]
fn renewed_files_are_served_after_the_check_interval() {
    let dir = scratch("reload");
    let first = write_self_signed(&dir, "live");
    let resolver = ReloadingCertResolver::new(&first.cert, &first.key, Duration::ZERO).unwrap();
    assert_eq!(resolver.current().cert[0], first.der);

    // Renewal written in place (same paths), with a later mtime.
    std::thread::sleep(Duration::from_millis(20));
    let renewed = write_self_signed(&dir, "live");
    assert_ne!(renewed.der, first.der);
    assert_eq!(resolver.current().cert[0], renewed.der);

    // A broken write keeps the last good certificate.
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&renewed.key, "not a key").unwrap();
    assert_eq!(resolver.current().cert[0], renewed.der);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_or_bad_pair_fails_at_boot() {
    let dir = scratch("bad");
    let pem = write_self_signed(&dir, "x");
    assert!(server_config_from_pem(dir.join("nope.crt"), &pem.key).is_err());
    std::fs::write(&pem.key, "junk").unwrap();
    assert!(server_config_from_pem(&pem.cert, &pem.key).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opens a QUIC connection to `port` trusting only `der`; Ok means the TLS
/// handshake passed (the session itself is refused: no rooms registered).
async fn wt_handshake(port: u16, der: &CertificateDer<'static>) -> Result<(), String> {
    let mut roots = RootCertStore::empty();
    roots.add(der.clone()).unwrap();
    let provider = Arc::new(doors_server::tls::ring_crypto_provider());
    let mut tls = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![wtransport::tls::WEBTRANSPORT_ALPN.to_vec()];
    let config = wtransport::ClientConfig::builder()
        .with_bind_default()
        .with_custom_tls(tls)
        .build();
    let endpoint = wtransport::Endpoint::client(config).unwrap();
    let url = format!("https://127.0.0.1:{port}/wt");
    match tokio::time::timeout(Duration::from_secs(5), endpoint.connect(url)).await {
        Err(_) => Err("timed out".into()),
        Ok(Ok(_)) | Ok(Err(wtransport::error::ConnectingError::SessionRejected)) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
    }
}

#[tokio::test]
async fn webtransport_serves_the_renewed_certificate_without_a_restart() {
    let dir = scratch("wt-reload");
    let first = write_self_signed(&dir, "live");
    let resolver = ReloadingCertResolver::new(&first.cert, &first.key, Duration::ZERO).unwrap();
    let tls = webtransport_tls_with_resolver(Arc::new(resolver));
    let registry = doors_server::RoomRegistry::new(Arc::new(doors_server::OpenCommunityVerifier));
    let reg = registry.clone();
    tokio::spawn(async move {
        let _ = doors_server::serve_webtransport("127.0.0.1:0".parse().unwrap(), tls, reg).await;
    });
    let mut port = None;
    for _ in 0..40 {
        port = registry.webtransport_port();
        if port.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let port = port.expect("WebTransport bound");
    assert_eq!(wt_handshake(port, &first.der).await, Ok(()));

    // Caddy's renewal lands in place; the running endpoint serves it.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let renewed = write_self_signed(&dir, "live");
    assert!(
        wt_handshake(port, &first.der).await.is_err(),
        "old cert no longer served"
    );
    assert_eq!(wt_handshake(port, &renewed.der).await, Ok(()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn webtransport_tls_fails_at_boot_on_a_bad_pair() {
    let dir = scratch("wt-bad");
    let pem = write_self_signed(&dir, "x");
    assert!(webtransport_tls_from_pem(&pem.cert, &pem.key).is_ok());
    std::fs::write(&pem.key, "junk").unwrap();
    assert!(webtransport_tls_from_pem(&pem.cert, &pem.key).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
