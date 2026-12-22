use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "offcord";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_TCP_PORT: u16 = 45454;
pub const DEFAULT_DISCOVERY_PORT: u16 = 45455;
pub const DEFAULT_MAX_FILE_SIZE_BYTES: u64 = 512 * 1024 * 1024; // 512 MiB
pub const DEFAULT_MAX_CONNECTIONS: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub profile: ProfileConfig,
    pub network: NetworkConfig,
    pub security: SecurityConfig,
    pub storage: StorageConfig,
    pub transfer: TransferConfig,
    pub phoenix: PhoenixConfig,
    pub ui: UiConfig,
    pub update: UpdateConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        let host = hostname_fallback();
        Self {
            profile: ProfileConfig {
                username: whoami_fallback(),
                device_name: host,
                status: "Online".to_string(),
                description: String::new(),
                read_receipts: false,
            },
            network: NetworkConfig {
                tcp_port: DEFAULT_TCP_PORT,
                discovery_port: DEFAULT_DISCOVERY_PORT,
                interface: None,
                enable_mdns: true,
                enable_udp_fallback: true,
                no_discovery: false,
                heartbeat_interval_secs: 15,
                peer_timeout_secs: 50,
                max_connections: DEFAULT_MAX_CONNECTIONS,
                connect_peers: Vec::new(),
                auto_reconnect: true,
            },
            security: SecurityConfig {
                auto_approve_peers: true,
                require_tls: true,
                require_e2ee: true,
                rate_limit_per_sec: 30,
                max_frame_bytes: 2 * 1024 * 1024, // 2 MiB
            },
            storage: StorageConfig {
                retention_days: 0, // 0 = keep forever
                encrypt_at_rest: true,
            },
            transfer: TransferConfig {
                download_dir: default_download_dir(),
                max_file_size_bytes: DEFAULT_MAX_FILE_SIZE_BYTES,
                chunk_size_bytes: 64 * 1024, // 64 KiB
                auto_accept: false,
            },
            phoenix: PhoenixConfig::default(),
            ui: UiConfig {
                unicode_icons: true,
                show_member_panel: true,
                bell_on_message: false,
            },
            update: UpdateConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfileConfig {
    pub username: String,
    pub device_name: String,
    pub status: String,
    pub description: String,
    pub read_receipts: bool,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self {
            username: whoami_fallback(),
            device_name: hostname_fallback(),
            status: "Online".to_string(),
            description: String::new(),
            read_receipts: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    pub tcp_port: u16,
    pub discovery_port: u16,
    pub interface: Option<String>,
    pub enable_mdns: bool,
    pub enable_udp_fallback: bool,
    pub no_discovery: bool,
    pub heartbeat_interval_secs: u64,
    pub peer_timeout_secs: u64,
    pub max_connections: usize,
    pub connect_peers: Vec<String>,
    pub auto_reconnect: bool,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            tcp_port: DEFAULT_TCP_PORT,
            discovery_port: DEFAULT_DISCOVERY_PORT,
            interface: None,
            enable_mdns: true,
            enable_udp_fallback: true,
            no_discovery: false,
            heartbeat_interval_secs: 15,
            peer_timeout_secs: 50,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            connect_peers: Vec::new(),
            auto_reconnect: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    pub auto_approve_peers: bool,
    pub require_tls: bool,
    pub require_e2ee: bool,
    pub rate_limit_per_sec: u32,
    pub max_frame_bytes: usize,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            auto_approve_peers: true,
            require_tls: true,
            require_e2ee: true,
            rate_limit_per_sec: 30,
            max_frame_bytes: 2 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub retention_days: u32,
    pub encrypt_at_rest: bool,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            retention_days: 0,
            encrypt_at_rest: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TransferConfig {
    pub download_dir: PathBuf,
    pub max_file_size_bytes: u64,
    pub chunk_size_bytes: usize,
    pub auto_accept: bool,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            download_dir: default_download_dir(),
            max_file_size_bytes: DEFAULT_MAX_FILE_SIZE_BYTES,
            chunk_size_bytes: 64 * 1024,
            auto_accept: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PhoenixConfig {
    pub enabled: bool,
    pub default_theme: String,
    pub activation_key: String,
    pub unlock_key: String,
    pub fallback_key: String,
    pub notifications: String,
    pub clear_terminal_on_enter: bool,
    pub show_branding: bool,
}

impl Default for PhoenixConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_theme: "monitor".to_string(),
            activation_key: "F12".to_string(),
            unlock_key: "F12".to_string(),
            fallback_key: "Ctrl+P".to_string(),
            notifications: "silent".to_string(),
            clear_terminal_on_enter: true,
            show_branding: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub unicode_icons: bool,
    pub show_member_panel: bool,
    pub bell_on_message: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateConfig {
    /// Automatically fetch, fast-forward pull, and rebuild when GitHub has new commits.
    pub auto_update: bool,
    /// Minutes between background GitHub update checks (minimum 5).
    pub check_interval_mins: u64,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            auto_update: true,
            check_interval_mins: 30,
        }
    }
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            unicode_icons: true,
            show_member_panel: true,
            bell_on_message: false,
        }
    }
}

impl AppConfig {
    pub fn load_or_default(config_path: Option<&Path>) -> Result<Self> {
        let path = match config_path {
            Some(p) => p.to_path_buf(),
            None => default_config_path(),
        };
        if path.exists() {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("failed to read config file {}", path.display()))?;
            let cfg: AppConfig = toml::from_str(&content)
                .with_context(|| format!("failed to parse config file {}", path.display()))?;
            cfg.validate()?;
            Ok(cfg)
        } else {
            Ok(AppConfig::default())
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self).context("failed to serialize config")?;
        fs::write(path, encoded)
            .with_context(|| format!("failed to write config file {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        let name = self.profile.username.trim();
        if name.is_empty() || name.len() > 32 {
            anyhow::bail!("username must be between 1 and 32 characters");
        }
        if self.network.max_connections == 0 || self.network.max_connections > 1024 {
            anyhow::bail!("max_connections must be between 1 and 1024");
        }
        if self.security.max_frame_bytes < 4096 || self.security.max_frame_bytes > 16 * 1024 * 1024 {
            anyhow::bail!("max_frame_bytes must be between 4 KiB and 16 MiB");
        }
        if self.transfer.chunk_size_bytes < 1024 || self.transfer.chunk_size_bytes > 1024 * 1024 {
            anyhow::bail!("chunk_size_bytes must be between 1 KiB and 1 MiB");
        }
        if self.transfer.max_file_size_bytes == 0 {
            anyhow::bail!("max_file_size_bytes must be greater than 0");
        }
        match self.phoenix.default_theme.as_str() {
            "monitor" | "file_manager" | "network" | "editor" => {}
            other => anyhow::bail!(
                "invalid phoenix theme '{other}': expected monitor, file_manager, network, or editor"
            ),
        }
        Ok(())
    }
}

pub fn project_dirs() -> Option<ProjectDirs> {
    ProjectDirs::from("org", "offcord", APP_NAME)
}

/// Home directory fallback that also works on Windows and Termux/Android,
/// where `ProjectDirs` may be unavailable.
fn fallback_home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf())
        })
}

pub fn default_config_path() -> PathBuf {
    project_dirs()
        .map(|d| d.config_dir().join("config.toml"))
        .or_else(|| fallback_home().map(|h| h.join(".offcord").join("config.toml")))
        .unwrap_or_else(|| PathBuf::from(".offcord/config.toml"))
}

pub fn default_data_dir() -> PathBuf {
    project_dirs()
        .map(|d| d.data_local_dir().to_path_buf())
        .or_else(|| fallback_home().map(|h| h.join(".offcord").join("data")))
        .unwrap_or_else(|| PathBuf::from(".offcord/data"))
}

pub fn default_download_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|d| d.join("Offcord")))
        .unwrap_or_else(|| default_data_dir().join("downloads"))
}

pub fn sanitize_username(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect();
    if cleaned.is_empty() {
        "offcord-user".to_string()
    } else {
        cleaned
    }
}

fn whoami_fallback() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .map(|s| sanitize_username(&s))
        .unwrap_or_else(|_| "offcord-user".to_string())
}

fn hostname_fallback() -> String {
    if let Ok(name) = fs::read_to_string("/etc/hostname") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(64).collect();
        }
    }
    std::env::var("HOSTNAME")
        .unwrap_or_else(|_| "linux-host".to_string())
        .chars()
        .take(64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_config_is_valid() {
        let cfg = AppConfig::default();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.phoenix.activation_key, "F12");
        assert_eq!(cfg.phoenix.default_theme, "monitor");
        assert!(!cfg.phoenix.show_branding);
        assert!(cfg.security.auto_approve_peers);
    }

    #[test]
    fn save_and_reload_config() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut cfg = AppConfig::default();
        cfg.profile.username = "Farhan".to_string();
        cfg.network.tcp_port = 50000;
        cfg.phoenix.default_theme = "network".to_string();
        cfg.save(&path).unwrap();

        let loaded = AppConfig::load_or_default(Some(&path)).unwrap();
        assert_eq!(loaded.profile.username, "Farhan");
        assert_eq!(loaded.network.tcp_port, 50000);
        assert_eq!(loaded.phoenix.default_theme, "network");
    }

    #[test]
    fn invalid_theme_rejected() {
        let mut cfg = AppConfig::default();
        cfg.phoenix.default_theme = "invalid".to_string();
        assert!(cfg.validate().is_err());
    }
}
