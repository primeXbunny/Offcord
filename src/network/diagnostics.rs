use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InterfaceSummary {
    pub name: String,
    pub ip: IpAddr,
    pub is_loopback: bool,
    pub is_ipv6: bool,
}

#[derive(Clone, Default)]
pub struct TrafficCounters {
    pub bytes_sent: Arc<AtomicU64>,
    pub bytes_received: Arc<AtomicU64>,
    pub frames_sent: Arc<AtomicU64>,
    pub frames_received: Arc<AtomicU64>,
    pub handshake_failures: Arc<AtomicU64>,
    pub rate_limited_drops: Arc<AtomicU64>,
}

impl TrafficCounters {
    pub fn record_sent(&self, bytes: usize) {
        self.bytes_sent.fetch_add(bytes as u64, Ordering::Relaxed);
        self.frames_sent.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_received(&self, bytes: usize) {
        self.bytes_received
            .fetch_add(bytes as u64, Ordering::Relaxed);
        self.frames_received.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_handshake_failure(&self) {
        self.handshake_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_rate_limit_drop(&self) {
        self.rate_limited_drops.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> NetworkDiagnostics {
        NetworkDiagnostics {
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            bytes_received: self.bytes_received.load(Ordering::Relaxed),
            frames_sent: self.frames_sent.load(Ordering::Relaxed),
            frames_received: self.frames_received.load(Ordering::Relaxed),
            handshake_failures: self.handshake_failures.load(Ordering::Relaxed),
            rate_limited_drops: self.rate_limited_drops.load(Ordering::Relaxed),
            interfaces: list_local_interfaces(None),
        }
    }
}

#[derive(Debug, Clone)]
pub struct NetworkDiagnostics {
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub frames_sent: u64,
    pub frames_received: u64,
    pub handshake_failures: u64,
    pub rate_limited_drops: u64,
    pub interfaces: Vec<InterfaceSummary>,
}

/// Enumerate real local network interfaces using `if-addrs`.
pub fn list_local_interfaces(filter: Option<&str>) -> Vec<InterfaceSummary> {
    let Ok(addrs) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in addrs {
        if let Some(name) = filter {
            if iface.name != name {
                continue;
            }
        }
        let ip = iface.ip();
        let is_loopback = iface.is_loopback();
        out.push(InterfaceSummary {
            name: iface.name,
            ip,
            is_loopback,
            is_ipv6: ip.is_ipv6(),
        });
    }
    out
}

/// Find the best non-loopback IPv4 address (optionally bound to a specific interface).
pub fn preferred_local_ipv4(filter: Option<&str>) -> Option<std::net::Ipv4Addr> {
    let addrs = list_local_interfaces(filter);
    for iface in &addrs {
        if !iface.is_loopback {
            if let IpAddr::V4(v4) = iface.ip {
                return Some(v4);
            }
        }
    }
    addrs.into_iter().find_map(|i| match i.ip {
        IpAddr::V4(v4) => Some(v4),
        _ => None,
    })
}

/// Collect IPv4 broadcast targets from local interfaces for UDP discovery fallback.
pub fn local_broadcast_targets(filter: Option<&str>, port: u16) -> Vec<std::net::SocketAddr> {
    let mut targets = Vec::new();
    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if let Some(name) = filter {
                if iface.name != name {
                    continue;
                }
            }
            if iface.is_loopback() {
                continue;
            }
            if let if_addrs::IfAddr::V4(v4) = iface.addr {
                if let Some(bcast) = v4.broadcast {
                    let addr = std::net::SocketAddr::new(IpAddr::V4(bcast), port);
                    if !targets.contains(&addr) {
                        targets.push(addr);
                    }
                }
            }
        }
    }
    // Always include limited broadcast as a fallback when no subnet broadcast was exposed.
    let global = std::net::SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::BROADCAST), port);
    if !targets.contains(&global) {
        targets.push(global);
    }
    targets
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GiB", b / GB)
    } else if b >= MB {
        format!("{:.2} MiB", b / MB)
    } else if b >= KB {
        format!("{:.1} KiB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
