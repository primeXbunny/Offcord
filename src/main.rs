use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

use offcord::app::{run_cli_drop, run_tui};
use offcord::config::{default_config_path, default_data_dir, sanitize_username, AppConfig, APP_VERSION};
use offcord::phoenix::PhoenixTheme;
use offcord::updater::{check_and_update, UpdateOutcome};

#[derive(Debug, Parser)]
#[command(
    name = "offcord",
    version = APP_VERSION,
    about = "NO INTERNET. NO CLOUD. JUST CONNECTION.\nOffline-first peer-to-peer LAN terminal communication application."
)]
struct Cli {
    /// Display username (does not change cryptographic device identity)
    #[arg(long)]
    username: Option<String>,

    /// Network interface name to bind/broadcast on (e.g. wlan0, eth0)
    #[arg(long)]
    interface: Option<String>,

    /// TCP listen port (default: 45454)
    #[arg(long)]
    port: Option<u16>,

    /// UDP broadcast discovery fallback port (default: 45455)
    #[arg(long)]
    discovery_port: Option<u16>,

    /// Disable automatic mDNS and UDP peer discovery
    #[arg(long)]
    no_discovery: bool,

    /// Connect directly to a peer IP or IP:PORT (repeatable)
    #[arg(long)]
    connect: Vec<String>,

    /// Launch directly into Phoenix Mode (disguised System Monitor UI)
    #[arg(long)]
    phoenix: bool,

    /// Phoenix Mode theme: monitor, file_manager, network, editor
    #[arg(long)]
    theme: Option<String>,

    /// Path to TOML configuration file
    #[arg(long)]
    config: Option<PathBuf>,

    /// Override data directory (useful for isolated local testing)
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Passphrase for Argon2id local key protection (or set OFFCORD_PASSPHRASE)
    #[arg(long, env = "OFFCORD_PASSPHRASE")]
    passphrase: Option<String>,

    /// Disable automatic GitHub update checks on startup
    #[arg(long)]
    no_update: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Send a file directly to a peer over the LAN (Offcord Drop)
    Drop {
        /// Path to the file to send
        file: PathBuf,
        /// Target peer IP or IP:PORT
        #[arg(long)]
        connect: String,
    },
    /// Check GitHub and update/rebuild Offcord immediately
    Update,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let has_custom_data_dir = cli.data_dir.is_some();
    let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
    // An isolated `--data-dir` gets its own config.toml so `/rename` and other config
    // changes persist on restart without touching the user's global config.
    let config_path = cli.config.clone().unwrap_or_else(|| {
        if has_custom_data_dir {
            data_dir.join("config.toml")
        } else {
            default_config_path()
        }
    });
    let mut cfg = AppConfig::load_or_default(Some(&config_path))?;
    let username_explicit = cli.username.is_some();
    if let Some(u) = cli.username {
        cfg.profile.username = sanitize_username(&u);
    }
    if let Some(iface) = cli.interface {
        cfg.network.interface = Some(iface);
    }
    if let Some(port) = cli.port {
        cfg.network.tcp_port = port;
    }
    if let Some(dport) = cli.discovery_port {
        cfg.network.discovery_port = dport;
    }
    if cli.no_discovery {
        cfg.network.no_discovery = true;
    }
    if !cli.connect.is_empty() {
        cfg.network.connect_peers.extend(cli.connect);
    }
    if cli.no_update {
        cfg.update.auto_update = false;
    }

    let phoenix_theme = cli.theme.as_deref().map(PhoenixTheme::parse);
    if let Some(t) = phoenix_theme {
        cfg.phoenix.default_theme = t.as_str().to_string();
    }
    cfg.validate()?;

    std::fs::create_dir_all(&data_dir)?;

    // Log ONLY to a private file inside data_dir so TUI rendering is never corrupted.
    // Message contents are never logged.
    init_file_logging(&data_dir);

    match cli.command {
        Some(Commands::Drop { file, connect }) => {
            run_cli_drop(cfg, &data_dir, cli.passphrase.as_deref(), &file, &connect).await
        }
        Some(Commands::Update) => {
            println!("Checking for Offcord updates...");
            match check_and_update(None).await {
                UpdateOutcome::UpToDate { detail } => {
                    println!("Offcord is already up to date ({detail}).");
                }
                UpdateOutcome::Updated {
                    from_label,
                    to_label,
                    method,
                    detail,
                    rebuilt_path,
                } => {
                    let path_note = rebuilt_path
                        .map(|p| format!(" ({})", p.display()))
                        .unwrap_or_default();
                    println!(
                        "Updated Offcord: {from_label} → {to_label} via {method}{path_note}. {detail}"
                    );
                }
                UpdateOutcome::Available {
                    current_version,
                    latest_version,
                    hint,
                } => {
                    println!(
                        "Update available: v{current_version} → v{latest_version}. {hint}"
                    );
                }
                UpdateOutcome::Skipped { reason } => {
                    println!("Update skipped: {reason}");
                }
                UpdateOutcome::Failed { error } => {
                    anyhow::bail!("update failed: {error}");
                }
            }
            Ok(())
        }
        None => {
            run_tui(
                cfg,
                &data_dir,
                cli.passphrase.as_deref(),
                cli.phoenix,
                phoenix_theme,
                username_explicit,
                Some(&config_path),
            )
            .await
        }
    }
}

fn init_file_logging(data_dir: &std::path::Path) {
    let log_path = data_dir.join("offcord.log");
    if let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o600));
        }
        let _ = tracing_subscriber::fmt()
            .with_writer(std::sync::Mutex::new(file))
            .with_ansi(false)
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
            )
            .try_init();
    }
}
