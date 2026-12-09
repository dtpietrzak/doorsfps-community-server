//! TLS on the TCP game listener (HTTPS status + WSS joins) from PEM files.
//!
//! A page on an https origin can only open `wss://`, so a server that browsers
//! reach directly (an official host's `:3001`, or a community operator with a
//! real certificate) serves TLS itself. [`TlsListener`] plugs into
//! `axum::serve` like a `TcpListener`: handshakes run in their own tasks (a
//! slow or broken client never stalls accepts), and only finished TLS streams
//! reach the router. ALPN is `http/1.1` so WebSocket upgrades stay plain.
//!
//! The certificate is re-read when its files change (checked at most once a
//! minute), so a renewal written in place (Caddy's export timer on official
//! hosts) is picked up without a restart. A failed reload keeps the old
//! certificate and logs. WebTransport (QUIC) serves the same PEM pair through
//! the same resolver ([`webtransport_tls_from_pem`]), so it renews too.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::ring as ring_provider;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::server::{ClientHello, ResolvesServerCert};
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::server::TlsStream;

/// How long a client gets to finish the handshake.
pub const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the certificate files are checked for a renewal.
pub const TLS_RELOAD_CHECK_INTERVAL: Duration = Duration::from_secs(60);
/// Finished handshakes waiting for `accept` (back-pressure beyond this).
const TLS_ACCEPT_QUEUE: usize = 256;

fn load_certified_key(cert_path: &Path, key_path: &Path) -> Result<CertifiedKey, String> {
    let cert_pem = std::fs::read(cert_path)
        .map_err(|e| format!("read TLS cert {}: {e}", cert_path.display()))?;
    let key_pem =
        std::fs::read(key_path).map_err(|e| format!("read TLS key {}: {e}", key_path.display()))?;
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_pem.as_slice())
        .collect::<Result<_, _>>()
        .map_err(|e| format!("parse TLS cert {}: {e}", cert_path.display()))?;
    if certs.is_empty() {
        return Err(format!("no certificate in {}", cert_path.display()));
    }
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_pem.as_slice())
        .map_err(|e| format!("parse TLS key {}: {e}", key_path.display()))?
        .ok_or_else(|| format!("no private key in {}", key_path.display()))?;
    let signing_key = ring_provider::sign::any_supported_type(&key)
        .map_err(|e| format!("unsupported TLS key {}: {e}", key_path.display()))?;
    Ok(CertifiedKey::new(certs, signing_key))
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

struct ReloadState {
    key: Arc<CertifiedKey>,
    stamps: (Option<SystemTime>, Option<SystemTime>),
    checked_at: Instant,
}

/// Serves the PEM pair on disk, re-reading it when either file changes.
pub struct ReloadingCertResolver {
    cert_path: PathBuf,
    key_path: PathBuf,
    check_every: Duration,
    state: Mutex<ReloadState>,
}

impl std::fmt::Debug for ReloadingCertResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReloadingCertResolver")
            .field("cert_path", &self.cert_path)
            .field("key_path", &self.key_path)
            .finish_non_exhaustive()
    }
}

impl ReloadingCertResolver {
    /// Loads the pair now; an unreadable or invalid pair is an error (fail at
    /// boot, not at the first handshake).
    pub fn new(
        cert_path: impl Into<PathBuf>,
        key_path: impl Into<PathBuf>,
        check_every: Duration,
    ) -> Result<Self, String> {
        let cert_path = cert_path.into();
        let key_path = key_path.into();
        let key = Arc::new(load_certified_key(&cert_path, &key_path)?);
        let stamps = (modified(&cert_path), modified(&key_path));
        Ok(Self {
            cert_path,
            key_path,
            check_every,
            state: Mutex::new(ReloadState {
                key,
                stamps,
                checked_at: Instant::now(),
            }),
        })
    }

    /// The certificate to serve now, reloading first if it is time to check
    /// and the files changed.
    pub fn current(&self) -> Arc<CertifiedKey> {
        let mut st = match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if st.checked_at.elapsed() >= self.check_every {
            st.checked_at = Instant::now();
            let stamps = (modified(&self.cert_path), modified(&self.key_path));
            if stamps != st.stamps {
                match load_certified_key(&self.cert_path, &self.key_path) {
                    Ok(key) => {
                        st.key = Arc::new(key);
                        st.stamps = stamps;
                        eprintln!("[tls] reloaded {}", self.cert_path.display());
                    }
                    Err(e) => eprintln!("[tls] reload failed, keeping the old certificate: {e}"),
                }
            }
        }
        Arc::clone(&st.key)
    }
}

impl ResolvesServerCert for ReloadingCertResolver {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current())
    }
}

/// ring is the workspace's only rustls backend (wtransport and reqwest use it
/// too; aws-lc-rs would need a C/cmake cross toolchain for the host build).
/// rustls 0.23.48 deprecates ring's provider for lacking post-quantum key
/// exchange; switching backends is its own change.
#[allow(deprecated)]
pub fn ring_crypto_provider() -> tokio_rustls::rustls::crypto::CryptoProvider {
    ring_provider::default_provider()
}

/// A rustls server config for the game listener from a PEM cert + key.
pub fn server_config_from_pem(
    cert_path: impl Into<PathBuf>,
    key_path: impl Into<PathBuf>,
) -> Result<Arc<ServerConfig>, String> {
    let resolver = ReloadingCertResolver::new(cert_path, key_path, TLS_RELOAD_CHECK_INTERVAL)?;
    let mut config = ServerConfig::builder_with_provider(Arc::new(ring_crypto_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol versions: {e}"))?
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(resolver));
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// A rustls config for WebTransport (QUIC, TLS 1.3, ALPN `h3`) from a PEM
/// cert + key, re-read on renewal like the TCP listener's
/// ([`ReloadingCertResolver`]). Without this the QUIC side would keep the
/// boot-time certificate until it expired.
pub fn webtransport_tls_from_pem(
    cert_path: impl Into<PathBuf>,
    key_path: impl Into<PathBuf>,
) -> Result<ServerConfig, String> {
    let resolver = ReloadingCertResolver::new(cert_path, key_path, TLS_RELOAD_CHECK_INTERVAL)?;
    Ok(webtransport_tls_with_resolver(Arc::new(resolver)))
}

/// A WebTransport rustls config around any certificate resolver.
pub fn webtransport_tls_with_resolver(resolver: Arc<dyn ResolvesServerCert>) -> ServerConfig {
    let mut config = ServerConfig::builder_with_provider(Arc::new(ring_crypto_provider()))
        .with_protocol_versions(&[&tokio_rustls::rustls::version::TLS13])
        .expect("ring supports TLS 1.3")
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    config.alpn_protocols = vec![wtransport::tls::WEBTRANSPORT_ALPN.to_vec()];
    config
}

/// A WebTransport rustls config for a fixed identity (`--dev`'s self-signed
/// localhost certificate, tests). Nothing to renew.
pub fn webtransport_tls_from_identity(identity: wtransport::Identity) -> ServerConfig {
    wtransport::tls::server::build_default_tls_config(identity)
}

/// TLS over a bound `TcpListener`, for `axum::serve`.
pub struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    /// Starts accepting on `tcp`; each connection handshakes in its own task.
    pub fn new(tcp: TcpListener, config: Arc<ServerConfig>) -> io::Result<Self> {
        let local = tcp.local_addr()?;
        let acceptor = TlsAcceptor::from(config);
        let (tx, rx) = mpsc::channel(TLS_ACCEPT_QUEUE);
        tokio::spawn(async move {
            loop {
                let (stream, addr) = match tcp.accept().await {
                    Ok(pair) => pair,
                    Err(e) => {
                        // EMFILE and friends: back off instead of spinning.
                        eprintln!("[tls] accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let _ = stream.set_nodelay(true);
                let acceptor = acceptor.clone();
                let ready = tx.clone();
                tokio::spawn(async move {
                    // Scanners, plain-HTTP probes and timeouts are dropped quietly.
                    if let Ok(Ok(tls)) =
                        tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await
                    {
                        let _ = ready.send((tls, addr)).await;
                    }
                });
                if tx.is_closed() {
                    break;
                }
            }
        });
        Ok(Self { rx, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(pair) => pair,
            // The accept task only ends once this listener is gone.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}
