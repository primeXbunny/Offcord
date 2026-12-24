use std::collections::VecDeque;
#[cfg(unix)]
use std::ffi::CString;
use std::fs;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct NetIfaceMetrics {
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub rx_rate_bps: f64,
    pub tx_rate_bps: f64,
}

#[derive(Debug, Clone)]
pub struct DiskMetrics {
    pub mount: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct SystemMetricsSnapshot {
    pub hostname: String,
    pub os_pretty: String,
    pub kernel: String,
    pub arch: String,
    pub uptime_secs: u64,
    pub load_avg: [f64; 3],
    pub cpu_percent: f64,
    pub core_count: usize,
    pub cpu_history: Vec<u64>,
    pub mem_total_kb: u64,
    pub mem_available_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub disks: Vec<DiskMetrics>,
    pub interfaces: Vec<NetIfaceMetrics>,
    pub services: Vec<(String, String)>,
}

/// Collects ONLY genuine Linux system telemetry from `/proc`, `/etc`, and `statvfs`.
/// Never fabricates resource usage numbers.
pub struct SystemMetricsCollector {
    prev_cpu: Option<(u64, u64)>, // (idle, total)
    prev_net: Vec<(String, u64, u64)>,
    prev_at: Instant,
    cpu_history: VecDeque<u64>,
    pub latest: SystemMetricsSnapshot,
}

impl Default for SystemMetricsCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemMetricsCollector {
    pub fn new() -> Self {
        let mut c = Self {
            prev_cpu: read_cpu_totals(),
            prev_net: Vec::new(),
            prev_at: Instant::now(),
            cpu_history: VecDeque::with_capacity(40),
            latest: SystemMetricsSnapshot {
                hostname: read_hostname(),
                os_pretty: read_os_pretty(),
                kernel: read_kernel(),
                arch: std::env::consts::ARCH.to_string(),
                uptime_secs: read_uptime(),
                load_avg: read_loadavg(),
                cpu_percent: 0.0,
                core_count: read_core_count(),
                cpu_history: Vec::new(),
                mem_total_kb: 0,
                mem_available_kb: 0,
                swap_total_kb: 0,
                swap_free_kb: 0,
                disks: Vec::new(),
                interfaces: Vec::new(),
                services: read_local_services(),
            },
        };
        c.refresh();
        c
    }

    pub fn refresh(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.prev_at).as_secs_f64().max(0.2);
        self.prev_at = now;

        let cpu_cur = read_cpu_totals();
        let cpu_pct = match (self.prev_cpu, cpu_cur) {
            (Some((p_idle, p_total)), Some((c_idle, c_total))) if c_total > p_total => {
                let total_d = (c_total - p_total) as f64;
                let idle_d = c_idle.saturating_sub(p_idle) as f64;
                ((total_d - idle_d) / total_d * 100.0).clamp(0.0, 100.0)
            }
            _ => self.latest.cpu_percent,
        };
        self.prev_cpu = cpu_cur;

        if self.cpu_history.len() >= 40 {
            self.cpu_history.pop_front();
        }
        self.cpu_history.push_back(cpu_pct.round() as u64);

        let (mem_total, mem_avail, swap_total, swap_free) = read_meminfo();
        let raw_net = read_net_dev();
        let mut interfaces = Vec::new();
        let mut next_prev = Vec::new();
        for (name, rx_b, tx_b, rx_p, tx_p) in raw_net {
            let (rx_rate, tx_rate) = self
                .prev_net
                .iter()
                .find(|(n, _, _)| n == &name)
                .map(|(_, prx, ptx)| {
                    (
                        rx_b.saturating_sub(*prx) as f64 / elapsed,
                        tx_b.saturating_sub(*ptx) as f64 / elapsed,
                    )
                })
                .unwrap_or((0.0, 0.0));
            next_prev.push((name.clone(), rx_b, tx_b));
            interfaces.push(NetIfaceMetrics {
                name,
                rx_bytes: rx_b,
                tx_bytes: tx_b,
                rx_packets: rx_p,
                tx_packets: tx_p,
                rx_rate_bps: rx_rate,
                tx_rate_bps: tx_rate,
            });
        }
        self.prev_net = next_prev;

        self.latest.uptime_secs = read_uptime();
        self.latest.load_avg = read_loadavg();
        self.latest.cpu_percent = cpu_pct;
        self.latest.cpu_history = self.cpu_history.iter().copied().collect();
        self.latest.mem_total_kb = mem_total;
        self.latest.mem_available_kb = mem_avail;
        self.latest.swap_total_kb = swap_total;
        self.latest.swap_free_kb = swap_free;
        self.latest.disks = read_disks();
        self.latest.interfaces = interfaces;
        self.latest.services = read_local_services();
    }
}

fn read_cpu_totals() -> Option<(u64, u64)> {
    let content = fs::read_to_string("/proc/stat").ok()?;
    let line = content.lines().next()?;
    let parts: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    if parts.len() < 4 {
        return None;
    }
    let idle = parts[3] + parts.get(4).copied().unwrap_or(0);
    let total: u64 = parts.iter().sum();
    Some((idle, total))
}

fn read_core_count() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn read_meminfo() -> (u64, u64, u64, u64) {
    let Ok(content) = fs::read_to_string("/proc/meminfo") else {
        return (0, 0, 0, 0);
    };
    let mut mem_total = 0;
    let mut mem_avail = 0;
    let mut swap_total = 0;
    let mut swap_free = 0;
    for line in content.lines() {
        let mut it = line.split_whitespace();
        let key = it.next().unwrap_or("");
        let val = it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        match key {
            "MemTotal:" => mem_total = val,
            "MemAvailable:" => mem_avail = val,
            "SwapTotal:" => swap_total = val,
            "SwapFree:" => swap_free = val,
            _ => {}
        }
    }
    (mem_total, mem_avail, swap_total, swap_free)
}

fn read_loadavg() -> [f64; 3] {
    let Ok(content) = fs::read_to_string("/proc/loadavg") else {
        return [0.0, 0.0, 0.0];
    };
    let parts: Vec<f64> = content
        .split_whitespace()
        .take(3)
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    [
        parts.first().copied().unwrap_or(0.0),
        parts.get(1).copied().unwrap_or(0.0),
        parts.get(2).copied().unwrap_or(0.0),
    ]
}

fn read_uptime() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|f| f as u64)
        .unwrap_or(0)
}

fn read_hostname() -> String {
    fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "linux".to_string())
}

fn read_kernel() -> String {
    fs::read_to_string("/proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn read_os_pretty() -> String {
    if let Ok(content) = fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(rest) = line.strip_prefix("PRETTY_NAME=") {
                return rest.trim_matches('"').to_string();
            }
        }
    }
    "Linux".to_string()
}

fn read_net_dev() -> Vec<(String, u64, u64, u64, u64)> {
    let Ok(content) = fs::read_to_string("/proc/net/dev") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in content.lines().skip(2) {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let fields: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if fields.len() >= 10 {
            out.push((
                name.trim().to_string(),
                fields[0], // rx_bytes
                fields[8], // tx_bytes
                fields[1], // rx_packets
                fields[9], // tx_packets
            ));
        }
    }
    out
}

fn disk_mounts() -> Vec<String> {
    #[cfg(windows)]
    {
        // Check the system drive plus any other drive letters that exist.
        let mut mounts = Vec::new();
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
        for letter in 'A'..='Z' {
            let root = format!("{letter}:\\");
            if letter
                .to_string()
                .eq_ignore_ascii_case(system.trim_end_matches(':'))
                || std::path::Path::new(&root).exists()
            {
                mounts.push(root);
            }
        }
        mounts
    }
    #[cfg(not(windows))]
    {
        // "/" works everywhere; add $HOME so macOS (/Users/x) and
        // Termux/Android (/data/data/com.termux/files/home) show a real disk too.
        let mut mounts = vec!["/".to_string()];
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
            if home.exists() && home != std::path::Path::new("/") {
                mounts.push(home.to_string_lossy().to_string());
            }
        }
        mounts
    }
}

fn read_disks() -> Vec<DiskMetrics> {
    let mut out = Vec::new();
    for m in disk_mounts() {
        if let Some((total, avail)) = statvfs_bytes(&m) {
            out.push(DiskMetrics {
                mount: m,
                total_bytes: total,
                available_bytes: avail,
            });
        }
    }
    out
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetDiskFreeSpaceExW(
        directory_name: *const u16,
        free_bytes_available_to_caller: *mut u64,
        total_number_of_bytes: *mut u64,
        total_number_of_free_bytes: *mut u64,
    ) -> i32;
}

#[cfg(windows)]
fn statvfs_bytes(path: &str) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = std::ffi::OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free_to_caller: u64 = 0;
    let mut total: u64 = 0;
    let mut free_total: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            &mut total,
            &mut free_total,
        )
    };
    if ok == 0 {
        None
    } else {
        Some((total, free_to_caller))
    }
}

#[cfg(unix)]
fn statvfs_bytes(path: &str) -> Option<(u64, u64)> {
    let c_path = CString::new(path).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    let frsize = stat.f_frsize as u64;
    #[allow(clippy::unnecessary_cast)]
    let total = (stat.f_blocks as u64).saturating_mul(frsize);
    #[allow(clippy::unnecessary_cast)]
    let avail = (stat.f_bavail as u64).saturating_mul(frsize);
    Some((total, avail))
}

fn read_local_services() -> Vec<(String, String)> {
    let mut list = Vec::new();
    let checks = [
        ("systemd-journald", "/run/systemd/journal/socket"),
        ("dbus-daemon", "/run/dbus/system_bus_socket"),
        ("network-stack", "/proc/net/tcp"),
        ("loopback-if", "/sys/class/net/lo/operstate"),
        ("udev-runtime", "/run/udev/control"),
    ];
    for (name, path) in checks {
        let status = if std::path::Path::new(path).exists() {
            "active"
        } else {
            "inactive"
        };
        list.push((name.to_string(), status.to_string()));
    }
    list
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours:02}h {mins:02}m")
    } else {
        format!("{hours:02}h {mins:02}m {:02}s", secs % 60)
    }
}
