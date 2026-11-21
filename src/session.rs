//! 1:1 of QuiclimeSession.java: the relay session. The broker lookup, the
//! QUIC connection (netty's QuicClientCodecBuilder transport settings, ALPN
//! "quiclime", system trust store like netty's default SslContext), the
//! control handshake (probe -> request domain assignment -> wait for the
//! domain), and the stream-to-TCP bridge a joining player's connection rides.
//!
//! Stop mirrors the Java: state -> STOPPING, close the QUIC connection (the
//! Java closes quicChannel/datagramChannel), abort in-flight bridge tasks,
//! then state -> STOPPED. Every await in the session checks the stop flag so
//! a stop during startup, during the handshake or mid-accept cannot be
//! overwritten by a later event.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use crate::config::Config;
use crate::proto::{self, ClientboundControlMessage, ServerboundControlMessage};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Starting,
    Started,
    Unhealthy,
    Stopping,
    Stopped,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct BrokerResponse {
    pub id: String,
    pub host: String,
    pub port: u16,
}

pub struct Session {
    state: Mutex<State>,
    domain: Mutex<Option<String>>,
    failure_cause: Mutex<Option<String>>,
    config: RwLock<Config>,
    connection: Mutex<Option<quinn::Connection>>,
    pub(crate) stop_flag: AtomicBool,
    stop_signal: tokio::sync::Notify,
    bridges: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Session {
    pub fn new(config: Config) -> Arc<Session> {
        Arc::new(Session {
            state: Mutex::new(State::Stopped),
            domain: Mutex::new(None),
            failure_cause: Mutex::new(None),
            config: RwLock::new(config),
            connection: Mutex::new(None),
            stop_flag: AtomicBool::new(false),
            stop_signal: tokio::sync::Notify::new(),
            bridges: Mutex::new(Vec::new()),
        })
    }

    pub fn set_config(&self, config: Config) {
        *self.config.write().expect("config cell not poisoned") = config;
    }

    pub fn config(&self) -> Config {
        self.config.read().expect("config cell not poisoned").clone()
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    /// The assigned relay domain while started, for the doctor and the log.
    pub fn domain(&self) -> Option<String> {
        self.domain.lock().unwrap().clone()
    }

    pub fn status(&self) -> String {
        match self.state() {
            State::Starting => "starting".into(),
            State::Started => "started".into(),
            State::Unhealthy => format!("unhealthy: {}", self.failure_message()),
            State::Stopping => "stopping".into(),
            State::Stopped => "stopped".into(),
        }
    }

    pub fn failure_message(&self) -> String {
        self.failure_cause
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| "none recorded.".into())
    }

    /// java: startAsync — spawn the session thread, named like the original.
    pub fn start_async(self: &Arc<Self>) {
        let session = self.clone();
        let _ = std::thread::Builder::new()
            .name("e4mc_minecraft-init".into())
            .spawn(move || session.run());
    }

    /// java: stop — STOPPING, close the connection, drop stale workers, STOPPED.
    pub fn stop(&self) {
        {
            let mut st = self.state.lock().unwrap();
            if matches!(*st, State::Stopping | State::Stopped) {
                return;
            }
            *st = State::Stopping;
        }
        self.stop_flag.store(true, Ordering::SeqCst);
        self.stop_signal.notify_waiters();
        if let Some(connection) = self.connection.lock().unwrap().take() {
            // java: quicChannel.close() then datagramChannel.close().
            connection.close(0u32.into(), b"stopped");
        }
        for handle in self.bridges.lock().unwrap().drain(..) {
            handle.abort();
        }
        *self.domain.lock().unwrap() = None;
        *self.state.lock().unwrap() = State::Stopped;
    }

    pub(crate) fn stop_requested(&self) -> bool {
        self.stop_flag.load(Ordering::SeqCst)
    }

    /// java: fail — UNHEALTHY with the recorded cause.
    fn fail(&self, cause: String) {
        *self.state.lock().unwrap() = State::Unhealthy;
        *self.failure_cause.lock().unwrap() = Some(cause);
    }

    fn run(self: Arc<Self>) {
        struct Guard(Arc<Session>);
        impl Drop for Guard {
            fn drop(&mut self) {
                // Any exit that is not a clean stop leaves the session stopped,
                // like the Java's channelInactive -> state = STOPPED.
                let mut st = self.0.state.lock().unwrap();
                if !matches!(*st, State::Started | State::Unhealthy | State::Stopped) {
                    *st = State::Stopped;
                }
            }
        }
        let _guard = Guard(self.clone());

        let config = self.config();
        if !config.host_enabled {
            *self.state.lock().unwrap() = State::Stopped;
            return;
        }
        // A stop arriving before the run starts is honored: never overwrite it.
        if self.stop_requested() {
            return;
        }

        let relay = match get_relay(&config) {
            Ok(relay) => relay,
            Err(cause) => {
                self.fail(cause);
                return;
            }
        };
        if self.stop_requested() {
            return;
        }

        let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(runtime) => runtime,
            Err(cause) => {
                self.fail(format!("tokio runtime: {cause}"));
                return;
            }
        };

        let opened = runtime.block_on(connect_relay(&relay));
        let connection = match opened {
            Ok(connection) => connection,
            Err(cause) => {
                self.fail(cause);
                return;
            }
        };
        if self.stop_requested() {
            connection.close(0u32.into(), b"stopped");
            return;
        }
        *self.connection.lock().unwrap() = Some(connection.clone());

        // java: probe + request domain assignment on the control stream, then
        // wait for the domain.
        let domain = runtime.block_on(Self::handshake(
            &connection,
            &self.stop_flag,
            &self.stop_signal,
        ));
        let domain = match domain {
            Ok(domain) => domain,
            Err(cause) => {
                // A stop during the handshake is honored, not overwritten.
                if self.stop_requested() {
                    connection.close(0u32.into(), b"stopped");
                    return;
                }
                connection.close(0u32.into(), b"handshake failed");
                self.fail(cause);
                return;
            }
        };
        if self.stop_requested() {
            connection.close(0u32.into(), b"stopped");
            return;
        }
        *self.state.lock().unwrap() = State::Started;
        *self.domain.lock().unwrap() = Some(domain);

        // While started: every bidirectional stream the relay opens is one
        // joining player; bridge it to the hosted world's local listener.
        let local_target = config.local_target.clone();
        let stop_flag = &self.stop_flag;
        let stop_signal = &self.stop_signal;
        let bridges = &self.bridges;
        runtime.block_on(async move {
            loop {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let stream = tokio::select! {
                    _ = stop_signal.notified() => break,
                    stream = connection.accept_bi() => match stream {
                        Ok(stream) => stream,
                        Err(_) => break,
                    },
                };
                let target = local_target.clone();
                let handle = tokio::task::spawn(bridge(stream.0, stream.1, target));
                bridges.lock().unwrap().push(handle);
            }
            // java: quicChannel.closeFuture closes the datagram channel; a
            // clean session end closes the connection here.
            connection.close(0u32.into(), b"session end");
        });

        let mut st = self.state.lock().unwrap();
        if !matches!(*st, State::Stopped | State::Unhealthy) {
            *st = State::Stopped;
        }
    }

    async fn handshake(
        connection: &quinn::Connection,
        stop_flag: &AtomicBool,
        stop_signal: &tokio::sync::Notify,
    ) -> Result<String, String> {
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|e| format!("control stream open failed: {e}"))?;
        // java: writeAndFlush(probe), then writeAndFlush(request domain).
        send.write_all(&proto::encode_frame(&ServerboundControlMessage::ProbeCapabilities))
            .await
            .map_err(|e| format!("probe write failed: {e}"))?;
        send.write_all(&proto::encode_frame(
            &ServerboundControlMessage::RequestDomainAssignment,
        ))
        .await
        .map_err(|e| format!("domain request write failed: {e}"))?;
        loop {
            let message = tokio::select! {
                _ = stop_signal.notified() => return Err("stopped during handshake".into()),
                message = proto::decode_frame(&mut recv) => message?,
            };
            if stop_flag.load(Ordering::SeqCst) {
                return Err("stopped during handshake".into());
            }
            match message {
                ClientboundControlMessage::DomainAssignmentComplete { domain } => return Ok(domain),
                // java: dialtone_sidecar in the capabilities starts the
                // dialtone transport; unported, recorded on the seam.
                ClientboundControlMessage::HasCapabilities { .. } => continue,
                ClientboundControlMessage::RequestMessageBroadcast { message } => {
                    // java: Mirror.addMessage(message) on the client.
                    eprintln!("e4mc broadcast: {message}");
                    continue;
                }
                ClientboundControlMessage::UnknownMessage
                | ClientboundControlMessage::TicketRegistered => continue,
            }
        }
    }
}

async fn bridge(send: quinn::SendStream, recv: quinn::RecvStream, target: String) {
    if let Ok(tcp) = tokio::net::TcpStream::connect(&target).await {
        let (mut tcp_read, mut tcp_write) = tokio::io::split(tcp);
        let (mut qs, mut qr) = (send, recv);
        let up = async {
            let _ = tokio::io::copy(&mut tcp_read, &mut qs).await;
            let _ = qs.finish();
        };
        let down = async {
            let _ = tokio::io::copy(&mut qr, &mut tcp_write).await;
        };
        tokio::select! {
            _ = up => {},
            _ = down => {},
        }
    }
}

// ---------------------------------------------------------------------------
// The broker and relay connection.
// ---------------------------------------------------------------------------

// java: QuiclimeSession.getRelay.
pub fn get_relay(config: &Config) -> Result<BrokerResponse, String> {
    if !config.use_broker {
        return Ok(BrokerResponse {
            id: "custom".into(),
            host: config.relay_host.clone(),
            port: config.relay_port,
        });
    }
    let (status, body) = https_get(&config.broker_url)?;
    if status != 200 {
        return Err(format!("broker status code was {status}"));
    }
    serde_json::from_str::<BrokerResponse>(&body)
        .map_err(|e| format!("broker response parse: {e}"))
}

// java: HttpClient (system trust store). One-shot rustls TLS 1.3 client with
// the system roots; ALPN http/1.1. Used by the broker fetch and the doctor.
pub(crate) fn https_get(url: &str) -> Result<(u16, String), String> {
    let host = url
        .split("//")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .ok_or_else(|| "no host in url".to_string())?
        .to_string();
    let path = url.split(&host).nth(1).unwrap_or("/").to_string();
    let addrs: Vec<_> = (host.as_str(), 443u16)
        .to_socket_addrs_checked()?
        .into_iter()
        .filter(|a| a.is_ipv4())
        .collect();
    let addr = *addrs.first().ok_or_else(|| "no ipv4 address".to_string())?;
    let roots = load_root_certs()?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("tls config: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let server_name = host.split(':').next().unwrap_or(&host).to_string();
    let owned_name: rustls::pki_types::ServerName<'static> = server_name
        .clone()
        .try_into()
        .map_err(|e| format!("server name: {e}"))?;
    let connection = rustls::ClientConnection::new(Arc::new(tls), owned_name)
    .map_err(|e| format!("tls connect: {e}"))?;
    let socket = TcpStream::connect_timeout(&addr, Duration::from_secs(10))
        .map_err(|e| format!("tcp connect: {e}"))?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("request write: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("response read: {e}"))?;
    let body_start = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "no http header end".to_string())?;
    let headers = String::from_utf8_lossy(&raw[..body_start]).to_string();
    let status: u16 = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| "no status line".to_string())?;
    let mut body = raw[body_start + 4..].to_vec();
    // Chunked responses rejoin at the chunk boundaries; plain bodies pass through.
    if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        body = dechunk(&body)?;
    }
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let line_end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| "chunked body truncated".to_string())?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&rest[..line_end]).map_err(|_| "bad chunk size")?,
            16,
        )
        .map_err(|_| "bad chunk size")?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err("chunked body truncated".into());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

use std::io::{Read, Write};
use std::net::TcpStream;
use std::net::ToSocketAddrs;

trait ToSocketAddrsChecked {
    fn to_socket_addrs_checked(&self) -> Result<Vec<std::net::SocketAddr>, String>;
}

impl ToSocketAddrsChecked for (&str, u16) {
    fn to_socket_addrs_checked(&self) -> Result<Vec<std::net::SocketAddr>, String> {
        (self.0, self.1)
            .to_socket_addrs()
            .map(|addrs| addrs.collect())
            .map_err(|e| format!("dns: {e}"))
    }
}

// The relay and broker trust the system's roots, like netty's default client
// SslContext (no custom trust manager in the original) and the Java
// HttpClient. The old stub returning None always killed the connection.
pub(crate) fn load_root_certs() -> Result<rustls::RootCertStore, String> {
    let mut roots = rustls::RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    let mut loaded = 0usize;
    for cert in native.certs {
        if roots.add(cert).is_ok() {
            loaded += 1;
        }
    }
    if loaded == 0 {
        return Err(format!(
            "no system certificates loaded{}",
            native
                .errors
                .first()
                .map(|e| format!(" ({e})"))
                .unwrap_or_default()
        ));
    }
    Ok(roots)
}

// The QUIC connection to the relay: netty's QuicClientCodecBuilder transport
// settings (initialMaxStreamsBidirectional 512, maxIdleTimeout 10s,
// initialMaxData 4611686018427387903, stream data 1_250_000), ALPN quiclime,
// system trust store, hostname verification like the Java SslEngine.
async fn connect_relay(relay: &BrokerResponse) -> Result<quinn::Connection, String> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let roots = load_root_certs()?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut client_crypto = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("tls config: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    client_crypto.alpn_protocols = vec![b"quiclime".to_vec()];
    let mut transport = quinn::TransportConfig::default();
    transport.max_concurrent_bidi_streams(quinn::VarInt::from_u32(512));
    transport.max_idle_timeout(Some(
        quinn::IdleTimeout::try_from(Duration::from_secs(10))
            .expect("10 seconds is a valid idle timeout"),
    ));
    // initialMaxData 4611686018427387903 is QUIC's VarInt maximum.
    transport.receive_window(quinn::VarInt::MAX);
    transport.stream_receive_window(quinn::VarInt::from_u32(1_250_000));
    let mut client_config = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(client_crypto)
            .map_err(|e| format!("quic config: {e}"))?,
    ));
    client_config.transport_config(Arc::new(transport));
    let mut endpoint = quinn::Endpoint::client("0.0.0.0:0".parse().unwrap())
        .map_err(|e| format!("endpoint: {e}"))?;
    endpoint.set_default_client_config(client_config);
    let addr = tokio::net::lookup_host((relay.host.as_str(), relay.port))
        .await
        .map_err(|e| format!("dns: {e}"))?
        .find(|a| a.is_ipv4())
        .ok_or_else(|| "no ipv4 address".to_string())?;
    let connection = endpoint
        .connect(addr, relay.host.as_str())
        .map_err(|e| format!("connect: {e}"))?
        .await
        .map_err(|e| format!("quic handshake: {e}"))?;
    Ok(connection)
}
