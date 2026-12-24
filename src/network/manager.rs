use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use chrono::Utc;
use rand::rngs::OsRng;
use rustls::pki_types::ServerName;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, RwLock};
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519Secret};
use zeroize::Zeroizing;

use crate::config::NetworkConfig;
use crate::identity::{LocalIdentity, PeerIdentity, PeerTrust};
use crate::network::diagnostics::TrafficCounters;
use crate::network::discovery::DiscoveredPeer;
use crate::protocol::{
    decode_frame, read_encrypted_frame, read_frame_with_size, write_encrypted_frame, write_frame,
    EncryptedFrame, Packet, WireFrame, PROTOCOL_VERSION,
};
use crate::security::{
    build_client_config, build_server_config, cert_der_hash, derive_session_key,
    generate_random_bytes, open_session_frame, sanitize_remote_text, seal_session_frame,
    sign_handshake_transcript, verify_handshake_transcript, RateLimiter,
};
use crate::storage::Storage;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const PEER_TX_QUEUE_CAP: usize = 256;
const MAX_HANDSHAKES_PER_IP: usize = 4;
const ZERO_CERT_HASH: [u8; 32] = [0u8; 32];

/// RAII reservation for a connection slot so failed handshakes never leak capacity.
struct ConnectionSlot(Arc<AtomicUsize>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_reserve_slot(slots: &Arc<AtomicUsize>, max: usize) -> Option<ConnectionSlot> {
    let mut current = slots.load(Ordering::Acquire);
    loop {
        if current >= max {
            return None;
        }
        match slots.compare_exchange_weak(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(ConnectionSlot(slots.clone())),
            Err(actual) => current = actual,
        }
    }
}

/// Cap concurrent handshake attempts from a single source IP to blunt SYN/handshake floods.
struct IpHandshakeGuard {
    map: Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
}

impl Drop for IpHandshakeGuard {
    fn drop(&mut self) {
        let mut map = self.map.lock().unwrap();
        if let Some(count) = map.get_mut(&self.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                map.remove(&self.ip);
            }
        }
    }
}

fn try_reserve_ip(
    map: &Arc<Mutex<HashMap<IpAddr, usize>>>,
    ip: IpAddr,
) -> Option<IpHandshakeGuard> {
    let mut guard = map.lock().unwrap();
    let count = guard.entry(ip).or_insert(0);
    if *count >= MAX_HANDSHAKES_PER_IP {
        return None;
    }
    *count += 1;
    Some(IpHandshakeGuard {
        map: map.clone(),
        ip,
    })
}

fn rate_limit_frame(
    counters: &TrafficCounters,
    limiter: &Arc<Mutex<RateLimiter>>,
    bytes: usize,
) -> Result<()> {
    counters.record_received(bytes);
    let cost = (bytes as f64 / 1024.0).max(1.0);
    if !limiter.lock().unwrap().allow_cost(cost) {
        counters.record_rate_limit_drop();
        bail!("incoming frame rate limit exceeded");
    }
    Ok(())
}

fn sanitize_peer_identity(peer: &mut PeerIdentity) {
    peer.username = sanitize_remote_text(&peer.username, 32);
    if peer.username.is_empty() {
        peer.username = "offcord-user".to_string();
    }
    peer.device_name = sanitize_remote_text(&peer.device_name, 64);
    peer.status = sanitize_remote_text(&peer.status, 64);
    peer.description = sanitize_remote_text(&peer.description, 256);
}

#[derive(Debug, Clone)]
pub struct PeerSessionInfo {
    pub identity: PeerIdentity,
    pub addr: SocketAddr,
    pub trust: PeerTrust,
    pub rtt_ms: Option<u64>,
    pub encrypted_tls: bool,
    pub connected_at: chrono::DateTime<Utc>,
    pub last_seen: Instant,
}

#[derive(Debug)]
pub enum NetworkEvent {
    Listening {
        addr: SocketAddr,
    },
    PeerDiscovered(DiscoveredPeer),
    PeerConnected(PeerSessionInfo),
    PeerDisconnected {
        peer_id: Uuid,
        username: String,
        reason: String,
    },
    PeerError {
        target: String,
        error: String,
    },
    PacketReceived {
        from: Uuid,
        packet: Packet,
    },
    PongReceived {
        peer_id: Uuid,
        rtt_ms: u64,
    },
}

#[derive(Debug)]
pub enum NetworkCommand {
    Connect {
        addr: SocketAddr,
    },
    SendPacket {
        peer_id: Uuid,
        packet: Packet,
    },
    BroadcastPacket {
        packet: Packet,
    },
    Disconnect {
        peer_id: Uuid,
        reason: String,
    },
    Ping {
        peer_id: Uuid,
    },
    BlockPeer {
        peer_id: Uuid,
        reason: String,
    },
    /// Update the display name advertised in new handshakes (e.g. after `/rename`).
    UpdateIdentity {
        username: String,
    },
}

struct ActivePeer {
    info: PeerSessionInfo,
    tx: mpsc::Sender<Packet>,
    cancel: CancellationToken,
}

pub struct NetworkManager {
    pub local_addr: SocketAddr,
    pub counters: TrafficCounters,
    cmd_tx: mpsc::Sender<NetworkCommand>,
}

impl NetworkManager {
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        identity: LocalIdentity,
        net_cfg: NetworkConfig,
        storage: Storage,
        require_tls: bool,
        rate_limit_per_sec: u32,
        max_frame_bytes: usize,
        event_tx: mpsc::Sender<NetworkEvent>,
        cancel: CancellationToken,
    ) -> Result<Self> {
        let listener = bind_listener(net_cfg.tcp_port, net_cfg.interface.as_deref())?;
        let local_addr = listener.local_addr()?;
        let counters = TrafficCounters::default();

        let (cmd_tx, mut cmd_rx) = mpsc::channel::<NetworkCommand>(256);
        let (tls_server, server_cert_hash) = if require_tls {
            let (cfg, hash) = build_server_config(&identity.device_name)?;
            (Some(TlsAcceptor::from(cfg)), hash)
        } else {
            (None, ZERO_CERT_HASH)
        };
        let tls_client = if require_tls {
            Some(TlsConnector::from(build_client_config()?))
        } else {
            None
        };

        let peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>> = Arc::new(RwLock::new(HashMap::new()));
        let active_slots = Arc::new(AtomicUsize::new(0));
        let inflight_by_ip: Arc<Mutex<HashMap<IpAddr, usize>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let handshake_limiter = Arc::new(Mutex::new(RateLimiter::new(
            rate_limit_per_sec.saturating_mul(4).max(20),
        )));
        let identity = Arc::new(RwLock::new(identity));
        let max_connections = net_cfg.max_connections;
        let heartbeat_secs = net_cfg.heartbeat_interval_secs.max(5);
        let timeout_secs = net_cfg.peer_timeout_secs.max(heartbeat_secs * 2);

        let _ = event_tx
            .send(NetworkEvent::Listening { addr: local_addr })
            .await;

        // 1. Accept loop
        {
            let peers = peers.clone();
            let identity = identity.clone();
            let storage = storage.clone();
            let counters = counters.clone();
            let event_tx = event_tx.clone();
            let cancel = cancel.clone();
            let tls_server = tls_server.clone();
            let active_slots = active_slots.clone();
            let inflight_by_ip = inflight_by_ip.clone();
            let handshake_limiter = handshake_limiter.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        res = listener.accept() => {
                            match res {
                                Ok((stream, addr)) => {
                                    let Some(_slot) = try_reserve_slot(&active_slots, max_connections) else {
                                        warn!(addr = %addr, "rejecting connection: max_connections reached");
                                        continue;
                                    };
                                    let Some(_ip_guard) = try_reserve_ip(&inflight_by_ip, addr.ip()) else {
                                        warn!(addr = %addr, "rejecting connection: handshake flood limit");
                                        continue;
                                    };
                                    let _ = stream.set_nodelay(true);
                                    let peers = peers.clone();
                                    let identity = identity.clone();
                                    let storage = storage.clone();
                                    let counters = counters.clone();
                                    let event_tx = event_tx.clone();
                                    let peer_cancel = cancel.child_token();
                                    let tls_server = tls_server.clone();
                                    let handshake_limiter = handshake_limiter.clone();
                                    tokio::spawn(async move {
                                        if let Err(e) = handle_inbound(
                                            stream, addr, tls_server, server_cert_hash,
                                            identity, storage, peers,
                                            counters, event_tx.clone(), peer_cancel,
                                            rate_limit_per_sec, max_frame_bytes, timeout_secs,
                                            handshake_limiter, _slot, _ip_guard
                                        ).await {
                                            debug!(addr = %addr, error = %e, "inbound peer session ended");
                                        }
                                    });
                                }
                                Err(e) => {
                                    warn!(error = %e, "TCP accept error");
                                }
                            }
                        }
                    }
                }
            });
        }

        // 2. Command dispatcher loop
        {
            let peers = peers.clone();
            let identity = identity.clone();
            let storage = storage.clone();
            let counters = counters.clone();
            let event_tx = event_tx.clone();
            let cancel = cancel.clone();
            let active_slots = active_slots.clone();
            let inflight_by_ip = inflight_by_ip.clone();
            let handshake_limiter = handshake_limiter.clone();
            tokio::spawn(async move {
                while let Some(cmd) = tokio::select! {
                    _ = cancel.cancelled() => None,
                    c = cmd_rx.recv() => c,
                } {
                    match cmd {
                        NetworkCommand::Connect { addr } => {
                            let Some(_slot) = try_reserve_slot(&active_slots, max_connections)
                            else {
                                warn!(addr = %addr, "rejecting outbound connect: max_connections reached");
                                continue;
                            };
                            let Some(_ip_guard) = try_reserve_ip(&inflight_by_ip, addr.ip()) else {
                                warn!(addr = %addr, "rejecting outbound connect: handshake flood limit");
                                continue;
                            };
                            let peers = peers.clone();
                            let identity = identity.clone();
                            let storage = storage.clone();
                            let counters = counters.clone();
                            let event_tx = event_tx.clone();
                            let peer_cancel = cancel.child_token();
                            let tls_client = tls_client.clone();
                            let handshake_limiter = handshake_limiter.clone();
                            tokio::spawn(async move {
                                if let Err(e) = handle_outbound(
                                    addr,
                                    tls_client,
                                    identity,
                                    storage,
                                    peers,
                                    counters,
                                    event_tx.clone(),
                                    peer_cancel,
                                    rate_limit_per_sec,
                                    max_frame_bytes,
                                    timeout_secs,
                                    handshake_limiter,
                                    _slot,
                                    _ip_guard,
                                )
                                .await
                                {
                                    let _ = event_tx
                                        .send(NetworkEvent::PeerError {
                                            target: addr.to_string(),
                                            error: e.to_string(),
                                        })
                                        .await;
                                }
                            });
                        }
                        NetworkCommand::SendPacket { peer_id, packet } => {
                            if let Some(p) = peers.read().await.get(&peer_id) {
                                if p.tx.try_send(packet).is_err() {
                                    warn!(peer_id = %peer_id, "outgoing peer queue full (backpressure drop)");
                                }
                            }
                        }
                        NetworkCommand::BroadcastPacket { packet } => {
                            let map = peers.read().await;
                            for (pid, p) in map.iter() {
                                if p.tx.try_send(packet.clone()).is_err() {
                                    warn!(peer_id = %pid, "broadcast queue full");
                                }
                            }
                        }
                        NetworkCommand::Disconnect { peer_id, reason } => {
                            if let Some(p) = peers.write().await.remove(&peer_id) {
                                let _ = p.tx.try_send(Packet::Disconnect { reason });
                                p.cancel.cancel();
                            }
                        }
                        NetworkCommand::Ping { peer_id } => {
                            if let Some(p) = peers.read().await.get(&peer_id) {
                                let pkt = Packet::Ping {
                                    nonce: rand::random(),
                                    sent_at_ms: Utc::now().timestamp_millis(),
                                };
                                let _ = p.tx.try_send(pkt);
                            }
                        }
                        NetworkCommand::BlockPeer { peer_id, reason } => {
                            let _ = storage.block_peer(peer_id, &reason);
                            if let Some(p) = peers.write().await.remove(&peer_id) {
                                let _ = p.tx.try_send(Packet::Disconnect {
                                    reason: "connection rejected".into(),
                                });
                                p.cancel.cancel();
                            }
                        }
                        NetworkCommand::UpdateIdentity { username } => {
                            identity.write().await.username = username;
                        }
                    }
                }
            });
        }

        // 3. Heartbeat & timeout monitor task
        {
            let peers = peers.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_secs(heartbeat_secs));
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => break,
                        _ = ticker.tick() => {
                            let now = Instant::now();
                            let mut timed_out = Vec::new();
                            {
                                let map = peers.read().await;
                                for (pid, p) in map.iter() {
                                    if now.duration_since(p.info.last_seen) > Duration::from_secs(timeout_secs) {
                                        timed_out.push(*pid);
                                    } else {
                                        let _ = p.tx.try_send(Packet::Ping {
                                            nonce: rand::random(),
                                            sent_at_ms: Utc::now().timestamp_millis(),
                                        });
                                    }
                                }
                            }
                            for pid in timed_out {
                                if let Some(p) = peers.write().await.remove(&pid) {
                                    warn!(peer_id = %pid, "peer timed out");
                                    p.cancel.cancel();
                                }
                            }
                        }
                    }
                }
            });
        }

        Ok(Self {
            local_addr,
            counters,
            cmd_tx,
        })
    }

    pub fn command_sender(&self) -> mpsc::Sender<NetworkCommand> {
        self.cmd_tx.clone()
    }

    pub async fn connect(&self, addr: SocketAddr) -> Result<()> {
        self.cmd_tx
            .send(NetworkCommand::Connect { addr })
            .await
            .context("network manager closed")
    }

    pub async fn send_packet(&self, peer_id: Uuid, packet: Packet) -> Result<()> {
        self.cmd_tx
            .send(NetworkCommand::SendPacket { peer_id, packet })
            .await
            .context("network manager closed")
    }

    pub async fn broadcast(&self, packet: Packet) -> Result<()> {
        self.cmd_tx
            .send(NetworkCommand::BroadcastPacket { packet })
            .await
            .context("network manager closed")
    }

    pub async fn disconnect(&self, peer_id: Uuid, reason: &str) -> Result<()> {
        self.cmd_tx
            .send(NetworkCommand::Disconnect {
                peer_id,
                reason: reason.to_string(),
            })
            .await
            .context("network manager closed")
    }
}

fn bind_listener(port: u16, interface: Option<&str>) -> Result<TcpListener> {
    if let Some(if_name) = interface {
        if let Some(ip) = crate::network::diagnostics::preferred_local_ipv4(Some(if_name)) {
            let std_listener = std::net::TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), port))?;
            std_listener.set_nonblocking(true)?;
            return Ok(TcpListener::from_std(std_listener)?);
        }
    }

    // Attempt dual-stack IPv6 listener first (`[::]:port` with `IPV6_V6ONLY = false`).
    if let Ok(sock) = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP)) {
        let _ = sock.set_reuse_address(true);
        let _ = sock.set_only_v6(false);
        let addr = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
        if sock.bind(&addr.into()).is_ok() && sock.listen(128).is_ok() {
            let _ = sock.set_nonblocking(true);
            if let Ok(listener) = TcpListener::from_std(sock.into()) {
                return Ok(listener);
            }
        }
    }

    // Fallback to IPv4 listener.
    let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    sock.set_reuse_address(true)?;
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    sock.bind(&addr.into())?;
    sock.listen(128)?;
    sock.set_nonblocking(true)?;
    Ok(TcpListener::from_std(sock.into())?)
}

#[allow(clippy::too_many_arguments)]
async fn handle_inbound(
    tcp: TcpStream,
    addr: SocketAddr,
    tls_acceptor: Option<TlsAcceptor>,
    server_cert_hash: [u8; 32],
    identity: Arc<RwLock<LocalIdentity>>,
    storage: Storage,
    peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>>,
    counters: TrafficCounters,
    event_tx: mpsc::Sender<NetworkEvent>,
    cancel: CancellationToken,
    rate_limit_per_sec: u32,
    max_frame_bytes: usize,
    _timeout_secs: u64,
    handshake_limiter: Arc<Mutex<RateLimiter>>,
    _slot: ConnectionSlot,
    _ip_guard: IpHandshakeGuard,
) -> Result<()> {
    let encrypted_tls = tls_acceptor.is_some();
    let cert_hash = if encrypted_tls {
        server_cert_hash
    } else {
        ZERO_CERT_HASH
    };
    if let Some(acceptor) = tls_acceptor {
        let tls_stream = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp))
            .await
            .context("TLS accept timeout")?
            .context("TLS accept failed")?;
        let peer_id = perform_server_handshake(
            tls_stream,
            addr,
            encrypted_tls,
            cert_hash,
            identity,
            storage,
            peers,
            counters,
            event_tx,
            cancel,
            rate_limit_per_sec,
            max_frame_bytes,
            handshake_limiter,
        )
        .await?;
        info!(peer_id = %peer_id, addr = %addr, "inbound TLS peer authenticated");
    } else {
        perform_server_handshake(
            tcp,
            addr,
            encrypted_tls,
            cert_hash,
            identity,
            storage,
            peers,
            counters,
            event_tx,
            cancel,
            rate_limit_per_sec,
            max_frame_bytes,
            handshake_limiter,
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_outbound(
    addr: SocketAddr,
    tls_connector: Option<TlsConnector>,
    identity: Arc<RwLock<LocalIdentity>>,
    storage: Storage,
    peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>>,
    counters: TrafficCounters,
    event_tx: mpsc::Sender<NetworkEvent>,
    cancel: CancellationToken,
    rate_limit_per_sec: u32,
    max_frame_bytes: usize,
    _timeout_secs: u64,
    handshake_limiter: Arc<Mutex<RateLimiter>>,
    _slot: ConnectionSlot,
    _ip_guard: IpHandshakeGuard,
) -> Result<()> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .with_context(|| format!("connect timeout to {addr}"))?
        .with_context(|| format!("failed to connect to {addr}"))?;
    let _ = tcp.set_nodelay(true);

    let encrypted_tls = tls_connector.is_some();
    if let Some(connector) = tls_connector {
        let server_name = ServerName::try_from("offcord.local").unwrap().to_owned();
        let tls_stream = timeout(HANDSHAKE_TIMEOUT, connector.connect(server_name, tcp))
            .await
            .context("TLS connect timeout")?
            .context("TLS handshake failed")?;
        // Bind the actual observed TLS server certificate into the Ed25519 transcript.
        // The self-signed verifier accepts any cert, so without this a LAN MITM could
        // terminate TLS and relay/modify plaintext Offcord frames undetected.
        let observed_cert_hash = tls_stream
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|certs| certs.first())
            .map(cert_der_hash)
            .unwrap_or(ZERO_CERT_HASH);
        let peer_id = perform_client_handshake(
            tls_stream,
            addr,
            encrypted_tls,
            observed_cert_hash,
            identity,
            storage,
            peers,
            counters,
            event_tx,
            cancel,
            rate_limit_per_sec,
            max_frame_bytes,
            handshake_limiter,
        )
        .await?;
        info!(peer_id = %peer_id, addr = %addr, "outbound TLS peer authenticated");
    } else {
        perform_client_handshake(
            tcp,
            addr,
            encrypted_tls,
            ZERO_CERT_HASH,
            identity,
            storage,
            peers,
            counters,
            event_tx,
            cancel,
            rate_limit_per_sec,
            max_frame_bytes,
            handshake_limiter,
        )
        .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn perform_server_handshake<S>(
    mut stream: S,
    addr: SocketAddr,
    encrypted_tls: bool,
    cert_hash: [u8; 32],
    identity: Arc<RwLock<LocalIdentity>>,
    storage: Storage,
    peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>>,
    counters: TrafficCounters,
    event_tx: mpsc::Sender<NetworkEvent>,
    cancel: CancellationToken,
    rate_limit_per_sec: u32,
    max_frame_bytes: usize,
    handshake_limiter: Arc<Mutex<RateLimiter>>,
) -> Result<Uuid>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let init = timeout(
        HANDSHAKE_TIMEOUT,
        read_frame_with_size(&mut stream, max_frame_bytes),
    )
    .await
    .context("handshake init timeout")??
    .context("peer closed during handshake")?;
    if let Err(e) = rate_limit_frame(&counters, &handshake_limiter, init.1) {
        counters.record_handshake_failure();
        return Err(e);
    }
    let (init, _) = init;

    let Packet::HandshakeInit {
        protocol_version,
        identity: mut peer_id_pub,
        nonce: client_nonce,
        ephemeral_x25519: client_eph_pub,
    } = init.payload
    else {
        counters.record_handshake_failure();
        bail!("expected HandshakeInit");
    };

    if protocol_version != PROTOCOL_VERSION {
        let _ = write_frame(
            &mut stream,
            &WireFrame::new(Packet::HandshakeReject {
                reason: "incompatible protocol version".into(),
            }),
            max_frame_bytes,
        )
        .await;
        counters.record_handshake_failure();
        bail!("incompatible protocol version");
    }

    let local = identity.read().await.clone();
    if peer_id_pub.installation_id == local.installation_id {
        bail!("self-connection ignored");
    }
    if storage.is_blocked(peer_id_pub.installation_id)? {
        let _ = write_frame(
            &mut stream,
            &WireFrame::new(Packet::HandshakeReject {
                reason: "peer blocked".into(),
            }),
            max_frame_bytes,
        )
        .await;
        bail!("blocked peer rejected");
    }
    sanitize_peer_identity(&mut peer_id_pub);

    let server_nonce = generate_random_bytes::<32>();
    let server_eph = X25519Secret::random_from_rng(OsRng);
    let server_eph_pub = X25519PublicKey::from(&server_eph).to_bytes();
    let local_x_pub = local.x25519_public_bytes();
    let server_sig = sign_handshake_transcript(
        &local.signing_key,
        &client_nonce,
        &server_nonce,
        &server_eph_pub,
        &local_x_pub,
        &cert_hash,
    );

    let resp = WireFrame::new(Packet::HandshakeResponse {
        protocol_version: PROTOCOL_VERSION,
        identity: local.to_public(),
        nonce: server_nonce,
        ephemeral_x25519: server_eph_pub,
        signature: server_sig,
    });
    let sent = write_frame(&mut stream, &resp, max_frame_bytes).await?;
    counters.record_sent(sent);

    let confirm = timeout(
        HANDSHAKE_TIMEOUT,
        read_frame_with_size(&mut stream, max_frame_bytes),
    )
    .await
    .context("handshake confirm timeout")??
    .context("peer closed before confirm")?;
    if let Err(e) = rate_limit_frame(&counters, &handshake_limiter, confirm.1) {
        counters.record_handshake_failure();
        return Err(e);
    }
    let (confirm, _) = confirm;

    let Packet::HandshakeConfirm {
        signature: client_sig,
    } = confirm.payload
    else {
        counters.record_handshake_failure();
        bail!("expected HandshakeConfirm");
    };

    let peer_vk = peer_id_pub.verifying_key()?;
    if verify_handshake_transcript(
        &peer_vk,
        &server_nonce,
        &client_nonce,
        &client_eph_pub,
        &peer_id_pub.x25519_public,
        &cert_hash,
        &client_sig,
    )
    .is_err()
    {
        counters.record_handshake_failure();
        bail!("client Ed25519 handshake signature verification failed");
    }

    // Only write TOFU/identity state AFTER Ed25519 authentication, so unauthenticated
    // scanners cannot poison the peer database.
    let trust = check_and_record_pin(&storage, &peer_id_pub, addr)?;
    if trust == PeerTrust::Blocked {
        bail!("peer key mismatch or blocked");
    }

    let session_key = derive_session_key(
        &local.x25519_secret(),
        &local_x_pub,
        &server_eph,
        &server_eph_pub,
        &peer_id_pub.x25519_public,
        &client_eph_pub,
        false,
        peer_id_pub.installation_id,
        local.installation_id,
        &cert_hash,
    )?;

    let peer_uuid = peer_id_pub.installation_id;
    run_authenticated_session(
        stream,
        peer_id_pub,
        addr,
        trust,
        encrypted_tls,
        session_key,
        peers,
        counters,
        event_tx,
        cancel,
        rate_limit_per_sec,
        max_frame_bytes,
    )
    .await;
    Ok(peer_uuid)
}

#[allow(clippy::too_many_arguments)]
async fn perform_client_handshake<S>(
    mut stream: S,
    addr: SocketAddr,
    encrypted_tls: bool,
    cert_hash: [u8; 32],
    identity: Arc<RwLock<LocalIdentity>>,
    storage: Storage,
    peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>>,
    counters: TrafficCounters,
    event_tx: mpsc::Sender<NetworkEvent>,
    cancel: CancellationToken,
    rate_limit_per_sec: u32,
    max_frame_bytes: usize,
    handshake_limiter: Arc<Mutex<RateLimiter>>,
) -> Result<Uuid>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let local = identity.read().await.clone();
    let client_nonce = generate_random_bytes::<32>();
    let client_eph = X25519Secret::random_from_rng(OsRng);
    let client_eph_pub = X25519PublicKey::from(&client_eph).to_bytes();
    let local_x_pub = local.x25519_public_bytes();

    let init = WireFrame::new(Packet::HandshakeInit {
        protocol_version: PROTOCOL_VERSION,
        identity: local.to_public(),
        nonce: client_nonce,
        ephemeral_x25519: client_eph_pub,
    });
    let sent = write_frame(&mut stream, &init, max_frame_bytes).await?;
    counters.record_sent(sent);

    let resp = timeout(
        HANDSHAKE_TIMEOUT,
        read_frame_with_size(&mut stream, max_frame_bytes),
    )
    .await
    .context("handshake response timeout")??
    .context("peer closed during handshake")?;
    if let Err(e) = rate_limit_frame(&counters, &handshake_limiter, resp.1) {
        counters.record_handshake_failure();
        return Err(e);
    }
    let (resp, _) = resp;

    let (mut peer_id_pub, server_nonce, server_eph_pub, server_sig) = match resp.payload {
        Packet::HandshakeResponse {
            protocol_version,
            identity,
            nonce,
            ephemeral_x25519,
            signature,
        } => {
            if protocol_version != PROTOCOL_VERSION {
                bail!("incompatible server protocol version");
            }
            (identity, nonce, ephemeral_x25519, signature)
        }
        Packet::HandshakeReject { reason } => {
            bail!("peer rejected connection: {reason}");
        }
        _ => {
            counters.record_handshake_failure();
            bail!("unexpected handshake response packet");
        }
    };

    if peer_id_pub.installation_id == local.installation_id {
        bail!("self-connection ignored");
    }
    if storage.is_blocked(peer_id_pub.installation_id)? {
        bail!("peer is blocked locally");
    }
    sanitize_peer_identity(&mut peer_id_pub);

    let peer_vk = peer_id_pub.verifying_key()?;
    if verify_handshake_transcript(
        &peer_vk,
        &client_nonce,
        &server_nonce,
        &server_eph_pub,
        &peer_id_pub.x25519_public,
        &cert_hash,
        &server_sig,
    )
    .is_err()
    {
        counters.record_handshake_failure();
        bail!("server Ed25519 handshake signature verification failed");
    }

    let client_sig = sign_handshake_transcript(
        &local.signing_key,
        &server_nonce,
        &client_nonce,
        &client_eph_pub,
        &local_x_pub,
        &cert_hash,
    );
    let confirm = WireFrame::new(Packet::HandshakeConfirm {
        signature: client_sig,
    });
    let sent2 = write_frame(&mut stream, &confirm, max_frame_bytes).await?;
    counters.record_sent(sent2);

    // Pinning is recorded only after Ed25519 authentication of the responder.
    let trust = check_and_record_pin(&storage, &peer_id_pub, addr)?;
    if trust == PeerTrust::Blocked {
        bail!("peer key mismatch (possible MITM) or blocked");
    }

    let session_key = derive_session_key(
        &local.x25519_secret(),
        &local_x_pub,
        &client_eph,
        &client_eph_pub,
        &peer_id_pub.x25519_public,
        &server_eph_pub,
        true,
        local.installation_id,
        peer_id_pub.installation_id,
        &cert_hash,
    )?;

    let peer_uuid = peer_id_pub.installation_id;
    run_authenticated_session(
        stream,
        peer_id_pub,
        addr,
        trust,
        encrypted_tls,
        session_key,
        peers,
        counters,
        event_tx,
        cancel,
        rate_limit_per_sec,
        max_frame_bytes,
    )
    .await;
    Ok(peer_uuid)
}

fn check_and_record_pin(
    storage: &Storage,
    peer: &PeerIdentity,
    addr: SocketAddr,
) -> Result<PeerTrust> {
    if let Some(existing) = storage.get_peer(peer.installation_id)? {
        // Strict key-pinning check: a peer UUID cannot silently swap its Ed25519 key!
        if existing.identity.ed25519_public != peer.ed25519_public {
            bail!(
                "SECURITY WARNING: peer '{}' changed Ed25519 identity key! Connection refused.",
                peer.username
            );
        }
        storage.upsert_peer(peer, existing.trust, Some(&addr.to_string()))?;
        Ok(existing.trust)
    } else {
        // Automatically approve new non-blocked peers into #global (no manual /approve step).
        let initial_trust = PeerTrust::Approved;
        storage.upsert_peer(peer, initial_trust, Some(&addr.to_string()))?;
        Ok(initial_trust)
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_authenticated_session<S>(
    stream: S,
    peer_id_pub: PeerIdentity,
    addr: SocketAddr,
    trust: PeerTrust,
    encrypted_tls: bool,
    session_key: Zeroizing<[u8; 32]>,
    peers: Arc<RwLock<HashMap<Uuid, ActivePeer>>>,
    counters: TrafficCounters,
    event_tx: mpsc::Sender<NetworkEvent>,
    cancel: CancellationToken,
    rate_limit_per_sec: u32,
    max_frame_bytes: usize,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let peer_uuid = peer_id_pub.installation_id;
    let peer_username = peer_id_pub.username.clone();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<Packet>(PEER_TX_QUEUE_CAP);
    let write_key = *session_key;
    let read_key = *session_key;
    drop(session_key);

    let info = PeerSessionInfo {
        identity: peer_id_pub.clone(),
        addr,
        trust,
        rtt_ms: None,
        encrypted_tls,
        connected_at: Utc::now(),
        last_seen: Instant::now(),
    };

    // If an older connection exists for the same peer UUID, cancel it cleanly.
    if let Some(old) = peers.write().await.insert(
        peer_uuid,
        ActivePeer {
            info: info.clone(),
            tx,
            cancel: cancel.clone(),
        },
    ) {
        old.cancel.cancel();
    }

    let _ = event_tx.send(NetworkEvent::PeerConnected(info)).await;

    // Writer task: AEAD-seal every post-handshake frame with a strictly increasing seq.
    let write_cancel = cancel.clone();
    let write_counters = counters.clone();
    let writer_task = tokio::spawn(async move {
        let mut seq: u64 = 0;
        while let Some(pkt) = tokio::select! {
            _ = write_cancel.cancelled() => None,
            p = rx.recv() => p,
        } {
            let is_dc = matches!(pkt, Packet::Disconnect { .. });
            let Ok(json) = serde_json::to_vec(&WireFrame::new(pkt)) else {
                break;
            };
            let Ok((ciphertext_b64, nonce)) = seal_session_frame(&write_key, seq, &json) else {
                break;
            };
            let frame = EncryptedFrame {
                seq,
                nonce_b64: B64.encode(nonce),
                ciphertext_b64,
            };
            match write_encrypted_frame(&mut writer, &frame, max_frame_bytes).await {
                Ok(n) => write_counters.record_sent(n),
                Err(_) => break,
            }
            seq = seq.wrapping_add(1);
            if is_dc {
                break;
            }
        }
    });

    // Reader loop: reject replays/reordering via strict sequence numbers.
    let mut rl = RateLimiter::new(rate_limit_per_sec);
    let mut expected_seq: u64 = 0;
    let mut dc_reason = "connection closed".to_string();
    loop {
        let frame_res = tokio::select! {
            _ = cancel.cancelled() => {
                dc_reason = "disconnected".to_string();
                break;
            }
            res = read_encrypted_frame(&mut reader, max_frame_bytes) => res,
        };
        match frame_res {
            Ok(Some((enc_frame, wire_bytes))) => {
                let cost = (wire_bytes as f64 / 1024.0).max(1.0);
                counters.record_received(wire_bytes);
                if enc_frame.seq != expected_seq {
                    dc_reason = "session sequence mismatch (replay or lost frame)".to_string();
                    break;
                }
                expected_seq = expected_seq.wrapping_add(1);
                let Ok(nonce_vec) = B64.decode(&enc_frame.nonce_b64) else {
                    dc_reason = "invalid frame nonce".to_string();
                    break;
                };
                let Ok(nonce): Result<[u8; 12], _> = nonce_vec.try_into() else {
                    dc_reason = "invalid frame nonce length".to_string();
                    break;
                };
                let Ok(plaintext) =
                    open_session_frame(&read_key, enc_frame.seq, &enc_frame.ciphertext_b64, &nonce)
                else {
                    dc_reason = "session frame authentication failed".to_string();
                    break;
                };
                let Ok(frame) = decode_frame(&plaintext, max_frame_bytes) else {
                    dc_reason = "malformed session frame".to_string();
                    break;
                };
                if let Some(p) = peers.write().await.get_mut(&peer_uuid) {
                    p.info.last_seen = Instant::now();
                }

                // Always answer heartbeats and disconnects promptly; rate-limit everything else.
                match frame.payload {
                    Packet::Ping { nonce, sent_at_ms } => {
                        if let Some(p) = peers.read().await.get(&peer_uuid) {
                            let _ = p.tx.try_send(Packet::Pong { nonce, sent_at_ms });
                        }
                    }
                    Packet::Pong { sent_at_ms, .. } => {
                        let rtt = (Utc::now().timestamp_millis() - sent_at_ms).max(0) as u64;
                        if let Some(p) = peers.write().await.get_mut(&peer_uuid) {
                            p.info.rtt_ms = Some(rtt);
                        }
                        let _ = event_tx
                            .send(NetworkEvent::PongReceived {
                                peer_id: peer_uuid,
                                rtt_ms: rtt,
                            })
                            .await;
                    }
                    Packet::Disconnect { reason } => {
                        dc_reason = reason;
                        break;
                    }
                    other => {
                        // Exempt file transfer chunks from chat rate limit so bulk drops run fast.
                        let is_bulk =
                            matches!(other, Packet::FileChunk { .. } | Packet::FileAck { .. });
                        if !is_bulk && !rl.allow_cost(cost) {
                            counters.record_rate_limit_drop();
                            continue;
                        }
                        let _ = event_tx
                            .send(NetworkEvent::PacketReceived {
                                from: peer_uuid,
                                packet: other,
                            })
                            .await;
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                dc_reason = format!("protocol error: {e}");
                break;
            }
        }
    }

    cancel.cancel();
    writer_task.abort();
    // Only remove and emit disconnect if our session is still the registered one.
    let mut map = peers.write().await;
    let was_active = match map.get(&peer_uuid) {
        Some(entry) if entry.cancel.is_cancelled() => {
            map.remove(&peer_uuid);
            true
        }
        None => true,
        Some(_) => false,
    };
    drop(map);

    if was_active {
        let _ = event_tx
            .send(NetworkEvent::PeerDisconnected {
                peer_id: peer_uuid,
                username: peer_username,
                reason: dc_reason,
            })
            .await;
    }
}
