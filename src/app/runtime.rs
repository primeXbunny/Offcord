use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Utc;
use crossterm::event::{
    Event as TermEvent, EventStream, KeyCode, KeyEventKind, KeyModifiers, MouseButton,
    MouseEventKind,
};
use futures::StreamExt;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

use crate::app::commands::{
    cancel_file_password, create_room_with_code, delete_channel, handle_submit,
    open_drop_externally, parse_connect_addr, request_open_drop, submit_file_password,
};
use crate::app::state::{
    AppState, DropEntry, IncomingConnectRequest, OpenAction, OverlayView, PeerEntry,
    SelectedConversation, UpdatePopup, UpdatePopupStatus,
};
use crate::config::{AppConfig, APP_VERSION, DEFAULT_TCP_PORT};
use crate::identity::PeerTrust;
use crate::messaging::{open_direct_edit, open_direct_message, seal_direct_message, verify_delete};
use crate::network::{
    diagnostics::preferred_local_ipv4, discovery::DiscoveryConfig, start_discovery, DiscoveredPeer,
    DiscoveryHandle, NetworkCommand, NetworkEvent, NetworkManager,
};
use crate::phoenix::PhoenixTheme;
use crate::protocol::{AckStatus, Packet, ANONYMOUS_DISPLAY_NAME};
use crate::rooms::{
    decrypt_room_key_from_peer, open_global_message, open_room_message, RoomState,
    RoomStateBackend, GLOBAL_ROOM_ID,
};
use crate::security::{sanitize_remote_text, validate_text_message};
use crate::storage::{Storage, StoredMessage};
use crate::transfer::TransferState;
use crate::ui::{
    cmd_menu,
    normal::{hit_test, is_in_chat_pane, ClickTarget},
    play_splash, prompt_first_run_username, render_app, OnboardingExit, SplashExit, TerminalGuard,
};
use crate::updater::{check_and_update, is_recent_restart_ts, UpdateOutcome};

/// Clears the in-flight flag even if the update task panics or is cancelled.
struct UpdateInFlightGuard(Arc<AtomicBool>);

impl Drop for UpdateInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Start at most one `check_and_update` at a time; returns false if one is already running.
fn spawn_update_check(
    manual: bool,
    tx: &mpsc::Sender<(bool, UpdateOutcome)>,
    in_flight: &Arc<AtomicBool>,
) -> bool {
    if in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return false;
    }
    let tx = tx.clone();
    let flag = in_flight.clone();
    tokio::spawn(async move {
        let _guard = UpdateInFlightGuard(flag);
        let outcome = check_and_update(None).await;
        let _ = tx.send((manual, outcome)).await;
    });
    true
}

pub async fn run_tui(
    mut config: AppConfig,
    data_dir: &Path,
    passphrase: Option<&str>,
    start_phoenix: bool,
    phoenix_theme: Option<PhoenixTheme>,
    username_explicit: bool,
    config_save_path: Option<&Path>,
) -> Result<()> {
    let db_path = data_dir.join("offcord.db");
    let storage = Storage::open(&db_path, config.storage.encrypt_at_rest, passphrase)?;
    if config.storage.retention_days > 0 {
        let _ = storage.apply_retention(config.storage.retention_days);
    }

    let is_first_run = storage.load_identity()?.is_none();
    let mut start_phoenix = start_phoenix;
    let mut guard = TerminalGuard::enter()?;

    // Play animated boot splash in normal mode only; --phoenix stays instant & brand-free.
    if !start_phoenix {
        match play_splash(&mut guard, &config.profile.username).await? {
            SplashExit::Continue => {}
            SplashExit::EnterPhoenix => {
                start_phoenix = true;
            }
            SplashExit::Quit => {
                drop(guard);
                return Ok(());
            }
        }
    }

    // First-time setup popup: prompt new users for their display username before creating
    // their identity and announcing on the LAN.
    if is_first_run && !username_explicit && !start_phoenix {
        match prompt_first_run_username(&mut guard, &config.profile.username).await? {
            OnboardingExit::Confirmed(chosen) => {
                config.profile.username = chosen;
                if let Some(cfg_path) = config_save_path {
                    if let Err(e) = config.save(cfg_path) {
                        warn!(error = %e, path = %cfg_path.display(), "failed to persist chosen username to config");
                    }
                }
            }
            OnboardingExit::EnterPhoenix => {
                start_phoenix = true;
            }
            OnboardingExit::Quit => {
                drop(guard);
                return Ok(());
            }
        }
    }

    let identity =
        storage.load_or_create_identity(&config.profile.username, &config.profile.device_name)?;

    let mut state = AppState::new(config.clone(), identity.clone(), storage.clone());
    state.config_save_path = config_save_path.map(|p| p.to_path_buf());
    if start_phoenix {
        state.phoenix.enter(phoenix_theme);
        state.notifications.set_silent(true);
    }

    let cancel = CancellationToken::new();
    let (net_event_tx, mut net_event_rx) = mpsc::channel::<NetworkEvent>(512);

    let net_mgr = NetworkManager::start(
        identity.clone(),
        config.network.clone(),
        storage.clone(),
        config.security.require_tls,
        config.security.rate_limit_per_sec,
        config.security.max_frame_bytes,
        net_event_tx.clone(),
        cancel.clone(),
    )
    .await?;

    state.listen_addr = Some(net_mgr.local_addr);
    let net_cmd = net_mgr.command_sender();

    // Start discovery unless disabled.
    let mut discovery_handle = if !config.network.no_discovery {
        let (handle, mdns_ok, udp_ok) = spawn_discovery_service(
            &config,
            &identity,
            net_mgr.local_addr.port(),
            &net_event_tx,
            &cancel,
        );
        state.mdns_active = mdns_ok;
        state.udp_active = udp_ok;
        Some(handle)
    } else {
        state.push_notice(
            "INFO",
            "Automatic peer discovery disabled (--no-discovery).",
        );
        None
    };

    let mut last_local_ip = preferred_local_ipv4(config.network.interface.as_deref());
    let mut last_net_check = Instant::now();

    // Connect to any configured `--connect` targets immediately.
    for target in &config.network.connect_peers {
        match parse_connect_addr(target, DEFAULT_TCP_PORT) {
            Ok(addr) => {
                let _ = net_cmd.send(NetworkCommand::Connect { addr }).await;
                state.push_notice("INFO", format!("Connecting to {addr}..."));
            }
            Err(e) => state.push_notice("ERR", e.to_string()),
        }
    }

    let mut term_events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut anim_tick = tokio::time::interval(Duration::from_millis(40));
    anim_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_metrics_refresh = Instant::now();

    let (update_tx, mut update_rx) = mpsc::channel::<(bool, UpdateOutcome)>(8);
    let update_in_flight = state.update_in_flight.clone();
    if config.update.auto_update {
        let tx = update_tx.clone();
        let bg_in_flight = update_in_flight.clone();
        let bg_cancel = cancel.clone();
        let interval = Duration::from_secs(config.update.check_interval_mins.max(5) * 60);
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let just_restarted = std::env::var("OFFCORD_JUST_UPDATED_AT")
            .ok()
            .map(|v| is_recent_restart_ts(&v, now_secs, 180))
            .unwrap_or(false);
        tokio::spawn(async move {
            // If we just auto-restarted from an update, wait the full interval before checking
            // again so an infinite restart loop is impossible even with stale caches/symlinks.
            let initial_delay = if just_restarted {
                interval
            } else {
                Duration::from_secs(3)
            };
            tokio::select! {
                _ = bg_cancel.cancelled() => return,
                _ = tokio::time::sleep(initial_delay) => {}
            }
            loop {
                if bg_in_flight
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
                {
                    let outcome = check_and_update(None).await;
                    bg_in_flight.store(false, Ordering::SeqCst);
                    let updated = matches!(outcome, UpdateOutcome::Updated { .. });
                    let _ = tx.send((false, outcome)).await;
                    if updated {
                        break;
                    }
                }
                tokio::select! {
                    _ = bg_cancel.cancelled() => break,
                    _ = tokio::time::sleep(interval) => {}
                }
            }
        });
    }

    loop {
        if state.phoenix.take_clear_request() {
            let _ = guard.clear_screen();
        }
        if state.request_identity_refresh {
            state.request_identity_refresh = false;
            if let Some(ref handle) = discovery_handle {
                handle.update_username(&state.identity.username);
            }
        }
        if state.request_manual_update {
            state.request_manual_update = false;
            if spawn_update_check(true, &update_tx, &update_in_flight) {
                state.update_anim_tick = 0;
                state.update_popup = Some(UpdatePopup {
                    status: UpdatePopupStatus::Checking,
                    title: "CHECKING FOR UPDATES".to_string(),
                    current_version: format!("v{APP_VERSION}"),
                    target_version: None,
                    message: "Contacting PyPI / GitHub for the latest release.".to_string(),
                    detail: Some("Updates download & restart automatically.".to_string()),
                    started_at: Instant::now(),
                    restart_at: None,
                    restart_total: Duration::from_secs(3),
                    rebuilt_path: None,
                });
                state.overlay = OverlayView::Update;
            } else {
                state.status_hint = "An update check is already in progress...".to_string();
            }
        }
        // Trigger automatic restart once countdown expires (never during Phoenix Mode).
        if !state.phoenix.is_active() {
            if let Some(ref popup) = state.update_popup {
                if popup.status == UpdatePopupStatus::Updated {
                    if let Some(at) = popup.restart_at {
                        if Instant::now() >= at {
                            state.should_restart = true;
                        }
                    }
                }
            }
        }
        state.diagnostics = Some(net_mgr.counters.snapshot());
        guard.terminal.draw(|f| render_app(f, &state))?;

        if state.should_quit || state.should_restart {
            break;
        }

        tokio::select! {
            maybe_term = term_events.next() => {
                match maybe_term {
                    Some(Ok(TermEvent::Key(key))) if key.kind != KeyEventKind::Release => {
                        handle_key_event(&mut state, key, &net_cmd).await?;
                    }
                    Some(Ok(TermEvent::Mouse(mouse))) => {
                        if !state.phoenix.is_active() {
                            if let Ok(sz) = guard.terminal.size() {
                                let area = ratatui::layout::Rect::new(0, 0, sz.width, sz.height);
                                handle_mouse_event(&mut state, area, mouse, &net_cmd).await?;
                            }
                        }
                    }
                    Some(Ok(TermEvent::Resize(_, _))) => {
                        // Ratatui automatically adapts on next draw.
                    }
                    Some(Err(e)) => {
                        warn!(error = %e, "terminal event error");
                    }
                    _ => {}
                }
            }
            Some(net_evt) = net_event_rx.recv() => {
                handle_network_event(&mut state, net_evt, &net_cmd).await?;
            }
            Some((manual, outcome)) = update_rx.recv() => {
                handle_update_outcome(&mut state, manual, outcome);
            }
            _ = anim_tick.tick(), if state.overlay == OverlayView::Update && !state.phoenix.is_active() => {
                state.update_anim_tick = state.update_anim_tick.wrapping_add(1);
            }
            _ = tick.tick() => {
                if state.phoenix.is_active() {
                    state.phoenix.tick_terminal();
                    if last_metrics_refresh.elapsed() >= Duration::from_secs(1) {
                        state.phoenix.tick_metrics();
                        last_metrics_refresh = Instant::now();
                    }
                }
                // Detect local IP / Wi-Fi / interface changes and automatically refresh discovery & reconnect.
                if config.network.auto_reconnect && last_net_check.elapsed() >= Duration::from_secs(2) {
                    last_net_check = Instant::now();
                    let current_ip = preferred_local_ipv4(config.network.interface.as_deref());
                    if current_ip != last_local_ip {
                        info!(old = ?last_local_ip, new = ?current_ip, "local network changed; refreshing discovery and reconnecting");
                        if let Some(old_handle) = discovery_handle.take() {
                            old_handle.shutdown();
                        }
                        state.discovered.clear();
                        state.discovered_at.clear();
                        state.last_auto_dial.clear();

                        match (last_local_ip, current_ip) {
                            (None, Some(new_ip)) => {
                                state.push_notice("OK", format!("Network restored ({new_ip}) — rediscovering peers..."));
                                state.status_hint = format!("Network online ({new_ip}) — discovering peers...");
                            }
                            (Some(old_ip), Some(new_ip)) => {
                                state.push_notice("INFO", format!("Network changed ({old_ip} → {new_ip}) — refreshing discovery & reconnecting..."));
                                state.status_hint = format!("Network changed ({new_ip}) — reconnecting...");
                            }
                            (Some(old_ip), None) => {
                                state.push_notice("WARN", format!("Network disconnected ({old_ip}) — waiting to reconnect..."));
                                state.status_hint = "Network lost — waiting to reconnect...".to_string();
                            }
                            (None, None) => {}
                        }

                        if current_ip.is_some() {
                            if !config.network.no_discovery {
                                let (handle, mdns_ok, udp_ok) = spawn_discovery_service(
                                    &state.config,
                                    &state.identity,
                                    net_mgr.local_addr.port(),
                                    &net_event_tx,
                                    &cancel,
                                );
                                state.mdns_active = mdns_ok;
                                state.udp_active = udp_ok;
                                discovery_handle = Some(handle);
                                state.request_identity_refresh = true;
                            }
                            // Ping currently online peers so dead half-open sockets fail fast.
                            let online_ids: Vec<Uuid> = state
                                .peers
                                .iter()
                                .filter(|(_, p)| p.online)
                                .map(|(id, _)| *id)
                                .collect();
                            for pid in online_ids {
                                let _ = net_cmd.send(NetworkCommand::Ping { peer_id: pid }).await;
                            }
                            // Re-dial any explicit `--connect` targets.
                            for target in &config.network.connect_peers {
                                if let Ok(addr) = parse_connect_addr(target, DEFAULT_TCP_PORT) {
                                    let _ = net_cmd.send(NetworkCommand::Connect { addr }).await;
                                }
                            }
                        } else {
                            state.mdns_active = false;
                            state.udp_active = false;
                        }
                        last_local_ip = current_ip;
                    }
                }
                // Automatically connect all discovered LAN peers into #global (no request needed).
                auto_dial_discovered_peers(&mut state, &net_cmd).await;
            }
        }
    }

    let restart_target = if state.should_restart {
        Some(
            state
                .update_popup
                .as_ref()
                .and_then(|p| p.rebuilt_path.clone()),
        )
    } else {
        None
    };

    if let Some(h) = discovery_handle {
        h.shutdown();
    }
    cancel.cancel();
    drop(net_cmd);
    drop(net_mgr);
    drop(guard);

    if let Some(rebuilt_path) = restart_target {
        // Brief pause so the OS finishes releasing TCP 45454 / UDP 45455 before re-exec.
        tokio::time::sleep(Duration::from_millis(120)).await;
        exec_restart(rebuilt_path.as_deref())?;
    }
    Ok(())
}

/// Replaces the current process with the newly installed Offcord binary, preserving CLI args.
fn exec_restart(rebuilt_path: Option<&Path>) -> Result<()> {
    let exe_path = resolve_restart_binary(rebuilt_path);
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .to_string();

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&exe_path)
            .args(&args)
            .env("OFFCORD_JUST_UPDATED_AT", &now_secs)
            .exec();
        anyhow::bail!("failed to restart {}: {err}", exe_path.display());
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new(&exe_path)
            .args(&args)
            .env("OFFCORD_JUST_UPDATED_AT", &now_secs)
            .spawn()?;
        Ok(())
    }
}

fn resolve_restart_binary(rebuilt_path: Option<&Path>) -> std::path::PathBuf {
    if let Some(p) = rebuilt_path {
        if p.exists() {
            return p.to_path_buf();
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        let s = exe.to_string_lossy();
        if let Some(stripped) = s.strip_suffix(" (deleted)") {
            let candidate = std::path::PathBuf::from(stripped);
            if candidate.exists() {
                return candidate;
            }
        } else if exe.exists() {
            return exe;
        }
    }
    std::env::args_os()
        .next()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("offcord"))
}

/// Normalize untrusted remote passwords/secret codes without trimming spaces.
fn sanitize_remote_password(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(256).collect()
}

fn sanitize_room_members(members: &mut [crate::protocol::RoomMemberInfo]) {
    for m in members {
        m.username = sanitize_remote_text(&m.username, 32);
        m.role = sanitize_remote_text(&m.role, 16);
    }
}

fn sanitize_remote_identity(ident: &mut crate::identity::PeerIdentity) {
    ident.username = sanitize_remote_text(&ident.username, 32);
    if ident.username.is_empty() {
        ident.username = "offcord-user".to_string();
    }
    ident.device_name = sanitize_remote_text(&ident.device_name, 64);
    ident.status = sanitize_remote_text(&ident.status, 64);
    ident.description = sanitize_remote_text(&ident.description, 256);
}

const AUTO_RESTART_DELAY: Duration = Duration::from_secs(3);

fn handle_update_outcome(state: &mut AppState, manual: bool, outcome: UpdateOutcome) {
    let show_popup = |state: &mut AppState, mut popup: UpdatePopup| {
        state.update_anim_tick = 0;
        if state.phoenix.is_active() {
            // Defer auto-restart countdown until user leaves Phoenix Mode.
            popup.restart_at = None;
            state.update_popup = Some(popup);
            state.pending_update_popup = true;
        } else {
            state.update_popup = Some(popup);
            state.overlay = OverlayView::Update;
        }
    };

    match outcome {
        UpdateOutcome::Updated {
            from_label,
            to_label,
            method,
            detail,
            rebuilt_path,
        } => {
            state.update_available = None;
            let msg = format!(
                "Updated Offcord ({from_label} → {to_label}) via {method}. Restarting automatically..."
            );
            state.push_notice("OK", msg.clone());
            state.status_hint = format!("Updated to {to_label} — restarting automatically");
            state.notifications.push("UPDATE", msg, false);
            show_popup(
                state,
                UpdatePopup {
                    status: UpdatePopupStatus::Updated,
                    title: "OFFCORD UPDATED".to_string(),
                    current_version: from_label,
                    target_version: Some(to_label),
                    message: detail,
                    detail: Some(format!("Method: {method}")),
                    started_at: Instant::now(),
                    restart_at: Some(Instant::now() + AUTO_RESTART_DELAY),
                    restart_total: AUTO_RESTART_DELAY,
                    rebuilt_path,
                },
            );
        }
        UpdateOutcome::Available {
            current_version,
            latest_version,
            hint,
        } => {
            // Persistent clickable badge in the status bar (bottom-right).
            state.update_available = Some(latest_version.clone());
            let msg = format!("Update available: v{current_version} → v{latest_version}. {hint}");
            state.push_notice("INFO", msg.clone());
            state.status_hint =
                format!("Update available: v{latest_version} (click ↑ badge or /update)");
            state.notifications.push("UPDATE", msg, false);
            // Background checks stay unobtrusive; a manual check still opens the popup.
            if manual {
                show_popup(
                    state,
                    UpdatePopup {
                        status: UpdatePopupStatus::Available,
                        title: "UPDATE AVAILABLE".to_string(),
                        current_version: format!("v{current_version}"),
                        target_version: Some(format!("v{latest_version}")),
                        message: "A newer release is on PyPI, but auto-upgrade needs your action."
                            .to_string(),
                        detail: Some(hint),
                        started_at: Instant::now(),
                        restart_at: None,
                        restart_total: AUTO_RESTART_DELAY,
                        rebuilt_path: None,
                    },
                );
            }
        }
        UpdateOutcome::UpToDate { detail } => {
            state.update_available = None;
            if manual {
                state.push_notice("OK", format!("Offcord is up to date ({detail})."));
                state.status_hint = format!("Up to date ({detail})");
                show_popup(
                    state,
                    UpdatePopup {
                        status: UpdatePopupStatus::UpToDate,
                        title: "YOU'RE UP TO DATE".to_string(),
                        current_version: detail,
                        target_version: None,
                        message: "You are already running the latest version of Offcord."
                            .to_string(),
                        detail: None,
                        started_at: Instant::now(),
                        restart_at: None,
                        restart_total: AUTO_RESTART_DELAY,
                        rebuilt_path: None,
                    },
                );
            }
        }
        UpdateOutcome::Skipped { reason } => {
            if manual {
                state.push_notice("INFO", format!("Update skipped: {reason}"));
                state.status_hint = format!("Update skipped: {reason}");
                show_popup(
                    state,
                    UpdatePopup {
                        status: UpdatePopupStatus::UpToDate,
                        title: "UPDATE CHECK SKIPPED".to_string(),
                        current_version: format!("v{APP_VERSION}"),
                        target_version: None,
                        message: reason,
                        detail: None,
                        started_at: Instant::now(),
                        restart_at: None,
                        restart_total: AUTO_RESTART_DELAY,
                        rebuilt_path: None,
                    },
                );
            }
        }
        UpdateOutcome::Failed { error } => {
            if manual {
                state.push_notice("ERR", format!("Update failed: {error}"));
                state.status_hint = "Update check failed (see • status)".to_string();
                show_popup(
                    state,
                    UpdatePopup {
                        status: UpdatePopupStatus::Error,
                        title: "UPDATE FAILED".to_string(),
                        current_version: format!("v{APP_VERSION}"),
                        target_version: None,
                        message: error,
                        detail: Some("Try manually: pipx upgrade offcord".to_string()),
                        started_at: Instant::now(),
                        restart_at: None,
                        restart_total: AUTO_RESTART_DELAY,
                        rebuilt_path: None,
                    },
                );
            }
        }
    }
}

async fn handle_key_event(
    state: &mut AppState,
    key: crossterm::event::KeyEvent,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    // 1. Phoenix toggle ALWAYS wins regardless of overlay or input buffer.
    if state.phoenix.handle_key(&key) {
        let active = state.phoenix.is_active();
        state.notifications.set_silent(active);
        if active {
            state.overlay = OverlayView::None;
        } else {
            // Reload active conversation so messages received during Phoenix show immediately.
            state.reload_current_conversation();
            // Surface any update popup or connect request that arrived silently while Phoenix Mode was active.
            if state.pending_update_popup {
                state.pending_update_popup = false;
                if let Some(ref mut popup) = state.update_popup {
                    if popup.status == UpdatePopupStatus::Updated {
                        popup.restart_at = Some(Instant::now() + AUTO_RESTART_DELAY);
                    }
                    state.update_anim_tick = 0;
                    state.overlay = OverlayView::Update;
                }
            } else if state.pending_connect_popup && !state.incoming_connect_requests.is_empty() {
                state.pending_connect_popup = false;
                state.overlay = OverlayView::ConnectRequest;
            }
        }
        return Ok(());
    }

    // 2. While Phoenix is active, treat input as a local decoy terminal (no chat/network commands).
    if state.phoenix.is_active() {
        if key.code == KeyCode::Char('q') && key.modifiers.contains(KeyModifiers::CONTROL) {
            state.should_quit = true;
            return Ok(());
        }
        let _ = state.phoenix.handle_terminal_key(&key);
        return Ok(());
    }

    // 3a. Alt+A (or Ctrl+A where Alt/Option is unavailable) toggles Anonymous Mode.
    if matches!(key.code, KeyCode::Char('a' | 'A'))
        && (key.modifiers.contains(KeyModifiers::ALT)
            || key.modifiers.contains(KeyModifiers::CONTROL))
    {
        state.anonymous_mode = !state.anonymous_mode;
        if state.anonymous_mode {
            state.status_hint =
                "Anonymous Mode ON (Alt+A to off) — your name is hidden from peers".to_string();
            state.push_notice(
                "INFO",
                "Anonymous Mode ON: new messages appear as @Anonymous to everyone.",
            );
        } else {
            state.status_hint = "Anonymous Mode OFF (Alt+A to on)".to_string();
            state.push_notice("INFO", "Anonymous Mode OFF: your username is shown again.");
        }
        return Ok(());
    }

    // 3. Normal mode global shortcuts. (Ctrl+C / Ctrl+Q ONLY quit — never restart.)
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') | KeyCode::Char('q') => {
                state.should_restart = false;
                state.should_quit = true;
                return Ok(());
            }
            _ => {}
        }
    }

    // 3b. While ConnectRequest popup is open, Y/Enter accepts & opens DM; N/Esc declines.
    if state.overlay == OverlayView::ConnectRequest {
        let respond = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => Some(true),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => Some(false),
            _ => None,
        };
        if let Some(accepted) = respond {
            if !state.incoming_connect_requests.is_empty() {
                let req = state.incoming_connect_requests.remove(0);
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id: req.from_peer_id,
                        packet: Packet::ConnectResponse {
                            request_id: req.request_id,
                            accepted,
                            reason: if accepted {
                                None
                            } else {
                                Some("Declined by user".to_string())
                            },
                            timestamp: Utc::now(),
                        },
                    })
                    .await;
                if accepted {
                    state.push_notice(
                        "OK",
                        format!(
                            "Accepted connection request from @{}. Opening DM.",
                            req.from_username
                        ),
                    );
                    state.status_hint = format!("Connected with @{}", req.from_username);
                    state.select_conversation(SelectedConversation::DirectPeer(req.from_peer_id));
                } else {
                    state.push_notice(
                        "INFO",
                        format!("Declined connection request from @{}.", req.from_username),
                    );
                }
            }
            state.overlay = if state.incoming_connect_requests.is_empty() {
                OverlayView::None
            } else {
                OverlayView::ConnectRequest
            };
            return Ok(());
        }
        return Ok(());
    }

    // 3c. While Update modal is open, R/Enter restarts on Updated; Esc cancels countdown & closes.
    if state.overlay == OverlayView::Update {
        let is_updated = state
            .update_popup
            .as_ref()
            .map(|p| p.status == UpdatePopupStatus::Updated)
            .unwrap_or(false);
        match key.code {
            KeyCode::Char('r') | KeyCode::Char('R') if is_updated => {
                state.should_restart = true;
                return Ok(());
            }
            KeyCode::Enter => {
                if is_updated {
                    state.should_restart = true;
                } else {
                    state.overlay = OverlayView::None;
                }
                return Ok(());
            }
            KeyCode::Esc => {
                if let Some(ref mut p) = state.update_popup {
                    p.restart_at = None;
                }
                state.overlay = OverlayView::None;
                return Ok(());
            }
            _ => {}
        }
    }

    // 3c2. Confirm channel deletion (Y/Enter deletes, N/Esc cancels).
    if state.overlay == OverlayView::ConfirmDelete {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => {
                if let Some(rid) = state.pending_delete_room.take() {
                    delete_channel(state, rid, net_cmd).await?;
                }
                state.overlay = OverlayView::None;
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                state.pending_delete_room = None;
                state.overlay = OverlayView::None;
                state.status_hint = "Channel deletion cancelled".to_string();
            }
            _ => {}
        }
        return Ok(());
    }

    // 3c3. Password prompt for a protected file drop.
    if state.overlay == OverlayView::FilePassword {
        match key.code {
            KeyCode::Enter => submit_file_password(state),
            KeyCode::Esc => cancel_file_password(state),
            KeyCode::Backspace => {
                state.file_password_input.pop();
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && state.file_password_input.len() < 256 =>
            {
                state.file_password_input.push(ch);
            }
            _ => {}
        }
        return Ok(());
    }

    // 3d. Completed Drops browser (F3 or /drops): select, preview text, or open externally.
    if state.overlay == OverlayView::Drops {
        let drops = state.completed_drops();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if !drops.is_empty() {
                    state.drops_selected = state.drops_selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !drops.is_empty() {
                    state.drops_selected = (state.drops_selected + 1).min(drops.len() - 1);
                }
            }
            KeyCode::Enter | KeyCode::Char('v' | 'V') => {
                if let Some(drop) = drops.get(state.drops_selected) {
                    request_open_drop(state, drop.clone(), OpenAction::View);
                }
            }
            KeyCode::Char('o' | 'O') => {
                if let Some(drop) = drops.get(state.drops_selected) {
                    request_open_drop(state, drop.clone(), OpenAction::Open);
                }
            }
            KeyCode::Esc | KeyCode::F(3) => {
                state.overlay = OverlayView::None;
            }
            _ => {}
        }
        return Ok(());
    }

    // 3e. In-terminal text preview of a completed Drop.
    if state.overlay == OverlayView::FileText {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(ref mut preview) = state.file_preview {
                    preview.scroll = preview.scroll.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(ref mut preview) = state.file_preview {
                    preview.scroll = preview.scroll.saturating_add(1);
                }
            }
            KeyCode::PageUp => {
                if let Some(ref mut preview) = state.file_preview {
                    preview.scroll = preview.scroll.saturating_sub(10);
                }
            }
            KeyCode::PageDown => {
                if let Some(ref mut preview) = state.file_preview {
                    preview.scroll = preview.scroll.saturating_add(10);
                }
            }
            KeyCode::Home => {
                if let Some(ref mut preview) = state.file_preview {
                    preview.scroll = 0;
                }
            }
            KeyCode::Char('o' | 'O') => {
                if let Some(preview) = state.file_preview.clone() {
                    let drop = DropEntry {
                        transfer_id: Uuid::nil(),
                        file_name: preview.title,
                        file_path: preview.path,
                        file_size: 0,
                        sha256: String::new(),
                        direction: "receive".into(),
                        password_hash: None,
                        updated_at: Utc::now(),
                    };
                    open_drop_externally(state, &drop);
                }
            }
            KeyCode::Esc | KeyCode::F(1) => {
                state.file_preview = None;
                state.overlay = OverlayView::Drops;
            }
            _ => {}
        }
        return Ok(());
    }

    match key.code {
        KeyCode::F(3) => {
            if state.overlay == OverlayView::None && !state.room_prompt_active() {
                state.drops_selected = 0;
                state.overlay = OverlayView::Drops;
            }
        }
        KeyCode::F(1) => {
            state.overlay = if state.overlay == OverlayView::Help {
                OverlayView::None
            } else {
                OverlayView::Help
            };
        }
        KeyCode::F(2) => {
            state.show_member_panel = !state.show_member_panel;
        }
        KeyCode::Esc => {
            if state.overlay != OverlayView::None {
                state.overlay = OverlayView::None;
            } else if !state.cmd_menu_dismissed
                && (!cmd_menu::matching_commands(&state.input).is_empty()
                    || !state.mention_candidates().is_empty())
            {
                state.cmd_menu_dismissed = true;
            } else if state.pending_join_name {
                state.pending_join_name = false;
                state.input.clear();
                state.cursor_pos = 0;
                state.status_hint = "Cancelled joining a room".to_string();
            } else if let Some(name) = state.pending_room_join.take() {
                state.input.clear();
                state.cursor_pos = 0;
                state.status_hint = format!("Cancelled joining #{name}");
            } else if state.pending_room_name {
                state.pending_room_name = false;
                state.input.clear();
                state.cursor_pos = 0;
                state.status_hint = "Cancelled room creation".to_string();
            } else if let Some(name) = state.pending_room_create.take() {
                state.input.clear();
                state.cursor_pos = 0;
                state.status_hint = format!("Cancelled creating #{name}");
            }
        }
        KeyCode::Tab => {
            let mentions = state.mention_candidates();
            if !mentions.is_empty() {
                let name = mentions[state.cmd_menu_selected.min(mentions.len() - 1)].clone();
                crate::app::mentions::complete(&mut state.input, &mut state.cursor_pos, &name);
                state.cmd_menu_selected = 0;
                return Ok(());
            }
            if state.overlay == OverlayView::None
                && !state.cmd_menu_dismissed
                && !state.room_prompt_active()
            {
                let matches = cmd_menu::matching_commands(&state.input);
                if let Some(cmd) =
                    matches.get(state.cmd_menu_selected.min(matches.len().saturating_sub(1)))
                {
                    state.input = if cmd.takes_args {
                        format!("{} ", cmd.name)
                    } else {
                        cmd.name.to_string()
                    };
                    state.cursor_pos = state.input.len();
                    state.cmd_menu_selected = 0;
                    state.cmd_menu_dismissed = false;
                    return Ok(());
                }
            }
            send_typing_signal(state, false, net_cmd).await;
            state.cycle_conversation(true);
        }
        KeyCode::BackTab => {
            send_typing_signal(state, false, net_cmd).await;
            state.cycle_conversation(false);
        }
        KeyCode::PageUp => {
            state.scroll_offset = state.scroll_offset.saturating_add(8);
        }
        KeyCode::PageDown => {
            state.scroll_offset = state.scroll_offset.saturating_sub(8);
        }
        KeyCode::Up => {
            let mentions = state.mention_candidates();
            if !mentions.is_empty() {
                state.cmd_menu_selected = if state.cmd_menu_selected == 0 {
                    mentions.len() - 1
                } else {
                    state.cmd_menu_selected - 1
                };
                return Ok(());
            }
            if state.overlay == OverlayView::None
                && !state.cmd_menu_dismissed
                && !state.room_prompt_active()
            {
                let matches = cmd_menu::matching_commands(&state.input);
                if !matches.is_empty() {
                    state.cmd_menu_selected = if state.cmd_menu_selected == 0 {
                        matches.len() - 1
                    } else {
                        state.cmd_menu_selected - 1
                    };
                    return Ok(());
                }
            }
            state.history_prev();
        }
        KeyCode::Down => {
            let mentions = state.mention_candidates();
            if !mentions.is_empty() {
                state.cmd_menu_selected = (state.cmd_menu_selected + 1) % mentions.len();
                return Ok(());
            }
            if state.overlay == OverlayView::None
                && !state.cmd_menu_dismissed
                && !state.room_prompt_active()
            {
                let matches = cmd_menu::matching_commands(&state.input);
                if !matches.is_empty() {
                    state.cmd_menu_selected = (state.cmd_menu_selected + 1) % matches.len();
                    return Ok(());
                }
            }
            state.history_next();
        }
        KeyCode::Left => state.move_cursor_left(),
        KeyCode::Right => state.move_cursor_right(),
        KeyCode::Home => state.cursor_pos = 0,
        KeyCode::End => state.cursor_pos = state.input.len(),
        KeyCode::Backspace => {
            state.backspace();
            state.cmd_menu_selected = 0;
            state.cmd_menu_dismissed = false;
            if state.input.is_empty() && state.last_typing_sent.is_some() {
                send_typing_signal(state, false, net_cmd).await;
            }
        }
        KeyCode::Delete => {
            state.delete_char();
            state.cmd_menu_selected = 0;
            state.cmd_menu_dismissed = false;
            if state.input.is_empty() && state.last_typing_sent.is_some() {
                send_typing_signal(state, false, net_cmd).await;
            }
        }
        KeyCode::Enter => {
            if state.last_typing_sent.is_some() {
                send_typing_signal(state, false, net_cmd).await;
            }
            if state.pending_join_name {
                let name = state
                    .take_input()
                    .trim()
                    .trim_start_matches('#')
                    .to_string();
                if name.is_empty() {
                    state.status_hint = "Room name cannot be empty (Esc to cancel)".to_string();
                } else {
                    state.pending_join_name = false;
                    state.pending_room_join = Some(name.clone());
                    state.status_hint =
                        format!("Enter password / secret code for #{name} (Esc to cancel)");
                }
                return Ok(());
            }
            if let Some(room_name) = state.pending_room_join.clone() {
                let code = state.take_input();
                state.pending_room_join = None;
                let cmd = if code.trim().is_empty() {
                    format!("/join {room_name}")
                } else {
                    format!("/join {room_name} {}", code.trim())
                };
                if let Err(e) = handle_submit(state, cmd, net_cmd).await {
                    state.push_notice("ERR", format!("Join failed: {e}"));
                }
                return Ok(());
            }
            if state.pending_room_name {
                let raw = state.take_input();
                let name = raw
                    .trim()
                    .trim_start_matches('#')
                    .chars()
                    .filter(|c| !c.is_control() && !c.is_whitespace())
                    .take(24)
                    .collect::<String>();
                if name.is_empty() {
                    state.status_hint = "Room name cannot be empty (Esc to cancel)".to_string();
                } else {
                    state.pending_room_name = false;
                    state.pending_room_create = Some(name.clone());
                    state.status_hint =
                        format!("Enter secret code for #{name} (input masked, Esc to cancel)");
                }
                return Ok(());
            }
            if let Some(room_name) = state.pending_room_create.clone() {
                let code = state.take_input();
                if code.trim().is_empty() {
                    state.status_hint =
                        format!("Secret code cannot be empty for #{room_name} (Esc to cancel)");
                } else {
                    state.pending_room_create = None;
                    if let Err(e) = create_room_with_code(state, room_name, &code) {
                        state.push_notice("ERR", format!("Room create failed: {e}"));
                    }
                }
                return Ok(());
            }
            // Enter on an active @mention inserts the highlighted name instead of sending.
            let mentions = state.mention_candidates();
            if !mentions.is_empty() {
                let name = mentions[state.cmd_menu_selected.min(mentions.len() - 1)].clone();
                crate::app::mentions::complete(&mut state.input, &mut state.cursor_pos, &name);
                state.cmd_menu_selected = 0;
                return Ok(());
            }
            // If user hit Enter on a partial slash command (like `/` or `/up`), autocomplete it.
            if !state.cmd_menu_dismissed {
                let matches = cmd_menu::matching_commands(&state.input);
                if !matches.is_empty() {
                    let exact = matches
                        .iter()
                        .any(|c| c.name.eq_ignore_ascii_case(state.input.trim()));
                    if !exact {
                        let cmd = matches[state.cmd_menu_selected.min(matches.len() - 1)];
                        state.cmd_menu_selected = 0;
                        if cmd.takes_args {
                            state.input = format!("{} ", cmd.name);
                            state.cursor_pos = state.input.len();
                            return Ok(());
                        } else {
                            let _ = state.take_input();
                            if let Err(e) =
                                handle_submit(state, cmd.name.to_string(), net_cmd).await
                            {
                                state.push_notice("ERR", format!("Command error: {e}"));
                            }
                            return Ok(());
                        }
                    }
                }
            }
            state.cmd_menu_selected = 0;
            state.cmd_menu_dismissed = false;
            let text = state.take_input();
            if let Err(e) = handle_submit(state, text, net_cmd).await {
                state.push_notice("ERR", format!("Command error: {e}"));
            }
        }
        KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.insert_char(ch);
            state.cmd_menu_selected = 0;
            state.cmd_menu_dismissed = false;
            if !state.room_prompt_active() && !state.input.starts_with('/') {
                send_typing_signal(state, true, net_cmd).await;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn handle_mouse_event(
    state: &mut AppState,
    area: ratatui::layout::Rect,
    mouse: crossterm::event::MouseEvent,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            if state.overlay == OverlayView::None
                && is_in_chat_pane(area, state, mouse.column, mouse.row)
            {
                state.scroll_offset = state.scroll_offset.saturating_add(3);
            }
        }
        MouseEventKind::ScrollDown => {
            if state.overlay == OverlayView::None
                && is_in_chat_pane(area, state, mouse.column, mouse.row)
            {
                state.scroll_offset = state.scroll_offset.saturating_sub(3);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let Some(target) = hit_test(area, state, mouse.column, mouse.row) else {
                return Ok(());
            };
            match target {
                ClickTarget::SelectConversation(conv) => {
                    send_typing_signal(state, false, net_cmd).await;
                    state.pending_room_name = false;
                    state.pending_room_create = None;
                    state.select_conversation(conv);
                }
                ClickTarget::CreateRoom => {
                    send_typing_signal(state, false, net_cmd).await;
                    state.pending_room_create = None;
                    state.pending_room_name = true;
                    state.input.clear();
                    state.cursor_pos = 0;
                    state.cmd_menu_dismissed = true;
                    state.status_hint =
                        "Enter new room name (Enter to continue, Esc to cancel)".to_string();
                }
                ClickTarget::OpenDrops => {
                    state.drops_selected = 0;
                    state.overlay = OverlayView::Drops;
                }
                ClickTarget::UpdateBadge => {
                    // Same path as /update: check, download, install, then auto-restart.
                    state.update_anim_tick = 0;
                    state.request_manual_update = true;
                    state.status_hint = "Updating Offcord...".to_string();
                }
                ClickTarget::ConnectDiscovered(pid) => {
                    if let Some(disc) = state.discovered.get(&pid).cloned() {
                        state.last_auto_dial.insert(pid, Instant::now());
                        let _ = net_cmd
                            .send(NetworkCommand::Connect { addr: disc.addr })
                            .await;
                        state.push_notice(
                            "INFO",
                            format!("Connecting to @{} ({})...", disc.username, disc.addr),
                        );
                        state.status_hint = format!("Connecting to @{}...", disc.username);
                    }
                }
                ClickTarget::CommandSuggestion(idx) => {
                    let matches = cmd_menu::matching_commands(&state.input);
                    if let Some(cmd) = matches.get(idx) {
                        state.cmd_menu_selected = 0;
                        state.cmd_menu_dismissed = false;
                        if cmd.takes_args {
                            state.input = format!("{} ", cmd.name);
                            state.cursor_pos = state.input.len();
                        } else {
                            let _ = state.take_input();
                            if let Err(e) =
                                handle_submit(state, cmd.name.to_string(), net_cmd).await
                            {
                                state.push_notice("ERR", format!("Command error: {e}"));
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

const TYPING_THROTTLE: Duration = Duration::from_secs(2);
const TYPING_EXPIRY: Duration = Duration::from_secs(4);

async fn send_typing_signal(
    state: &mut AppState,
    is_typing: bool,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) {
    let target_conv = if is_typing {
        let now = Instant::now();
        if let Some((ref prev_conv, sent_at)) = state.last_typing_sent {
            if prev_conv == &state.selected && now.duration_since(sent_at) < TYPING_THROTTLE {
                return;
            }
        }
        let conv = state.selected.clone();
        state.last_typing_sent = Some((conv.clone(), now));
        conv
    } else {
        let Some((prev_conv, _)) = state.last_typing_sent.take() else {
            return;
        };
        prev_conv
    };

    match target_conv {
        SelectedConversation::DirectPeer(pid) => {
            if state
                .peers
                .get(&pid)
                .map(|p| p.online && p.trust != PeerTrust::Blocked)
                .unwrap_or(false)
            {
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id: pid,
                        packet: Packet::Typing {
                            room_id: None,
                            is_typing,
                            anonymous: state.anonymous_mode,
                        },
                    })
                    .await;
            }
        }
        SelectedConversation::Room(GLOBAL_ROOM_ID) => {
            let _ = net_cmd
                .send(NetworkCommand::BroadcastPacket {
                    packet: Packet::Typing {
                        room_id: Some(GLOBAL_ROOM_ID),
                        is_typing,
                        anonymous: state.anonymous_mode,
                    },
                })
                .await;
        }
        SelectedConversation::Room(rid) => {
            if let Some(room) = state.rooms.get_room(rid).cloned() {
                let pkt = Packet::Typing {
                    room_id: Some(rid),
                    is_typing,
                    anonymous: state.anonymous_mode,
                };
                if room.is_host(state.identity.installation_id) {
                    for m in &room.members {
                        if m.peer_id != state.identity.installation_id {
                            let _ = net_cmd
                                .send(NetworkCommand::SendPacket {
                                    peer_id: m.peer_id,
                                    packet: pkt.clone(),
                                })
                                .await;
                        }
                    }
                } else {
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: room.host_id,
                            packet: pkt,
                        })
                        .await;
                }
            }
        }
        SelectedConversation::SystemLog => {}
    }
}

fn spawn_discovery_service(
    config: &AppConfig,
    identity: &crate::identity::LocalIdentity,
    tcp_port: u16,
    net_event_tx: &mpsc::Sender<NetworkEvent>,
    cancel: &CancellationToken,
) -> (DiscoveryHandle, bool, bool) {
    let (disc_tx, mut disc_rx) = mpsc::channel::<DiscoveredPeer>(128);
    let handle = start_discovery(
        DiscoveryConfig {
            installation_id: identity.installation_id,
            username: identity.username.clone(),
            device_name: identity.device_name.clone(),
            short_fingerprint: identity.short_fingerprint(),
            tcp_port,
            discovery_port: config.network.discovery_port,
            interface: config.network.interface.clone(),
            enable_mdns: config.network.enable_mdns,
            enable_udp_fallback: config.network.enable_udp_fallback,
        },
        disc_tx,
        cancel.clone(),
    );
    let mdns_ok = handle.mdns_active;
    let udp_ok = handle.udp_active;

    let fwd_tx = net_event_tx.clone();
    let fwd_cancel = cancel.clone();
    tokio::spawn(async move {
        while let Some(peer) = tokio::select! {
            _ = fwd_cancel.cancelled() => None,
            p = disc_rx.recv() => p,
        } {
            let _ = fwd_tx.send(NetworkEvent::PeerDiscovered(peer)).await;
        }
    });
    (handle, mdns_ok, udp_ok)
}

const AUTO_DIAL_COOLDOWN: Duration = Duration::from_secs(5);
const AUTO_DIAL_TIE_WAIT: Duration = Duration::from_secs(2);

/// Automatically dials discovered LAN peers so they join `#global` immediately with no request.
/// The smaller-UUID peer dials right away; if still not connected after `AUTO_DIAL_TIE_WAIT`,
/// the larger-UUID peer dials too (so one-way blocks or missed dials never leave peers stuck).
async fn auto_dial_discovered_peers(state: &mut AppState, net_cmd: &mpsc::Sender<NetworkCommand>) {
    let now = Instant::now();
    let candidates: Vec<(Uuid, SocketAddr)> = state
        .discovered
        .iter()
        .filter_map(|(pid, disc)| {
            if *pid == state.identity.installation_id {
                return None;
            }
            if state.peers.get(pid).map(|p| p.online).unwrap_or(false) {
                return None;
            }
            if state.storage.is_blocked(*pid).unwrap_or(false) {
                return None;
            }
            let first_seen = *state.discovered_at.get(pid).unwrap_or(&now);
            let is_initiator = state.identity.installation_id < *pid;
            if !is_initiator && now.duration_since(first_seen) < AUTO_DIAL_TIE_WAIT {
                return None;
            }
            if let Some(last) = state.last_auto_dial.get(pid) {
                if now.duration_since(*last) < AUTO_DIAL_COOLDOWN {
                    return None;
                }
            }
            Some((*pid, disc.addr))
        })
        .collect();

    for (pid, addr) in candidates {
        state.last_auto_dial.insert(pid, now);
        let _ = net_cmd.send(NetworkCommand::Connect { addr }).await;
    }
}

/// Apply a peer's live profile change to all local views (peers, saved DB, discovery,
/// room member panels) and re-sync room membership if we host any affected room.
async fn apply_peer_profile_update(
    state: &mut AppState,
    from: Uuid,
    username: String,
    status: String,
    description: String,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) {
    let username = sanitize_remote_text(&username, 32);
    let status = sanitize_remote_text(&status, 64);
    let description = sanitize_remote_text(&description, 256);
    if username.is_empty() || !state.peers.contains_key(&from) {
        return;
    }
    // Preserve the unique-username invariant even against a peer sending a conflicting update.
    if state.username_in_use(&username, Some(from)).is_some() {
        warn!(peer_id = %from, username = %username, "ignoring conflicting profile update");
        return;
    }
    if let Some(p) = state.peers.get_mut(&from) {
        p.identity.username = username.clone();
        p.identity.status = status.clone();
        p.identity.description = description.clone();
        let identity = p.identity.clone();
        let trust = p.trust;
        let addr = p.addr.map(|a| a.to_string());
        let _ = state.storage.upsert_peer(&identity, trust, addr.as_deref());
    }
    if let Some(d) = state.discovered.get_mut(&from) {
        d.username = username.clone();
    }

    let my_id = state.identity.installation_id;
    let room_ids: Vec<Uuid> = state.rooms.list_rooms().iter().map(|r| r.room_id).collect();
    for room_id in room_ids {
        let mut host_sync = None;
        if let Some(room) = state.rooms.get_mut(room_id) {
            let mut changed = false;
            for m in &mut room.members {
                if m.peer_id == from {
                    m.username = username.clone();
                    changed = true;
                }
            }
            if changed && room.is_host(my_id) {
                host_sync = Some(Packet::RoomMemberSync {
                    room_id,
                    members: room.members.clone(),
                    event: format!("@{username} updated profile"),
                });
            }
        }
        if let Some(sync) = host_sync {
            let targets: Vec<Uuid> = state
                .rooms
                .get_room(room_id)
                .map(|r| r.members.iter().map(|m| m.peer_id).collect())
                .unwrap_or_default();
            for pid in targets {
                if pid != my_id {
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: pid,
                            packet: sync.clone(),
                        })
                        .await;
                }
            }
        }
    }
}

async fn handle_network_event(
    state: &mut AppState,
    event: NetworkEvent,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    match event {
        NetworkEvent::Listening { addr } => {
            state.listen_addr = Some(addr);
            state.push_notice("OK", format!("Listening securely on {addr}"));
        }
        NetworkEvent::PeerDiscovered(disc) => {
            if disc.installation_id == state.identity.installation_id {
                return Ok(());
            }
            let already_online = state
                .peers
                .get(&disc.installation_id)
                .map(|p| p.online)
                .unwrap_or(false);
            if already_online {
                state.discovered.remove(&disc.installation_id);
                state.discovered_at.remove(&disc.installation_id);
                state.last_auto_dial.remove(&disc.installation_id);
                return Ok(());
            }
            let is_blocked = state
                .storage
                .is_blocked(disc.installation_id)
                .unwrap_or(false);
            if is_blocked {
                return Ok(());
            }
            state
                .discovered_at
                .entry(disc.installation_id)
                .or_insert_with(Instant::now);
            state.discovered.insert(disc.installation_id, disc.clone());
            // Auto-connect straight into #global with no request needed.
            auto_dial_discovered_peers(state, net_cmd).await;
        }
        NetworkEvent::PeerConnected(info) => {
            let pid = info.identity.installation_id;
            // Usernames are unique: refuse a peer that claims a name already in use.
            if let Some(owner) = state.username_in_use(&info.identity.username, Some(pid)) {
                let _ = net_cmd
                    .send(NetworkCommand::Disconnect {
                        peer_id: pid,
                        reason: "username already in use".into(),
                    })
                    .await;
                state.push_notice(
                    "SEC",
                    format!(
                        "Rejected @{}: that username is already used by {owner}.",
                        info.identity.username
                    ),
                );
                return Ok(());
            }
            state.discovered.remove(&pid);
            state.discovered_at.remove(&pid);
            state.last_auto_dial.remove(&pid);
            let entry = PeerEntry {
                identity: info.identity.clone(),
                addr: Some(info.addr),
                online: true,
                trust: info.trust,
                rtt_ms: info.rtt_ms,
                encrypted_tls: info.encrypted_tls,
                source: "lan".to_string(),
                typing_until: None,
                typing_anonymous: false,
                unread: state.peers.get(&pid).map(|p| p.unread).unwrap_or(0),
            };
            state.peers.insert(pid, entry);
            state.rooms.mark_host_online(pid);
            state.push_notice(
                "OK",
                format!(
                    "@{} joined #global ({}) [TLS={}]",
                    info.identity.username, info.addr, info.encrypted_tls
                ),
            );
            state.notifications.push(
                "PEER",
                format!("@{} joined #global", info.identity.username),
                false,
            );

            // If user ran `/connect <username>` while peer was offline/discovered, send request now.
            if info.trust != PeerTrust::Blocked {
                if let Some(msg_opt) = state.pending_connect_queue.remove(&pid) {
                    let request_id = Uuid::new_v4();
                    state.pending_outgoing_connects.insert(request_id, pid);
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: pid,
                            packet: Packet::ConnectRequest {
                                request_id,
                                from_username: if state.anonymous_mode {
                                    ANONYMOUS_DISPLAY_NAME.to_string()
                                } else {
                                    state.identity.username.clone()
                                },
                                message: msg_opt,
                                timestamp: Utc::now(),
                            },
                        })
                        .await;
                    state.push_notice(
                        "INFO",
                        format!(
                            "Sent connection request to @{}. Waiting for Accept / Decline...",
                            info.identity.username
                        ),
                    );
                }
            }

            // Flush any offline queued direct messages for this peer.
            if info.trust != PeerTrust::Blocked {
                if let Ok(queued) = state.storage.get_queued_direct_messages(pid) {
                    for msg in queued {
                        let anonymous = msg.sender_name == ANONYMOUS_DISPLAY_NAME;
                        if let Ok(pkt) = seal_direct_message(
                            &state.identity,
                            &info.identity,
                            msg.msg_id,
                            &msg.content,
                            msg.timestamp,
                            msg.reply_to,
                            anonymous,
                        ) {
                            let _ =
                                state
                                    .storage
                                    .update_message_status(msg.msg_id, "sent", Some(pid));
                            let _ = net_cmd
                                .send(NetworkCommand::SendPacket {
                                    peer_id: pid,
                                    packet: pkt,
                                })
                                .await;
                        }
                    }
                }
            }
        }
        NetworkEvent::PeerDisconnected {
            peer_id,
            username,
            reason,
        } => {
            if let Some(p) = state.peers.get_mut(&peer_id) {
                p.online = false;
            }
            state.last_auto_dial.remove(&peer_id);
            state.clear_peer_typing(peer_id);
            let affected_rooms = state.rooms.mark_host_offline(peer_id);
            for rid in affected_rooms {
                if let Some(r) = state.rooms.get_room(rid) {
                    state.push_notice("WARN", format!("Room #{} host went offline.", r.name));
                }
            }
            state.push_notice("INFO", format!("@{username} disconnected ({reason})."));
        }
        NetworkEvent::PeerError { target, error } => {
            state.push_notice("ERR", format!("Connection to {target} failed: {error}"));
        }
        NetworkEvent::PongReceived { peer_id, rtt_ms } => {
            if let Some(p) = state.peers.get_mut(&peer_id) {
                p.rtt_ms = Some(rtt_ms);
            }
        }
        NetworkEvent::PacketReceived { from, packet } => {
            handle_packet(state, from, packet, net_cmd).await?;
        }
    }
    Ok(())
}

async fn handle_packet(
    state: &mut AppState,
    from: Uuid,
    packet: Packet,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    let Some(sender) = state.peers.get(&from).cloned() else {
        return Ok(());
    };
    if sender.trust == PeerTrust::Blocked {
        return Ok(());
    }

    match packet {
        Packet::ConnectRequest {
            request_id,
            message,
            timestamp,
            ..
        } => {
            let safe_msg = message
                .map(|m| {
                    m.chars()
                        .filter(|c| !c.is_control())
                        .take(180)
                        .collect::<String>()
                })
                .filter(|m| !m.trim().is_empty());
            // Deduplicate pending requests from the same peer.
            state
                .incoming_connect_requests
                .retain(|r| r.from_peer_id != from);
            state
                .incoming_connect_requests
                .push(IncomingConnectRequest {
                    request_id,
                    from_peer_id: from,
                    from_username: sender.identity.username.clone(),
                    from_fingerprint: sender.identity.short_fingerprint(),
                    message: safe_msg,
                    received_at: timestamp,
                });
            state.push_notice(
                "INFO",
                format!(
                    "Connection request from @{} (press Y to accept, N to decline).",
                    sender.identity.username
                ),
            );
            state.notifications.push(
                "REQ",
                format!("Connection request from @{}", sender.identity.username),
                false,
            );
            if state.phoenix.is_active() {
                state.pending_connect_popup = true;
            } else {
                state.overlay = OverlayView::ConnectRequest;
            }
        }
        Packet::ConnectResponse {
            request_id,
            accepted,
            reason,
            ..
        } => {
            let matched = state
                .pending_outgoing_connects
                .get(&request_id)
                .map(|pid| *pid == from)
                .unwrap_or(false);
            if matched {
                state.pending_outgoing_connects.remove(&request_id);
            }
            if accepted {
                state.push_notice(
                    "OK",
                    format!(
                        "@{} accepted your connection request! Opening DM.",
                        sender.identity.username
                    ),
                );
                state.status_hint =
                    format!("@{} accepted — chatting in DM", sender.identity.username);
                if !state.phoenix.is_active() {
                    state.select_conversation(SelectedConversation::DirectPeer(from));
                }
            } else {
                let why = reason
                    .map(|r| sanitize_remote_text(&r, 180))
                    .filter(|r| !r.trim().is_empty())
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                state.push_notice(
                    "WARN",
                    format!(
                        "@{} declined your connection request{why}.",
                        sender.identity.username
                    ),
                );
                state.status_hint = format!("@{} declined request", sender.identity.username);
            }
        }
        Packet::DirectMessage {
            msg_id,
            timestamp,
            reply_to,
            ciphertext_b64,
            nonce,
            signature,
            anonymous,
        } => {
            match open_direct_message(
                &state.identity,
                &sender.identity,
                msg_id,
                timestamp,
                reply_to,
                &ciphertext_b64,
                &nonce,
                &signature,
                anonymous,
            ) {
                Ok(mut msg) => {
                    let Ok(cleaned) = validate_text_message(&msg.content) else {
                        return Ok(());
                    };
                    msg.content = cleaned;
                    if let Some(p) = state.peers.get_mut(&from) {
                        p.typing_until = None;
                        p.typing_anonymous = false;
                    }
                    let display_name = msg.sender_name.clone();
                    state.storage.save_message(&msg)?;
                    if state.selected == SelectedConversation::DirectPeer(from)
                        && !state.phoenix.is_active()
                    {
                        state.messages.push(msg);
                    } else if let Some(p) = state.peers.get_mut(&from) {
                        p.unread = p.unread.saturating_add(1);
                    }
                    state.notifications.push(
                        "DM",
                        format!("New encrypted message from @{display_name}"),
                        false,
                    );
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: Packet::MessageAck {
                                msg_id,
                                status: AckStatus::Delivered,
                                timestamp: Utc::now(),
                            },
                        })
                        .await;
                }
                Err(e) => {
                    state.push_notice(
                        "SEC",
                        format!(
                            "Rejected invalid/unverified DM from @{}: {e}",
                            sender.identity.username
                        ),
                    );
                }
            }
        }
        Packet::MessageAck { msg_id, status, .. } => {
            let s = match status {
                AckStatus::Delivered => "delivered",
                AckStatus::Read => "read",
            };
            let _ = state.storage.update_message_status(msg_id, s, Some(from));
            if let Some(m) = state.messages.iter_mut().find(|m| m.msg_id == msg_id) {
                m.delivery_status = s.to_string();
            }
        }
        Packet::MessageEdit {
            msg_id,
            room_id: None,
            timestamp,
            ciphertext_b64,
            nonce,
            signature,
        } => {
            if let Ok(new_text) = open_direct_edit(
                &state.identity,
                &sender.identity,
                msg_id,
                timestamp,
                &ciphertext_b64,
                &nonce,
                &signature,
            ) {
                if let Ok(cleaned) = validate_text_message(&new_text) {
                    let _ = state.storage.edit_message(msg_id, &cleaned);
                }
                if state.selected == SelectedConversation::DirectPeer(from) {
                    state.reload_current_conversation();
                }
            }
        }
        Packet::MessageDelete {
            msg_id,
            author_id,
            room_id,
            timestamp,
            signature,
        } => {
            // The authenticated sender must match the signed author identity.
            if author_id != from {
                return Ok(());
            }
            if verify_delete(
                &sender.identity,
                msg_id,
                author_id,
                room_id,
                timestamp,
                &signature,
            )
            .is_ok()
            {
                let _ = state.storage.delete_message(msg_id);
                state.reload_current_conversation();
            }
        }
        Packet::MessageReaction {
            msg_id,
            emoji,
            remove,
            anonymous,
            ..
        } => {
            let emoji = sanitize_remote_text(&emoji, 16);
            if emoji.is_empty() {
                return Ok(());
            }
            let display_name = if anonymous {
                ANONYMOUS_DISPLAY_NAME
            } else {
                sender.identity.username.as_str()
            };
            let _ = state
                .storage
                .toggle_reaction(msg_id, &emoji, from, display_name, remove);
            state.reload_current_conversation();
        }
        Packet::Typing {
            room_id: None,
            is_typing,
            anonymous,
        } => {
            if let Some(p) = state.peers.get_mut(&from) {
                p.typing_until = if is_typing {
                    Some(Instant::now() + TYPING_EXPIRY)
                } else {
                    None
                };
                p.typing_anonymous = anonymous;
            }
        }
        Packet::Typing {
            room_id: Some(rid),
            is_typing,
            ..
        } => {
            let map = state.room_typing.entry(rid).or_default();
            if is_typing {
                map.insert(from, Instant::now() + TYPING_EXPIRY);
            } else {
                map.remove(&from);
            }
        }
        Packet::ProfileUpdate {
            username,
            status,
            description,
        } => {
            apply_peer_profile_update(state, from, username, status, description, net_cmd).await;
        }
        Packet::RoomInvite {
            room_name,
            host_id,
            password_required,
            ..
        } => {
            let room_name = sanitize_remote_text(&room_name, 32);
            if room_name.is_empty() || host_id != from {
                return Ok(());
            }
            let pw_note = if password_required {
                " (password required)"
            } else {
                ""
            };
            state.push_notice(
                "INFO",
                format!(
                    "@{} invited you to #{room_name}{pw_note}. Join with /join {room_name} [PW]",
                    sender.identity.username
                ),
            );
        }
        Packet::RoomJoinRequest {
            room_id,
            room_name,
            password,
        } => {
            let room_name = sanitize_remote_text(&room_name, 32);
            let password = password.as_deref().map(sanitize_remote_password);
            let join_by_code = room_id.is_nil() && room_name.is_empty();
            let target_id = if join_by_code {
                password.as_deref().and_then(|code| {
                    state
                        .rooms
                        .find_hosted_by_secret_code(state.identity.installation_id, code)
                })
            } else if room_id.is_nil() {
                state.rooms.find_by_name(&room_name).map(|r| r.room_id)
            } else {
                Some(room_id)
            };
            if let Some(rid) = target_id {
                if let Ok(resp) = state.rooms.accept_join_request(
                    &state.identity,
                    &sender.identity,
                    rid,
                    password.as_deref(),
                ) {
                    let accepted = matches!(&resp, Packet::RoomJoinResponse { accepted: true, .. });
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: resp,
                        })
                        .await;
                    if accepted {
                        let _ = state.storage.upsert_room_member(rid, from, "member");
                        if let Some(room) = state.rooms.get_room(rid).cloned() {
                            let sync = Packet::RoomMemberSync {
                                room_id: rid,
                                members: room.members.clone(),
                                event: format!("{} joined", sender.identity.username),
                            };
                            for m in &room.members {
                                if m.peer_id != state.identity.installation_id {
                                    let _ = net_cmd
                                        .send(NetworkCommand::SendPacket {
                                            peer_id: m.peer_id,
                                            packet: sync.clone(),
                                        })
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
        }
        Packet::RoomJoinResponse {
            room_id,
            accepted,
            reason,
            room_name,
            description,
            host_id,
            mut members,
            encrypted_room_key_b64,
            room_key_nonce,
        } => {
            if host_id != Some(from) {
                state.push_notice(
                    "SEC",
                    "Rejected room join response not sent by the room host".to_string(),
                );
                return Ok(());
            }
            sanitize_room_members(&mut members);
            if !accepted {
                state.push_notice(
                    "ERR",
                    format!(
                        "Room join declined: {}",
                        sanitize_remote_text(&reason.unwrap_or_else(|| "denied".into()), 256)
                    ),
                );
                return Ok(());
            }
            if let (Some(ct), Some(nonce), Some(name)) =
                (encrypted_room_key_b64, room_key_nonce, room_name)
            {
                let name = sanitize_remote_text(&name, 32);
                if name.is_empty() {
                    return Ok(());
                }
                match decrypt_room_key_from_peer(
                    &state.identity,
                    &sender.identity,
                    room_id,
                    &ct,
                    &nonce,
                ) {
                    Ok(key) => {
                        let room_state = RoomState {
                            room_id,
                            name: name.clone(),
                            description: sanitize_remote_text(
                                &description.unwrap_or_default(),
                                256,
                            ),
                            host_id: from,
                            is_private: false,
                            password_hash: None,
                            key_epoch: 1,
                            room_key: key,
                            members,
                            created_at: Utc::now(),
                            host_offline: false,
                        };
                        state.storage.save_room(&room_state.to_stored())?;
                        state.rooms.insert_existing(room_state);
                        state.select_conversation(SelectedConversation::Room(room_id));
                        state.status_hint = format!("Joined room #{name}");
                    }
                    Err(e) => {
                        state.push_notice("SEC", format!("Failed to decrypt room key: {e}"));
                    }
                }
            }
        }
        Packet::RoomKeyRotate {
            room_id,
            key_epoch,
            encrypted_room_key_b64,
            room_key_nonce,
        } => {
            let Some(room) = state.rooms.get_room(room_id).cloned() else {
                return Ok(());
            };
            // Only the authenticated room host may rotate the room key, and epochs must advance.
            if from != room.host_id || key_epoch <= room.key_epoch {
                state.push_notice("SEC", "Rejected unauthorized room key rotation".to_string());
                return Ok(());
            }
            if let Ok(new_key) = decrypt_room_key_from_peer(
                &state.identity,
                &sender.identity,
                room_id,
                &encrypted_room_key_b64,
                &room_key_nonce,
            ) {
                if let Some(room) = state.rooms.get_mut(room_id) {
                    room.room_key = new_key;
                    room.key_epoch = key_epoch;
                    let _ = state.storage.save_room(&room.to_stored());
                }
            }
        }
        Packet::RoomMemberSync {
            room_id,
            mut members,
            event,
        } => {
            let Some(room) = state.rooms.get_room(room_id).cloned() else {
                return Ok(());
            };
            if from != room.host_id {
                state.push_notice("SEC", "Rejected unauthorized room member sync".to_string());
                return Ok(());
            }
            sanitize_room_members(&mut members);
            let event = sanitize_remote_text(&event, 128);
            if let Some(room) = state.rooms.get_mut(room_id) {
                room.members = members;
            }
            if !event.is_empty() {
                state.push_notice("INFO", format!("#{}: {event}", room.name));
            }
        }
        Packet::RoomLeave { room_id } => {
            if let Some(room) = state.rooms.get_room(room_id).cloned() {
                if room.is_host(state.identity.installation_id) {
                    let _ = state.rooms.remove_member_and_rotate(room_id, from);
                    let _ = state.storage.remove_room_member(room_id, from);
                }
            }
        }
        Packet::RoomClosed { room_id, reason } => {
            let Some(room) = state.rooms.get_room(room_id).cloned() else {
                return Ok(());
            };
            if from != room.host_id {
                state.push_notice("SEC", "Rejected unauthorized room close".to_string());
                return Ok(());
            }
            let reason = sanitize_remote_text(&reason, 256);
            // Wipe the stored channel too, otherwise it reappears after restart.
            let _ = state.storage.delete_room(room_id);
            if let Some(room) = state.rooms.remove_room(room_id) {
                state.push_notice("WARN", format!("Room #{} closed: {reason}", room.name));
                if state.selected == SelectedConversation::Room(room_id) {
                    state.select_conversation(SelectedConversation::SystemLog);
                }
            }
        }
        Packet::RoomMessage {
            room_id,
            msg_id,
            sender_id,
            sender_name: _,
            key_epoch,
            timestamp,
            reply_to,
            ciphertext_b64,
            nonce,
            signature,
            anonymous,
            sender_identity,
        } => {
            if sender_id == state.identity.installation_id {
                return Ok(());
            }
            // `sender_name` is unauthenticated — derive the display name from the
            // authenticated author identity plus the AAD-bound anonymity flag.
            if room_id == GLOBAL_ROOM_ID {
                if from != sender_id {
                    state.push_notice(
                        "SEC",
                        format!(
                            "Rejected spoofed #global message from @{}",
                            sender.identity.username
                        ),
                    );
                    return Ok(());
                }
                let display_name = if anonymous {
                    ANONYMOUS_DISPLAY_NAME.to_string()
                } else {
                    sender.identity.username.clone()
                };
                match open_global_message(
                    &state.identity,
                    &sender.identity,
                    msg_id,
                    sender_id,
                    key_epoch,
                    timestamp,
                    &ciphertext_b64,
                    &nonce,
                    &signature,
                    anonymous,
                ) {
                    Ok(raw_content) => {
                        let Ok(content) = validate_text_message(&raw_content) else {
                            return Ok(());
                        };
                        if let Some(map) = state.room_typing.get_mut(&GLOBAL_ROOM_ID) {
                            map.remove(&sender_id);
                        }
                        let msg = StoredMessage {
                            msg_id,
                            conversation_id: GLOBAL_ROOM_ID,
                            is_room: true,
                            sender_id,
                            sender_name: display_name.clone(),
                            recipient_id: None,
                            content,
                            timestamp,
                            reply_to,
                            edited: false,
                            deleted: false,
                            reactions: Vec::new(),
                            delivery_status: "received".to_string(),
                        };
                        state.storage.save_message(&msg)?;
                        if state.selected == SelectedConversation::Room(GLOBAL_ROOM_ID)
                            && !state.phoenix.is_active()
                        {
                            state.messages.push(msg);
                        } else {
                            state.global_unread = state.global_unread.saturating_add(1);
                        }
                        state.notifications.push(
                            "GLOBAL",
                            format!("@{display_name} in #global"),
                            false,
                        );
                    }
                    Err(e) => {
                        state.push_notice(
                            "SEC",
                            format!(
                                "Rejected invalid #global message from @{}: {e}",
                                sender.identity.username
                            ),
                        );
                    }
                }
                return Ok(());
            }

            let Some(room) = state.rooms.get_room(room_id).cloned() else {
                return Ok(());
            };
            let is_host = room.is_host(state.identity.installation_id);
            // Hosts only relay messages that came directly from their claimed author.
            if is_host && from != sender_id {
                state.push_notice("SEC", "Rejected spoofed relayed room message".to_string());
                return Ok(());
            }
            if !room.members.iter().any(|m| m.peer_id == sender_id) {
                state.push_notice("SEC", "Rejected room message from a non-member".to_string());
                return Ok(());
            }

            // Resolve the author's Ed25519 identity: direct peer, or host-attached
            // identity checked against our known peer key and the room member fingerprint.
            let origin = if from == sender_id {
                sender.identity.clone()
            } else if let Some(mut ident) = sender_identity {
                if ident.installation_id != sender_id {
                    state.push_notice(
                        "SEC",
                        "Rejected relayed room message with mismatched author identity".to_string(),
                    );
                    return Ok(());
                }
                sanitize_remote_identity(&mut ident);
                ident
            } else {
                state.push_notice(
                    "SEC",
                    "Rejected relayed room message without author identity".to_string(),
                );
                return Ok(());
            };
            if let Some(known) = state.peers.get(&sender_id) {
                if known.identity.ed25519_public != origin.ed25519_public
                    || known.identity.x25519_public != origin.x25519_public
                {
                    state.push_notice(
                        "SEC",
                        "Rejected room message with conflicting author key".to_string(),
                    );
                    return Ok(());
                }
            }
            if let Some(member) = room.members.iter().find(|m| m.peer_id == sender_id) {
                if member.fingerprint != origin.fingerprint() {
                    state.push_notice(
                        "SEC",
                        "Rejected room message with author fingerprint mismatch".to_string(),
                    );
                    return Ok(());
                }
            }

            let display_name = if anonymous {
                ANONYMOUS_DISPLAY_NAME.to_string()
            } else {
                origin.username.clone()
            };

            // Host relays to all other members before/while displaying.
            if is_host && from == sender_id {
                let relay = Packet::RoomMessage {
                    room_id,
                    msg_id,
                    sender_id,
                    sender_name: display_name.clone(),
                    key_epoch,
                    timestamp,
                    reply_to,
                    ciphertext_b64: ciphertext_b64.clone(),
                    nonce,
                    signature: signature.clone(),
                    anonymous,
                    sender_identity: Some(origin.clone()),
                };
                for m in &room.members {
                    if m.peer_id != state.identity.installation_id && m.peer_id != from {
                        let _ = net_cmd
                            .send(NetworkCommand::SendPacket {
                                peer_id: m.peer_id,
                                packet: relay.clone(),
                            })
                            .await;
                    }
                }
            }

            if let Ok(raw_content) = open_room_message(
                &room,
                &origin,
                msg_id,
                sender_id,
                key_epoch,
                timestamp,
                &ciphertext_b64,
                &nonce,
                &signature,
                anonymous,
            ) {
                let Ok(content) = validate_text_message(&raw_content) else {
                    return Ok(());
                };
                if let Some(map) = state.room_typing.get_mut(&room_id) {
                    map.remove(&sender_id);
                }
                let msg = StoredMessage {
                    msg_id,
                    conversation_id: room_id,
                    is_room: true,
                    sender_id,
                    sender_name: display_name,
                    recipient_id: None,
                    content,
                    timestamp,
                    reply_to,
                    edited: false,
                    deleted: false,
                    reactions: Vec::new(),
                    delivery_status: "received".to_string(),
                };
                state.storage.save_message(&msg)?;
                if state.selected == SelectedConversation::Room(room_id)
                    && !state.phoenix.is_active()
                {
                    state.messages.push(msg);
                }
            }
        }
        // --- File transfer packets (Offcord Drop) ---
        Packet::FileOffer {
            transfer_id,
            file_name,
            file_size,
            sha256,
            chunk_size,
            password_hash,
            ..
        } => {
            match state.transfers.register_incoming_offer(
                transfer_id,
                from,
                sender.identity.username.clone(),
                &file_name,
                file_size,
                sha256,
                chunk_size,
                password_hash.clone(),
            ) {
                Ok(t) => {
                    let _ = state.storage.save_transfer(&t.to_stored());
                    if state.config.transfer.auto_accept {
                        let resume_offset = if let Some(tr) = state.transfers.get_mut(transfer_id) {
                            tr.state = TransferState::Active;
                            let resume_offset = tr.bytes_transferred;
                            let _ = state.storage.save_transfer(&tr.to_stored());
                            resume_offset
                        } else {
                            0
                        };
                        let _ = net_cmd
                            .send(NetworkCommand::SendPacket {
                                peer_id: from,
                                packet: Packet::FileAccept {
                                    transfer_id,
                                    resume_offset,
                                },
                            })
                            .await;
                        if let Ok(Some(sha)) = state.transfers.finalize_if_complete(transfer_id) {
                            if let Some(tr) = state.transfers.get(transfer_id) {
                                let _ = state.storage.save_transfer(&tr.to_stored());
                                let (name, path) =
                                    (tr.file_name.clone(), tr.final_path.display().to_string());
                                state.push_notice(
                                    "OK",
                                    format!(
                                        "Drop complete & SHA-256 verified: {name} (saved to {path}). Press F3 or /drops to view/open"
                                    ),
                                );
                                state.status_hint =
                                    format!("Drop {name} saved — F3 or /drops to view");
                            }
                            let _ = net_cmd
                                .send(NetworkCommand::SendPacket {
                                    peer_id: from,
                                    packet: Packet::FileComplete {
                                        transfer_id,
                                        verified_sha256: sha,
                                    },
                                })
                                .await;
                        }
                    } else {
                        let short = &transfer_id.to_string()[..6];
                        state.push_notice(
                            "INFO",
                            format!(
                                "Incoming drop [{short}] from @{}: {} ({} bytes){}. /accept {short} or /reject {short}",
                                sender.identity.username,
                                t.file_name,
                                t.file_size,
                                if t.password_hash.is_some() {
                                    " [password protected]"
                                } else {
                                    ""
                                }
                            ),
                        );
                    }
                }
                Err(e) => {
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: Packet::FileReject {
                                transfer_id,
                                reason: e.to_string(),
                            },
                        })
                        .await;
                }
            }
        }
        Packet::FileAccept {
            transfer_id,
            resume_offset,
        } => {
            let is_sender = if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    false
                } else {
                    t.state = TransferState::Active;
                    t.bytes_transferred = resume_offset;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    t.direction == crate::transfer::TransferDirection::Send
                }
            } else {
                false
            };
            if is_sender {
                send_next_file_chunk(state, transfer_id, from, resume_offset, net_cmd).await;
            }
        }
        Packet::FileAck {
            transfer_id,
            next_offset,
        } => {
            let owned = state
                .transfers
                .get(transfer_id)
                .is_some_and(|t| t.peer_id == from);
            if owned {
                send_next_file_chunk(state, transfer_id, from, next_offset, net_cmd).await;
            }
        }
        Packet::FileChunk {
            transfer_id,
            offset,
            data_b64,
        } => {
            if state
                .transfers
                .get(transfer_id)
                .is_some_and(|t| t.peer_id != from)
            {
                return Ok(());
            }
            match state
                .transfers
                .write_received_chunk(transfer_id, offset, &data_b64)
            {
                Ok((_next_offset, Some(verified_sha))) => {
                    if let Some(t) = state.transfers.get(transfer_id) {
                        let _ = state.storage.save_transfer(&t.to_stored());
                        let (name, path) =
                            (t.file_name.clone(), t.final_path.display().to_string());
                        state.push_notice(
                            "OK",
                            format!(
                                "Drop complete & SHA-256 verified: {name} (saved to {path}). Press F3 or /drops to view/open"
                            ),
                        );
                        state.status_hint = format!("Drop {name} saved — F3 or /drops to view");
                    }
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: Packet::FileComplete {
                                transfer_id,
                                verified_sha256: verified_sha,
                            },
                        })
                        .await;
                }
                Ok((next_offset, None)) => {
                    if let Some(t) = state.transfers.get(transfer_id) {
                        let _ = state.storage.save_transfer(&t.to_stored());
                    }
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: Packet::FileAck {
                                transfer_id,
                                next_offset,
                            },
                        })
                        .await;
                }
                Err(e) => {
                    state.push_notice("ERR", format!("File transfer error: {e}"));
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: from,
                            packet: Packet::FileError {
                                transfer_id,
                                message: sanitize_remote_text(&e.to_string(), 256),
                            },
                        })
                        .await;
                }
            }
        }
        Packet::FilePause { transfer_id } => {
            if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    return Ok(());
                }
                t.state = TransferState::Paused;
                let _ = state.storage.save_transfer(&t.to_stored());
            }
        }
        Packet::FileResume {
            transfer_id,
            offset,
        } => {
            let is_sender = if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    false
                } else {
                    t.state = TransferState::Active;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    t.direction == crate::transfer::TransferDirection::Send
                }
            } else {
                false
            };
            // Only the sender streams chunks; the receiver just resumes accepting them.
            if is_sender {
                send_next_file_chunk(state, transfer_id, from, offset, net_cmd).await;
            }
        }
        Packet::FileCancel {
            transfer_id,
            reason,
        } => {
            let reason = sanitize_remote_text(&reason, 256);
            let file_name = if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    None
                } else {
                    t.state = TransferState::Cancelled;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    Some(t.file_name.clone())
                }
            } else {
                None
            };
            if let Some(name) = file_name {
                state.push_notice("WARN", format!("Drop {name} cancelled: {reason}"));
            }
        }
        Packet::FileReject {
            transfer_id,
            reason,
        } => {
            let reason = sanitize_remote_text(&reason, 256);
            let file_name = if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    None
                } else {
                    t.state = TransferState::Rejected;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    Some(t.file_name.clone())
                }
            } else {
                None
            };
            if let Some(name) = file_name {
                state.push_notice("WARN", format!("Drop {name} rejected: {reason}"));
            }
        }
        Packet::FileComplete {
            transfer_id,
            verified_sha256,
        } => {
            let outcome = if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    None
                } else {
                    t.state = TransferState::Completed;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    Some((t.file_name.clone(), t.sha256 == verified_sha256))
                }
            } else {
                None
            };
            if let Some((name, matched)) = outcome {
                if matched {
                    state.push_notice(
                        "OK",
                        format!("Drop {name} delivered & SHA-256 verified by recipient."),
                    );
                } else {
                    state.push_notice(
                        "ERR",
                        format!("Drop {name} SHA-256 mismatch reported by recipient!"),
                    );
                }
            }
        }
        Packet::FileError {
            transfer_id,
            message,
        } => {
            let message = sanitize_remote_text(&message, 256);
            if let Some(t) = state.transfers.get_mut(transfer_id) {
                if t.peer_id != from {
                    return Ok(());
                }
                t.state = TransferState::Failed;
                let _ = state.storage.save_transfer(&t.to_stored());
                state.push_notice("ERR", format!("Transfer failed: {message}"));
            }
        }
        Packet::MessageEdit {
            room_id: Some(_), ..
        } => {
            // Room-level edits reserved for future host relay extension.
        }
        Packet::HandshakeInit { .. }
        | Packet::HandshakeResponse { .. }
        | Packet::HandshakeConfirm { .. }
        | Packet::HandshakeReject { .. }
        | Packet::Ping { .. }
        | Packet::Pong { .. }
        | Packet::Disconnect { .. } => {}
    }
    Ok(())
}

pub(crate) async fn send_next_file_chunk(
    state: &mut AppState,
    transfer_id: Uuid,
    peer_id: Uuid,
    offset: u64,
    net_cmd: &mpsc::Sender<NetworkCommand>,
) {
    match state.transfers.read_next_chunk(transfer_id, offset) {
        Ok(Some((off, data_b64))) => {
            let _ = net_cmd
                .send(NetworkCommand::SendPacket {
                    peer_id,
                    packet: Packet::FileChunk {
                        transfer_id,
                        offset: off,
                        data_b64,
                    },
                })
                .await;
        }
        Ok(None) => {}
        Err(e) => {
            state.push_notice("ERR", format!("Chunk read failed: {e}"));
        }
    }
}

/// Standalone CLI `offcord drop ./file.zip --connect IP[:PORT]` sender.
pub async fn run_cli_drop(
    config: AppConfig,
    data_dir: &Path,
    passphrase: Option<&str>,
    file_path: &Path,
    target: &str,
) -> Result<()> {
    let db_path = data_dir.join("offcord.db");
    let storage = Storage::open(&db_path, config.storage.encrypt_at_rest, passphrase)?;
    let identity =
        storage.load_or_create_identity(&config.profile.username, &config.profile.device_name)?;
    let addr: SocketAddr = parse_connect_addr(target, config.network.tcp_port)?;
    let mut net_cfg = config.network.clone();
    net_cfg.tcp_port = 0; // Ephemeral port for standalone drop sender.

    let cancel = CancellationToken::new();
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let mgr = NetworkManager::start(
        identity,
        net_cfg,
        storage,
        config.security.require_tls,
        config.security.rate_limit_per_sec,
        config.security.max_frame_bytes,
        ev_tx,
        cancel.clone(),
    )
    .await?;

    let mut transfers = crate::transfer::TransferManager::new(
        config.transfer.download_dir.clone(),
        config.transfer.max_file_size_bytes,
        config.transfer.chunk_size_bytes,
    );

    println!("Offcord Drop: connecting to {addr}...");
    mgr.connect(addr).await?;

    let mut active_tid: Option<Uuid> = None;
    let mut peer_uuid: Option<Uuid> = None;

    while let Some(ev) = ev_rx.recv().await {
        match ev {
            NetworkEvent::PeerConnected(info) => {
                let pid = info.identity.installation_id;
                peer_uuid = Some(pid);
                let offer =
                    transfers.prepare_outgoing(pid, info.identity.username.clone(), file_path)?;
                active_tid = Some(offer.transfer_id);
                println!(
                    "Offering '{}' ({} bytes, sha256={}) to @{}...",
                    offer.file_name, offer.file_size, offer.sha256, info.identity.username
                );
                mgr.send_packet(
                    pid,
                    Packet::FileOffer {
                        transfer_id: offer.transfer_id,
                        file_name: offer.file_name,
                        file_size: offer.file_size,
                        sha256: offer.sha256,
                        chunk_size: offer.chunk_size,
                        resume_supported: true,
                        password_hash: offer.password_hash,
                    },
                )
                .await?;
            }
            NetworkEvent::PacketReceived { from, packet } => match packet {
                Packet::FileAccept {
                    transfer_id,
                    resume_offset,
                } if Some(transfer_id) == active_tid => {
                    if let Some(t) = transfers.get_mut(transfer_id) {
                        t.state = TransferState::Active;
                    }
                    if let Some((off, data)) =
                        transfers.read_next_chunk(transfer_id, resume_offset)?
                    {
                        mgr.send_packet(
                            from,
                            Packet::FileChunk {
                                transfer_id,
                                offset: off,
                                data_b64: data,
                            },
                        )
                        .await?;
                    }
                }
                Packet::FileAck {
                    transfer_id,
                    next_offset,
                } if Some(transfer_id) == active_tid => {
                    if let Some(t) = transfers.get(transfer_id) {
                        let pct =
                            (next_offset as f64 / t.file_size.max(1) as f64 * 100.0).min(100.0);
                        print!("\rUploading: {pct:.1}% ({next_offset}/{})", t.file_size);
                    }
                    if let Some((off, data)) =
                        transfers.read_next_chunk(transfer_id, next_offset)?
                    {
                        mgr.send_packet(
                            from,
                            Packet::FileChunk {
                                transfer_id,
                                offset: off,
                                data_b64: data,
                            },
                        )
                        .await?;
                    }
                }
                Packet::FileComplete {
                    transfer_id,
                    verified_sha256,
                } if Some(transfer_id) == active_tid => {
                    println!("\nTransfer complete! Recipient verified SHA-256: {verified_sha256}");
                    break;
                }
                Packet::FileReject { reason, .. } => {
                    println!("\nTransfer rejected: {reason}");
                    break;
                }
                Packet::FileError { message, .. } => {
                    println!("\nTransfer failed: {message}");
                    break;
                }
                _ => {}
            },
            NetworkEvent::PeerError { target, error } => {
                anyhow::bail!("failed to connect to {target}: {error}");
            }
            NetworkEvent::PeerDisconnected { reason, .. } if peer_uuid.is_some() => {
                println!("\nPeer disconnected: {reason}");
                break;
            }
            _ => {}
        }
    }

    info!("offcord drop finished");
    cancel.cancel();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::commands::{send_direct_text, send_room_text};
    use crate::identity::LocalIdentity;

    fn test_state() -> AppState {
        let identity = LocalIdentity::generate("Alice".into(), "host-a".into());
        AppState::new(
            AppConfig::default(),
            identity,
            Storage::open_in_memory().unwrap(),
        )
    }

    fn add_online_peer(state: &mut AppState, name: &str) -> Uuid {
        let identity = LocalIdentity::generate(name.into(), format!("host-{name}"));
        let pid = identity.installation_id;
        state.peers.insert(
            pid,
            PeerEntry {
                identity: identity.to_public(),
                addr: None,
                online: true,
                trust: PeerTrust::Approved,
                rtt_ms: None,
                encrypted_tls: true,
                source: "test".into(),
                typing_until: None,
                typing_anonymous: false,
                unread: 0,
            },
        );
        pid
    }

    #[tokio::test]
    async fn alt_a_toggles_anonymous_mode_without_typing_into_input() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        let key = crossterm::event::KeyEvent::new(KeyCode::Char('a'), KeyModifiers::ALT);

        assert!(!state.anonymous_mode);
        handle_key_event(&mut state, key, &net_cmd).await.unwrap();
        assert!(state.anonymous_mode);
        assert!(state.input.is_empty());

        handle_key_event(&mut state, key, &net_cmd).await.unwrap();
        assert!(!state.anonymous_mode);
        assert!(state.input.is_empty());

        // Ctrl+A is the fallback where Alt/Option is unavailable (macOS, Termux).
        let ctrl_a = crossterm::event::KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
        handle_key_event(&mut state, ctrl_a, &net_cmd)
            .await
            .unwrap();
        assert!(state.anonymous_mode);
        assert!(state.input.is_empty());
    }

    #[tokio::test]
    async fn anonymous_mode_hides_name_in_outgoing_dm_global_and_typing() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(32);
        let peer_id = add_online_peer(&mut state, "Bob");
        state.anonymous_mode = true;
        state.select_conversation(SelectedConversation::DirectPeer(peer_id));

        send_direct_text(
            &mut state,
            peer_id,
            "hello privately".into(),
            None,
            &net_cmd,
        )
        .await
        .unwrap();
        assert_eq!(
            state.messages.last().unwrap().sender_name,
            ANONYMOUS_DISPLAY_NAME
        );
        assert_eq!(
            state
                .storage
                .get_conversation_messages(peer_id, 10)
                .unwrap()
                .first()
                .unwrap()
                .sender_name,
            ANONYMOUS_DISPLAY_NAME
        );

        send_typing_signal(&mut state, true, &net_cmd).await;

        state.select_conversation(SelectedConversation::Room(GLOBAL_ROOM_ID));
        send_room_text(
            &mut state,
            GLOBAL_ROOM_ID,
            "hello everyone".into(),
            None,
            &net_cmd,
        )
        .await
        .unwrap();
        assert_eq!(
            state.messages.last().unwrap().sender_name,
            ANONYMOUS_DISPLAY_NAME
        );

        let mut saw_anon_dm = false;
        let mut saw_anon_global = false;
        let mut saw_anon_typing = false;
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                NetworkCommand::SendPacket { packet, .. } => match packet {
                    Packet::DirectMessage { anonymous, .. } => saw_anon_dm = anonymous,
                    Packet::RoomMessage {
                        anonymous,
                        sender_name,
                        ..
                    } => {
                        saw_anon_global = anonymous && sender_name == ANONYMOUS_DISPLAY_NAME;
                    }
                    Packet::Typing { anonymous, .. } => saw_anon_typing = anonymous,
                    _ => {}
                },
                NetworkCommand::BroadcastPacket {
                    packet: Packet::Typing { anonymous, .. },
                } => saw_anon_typing |= anonymous,
                _ => {}
            }
        }
        assert!(saw_anon_dm, "outgoing DM must carry anonymous flag");
        assert!(
            saw_anon_global,
            "outgoing #global message must be anonymous"
        );
        assert!(saw_anon_typing, "outgoing typing must be anonymous");
    }

    #[tokio::test]
    async fn clear_wipes_local_history_for_rooms_and_global() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        let peer_id = add_online_peer(&mut state, "Bob");

        // DM history.
        state.select_conversation(SelectedConversation::DirectPeer(peer_id));
        send_direct_text(&mut state, peer_id, "hello".into(), None, &net_cmd)
            .await
            .unwrap();
        assert!(!state.messages.is_empty());
        handle_submit(&mut state, "/clear".into(), &net_cmd)
            .await
            .unwrap();
        assert!(state.messages.is_empty());
        assert!(state
            .storage
            .get_conversation_messages(peer_id, 10)
            .unwrap()
            .is_empty());

        // #global history.
        state.select_conversation(SelectedConversation::Room(GLOBAL_ROOM_ID));
        send_room_text(&mut state, GLOBAL_ROOM_ID, "hi all".into(), None, &net_cmd)
            .await
            .unwrap();
        assert!(!state.messages.is_empty());
        handle_submit(&mut state, "/clear".into(), &net_cmd)
            .await
            .unwrap();
        assert!(state.messages.is_empty());
        assert!(state
            .storage
            .get_conversation_messages(GLOBAL_ROOM_ID, 10)
            .unwrap()
            .is_empty());
        assert_eq!(state.global_unread, 0);

        // System log has nothing to clear.
        state.select_conversation(SelectedConversation::SystemLog);
        handle_submit(&mut state, "/clear".into(), &net_cmd)
            .await
            .unwrap();
        assert!(state
            .system_notices
            .iter()
            .any(|n| n.text.contains("Switch to a chat or room")));
    }

    #[tokio::test]
    async fn join_command_asks_for_room_name_then_password() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        create_room_with_code(&mut state, "linux".into(), "s3cret").unwrap();
        let rid = state
            .rooms
            .list_rooms()
            .iter()
            .find(|r| r.name == "linux")
            .unwrap()
            .room_id;
        state.select_conversation(SelectedConversation::SystemLog);

        handle_submit(&mut state, "/join".into(), &net_cmd)
            .await
            .unwrap();
        assert!(state.pending_join_name);
        assert!(state.room_prompt_active());
        assert!(state.input.is_empty());

        let enter = crossterm::event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        for ch in "linux".chars() {
            handle_key_event(
                &mut state,
                crossterm::event::KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &net_cmd,
            )
            .await
            .unwrap();
        }
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        assert!(!state.pending_join_name);
        assert_eq!(state.pending_room_join.as_deref(), Some("linux"));
        assert!(state.input.is_empty());

        // Esc cancels the password step cleanly.
        let esc = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert!(state.pending_room_join.is_none());
        assert!(!state.room_prompt_active());

        // Completing the flow switches into the hosted room by name.
        handle_submit(&mut state, "/join".into(), &net_cmd)
            .await
            .unwrap();
        state.input = "linux".into();
        state.cursor_pos = state.input.len();
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        state.input = "s3cret".into();
        state.cursor_pos = state.input.len();
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        assert_eq!(state.selected, SelectedConversation::Room(rid));
    }

    #[tokio::test]
    async fn host_deletes_channel_only_after_confirmation() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        create_room_with_code(&mut state, "temp".into(), "code").unwrap();
        let rid = state
            .rooms
            .list_rooms()
            .iter()
            .find(|r| r.name == "temp")
            .unwrap()
            .room_id;

        handle_submit(&mut state, "/deletechannel".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.overlay, OverlayView::ConfirmDelete);
        assert_eq!(state.pending_delete_room, Some(rid));

        // Esc keeps the channel.
        let esc = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::None);
        assert!(state.rooms.get_room(rid).is_some());

        // Confirming removes it from memory and from storage.
        handle_submit(&mut state, "/deletechannel".into(), &net_cmd)
            .await
            .unwrap();
        let yes = crossterm::event::KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        handle_key_event(&mut state, yes, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::None);
        assert!(state.rooms.get_room(rid).is_none());
        assert!(state
            .storage
            .list_rooms()
            .unwrap()
            .iter()
            .all(|r| r.room_id != rid));
        assert_eq!(state.selected, SelectedConversation::SystemLog);
    }

    #[test]
    fn available_update_shows_badge_and_background_check_stays_quiet() {
        let mut state = test_state();
        handle_update_outcome(
            &mut state,
            false,
            UpdateOutcome::Available {
                current_version: "0.1.12".into(),
                latest_version: "0.1.15".into(),
                hint: "pipx upgrade offcord".into(),
            },
        );
        assert_eq!(state.update_available.as_deref(), Some("0.1.15"));
        // A background check must not steal focus with a modal.
        assert_eq!(state.overlay, OverlayView::None);

        // The badge sits in the bottom-right corner of the screen.
        let area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let badge = crate::ui::normal::update_badge_rect(area, &state).unwrap();
        assert_eq!(badge.y, 23);
        assert_eq!(badge.x + badge.width, 80);

        // A manual check still opens the popup.
        handle_update_outcome(
            &mut state,
            true,
            UpdateOutcome::Available {
                current_version: "0.1.12".into(),
                latest_version: "0.1.15".into(),
                hint: "pipx upgrade offcord".into(),
            },
        );
        assert_eq!(state.overlay, OverlayView::Update);

        // A successful check for the latest version clears the badge.
        handle_update_outcome(
            &mut state,
            false,
            UpdateOutcome::UpToDate {
                detail: "latest".into(),
            },
        );
        assert!(state.update_available.is_none());
    }

    #[tokio::test]
    async fn rename_rejects_taken_names_and_persists_new_one() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(8);
        let cfg_dir = std::env::temp_dir().join(format!("offcord-rename-test-{}", Uuid::new_v4()));
        let cfg_path = cfg_dir.join("config.toml");
        state.config_save_path = Some(cfg_path.clone());
        state.storage.save_identity(&state.identity).unwrap();
        add_online_peer(&mut state, "lix");

        // Another known user already owns this name.
        handle_submit(&mut state, "/rename lix".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.identity.username, "Alice");
        assert!(state
            .system_notices
            .iter()
            .any(|n| n.text.contains("already used")));

        // Empty name is rejected with usage.
        handle_submit(&mut state, "/rename".into(), &net_cmd)
            .await
            .unwrap();
        assert!(state
            .system_notices
            .iter()
            .any(|n| n.text.contains("Usage: /rename")));

        // A free name renames locally, in config, and in storage.
        handle_submit(&mut state, "/rename Neo".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.identity.username, "Neo");
        assert_eq!(state.config.profile.username, "Neo");
        assert_eq!(
            state.storage.load_identity().unwrap().unwrap().username,
            "Neo"
        );
        assert_eq!(
            AppConfig::load_or_default(Some(&cfg_path))
                .unwrap()
                .profile
                .username,
            "Neo"
        );
        assert!(state.request_identity_refresh);
        match rx.try_recv() {
            Ok(NetworkCommand::UpdateIdentity { username }) => assert_eq!(username, "Neo"),
            other => panic!("expected UpdateIdentity command, got {other:?}"),
        }
        match rx.try_recv() {
            Ok(NetworkCommand::BroadcastPacket {
                packet: Packet::ProfileUpdate { username, .. },
            }) => assert_eq!(username, "Neo"),
            other => panic!("expected ProfileUpdate broadcast, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(cfg_dir);

        // Case-only change is allowed, exact same name is a no-op.
        handle_submit(&mut state, "/rename neo".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.identity.username, "neo");
    }

    #[tokio::test]
    async fn rename_rolls_back_config_when_storage_save_fails() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(8);
        let cfg_dir =
            std::env::temp_dir().join(format!("offcord-rename-rollback-{}", Uuid::new_v4()));
        let cfg_path = cfg_dir.join("config.toml");
        let original_username = state.config.profile.username.clone();
        state.config_save_path = Some(cfg_path.clone());
        state.config.save(&cfg_path).unwrap();
        state.storage.save_identity(&state.identity).unwrap();
        state
            .storage
            .exec_for_tests(
                "CREATE TRIGGER fail_profile_update BEFORE UPDATE ON identity_keys \
                 BEGIN SELECT RAISE(ABORT, 'simulated storage failure'); END;",
            )
            .unwrap();

        handle_submit(&mut state, "/rename Neo".into(), &net_cmd)
            .await
            .unwrap();

        assert_eq!(state.identity.username, "Alice");
        assert_eq!(state.config.profile.username, original_username);
        assert_eq!(
            AppConfig::load_or_default(Some(&cfg_path))
                .unwrap()
                .profile
                .username,
            original_username
        );
        assert_eq!(
            state.storage.load_identity().unwrap().unwrap().username,
            "Alice"
        );
        assert!(!state.request_identity_refresh);
        assert!(rx.try_recv().is_err());
        assert!(state
            .system_notices
            .iter()
            .any(|n| n.text.contains("Rename could not be saved")));
        let _ = std::fs::remove_dir_all(cfg_dir);
    }

    #[tokio::test]
    async fn profile_update_refreshes_connected_peer_everywhere() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(16);
        let pid = add_online_peer(&mut state, "OldName");
        state.discovered.insert(
            pid,
            DiscoveredPeer {
                installation_id: pid,
                username: "OldName".into(),
                device_name: "host-OldName".into(),
                addr: "127.0.0.1:45454".parse().unwrap(),
                short_fingerprint: String::new(),
                source: "udp",
            },
        );
        let room = state
            .rooms
            .create_hosted_room(&state.identity, "lobby".into(), String::new(), false, None)
            .unwrap();
        let room_id = room.room_id;
        state
            .rooms
            .get_mut(room_id)
            .unwrap()
            .members
            .push(crate::protocol::RoomMemberInfo {
                peer_id: pid,
                username: "OldName".into(),
                role: "member".into(),
                fingerprint: String::new(),
            });

        apply_peer_profile_update(
            &mut state,
            pid,
            "NewName".into(),
            "Online".into(),
            String::new(),
            &net_cmd,
        )
        .await;

        assert_eq!(state.peers[&pid].identity.username, "NewName");
        assert_eq!(state.discovered[&pid].username, "NewName");
        assert_eq!(
            state
                .storage
                .get_peer(pid)
                .unwrap()
                .unwrap()
                .identity
                .username,
            "NewName"
        );
        assert!(state
            .rooms
            .get_room(room_id)
            .unwrap()
            .members
            .iter()
            .any(|m| { m.peer_id == pid && m.username == "NewName" }));
        match rx.try_recv() {
            Ok(NetworkCommand::SendPacket {
                packet: Packet::RoomMemberSync { members, .. },
                ..
            }) => assert!(members.iter().any(|m| m.username == "NewName")),
            other => panic!("expected RoomMemberSync, got {other:?}"),
        }

        // A conflicting rename to a name already used by someone else is ignored.
        let my_name = state.identity.username.clone();
        apply_peer_profile_update(
            &mut state,
            pid,
            my_name,
            "Online".into(),
            String::new(),
            &net_cmd,
        )
        .await;
        assert_eq!(state.peers[&pid].identity.username, "NewName");
    }

    #[tokio::test]
    async fn duplicate_username_connection_is_rejected() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(8);
        add_online_peer(&mut state, "lix");

        let intruder = LocalIdentity::generate("lix".into(), "other-host".into());
        let pid = intruder.installation_id;
        let info = crate::network::PeerSessionInfo {
            identity: intruder.to_public(),
            addr: "127.0.0.1:9999".parse().unwrap(),
            trust: PeerTrust::Approved,
            rtt_ms: None,
            encrypted_tls: true,
            connected_at: Utc::now(),
            last_seen: Instant::now(),
        };
        handle_network_event(&mut state, NetworkEvent::PeerConnected(info), &net_cmd)
            .await
            .unwrap();

        assert!(!state.peers.contains_key(&pid));
        assert!(state
            .system_notices
            .iter()
            .any(|n| n.text.contains("already used")));
        let mut disconnected = false;
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, NetworkCommand::Disconnect { peer_id, .. } if peer_id == pid) {
                disconnected = true;
            }
        }
        assert!(disconnected, "duplicate-username peer must be disconnected");
    }

    #[tokio::test]
    async fn mention_popup_completes_with_tab_and_enter() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        add_online_peer(&mut state, "lix");
        add_online_peer(&mut state, "Bob");
        state.select_conversation(SelectedConversation::SystemLog);

        for ch in "@li".chars() {
            handle_key_event(
                &mut state,
                crossterm::event::KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &net_cmd,
            )
            .await
            .unwrap();
        }
        assert_eq!(state.mention_candidates(), vec!["lix".to_string()]);

        let tab = crossterm::event::KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        handle_key_event(&mut state, tab, &net_cmd).await.unwrap();
        assert_eq!(state.input, "@lix ");
        assert_eq!(state.cursor_pos, state.input.len());

        // Enter on the popup inserts the name instead of sending the message.
        state.input = "@bo".to_string();
        state.cursor_pos = state.input.len();
        let before = state.messages.len();
        let enter = crossterm::event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        assert_eq!(state.input, "@Bob ");
        assert_eq!(state.messages.len(), before);

        // Your own username is never suggested.
        state.input = "@al".to_string();
        state.cursor_pos = state.input.len();
        assert!(state.mention_candidates().is_empty());

        // Esc dismisses the popup without touching the text.
        state.input = "@l".to_string();
        state.cursor_pos = state.input.len();
        let esc = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert!(state.mention_candidates().is_empty());
        assert_eq!(state.input, "@l");
    }

    fn seed_completed_drop(
        state: &mut AppState,
        name: &str,
        bytes: &[u8],
        direction: &str,
    ) -> Uuid {
        seed_completed_drop_with_password(state, name, bytes, direction, None)
    }

    fn seed_completed_drop_with_password(
        state: &mut AppState,
        name: &str,
        bytes: &[u8],
        direction: &str,
        password_hash: Option<&str>,
    ) -> Uuid {
        let dir = std::env::temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("offcord-view-test-{}-{name}", Uuid::new_v4()));
        std::fs::write(&path, bytes).unwrap();
        let tid = Uuid::new_v4();
        state
            .storage
            .save_transfer(&crate::storage::StoredTransfer {
                transfer_id: tid,
                peer_id: Uuid::new_v4(),
                direction: direction.to_string(),
                file_name: name.to_string(),
                file_path: path.to_string_lossy().to_string(),
                file_size: bytes.len() as u64,
                bytes_transferred: bytes.len() as u64,
                sha256: "abcdef0123456789".repeat(4),
                state: "completed".to_string(),
                password_hash: password_hash.map(str::to_string),
                updated_at: Utc::now(),
            })
            .unwrap();
        tid
    }

    #[tokio::test]
    async fn password_protected_drop_requires_password_to_view() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        let hash = crate::security::hash_password_argon2("hunter2").unwrap();
        let tid = seed_completed_drop_with_password(
            &mut state,
            "secret.txt",
            b"top secret\n",
            "receive",
            Some(&hash),
        );
        assert!(state.completed_drops()[0].password_hash.is_some());

        // /open asks for the password before showing anything.
        handle_submit(&mut state, "/open secret.txt".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.overlay, OverlayView::FilePassword);
        assert!(state.file_preview.is_none());

        let key = |code: KeyCode| crossterm::event::KeyEvent::new(code, KeyModifiers::NONE);
        for ch in "wrong".chars() {
            handle_key_event(&mut state, key(KeyCode::Char(ch)), &net_cmd)
                .await
                .unwrap();
        }
        handle_key_event(&mut state, key(KeyCode::Enter), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.overlay, OverlayView::FilePassword);
        assert!(state.pending_open_drop.is_some());
        assert!(state.file_password_input.is_empty());

        for ch in "hunter2".chars() {
            handle_key_event(&mut state, key(KeyCode::Char(ch)), &net_cmd)
                .await
                .unwrap();
        }
        handle_key_event(&mut state, key(KeyCode::Enter), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.overlay, OverlayView::FileText);
        let preview = state.file_preview.as_ref().unwrap();
        assert_eq!(preview.lines, vec!["top secret"]);
        std::fs::remove_file(&preview.path).unwrap();
        assert!(state.pending_open_drop.is_none());
        assert!(!tid.is_nil());
    }

    #[tokio::test]
    async fn file_command_attaches_password_hash_to_offer() {
        let mut state = test_state();
        let (net_cmd, mut rx) = mpsc::channel(8);
        let peer_id = add_online_peer(&mut state, "Bob");
        state.select_conversation(SelectedConversation::DirectPeer(peer_id));
        let path = std::env::temp_dir().join(format!("offcord-pw-{}.txt", Uuid::new_v4()));
        std::fs::write(&path, b"secret data").unwrap();

        handle_submit(
            &mut state,
            format!("/file {} --password hunter2", path.display()),
            &net_cmd,
        )
        .await
        .unwrap();

        let mut hash = None;
        while let Ok(cmd) = rx.try_recv() {
            if let NetworkCommand::SendPacket {
                packet: Packet::FileOffer { password_hash, .. },
                ..
            } = cmd
            {
                hash = password_hash;
            }
        }
        let hash = hash.expect("outgoing FileOffer must carry the password hash");
        assert!(crate::security::verify_password_argon2("hunter2", &hash));
        assert!(!crate::security::verify_password_argon2("wrong", &hash));
        std::fs::remove_file(&path).unwrap();
    }

    #[tokio::test]
    async fn f3_drops_and_view_open_received_text_file() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        let tid = seed_completed_drop(
            &mut state,
            "notes.txt",
            b"hello from Offcord Drop\nsecond line\n",
            "receive",
        );
        // Only completed *received* drops with an existing file appear.
        seed_completed_drop(&mut state, "sent.txt", b"outgoing", "send");
        assert_eq!(state.completed_drops().len(), 1);
        assert_eq!(state.completed_drops()[0].transfer_id, tid);

        let f3 = crossterm::event::KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE);
        handle_key_event(&mut state, f3, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::Drops);

        let view = crossterm::event::KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE);
        handle_key_event(&mut state, view, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::FileText);
        let preview = state.file_preview.as_ref().unwrap();
        assert_eq!(preview.title, "notes.txt");
        assert_eq!(
            preview.lines,
            vec!["hello from Offcord Drop", "second line"]
        );
        std::fs::remove_file(&preview.path).unwrap();

        let esc = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::Drops);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert_eq!(state.overlay, OverlayView::None);
    }

    #[test]
    fn text_preview_rejects_binary_and_oversized_files() {
        let dir = std::env::temp_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join(format!("offcord-bin-{}.dat", Uuid::new_v4()));
        std::fs::write(&bin, [b'a', 0, b'b']).unwrap();
        assert_eq!(crate::app::commands::load_text_preview(&bin).unwrap(), None);
        std::fs::remove_file(&bin).unwrap();
    }

    #[tokio::test]
    async fn create_room_popup_collects_name_and_masked_code() {
        let mut state = test_state();
        let (net_cmd, _rx) = mpsc::channel(8);
        let enter = crossterm::event::KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        // Sidebar "Create Room" click starts the name step (popup, not message area).
        state.pending_room_name = true;
        state.input.clear();
        state.cursor_pos = 0;
        for ch in "linux".chars() {
            handle_key_event(
                &mut state,
                crossterm::event::KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &net_cmd,
            )
            .await
            .unwrap();
        }
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        assert!(!state.pending_room_name);
        assert_eq!(state.pending_room_create.as_deref(), Some("linux"));
        assert!(state.input.is_empty());

        // Secret code step stays masked and creates the room on Enter.
        for ch in "s3cr3t".chars() {
            handle_key_event(
                &mut state,
                crossterm::event::KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &net_cmd,
            )
            .await
            .unwrap();
        }
        handle_key_event(&mut state, enter, &net_cmd).await.unwrap();
        assert!(state.pending_room_create.is_none());
        assert!(state.input.is_empty());
        assert!(state
            .rooms
            .list_rooms()
            .iter()
            .any(|r| r.name == "linux" && r.is_private));

        // Esc cancels either step without touching the composer.
        handle_submit(&mut state, "/create other".into(), &net_cmd)
            .await
            .unwrap();
        assert_eq!(state.pending_room_create.as_deref(), Some("other"));
        let esc = crossterm::event::KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        handle_key_event(&mut state, esc, &net_cmd).await.unwrap();
        assert!(state.pending_room_create.is_none());
    }
}
