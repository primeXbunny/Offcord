use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::network::diagnostics::{local_broadcast_targets, preferred_local_ipv4};
use crate::protocol::{DiscoveryBeacon, DISCOVERY_MAGIC, MDNS_SERVICE_TYPE, PROTOCOL_VERSION};

/// A peer discovered via mDNS or UDP broadcast (STRICTLY UNTRUSTED until authenticated).
#[derive(Debug, Clone)]
pub struct DiscoveredPeer {
    pub installation_id: Uuid,
    pub username: String,
    pub device_name: String,
    pub addr: SocketAddr,
    pub short_fingerprint: String,
    pub source: &'static str, // "mdns" or "udp"
}

pub struct DiscoveryConfig {
    pub installation_id: Uuid,
    pub username: String,
    pub device_name: String,
    pub short_fingerprint: String,
    pub tcp_port: u16,
    pub discovery_port: u16,
    pub interface: Option<String>,
    pub enable_mdns: bool,
    pub enable_udp_fallback: bool,
}

pub struct DiscoveryHandle {
    pub mdns_active: bool,
    pub udp_active: bool,
    cancel: CancellationToken,
    username_tx: watch::Sender<String>,
}

impl DiscoveryHandle {
    pub fn shutdown(&self) {
        self.cancel.cancel();
    }

    /// Re-announce our display name live (e.g. after `/rename`) without restarting discovery.
    pub fn update_username(&self, username: &str) {
        let _ = self.username_tx.send(username.to_string());
    }
}

/// Start mDNS/DNS-SD (`_offcord._tcp.local.`) and UDP broadcast discovery fallback.
pub fn start_discovery(
    cfg: DiscoveryConfig,
    tx: mpsc::Sender<DiscoveredPeer>,
    parent_cancel: CancellationToken,
) -> DiscoveryHandle {
    let cancel = parent_cancel.child_token();
    let (username_tx, username_rx) = watch::channel(cfg.username.clone());
    let cfg = Arc::new(cfg);
    let mut mdns_active = false;
    let mut udp_active = false;

    if cfg.enable_mdns {
        match ServiceDaemon::new() {
            Ok(daemon) => {
                mdns_active = true;
                spawn_mdns(
                    daemon,
                    cfg.clone(),
                    tx.clone(),
                    cancel.clone(),
                    username_rx.clone(),
                );
            }
            Err(e) => {
                warn!(error = %e, "mDNS unavailable; relying on UDP broadcast fallback / manual IP");
            }
        }
    }

    if cfg.enable_udp_fallback {
        udp_active = true;
        spawn_udp_discovery(cfg, tx, cancel.clone(), username_rx);
    }

    DiscoveryHandle {
        mdns_active,
        udp_active,
        cancel,
        username_tx,
    }
}

fn build_mdns_service_info(cfg: &DiscoveryConfig, username: &str) -> Option<ServiceInfo> {
    let local_ip = preferred_local_ipv4(cfg.interface.as_deref())
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let instance_name = format!(
        "offcord-{}",
        &cfg.installation_id.simple().to_string()[..12]
    );
    let host_name = format!("{}.local.", sanitize_mdns_label(&cfg.device_name));
    let ver_s = PROTOCOL_VERSION.to_string();
    let id_s = cfg.installation_id.to_string();
    let port_s = cfg.tcp_port.to_string();
    let properties = [
        ("ver", ver_s.as_str()),
        ("id", id_s.as_str()),
        ("fp", cfg.short_fingerprint.as_str()),
        ("name", username),
        ("dev", cfg.device_name.as_str()),
        ("port", port_s.as_str()),
    ];

    match ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        &instance_name,
        &host_name,
        &local_ip,
        cfg.tcp_port,
        &properties[..],
    ) {
        Ok(info) => Some(info),
        Err(e) => {
            warn!(error = %e, "failed to build mDNS ServiceInfo");
            None
        }
    }
}

fn spawn_mdns(
    daemon: ServiceDaemon,
    cfg: Arc<DiscoveryConfig>,
    tx: mpsc::Sender<DiscoveredPeer>,
    cancel: CancellationToken,
    mut username_rx: watch::Receiver<String>,
) {
    if let Some(info) = build_mdns_service_info(&cfg, username_rx.borrow().as_str()) {
        if let Err(e) = daemon.register(info) {
            warn!(error = %e, "failed to register mDNS service");
        } else {
            info!(
                service = MDNS_SERVICE_TYPE,
                port = cfg.tcp_port,
                "mDNS registered"
            );
        }
    }

    // Re-register the same service with updated TXT properties so peers see the new name live.
    let refresh_daemon = daemon.clone();
    let refresh_cfg = cfg.clone();
    let refresh_cancel = cancel.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = refresh_cancel.cancelled() => break,
                changed = username_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let username = username_rx.borrow().clone();
                    if let Some(info) = build_mdns_service_info(&refresh_cfg, &username) {
                        if let Err(e) = refresh_daemon.register(info) {
                            warn!(error = %e, "failed to re-announce mDNS service after rename");
                        } else {
                            info!(username = %username, "mDNS service re-announced");
                        }
                    }
                }
            }
        }
    });

    let receiver = match daemon.browse(MDNS_SERVICE_TYPE) {
        Ok(rx) => rx,
        Err(e) => {
            warn!(error = %e, "failed to start mDNS browse");
            let _ = daemon.shutdown();
            return;
        }
    };

    tokio::spawn(async move {
        let mut last_emitted: HashMap<Uuid, Instant> = HashMap::new();
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let evt = {
                let rx = receiver.clone();
                tokio::task::spawn_blocking(move || rx.recv_timeout(Duration::from_millis(400)))
                    .await
            };
            match evt {
                Ok(Ok(ServiceEvent::ServiceResolved(info))) => {
                    let props = info.get_properties();
                    let Some(id_str) = props.get_property_val_str("id") else {
                        continue;
                    };
                    let Ok(installation_id) = Uuid::parse_str(id_str) else {
                        continue;
                    };
                    if installation_id == cfg.installation_id {
                        continue;
                    }
                    let ver = props
                        .get_property_val_str("ver")
                        .and_then(|v| v.parse::<u16>().ok())
                        .unwrap_or(0);
                    if ver != PROTOCOL_VERSION {
                        continue;
                    }

                    // Deduplicate rapid repeated announcements (refresh every 5s).
                    if let Some(prev) = last_emitted.get(&installation_id) {
                        if prev.elapsed() < Duration::from_secs(5) {
                            continue;
                        }
                    }

                    // Prefer IPv4 address if available for broadest LAN compatibility.
                    let ip = info
                        .get_addresses()
                        .iter()
                        .find(|a| a.is_ipv4())
                        .or_else(|| info.get_addresses().iter().next())
                        .copied();
                    let Some(ip) = ip else {
                        continue;
                    };
                    last_emitted.insert(installation_id, Instant::now());
                    if last_emitted.len() > 512 {
                        last_emitted.retain(|_, t| t.elapsed() < Duration::from_secs(120));
                    }

                    let peer = DiscoveredPeer {
                        installation_id,
                        username: props
                            .get_property_val_str("name")
                            .unwrap_or("unknown")
                            .chars()
                            .take(32)
                            .collect(),
                        device_name: props
                            .get_property_val_str("dev")
                            .unwrap_or("device")
                            .chars()
                            .take(64)
                            .collect(),
                        addr: SocketAddr::new(ip, info.get_port()),
                        short_fingerprint: props
                            .get_property_val_str("fp")
                            .unwrap_or("")
                            .chars()
                            .take(24)
                            .collect(),
                        source: "mdns",
                    };
                    if cancel.is_cancelled() {
                        break;
                    }
                    if tx.send(peer).await.is_err() {
                        break;
                    }
                }
                Ok(Ok(_)) => {}
                Ok(Err(_)) => {}
                Err(_) => {}
            }
        }
        let _ = daemon.shutdown();
    });
}

fn spawn_udp_discovery(
    cfg: Arc<DiscoveryConfig>,
    tx: mpsc::Sender<DiscoveredPeer>,
    cancel: CancellationToken,
    mut username_rx: watch::Receiver<String>,
) {
    tokio::spawn(async move {
        let socket = match create_reusable_udp_socket(cfg.discovery_port) {
            Ok(s) => s,
            Err(e) => {
                warn!(error = %e, port = cfg.discovery_port, "UDP discovery bind failed");
                return;
            }
        };
        let sock = Arc::new(socket);
        let recv_sock = sock.clone();
        let recv_cfg = cfg.clone();
        let recv_cancel = cancel.clone();
        let recv_username_rx = username_rx.clone();

        // Receiver task
        let recv_task = tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            let mut last_emitted: HashMap<Uuid, Instant> = HashMap::new();
            loop {
                tokio::select! {
                    _ = recv_cancel.cancelled() => break,
                    res = recv_sock.recv_from(&mut buf) => {
                        let Ok((n, src)) = res else {
                            continue;
                        };
                        let Ok(beacon) = serde_json::from_slice::<DiscoveryBeacon>(&buf[..n]) else {
                            continue;
                        };
                        if beacon.magic != DISCOVERY_MAGIC || beacon.protocol_version != PROTOCOL_VERSION {
                            continue;
                        }
                        if beacon.installation_id == recv_cfg.installation_id {
                            continue;
                        }
                        // Reply directly to discovery beacons so newcomers find us immediately.
                        if !beacon.is_response {
                            let reply = DiscoveryBeacon::new(
                                recv_cfg.installation_id,
                                recv_username_rx.borrow().clone(),
                                recv_cfg.device_name.clone(),
                                recv_cfg.tcp_port,
                                recv_cfg.short_fingerprint.clone(),
                                true,
                            );
                            if let Ok(bytes) = serde_json::to_vec(&reply) {
                                let _ = recv_sock.send_to(&bytes, src).await;
                            }
                        }

                        if let Some(prev) = last_emitted.get(&beacon.installation_id) {
                            if prev.elapsed() < Duration::from_secs(5) {
                                continue;
                            }
                        }
                        last_emitted.insert(beacon.installation_id, Instant::now());
                        if last_emitted.len() > 512 {
                            last_emitted.retain(|_, t| t.elapsed() < Duration::from_secs(120));
                        }

                        let peer = DiscoveredPeer {
                            installation_id: beacon.installation_id,
                            username: beacon.username.chars().take(32).collect(),
                            device_name: beacon.device_name.chars().take(64).collect(),
                            addr: SocketAddr::new(src.ip(), beacon.tcp_port),
                            short_fingerprint: beacon.short_fingerprint.chars().take(24).collect(),
                            source: "udp",
                        };
                        debug!(peer = %peer.username, addr = %peer.addr, "UDP peer discovered");
                        if recv_cancel.is_cancelled() {
                            break;
                        }
                        if tx.send(peer).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });

        // Broadcaster loop (fires immediately, every 5 seconds, and right after a rename).
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                _ = ticker.tick() => {}
                res = username_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
            let beacon = DiscoveryBeacon::new(
                cfg.installation_id,
                username_rx.borrow().clone(),
                cfg.device_name.clone(),
                cfg.tcp_port,
                cfg.short_fingerprint.clone(),
                false,
            );
            if let Ok(bytes) = serde_json::to_vec(&beacon) {
                let targets = local_broadcast_targets(cfg.interface.as_deref(), cfg.discovery_port);
                for target in targets {
                    let _ = sock.send_to(&bytes, target).await;
                }
            }
        }
        recv_task.abort();
    });
}

fn create_reusable_udp_socket(port: u16) -> anyhow::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    sock.set_reuse_port(true).ok();
    sock.set_broadcast(true)?;
    sock.set_nonblocking(true)?;
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    sock.bind(&addr.into())?;
    Ok(UdpSocket::from_std(sock.into())?)
}

fn sanitize_mdns_label(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "offcord-host".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn update_username_re_announces_live() {
        let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let discovery_port = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.local_addr().unwrap().port()
        };

        let cfg = DiscoveryConfig {
            installation_id: Uuid::new_v4(),
            username: "OldName".into(),
            device_name: "host".into(),
            short_fingerprint: "fp".into(),
            tcp_port: 45454,
            discovery_port,
            interface: None,
            enable_mdns: false,
            enable_udp_fallback: true,
        };
        let (peer_tx, _peer_rx) = mpsc::channel(8);
        let handle = start_discovery(cfg, peer_tx, CancellationToken::new());

        let ask = async || {
            let beacon = DiscoveryBeacon::new(
                Uuid::new_v4(),
                "Probe".into(),
                "probe".into(),
                12345,
                "pfp".into(),
                false,
            );
            probe
                .send_to(
                    &serde_json::to_vec(&beacon).unwrap(),
                    ("127.0.0.1", discovery_port),
                )
                .await
                .unwrap();
            let mut buf = [0u8; 2048];
            let (n, _) = tokio::time::timeout(Duration::from_secs(3), probe.recv_from(&mut buf))
                .await
                .expect("discovery beacon reply timed out")
                .unwrap();
            serde_json::from_slice::<DiscoveryBeacon>(&buf[..n]).unwrap()
        };

        assert_eq!(ask().await.username, "OldName");
        handle.update_username("NewName");
        assert_eq!(ask().await.username, "NewName");
        handle.shutdown();
    }
}
