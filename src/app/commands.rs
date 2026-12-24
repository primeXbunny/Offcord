use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::Result;
use chrono::Utc;
use uuid::Uuid;

use crate::app::state::{
    AppState, DropEntry, FilePreview, OpenAction, OverlayView, SelectedConversation,
};
use crate::config::DEFAULT_TCP_PORT;
use crate::identity::PeerTrust;
use crate::messaging::{seal_delete, seal_direct_edit, seal_direct_message};
use crate::network::diagnostics::format_bytes;
use crate::network::NetworkCommand;
use crate::phoenix::PhoenixTheme;
use crate::protocol::{Packet, ANONYMOUS_DISPLAY_NAME};
use crate::rooms::{
    seal_global_message, seal_room_message, RoomStateBackend, GLOBAL_ROOM_ID, GLOBAL_ROOM_NAME,
};
use crate::security::{validate_room_name, validate_text_message};
use crate::storage::StoredMessage;
use crate::transfer::{TransferDirection, TransferState};

/// Parse a user-supplied target (`192.168.1.50` or `192.168.1.50:45454` or `[::1]:45454`).
pub fn parse_connect_addr(raw: &str, default_port: u16) -> Result<SocketAddr> {
    let trimmed = raw.trim();
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return Ok(sock);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, default_port));
    }
    anyhow::bail!("invalid address '{trimmed}' (expected IP or IP:PORT)")
}

pub async fn handle_submit(
    state: &mut AppState,
    raw: String,
    net_cmd: &tokio::sync::mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.starts_with('/') {
        return handle_slash_command(state, trimmed, net_cmd).await;
    }

    let text = match validate_text_message(trimmed) {
        Ok(t) => t,
        Err(e) => {
            state.push_notice("ERR", e);
            return Ok(());
        }
    };

    match state.selected.clone() {
        SelectedConversation::DirectPeer(peer_id) => {
            send_direct_text(state, peer_id, text, None, net_cmd).await?;
        }
        SelectedConversation::Room(room_id) => {
            send_room_text(state, room_id, text, None, net_cmd).await?;
        }
        SelectedConversation::SystemLog => {
            state.push_notice("INFO", "Select a peer or channel first, or type /help.");
        }
    }
    Ok(())
}

pub async fn send_direct_text(
    state: &mut AppState,
    peer_id: Uuid,
    text: String,
    reply_to: Option<Uuid>,
    net_cmd: &tokio::sync::mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    let Some(peer) = state.peers.get(&peer_id).cloned() else {
        state.push_notice("ERR", "Unknown peer.");
        return Ok(());
    };
    if peer.trust == PeerTrust::Blocked {
        state.push_notice("ERR", "Cannot message a blocked peer.");
        return Ok(());
    }

    let msg_id = Uuid::new_v4();
    let now = Utc::now();
    let anonymous = state.anonymous_mode;
    let display_name = if anonymous {
        ANONYMOUS_DISPLAY_NAME.to_string()
    } else {
        state.identity.username.clone()
    };
    let delivery_status = if peer.online { "sent" } else { "queued" };

    let stored = StoredMessage {
        msg_id,
        conversation_id: peer_id,
        is_room: false,
        sender_id: state.identity.installation_id,
        sender_name: display_name,
        recipient_id: Some(peer_id),
        content: text.clone(),
        timestamp: now,
        reply_to,
        edited: false,
        deleted: false,
        reactions: Vec::new(),
        delivery_status: delivery_status.to_string(),
    };
    state.storage.save_message(&stored)?;
    if state.selected == SelectedConversation::DirectPeer(peer_id) {
        state.messages.push(stored);
    }

    if peer.online {
        let pkt = seal_direct_message(
            &state.identity,
            &peer.identity,
            msg_id,
            &text,
            now,
            reply_to,
            anonymous,
        )?;
        let _ = net_cmd
            .send(NetworkCommand::SendPacket {
                peer_id,
                packet: pkt,
            })
            .await;
    } else {
        state.status_hint = format!(
            "Peer {} offline — message queued locally until reconnect",
            peer.identity.username
        );
    }
    Ok(())
}

pub async fn send_room_text(
    state: &mut AppState,
    room_id: Uuid,
    text: String,
    reply_to: Option<Uuid>,
    net_cmd: &tokio::sync::mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    if room_id == GLOBAL_ROOM_ID {
        let msg_id = Uuid::new_v4();
        let now = Utc::now();
        let anonymous = state.anonymous_mode;
        let display_name = if anonymous {
            ANONYMOUS_DISPLAY_NAME.to_string()
        } else {
            state.identity.username.clone()
        };
        let targets: Vec<_> = state
            .peers
            .values()
            .filter(|p| p.online && p.trust != PeerTrust::Blocked)
            .cloned()
            .collect();
        let delivery_status = if targets.is_empty() { "queued" } else { "sent" };

        let stored = StoredMessage {
            msg_id,
            conversation_id: GLOBAL_ROOM_ID,
            is_room: true,
            sender_id: state.identity.installation_id,
            sender_name: display_name,
            recipient_id: None,
            content: text.clone(),
            timestamp: now,
            reply_to,
            edited: false,
            deleted: false,
            reactions: Vec::new(),
            delivery_status: delivery_status.to_string(),
        };
        state.storage.save_message(&stored)?;
        if state.selected == SelectedConversation::Room(GLOBAL_ROOM_ID) {
            state.messages.push(stored);
        }

        if targets.is_empty() {
            state.status_hint =
                "Saved locally in #global — waiting for LAN peers to connect".to_string();
        } else {
            for peer in targets {
                if let Ok(pkt) = seal_global_message(
                    &state.identity,
                    &peer.identity,
                    msg_id,
                    &text,
                    now,
                    reply_to,
                    anonymous,
                ) {
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: peer.identity.installation_id,
                            packet: pkt,
                        })
                        .await;
                }
            }
        }
        return Ok(());
    }

    let Some(room) = state.rooms.get_room(room_id).cloned() else {
        state.push_notice("ERR", "Room not found.");
        return Ok(());
    };
    if room.host_offline {
        state.push_notice(
            "WARN",
            format!(
                "Room #{} host is offline. Messages cannot be relayed until host reconnects.",
                room.name
            ),
        );
        return Ok(());
    }

    let msg_id = Uuid::new_v4();
    let now = Utc::now();
    let anonymous = state.anonymous_mode;
    let pkt = seal_room_message(
        &state.identity,
        &room,
        msg_id,
        &text,
        now,
        reply_to,
        anonymous,
    )?;
    let display_name = if anonymous {
        ANONYMOUS_DISPLAY_NAME.to_string()
    } else {
        state.identity.username.clone()
    };

    let stored = StoredMessage {
        msg_id,
        conversation_id: room_id,
        is_room: true,
        sender_id: state.identity.installation_id,
        sender_name: display_name,
        recipient_id: None,
        content: text,
        timestamp: now,
        reply_to,
        edited: false,
        deleted: false,
        reactions: Vec::new(),
        delivery_status: "sent".to_string(),
    };
    state.storage.save_message(&stored)?;
    if state.selected == SelectedConversation::Room(room_id) {
        state.messages.push(stored);
    }

    if room.is_host(state.identity.installation_id) {
        // Host relays encrypted room message to every member.
        for member in &room.members {
            if member.peer_id != state.identity.installation_id {
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id: member.peer_id,
                        packet: pkt.clone(),
                    })
                    .await;
            }
        }
    } else {
        // Member sends to room host for relay.
        let _ = net_cmd
            .send(NetworkCommand::SendPacket {
                peer_id: room.host_id,
                packet: pkt,
            })
            .await;
    }
    Ok(())
}

pub fn create_room_with_code(state: &mut AppState, name: String, secret_code: &str) -> Result<()> {
    let code = secret_code.trim();
    if code.is_empty() {
        state.push_notice("ERR", "Secret code cannot be empty. Press Esc to cancel.");
        return Ok(());
    }
    let room = state.rooms.create_hosted_room(
        &state.identity,
        name.clone(),
        "Private room (join with /room <secret-code>)".to_string(),
        true,
        Some(code),
    )?;
    state.storage.save_room(&room.to_stored())?;
    state
        .storage
        .upsert_room_member(room.room_id, state.identity.installation_id, "host")?;
    state.select_conversation(SelectedConversation::Room(room.room_id));
    state.status_hint =
        format!("Created #{name} — share the secret code so members can run /room <code>");
    state.push_notice(
        "OK",
        format!("Created room #{name}. Members can join with /room <secret-code>."),
    );
    Ok(())
}

const MAX_PREVIEW_BYTES: u64 = 256 * 1024;
const MAX_PREVIEW_LINES: usize = 2000;
const MAX_PREVIEW_LINE_CHARS: usize = 240;

/// Candidate launchers, in order, for the current platform.
fn viewer_candidates() -> Vec<(&'static str, Vec<&'static str>)> {
    #[cfg(windows)]
    {
        // `explorer` opens with the default app and never interprets shell
        // metacharacters in the file name (unlike `cmd /C start`).
        vec![("explorer", vec![])]
    }
    #[cfg(target_os = "macos")]
    {
        vec![("open", vec![])]
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux desktops, Termux on Android, and other Unix systems.
        vec![
            ("xdg-open", vec![]),
            ("termux-open", vec![]),
            ("gio", vec!["open"]),
        ]
    }
    #[cfg(not(any(unix, windows)))]
    {
        vec![]
    }
}

/// Launch the OS default viewer for a completed Drop without blocking the TUI loop.
pub fn open_file_externally(path: &Path) -> Result<()> {
    if !path.is_file() {
        anyhow::bail!("file no longer exists: {}", path.display());
    }
    let mut last_err = None;
    for (program, args) in viewer_candidates() {
        let mut cmd = Command::new(program);
        cmd.args(&args)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(_) => return Ok(()),
            Err(e) => last_err = Some(format!("{program}: {e}")),
        }
    }
    let detail = last_err.unwrap_or_else(|| "no viewer command available".to_string());
    Err(anyhow::anyhow!(
        "could not launch a viewer for {} ({detail})",
        path.display()
    ))
}

/// Read a small UTF-8 text file for in-terminal viewing. Returns `Ok(None)` for binary/oversized files.
pub fn load_text_preview(path: &Path) -> Result<Option<Vec<String>>> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_PREVIEW_BYTES {
        return Ok(None);
    }
    let bytes = std::fs::read(path)?;
    if bytes.contains(&0) {
        return Ok(None);
    }
    let Some(text) = String::from_utf8(bytes).ok() else {
        return Ok(None);
    };
    let lines = text
        .lines()
        .take(MAX_PREVIEW_LINES)
        .map(|l| l.chars().take(MAX_PREVIEW_LINE_CHARS).collect::<String>())
        .collect();
    Ok(Some(lines))
}

/// Splits `/file` arguments into `(path, password)`.
/// Supports `/file <path> --password <PW>` and `/file "<path with spaces>" <PW>`.
pub fn parse_file_args(arg1: &str, rest: &str) -> (String, Option<String>) {
    let joined = if rest.is_empty() {
        arg1.to_string()
    } else {
        format!("{arg1} {rest}")
    };
    let trimmed = joined.trim();
    if let Some(idx) = trimmed.find(" --password ") {
        let path = trimmed[..idx].trim().to_string();
        let pw = trimmed[idx + " --password ".len()..].trim().to_string();
        return (path, if pw.is_empty() { None } else { Some(pw) });
    }
    let first = trimmed.chars().next();
    if let Some(q @ ('"' | '\'')) = first {
        if let Some(end) = trimmed[1..].find(q) {
            let path = trimmed[..end + 2].to_string();
            let pw = trimmed[end + 2..].trim().to_string();
            return (path, if pw.is_empty() { None } else { Some(pw) });
        }
    }
    (trimmed.to_string(), None)
}

/// Opens a received drop, first asking for its password when one was set.
pub fn request_open_drop(state: &mut AppState, drop: DropEntry, action: OpenAction) {
    if drop.password_hash.is_some() {
        state.file_password_input.clear();
        state.pending_open_drop = Some((drop, action));
        state.overlay = OverlayView::FilePassword;
        state.status_hint = "Enter the file password (Esc to cancel)".to_string();
    } else {
        open_drop_with_action(state, &drop, action);
    }
}

/// Verifies the typed password and opens the pending drop when it matches.
pub fn submit_file_password(state: &mut AppState) {
    let password = std::mem::take(&mut state.file_password_input);
    let Some((drop, action)) = state.pending_open_drop.take() else {
        state.overlay = OverlayView::None;
        return;
    };
    let ok = drop
        .password_hash
        .as_deref()
        .map(|hash| crate::security::verify_password_argon2(&password, hash))
        .unwrap_or(true);
    if ok {
        state.overlay = OverlayView::None;
        open_drop_with_action(state, &drop, action);
    } else {
        state.pending_open_drop = Some((drop, action));
        state.status_hint = "Wrong file password (Esc to cancel)".to_string();
        state.push_notice(
            "ERR",
            "Wrong password for this file. Try again or press Esc.",
        );
    }
}

pub fn cancel_file_password(state: &mut AppState) {
    state.pending_open_drop = None;
    state.file_password_input.clear();
    state.overlay = OverlayView::None;
    state.status_hint = "Cancelled opening file".to_string();
}

/// `View` only previews text; `Open` previews text and falls back to the system viewer.
pub fn open_drop_with_action(state: &mut AppState, drop: &DropEntry, action: OpenAction) {
    match action {
        OpenAction::View => view_drop_in_tui(state, drop),
        OpenAction::Open => match load_text_preview(&drop.file_path) {
            Ok(Some(_)) => view_drop_in_tui(state, drop),
            _ => open_drop_externally(state, drop),
        },
    }
}

/// Find a completed Drop by transfer-ID prefix or file-name substring.
pub fn find_drop(state: &AppState, query: &str) -> Option<DropEntry> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    state.completed_drops().into_iter().find(|d| {
        d.transfer_id.to_string().starts_with(&q) || d.file_name.to_lowercase().contains(&q)
    })
}

pub fn view_drop_in_tui(state: &mut AppState, drop: &DropEntry) {
    match load_text_preview(&drop.file_path) {
        Ok(Some(lines)) => {
            state.file_preview = Some(FilePreview {
                title: drop.file_name.clone(),
                path: drop.file_path.clone(),
                lines,
                scroll: 0,
            });
            state.overlay = OverlayView::FileText;
        }
        Ok(None) => state.push_notice(
            "INFO",
            format!(
                "{} is binary or too large for TUI preview — press O to open with your system viewer.",
                drop.file_name
            ),
        ),
        Err(e) => state.push_notice("ERR", format!("Cannot read {}: {e}", drop.file_name)),
    }
}

pub fn open_drop_externally(state: &mut AppState, drop: &DropEntry) {
    match open_file_externally(&drop.file_path) {
        Ok(()) => state.push_notice(
            "OK",
            format!(
                "Opened {} in your system viewer: {}",
                drop.file_name,
                drop.file_path.display()
            ),
        ),
        Err(e) => state.push_notice(
            "ERR",
            format!("{e}. File is saved at {}", drop.file_path.display()),
        ),
    }
}

/// Host-only channel deletion: removes the room locally, wipes its stored key/members,
/// and tells every member the channel is gone.
pub async fn delete_channel(
    state: &mut AppState,
    room_id: Uuid,
    net_cmd: &tokio::sync::mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    if room_id == GLOBAL_ROOM_ID {
        state.push_notice("INFO", "You cannot delete #global.");
        return Ok(());
    }
    let Some(room) = state.rooms.get_room(room_id).cloned() else {
        state.push_notice("ERR", "Channel no longer exists.");
        return Ok(());
    };
    if !room.is_host(state.identity.installation_id) {
        state.push_notice(
            "ERR",
            format!(
                "Only the host can delete #{}. Use /leave to leave it.",
                room.name
            ),
        );
        return Ok(());
    }
    state.rooms.remove_room(room_id);
    let _ = state.storage.delete_room(room_id);
    let pkt = Packet::RoomClosed {
        room_id,
        reason: "channel deleted by host".into(),
    };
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
    if state.selected == SelectedConversation::Room(room_id) {
        state.select_conversation(SelectedConversation::SystemLog);
    }
    state.status_hint = format!("Deleted channel #{}", room.name);
    state.push_notice(
        "OK",
        format!("Deleted channel #{} and notified its members.", room.name),
    );
    Ok(())
}

async fn handle_slash_command(
    state: &mut AppState,
    line: &str,
    net_cmd: &tokio::sync::mpsc::Sender<NetworkCommand>,
) -> Result<()> {
    let mut parts = line.splitn(3, ' ');
    let cmd = parts.next().unwrap_or("").to_lowercase();
    let arg1 = parts.next().unwrap_or("").trim();
    let rest = parts.next().unwrap_or("").trim();

    match cmd.as_str() {
        "/help" => {
            state.overlay = OverlayView::Help;
        }
        "/about" | "/dev" => {
            state.overlay = OverlayView::Developers;
        }
        "/me" => {
            state.select_conversation(SelectedConversation::SystemLog);
            state.push_notice(
                "SEC",
                format!(
                    "User: {} | Device: {} | ID: {} | FP: {}",
                    state.identity.username,
                    state.identity.device_name,
                    state.identity.installation_id,
                    state.identity.fingerprint()
                ),
            );
        }
        "/rename" => {
            let raw = match (arg1.is_empty(), rest.is_empty()) {
                (true, _) => rest.to_string(),
                (false, true) => arg1.to_string(),
                (false, false) => format!("{arg1} {rest}"),
            };
            let raw = raw.trim();
            if raw.is_empty() {
                state.push_notice("ERR", "Usage: /rename <NEW_USERNAME>");
                return Ok(());
            }
            if raw.chars().count() > 32 {
                state.push_notice("ERR", "Username must be 32 characters or fewer.");
                return Ok(());
            }
            let new_name = crate::config::sanitize_username(raw);
            if new_name == state.identity.username {
                state.push_notice(
                    "INFO",
                    format!("You are already known as @{}.", state.identity.username),
                );
                return Ok(());
            }
            if let Some(owner) =
                state.username_in_use(&new_name, Some(state.identity.installation_id))
            {
                state.push_notice(
                    "ERR",
                    format!(
                        "Cannot rename to '{new_name}': that username is already used by {owner}."
                    ),
                );
                return Ok(());
            }
            let old = state.identity.username.clone();
            let mut new_identity = state.identity.clone();
            new_identity.username = new_name.clone();
            let mut new_config = state.config.clone();
            new_config.profile.username = new_name.clone();

            // Persist config first, then SQLite; if SQLite fails, restore the old config so
            // in-memory identity, config file, and database never diverge.
            if let Some(path) = state.config_save_path.clone() {
                if let Err(e) = new_config.save(&path) {
                    state.push_notice("ERR", format!("Rename could not be saved: {e}"));
                    return Ok(());
                }
            }
            if let Err(e) = state.storage.update_local_profile(&new_identity) {
                if let Some(path) = state.config_save_path.clone() {
                    let _ = state.config.save(&path);
                }
                state.push_notice("ERR", format!("Rename could not be saved: {e}"));
                return Ok(());
            }
            state.identity = new_identity;
            state.config = new_config;
            let _ = net_cmd
                .send(NetworkCommand::UpdateIdentity {
                    username: new_name.clone(),
                })
                .await;
            let _ = net_cmd
                .send(NetworkCommand::BroadcastPacket {
                    packet: Packet::ProfileUpdate {
                        username: new_name.clone(),
                        status: state.identity.status.clone(),
                        description: state.identity.description.clone(),
                    },
                })
                .await;
            // Keep room member panels in sync with the new display name.
            let my_id = state.identity.installation_id;
            let room_ids: Vec<Uuid> = state.rooms.list_rooms().iter().map(|r| r.room_id).collect();
            for room_id in room_ids {
                if let Some(room) = state.rooms.get_mut(room_id) {
                    let mut changed = false;
                    for m in &mut room.members {
                        if m.peer_id == my_id {
                            m.username = new_name.clone();
                            changed = true;
                        }
                    }
                    if changed && room.is_host(my_id) {
                        let sync = Packet::RoomMemberSync {
                            room_id,
                            members: room.members.clone(),
                            event: format!("@{old} renamed to @{new_name}"),
                        };
                        for m in &room.members {
                            if m.peer_id != my_id {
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
            state.request_identity_refresh = true;
            state.push_notice("OK", format!("Renamed @{old} to @{new_name}."));
            state.status_hint = format!("Username is now @{new_name} (advertised to peers live)");
        }
        "/users" => {
            state.select_conversation(SelectedConversation::SystemLog);
            let lines: Vec<(&'static str, String)> = state
                .sorted_peers()
                .into_iter()
                .map(|p| {
                    let rtt = p.rtt_ms.map(|ms| format!(" {ms}ms")).unwrap_or_default();
                    let addr = p.addr.map(|a| a.to_string()).unwrap_or_else(|| "-".into());
                    (
                        if p.online { "OK" } else { "INFO" },
                        format!(
                            "@{} [{}] {} addr={addr}{rtt} fp={}",
                            p.identity.username,
                            if p.online { "online" } else { "offline" },
                            p.trust.as_str(),
                            p.identity.short_fingerprint()
                        ),
                    )
                })
                .collect();
            let mut disc_list: Vec<_> = state.discovered.values().cloned().collect();
            disc_list.sort_by_key(|d| d.username.to_lowercase());
            if lines.is_empty() && disc_list.is_empty() {
                state.push_notice(
                    "INFO",
                    "No peers found yet. Use /connect <USER|IP> or check Wi-Fi isolation.",
                );
            }
            for (level, text) in lines {
                state.push_notice(level, text);
            }
            for d in disc_list {
                state.push_notice(
                    "INFO",
                    format!(
                        "+ @{} [discovered via {}] addr={} — run /connect {}",
                        d.username, d.source, d.addr, d.username
                    ),
                );
            }
        }
        "/connect" => {
            if arg1.is_empty() {
                state.push_notice("ERR", "Usage: /connect <USER | IP[:PORT]> [MESSAGE]");
                return Ok(());
            }
            // 1. Direct IP[:PORT] connection.
            if let Ok(addr) = parse_connect_addr(arg1, DEFAULT_TCP_PORT) {
                state.push_notice("INFO", format!("Connecting to {addr}..."));
                let _ = net_cmd.send(NetworkCommand::Connect { addr }).await;
                return Ok(());
            }

            let msg_opt = if rest.is_empty() {
                None
            } else {
                Some(rest.chars().take(180).collect::<String>())
            };
            let query = arg1.trim().trim_start_matches('@').to_lowercase();

            // 2. Online peer -> send ConnectRequest immediately.
            if let Some(peer) = state.find_peer_by_query(arg1).filter(|p| p.online).cloned() {
                if peer.trust == PeerTrust::Blocked {
                    state.push_notice("ERR", format!("@{} is blocked.", peer.identity.username));
                    return Ok(());
                }
                let request_id = Uuid::new_v4();
                state
                    .pending_outgoing_connects
                    .insert(request_id, peer.identity.installation_id);
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id: peer.identity.installation_id,
                        packet: Packet::ConnectRequest {
                            request_id,
                            from_username: state.identity.username.clone(),
                            message: msg_opt,
                            timestamp: Utc::now(),
                        },
                    })
                    .await;
                state.push_notice(
                    "INFO",
                    format!(
                        "Sent connection request to @{}. Waiting for Accept / Decline...",
                        peer.identity.username
                    ),
                );
                state.status_hint =
                    format!("Waiting for @{} to respond...", peer.identity.username);
                return Ok(());
            }

            // 3. Discovered LAN peer -> dial immediately (even if our UUID > theirs) and send ConnectRequest on connect.
            let discovered_match = state
                .discovered
                .values()
                .find(|d| d.username.to_lowercase() == query)
                .or_else(|| {
                    state.discovered.values().find(|d| {
                        d.username.to_lowercase().starts_with(&query)
                            || d.installation_id.to_string().starts_with(&query)
                    })
                })
                .cloned();
            if let Some(disc) = discovered_match {
                state
                    .pending_connect_queue
                    .insert(disc.installation_id, msg_opt);
                let _ = net_cmd
                    .send(NetworkCommand::Connect { addr: disc.addr })
                    .await;
                state.push_notice(
                    "INFO",
                    format!(
                        "Connecting to discovered @{} ({}) and sending chat request...",
                        disc.username, disc.addr
                    ),
                );
                state.status_hint = format!("Connecting to @{}...", disc.username);
                return Ok(());
            }

            // 4. Saved offline peer with known address -> dial and send ConnectRequest on connect.
            if let Some(peer) = state.find_peer_by_query(arg1).cloned() {
                if let Some(addr) = peer.addr {
                    state
                        .pending_connect_queue
                        .insert(peer.identity.installation_id, msg_opt);
                    let _ = net_cmd.send(NetworkCommand::Connect { addr }).await;
                    state.push_notice(
                        "INFO",
                        format!(
                            "Dialing @{} ({addr}) and sending chat request...",
                            peer.identity.username
                        ),
                    );
                    return Ok(());
                }
            }

            state.push_notice(
                "ERR",
                format!("No peer named '{arg1}' found. Run /users or use /connect <IP[:PORT]>."),
            );
        }
        "/disconnect" => {
            let target = if arg1.is_empty() {
                match state.selected {
                    SelectedConversation::DirectPeer(pid) => Some(pid),
                    _ => None,
                }
            } else {
                state
                    .find_peer_by_query(arg1)
                    .map(|p| p.identity.installation_id)
            };
            if let Some(pid) = target {
                let _ = net_cmd
                    .send(NetworkCommand::Disconnect {
                        peer_id: pid,
                        reason: "user disconnected".into(),
                    })
                    .await;
                state.push_notice("INFO", "Disconnect requested.");
            } else {
                state.push_notice("ERR", "Usage: /disconnect <USER>");
            }
        }
        "/block" => {
            let Some(peer) = state.find_peer_by_query(arg1).cloned() else {
                state.push_notice("ERR", "Usage: /block <USER>");
                return Ok(());
            };
            let pid = peer.identity.installation_id;
            if let Some(entry) = state.peers.get_mut(&pid) {
                entry.trust = PeerTrust::Blocked;
                entry.online = false;
            }
            let _ = net_cmd
                .send(NetworkCommand::BlockPeer {
                    peer_id: pid,
                    reason: "blocked via /block".into(),
                })
                .await;
            state.push_notice("WARN", format!("Blocked @{}.", peer.identity.username));
        }
        "/msg" => {
            if arg1.is_empty() || rest.is_empty() {
                state.push_notice("ERR", "Usage: /msg <USER> <TEXT>");
                return Ok(());
            }
            let Some(peer) = state.find_peer_by_query(arg1).cloned() else {
                state.push_notice("ERR", format!("Peer '{arg1}' not found."));
                return Ok(());
            };
            let pid = peer.identity.installation_id;
            state.select_conversation(SelectedConversation::DirectPeer(pid));
            send_direct_text(state, pid, rest.to_string(), None, net_cmd).await?;
        }
        "/create" => {
            let Ok(name) = validate_room_name(arg1) else {
                state.push_notice("ERR", "Usage: /create <ROOM_NAME> [SECRET_CODE]");
                return Ok(());
            };
            if name.eq_ignore_ascii_case(GLOBAL_ROOM_NAME) {
                state.select_conversation(SelectedConversation::Room(GLOBAL_ROOM_ID));
                state.status_hint = "#global already exists and is auto-joined by all peers".into();
                return Ok(());
            }
            if rest.is_empty() {
                // Prompt interactively for a secret code (masked in a small popup).
                state.pending_room_create = Some(name.clone());
                state.status_hint =
                    format!("Enter secret code for #{name} and press Enter (Esc to cancel)");
            } else {
                create_room_with_code(state, name, rest)?;
            }
        }
        "/room" => {
            let code = if rest.is_empty() {
                arg1.to_string()
            } else {
                format!("{arg1} {rest}")
            };
            let code = code.trim();
            if code.is_empty() {
                state.push_notice("ERR", "Usage: /room <SECRET_CODE>");
                return Ok(());
            }
            // If we already host a room matching this secret code, switch straight into it.
            if let Some(rid) = state
                .rooms
                .find_hosted_by_secret_code(state.identity.installation_id, code)
            {
                state.select_conversation(SelectedConversation::Room(rid));
                state.status_hint = "Switched to hosted room".into();
                return Ok(());
            }
            let pkt = Packet::RoomJoinRequest {
                room_id: Uuid::nil(),
                room_name: String::new(),
                password: Some(code.to_string()),
            };
            let _ = net_cmd
                .send(NetworkCommand::BroadcastPacket { packet: pkt })
                .await;
            state.status_hint = "Joining room with secret code — waiting for room host...".into();
        }
        "/join" => {
            if arg1.is_empty() {
                // Ask for room name and password in small popups instead of message area.
                state.pending_join_name = true;
                state.input.clear();
                state.cursor_pos = 0;
                state.status_hint =
                    "Enter the room name to join (Enter to continue, Esc to cancel)".to_string();
                return Ok(());
            }
            let needle = arg1.trim_start_matches('#');
            if needle.eq_ignore_ascii_case(GLOBAL_ROOM_NAME) {
                state.select_conversation(SelectedConversation::Room(GLOBAL_ROOM_ID));
                return Ok(());
            }
            let pw = if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            };
            if let Some(existing) = state.rooms.find_by_name(needle).cloned() {
                if existing.host_id == state.identity.installation_id {
                    state.select_conversation(SelectedConversation::Room(existing.room_id));
                } else {
                    let pkt = Packet::RoomJoinRequest {
                        room_id: existing.room_id,
                        room_name: existing.name.clone(),
                        password: pw,
                    };
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: existing.host_id,
                            packet: pkt,
                        })
                        .await;
                    state.push_notice("INFO", format!("Requested to join #{}...", existing.name));
                }
            } else {
                // Broadcast join query by name to connected peers.
                let pkt = Packet::RoomJoinRequest {
                    room_id: Uuid::nil(),
                    room_name: needle.to_string(),
                    password: pw,
                };
                let _ = net_cmd
                    .send(NetworkCommand::BroadcastPacket { packet: pkt })
                    .await;
                state.push_notice(
                    "INFO",
                    format!("Sent join request for #{needle} to connected peers."),
                );
            }
        }
        "/clear" => {
            let conv_id = match &state.selected {
                SelectedConversation::DirectPeer(id) | SelectedConversation::Room(id) => *id,
                SelectedConversation::SystemLog => {
                    state.push_notice("ERR", "Switch to a chat or room to clear its history.");
                    return Ok(());
                }
            };
            match state.storage.clear_conversation(conv_id) {
                Ok(n) => {
                    state.messages.clear();
                    if let SelectedConversation::DirectPeer(pid) = state.selected {
                        if let Some(p) = state.peers.get_mut(&pid) {
                            p.unread = 0;
                        }
                    }
                    if state.selected == SelectedConversation::Room(GLOBAL_ROOM_ID) {
                        state.global_unread = 0;
                    }
                    state.push_notice(
                        "OK",
                        format!(
                            "Cleared {n} messages from this conversation (local history only)."
                        ),
                    );
                    state.status_hint = "Conversation history cleared".to_string();
                }
                Err(e) => state.push_notice("ERR", format!("Clear failed: {e}")),
            }
        }
        "/leave" => {
            let SelectedConversation::Room(rid) = state.selected.clone() else {
                state.push_notice("ERR", "Select a room channel to leave.");
                return Ok(());
            };
            if rid == GLOBAL_ROOM_ID {
                state.push_notice("INFO", "You cannot leave #global.");
                return Ok(());
            }
            if let Some(room) = state.rooms.remove_room(rid) {
                let _ = state.storage.delete_room(rid);
                if room.is_host(state.identity.installation_id) {
                    let pkt = Packet::RoomClosed {
                        room_id: rid,
                        reason: "host closed the room".into(),
                    };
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
                            packet: Packet::RoomLeave { room_id: rid },
                        })
                        .await;
                }
                state.select_conversation(SelectedConversation::SystemLog);
                state.push_notice("INFO", format!("Left room #{}.", room.name));
            }
        }
        "/deletechannel" | "/delchannel" => {
            let rid = if !arg1.is_empty() {
                match state.rooms.find_by_name(arg1) {
                    Some(room) => room.room_id,
                    None => {
                        state.push_notice("ERR", format!("No channel named '{arg1}'."));
                        return Ok(());
                    }
                }
            } else if let SelectedConversation::Room(rid) = state.selected {
                rid
            } else {
                state.push_notice(
                    "ERR",
                    "Usage: /deletechannel [ROOM] — or switch to the channel first.",
                );
                return Ok(());
            };
            if rid == GLOBAL_ROOM_ID {
                state.push_notice("INFO", "You cannot delete #global.");
                return Ok(());
            }
            let Some(room) = state.rooms.get_room(rid) else {
                state.push_notice("ERR", "Channel no longer exists.");
                return Ok(());
            };
            if !room.is_host(state.identity.installation_id) {
                state.push_notice(
                    "ERR",
                    format!(
                        "Only the host can delete #{}. Use /leave to leave it.",
                        room.name
                    ),
                );
                return Ok(());
            }
            state.pending_delete_room = Some(rid);
            state.overlay = OverlayView::ConfirmDelete;
        }
        "/invite" => {
            let SelectedConversation::Room(rid) = state.selected.clone() else {
                state.push_notice("ERR", "Switch to a room channel before running /invite.");
                return Ok(());
            };
            if rid == GLOBAL_ROOM_ID {
                state.push_notice(
                    "INFO",
                    "#global automatically includes all connected LAN peers — no invite needed.",
                );
                return Ok(());
            }
            let Some(peer) = state.find_peer_by_query(arg1).cloned() else {
                state.push_notice("ERR", "Usage: /invite <USER>");
                return Ok(());
            };
            let Some(room) = state.rooms.get_room(rid).cloned() else {
                return Ok(());
            };
            let pkt = Packet::RoomInvite {
                room_id: room.room_id,
                room_name: room.name.clone(),
                description: room.description.clone(),
                is_private: room.is_private,
                password_required: room.password_hash.is_some(),
                host_id: room.host_id,
            };
            let _ = net_cmd
                .send(NetworkCommand::SendPacket {
                    peer_id: peer.identity.installation_id,
                    packet: pkt,
                })
                .await;
            state.status_hint = format!("Invited @{} to #{}", peer.identity.username, room.name);
        }
        "/kick" => {
            let SelectedConversation::Room(rid) = state.selected.clone() else {
                state.push_notice("ERR", "Switch to a room channel to kick a member.");
                return Ok(());
            };
            if rid == GLOBAL_ROOM_ID {
                state.push_notice(
                    "INFO",
                    "Use /block <USER> to disconnect and block a peer from #global.",
                );
                return Ok(());
            }
            let Some(peer) = state.find_peer_by_query(arg1).cloned() else {
                state.push_notice("ERR", "Usage: /kick <USER>");
                return Ok(());
            };
            let Some(room) = state.rooms.get_room(rid).cloned() else {
                return Ok(());
            };
            if !room.is_host(state.identity.installation_id) {
                state.push_notice("ERR", "Only the room host can kick members.");
                return Ok(());
            }
            let target_id = peer.identity.installation_id;
            let (epoch, new_key, members) = state.rooms.remove_member_and_rotate(rid, target_id)?;
            let _ = state.storage.remove_room_member(rid, target_id);
            if let Some(updated) = state.rooms.get_room(rid) {
                let _ = state.storage.save_room(&updated.to_stored());
            }
            // Rotate room key for all remaining members so kicked peer cannot read future messages.
            for m in &members {
                if m.peer_id == state.identity.installation_id {
                    continue;
                }
                if let Some(p) = state.peers.get(&m.peer_id) {
                    if let Ok((ct, nonce)) = crate::rooms::encrypt_room_key_for_peer(
                        &state.identity,
                        &p.identity,
                        rid,
                        &new_key,
                    ) {
                        let _ = net_cmd
                            .send(NetworkCommand::SendPacket {
                                peer_id: m.peer_id,
                                packet: Packet::RoomKeyRotate {
                                    room_id: rid,
                                    key_epoch: epoch,
                                    encrypted_room_key_b64: ct,
                                    room_key_nonce: nonce,
                                },
                            })
                            .await;
                    }
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: m.peer_id,
                            packet: Packet::RoomMemberSync {
                                room_id: rid,
                                members: members.clone(),
                                event: format!("{} removed", peer.identity.username),
                            },
                        })
                        .await;
                }
            }
            let _ = net_cmd
                .send(NetworkCommand::SendPacket {
                    peer_id: target_id,
                    packet: Packet::RoomClosed {
                        room_id: rid,
                        reason: "removed by room host".into(),
                    },
                })
                .await;
            state.status_hint = format!(
                "Removed @{} and rotated room key to epoch {epoch}",
                peer.identity.username
            );
        }
        "/file" => {
            let (raw_path, password) = parse_file_args(arg1, rest);
            if raw_path.trim().is_empty() {
                state.push_notice(
                    "ERR",
                    "Usage: /file <PATH> [PASSWORD]  (quote paths with spaces)",
                );
                return Ok(());
            }
            let password_hash = match password.as_deref().map(str::trim) {
                Some(pw) if !pw.is_empty() => match crate::security::hash_password_argon2(pw) {
                    Ok(h) => Some(h),
                    Err(e) => {
                        state.push_notice("ERR", format!("File password error: {e}"));
                        return Ok(());
                    }
                },
                _ => None,
            };
            let path = expand_user_path(&raw_path);
            let my_id = state.identity.installation_id;
            let targets: Vec<(Uuid, String)> = match state.selected.clone() {
                SelectedConversation::DirectPeer(peer_id) => match state.peers.get(&peer_id) {
                    Some(peer) if peer.online => vec![(peer_id, peer.identity.username.clone())],
                    Some(_) => {
                        state.push_notice(
                            "ERR",
                            "Peer is offline. File offers require an active LAN connection.",
                        );
                        return Ok(());
                    }
                    None => return Ok(()),
                },
                SelectedConversation::Room(room_id) => {
                    let member_ids: Option<Vec<Uuid>> = if room_id == GLOBAL_ROOM_ID {
                        None
                    } else {
                        state
                            .rooms
                            .get_room(room_id)
                            .map(|r| r.members.iter().map(|m| m.peer_id).collect())
                    };
                    let mut out: Vec<(Uuid, String)> = state
                        .peers
                        .iter()
                        .filter(|(pid, peer)| {
                            **pid != my_id
                                && peer.online
                                && peer.trust != PeerTrust::Blocked
                                && member_ids
                                    .as_ref()
                                    .map(|ids| ids.contains(*pid))
                                    .unwrap_or(true)
                        })
                        .map(|(pid, peer)| (*pid, peer.identity.username.clone()))
                        .collect();
                    out.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()));
                    out
                }
                SelectedConversation::SystemLog => {
                    state.push_notice("ERR", "Select a peer or channel before running /file.");
                    return Ok(());
                }
            };
            if targets.is_empty() {
                state.push_notice("ERR", "No online peers available to receive the file.");
                return Ok(());
            }

            // Validate the source before hashing so bad paths produce clear errors.
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {}
                Ok(_) => {
                    state.push_notice(
                        "ERR",
                        format!(
                            "File offer failed: {} is not a regular file",
                            path.display()
                        ),
                    );
                    return Ok(());
                }
                Err(e) => {
                    state.push_notice(
                        "ERR",
                        format!("File offer failed: cannot read {}: {e}", path.display()),
                    );
                    return Ok(());
                }
            }
            // Hash the source file once even when offering to multiple peers.
            let digest = match crate::transfer::compute_file_sha256(&path) {
                Ok(d) => d,
                Err(e) => {
                    state.push_notice("ERR", format!("File offer failed: {e}"));
                    return Ok(());
                }
            };
            let mut offered = 0usize;
            let mut last_name = String::new();
            let mut last_size = 0u64;
            for (peer_id, peer_name) in targets {
                let t = match state.transfers.prepare_outgoing_with_sha(
                    peer_id,
                    peer_name,
                    &path,
                    Some(digest.clone()),
                    password_hash.clone(),
                ) {
                    Ok(t) => t,
                    Err(e) => {
                        state.push_notice("ERR", format!("File offer failed: {e}"));
                        break;
                    }
                };
                let _ = state.storage.save_transfer(&t.to_stored());
                let pkt = Packet::FileOffer {
                    transfer_id: t.transfer_id,
                    file_name: t.file_name.clone(),
                    file_size: t.file_size,
                    sha256: t.sha256.clone(),
                    chunk_size: t.chunk_size,
                    resume_supported: true,
                    password_hash: t.password_hash.clone(),
                };
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id,
                        packet: pkt,
                    })
                    .await;
                last_name = t.file_name.clone();
                last_size = t.file_size;
                offered += 1;
            }
            if offered == 1 {
                state.status_hint = format!(
                    "Offered {last_name} ({}) — waiting for approval",
                    format_bytes(last_size)
                );
            } else if offered > 1 {
                state.status_hint = format!(
                    "Offered {last_name} ({}) to {offered} peers — waiting for approval",
                    format_bytes(last_size)
                );
            }
        }
        "/accept" => {
            if let Some(tid) = find_transfer_id(state, arg1) {
                let Some(t) = state.transfers.get_mut(tid) else {
                    return Ok(());
                };
                t.state = TransferState::Active;
                let resume_offset = t.bytes_transferred;
                let peer_id = t.peer_id;
                let direction = t.direction;
                let _ = state.storage.save_transfer(&t.to_stored());
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id,
                        packet: Packet::FileAccept {
                            transfer_id: tid,
                            resume_offset,
                        },
                    })
                    .await;
                // A fully resumed partial file needs no chunks — finalize and verify it now.
                if direction == TransferDirection::Receive {
                    if let Ok(Some(sha)) = state.transfers.finalize_if_complete(tid) {
                        if let Some(t) = state.transfers.get(tid) {
                            let _ = state.storage.save_transfer(&t.to_stored());
                            state.push_notice(
                                "OK",
                                format!(
                                    "Drop complete & SHA-256 verified: {} (saved to {})",
                                    t.file_name,
                                    t.final_path.display()
                                ),
                            );
                        }
                        let _ = net_cmd
                            .send(NetworkCommand::SendPacket {
                                peer_id,
                                packet: Packet::FileComplete {
                                    transfer_id: tid,
                                    verified_sha256: sha,
                                },
                            })
                            .await;
                    }
                }
                state.status_hint = format!("Accepted file transfer {}", &tid.to_string()[..6]);
            } else {
                state.push_notice("ERR", "Usage: /accept <TRANSFER_ID_PREFIX>");
            }
        }
        "/reject" => {
            if let Some(tid) = find_transfer_id(state, arg1) {
                if let Some(t) = state.transfers.get_mut(tid) {
                    t.state = TransferState::Rejected;
                    let peer_id = t.peer_id;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id,
                            packet: Packet::FileReject {
                                transfer_id: tid,
                                reason: "declined by recipient".into(),
                            },
                        })
                        .await;
                }
            } else {
                state.push_notice("ERR", "Usage: /reject <TRANSFER_ID_PREFIX>");
            }
        }
        "/pause" => {
            if let Some(tid) = find_transfer_id(state, arg1) {
                if let Some(t) = state.transfers.get_mut(tid) {
                    t.state = TransferState::Paused;
                    let peer_id = t.peer_id;
                    let _ = state.storage.save_transfer(&t.to_stored());
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id,
                            packet: Packet::FilePause { transfer_id: tid },
                        })
                        .await;
                    state.status_hint = format!("Paused transfer {}", &tid.to_string()[..6]);
                }
            }
        }
        "/resume" => {
            if let Some(tid) = find_transfer_id(state, arg1) {
                let Some(t) = state.transfers.get_mut(tid) else {
                    return Ok(());
                };
                t.state = TransferState::Active;
                let offset = t.bytes_transferred;
                let peer_id = t.peer_id;
                let direction = t.direction;
                let _ = state.storage.save_transfer(&t.to_stored());
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id,
                        packet: Packet::FileResume {
                            transfer_id: tid,
                            offset,
                        },
                    })
                    .await;
                // If we are the sender, restart chunk delivery from `offset`.
                if direction == TransferDirection::Send {
                    crate::app::runtime::send_next_file_chunk(state, tid, peer_id, offset, net_cmd)
                        .await;
                }
                state.status_hint = format!("Resumed transfer {}", &tid.to_string()[..6]);
            }
        }
        "/cancel" => {
            if let Some(tid) = find_transfer_id(state, arg1) {
                if let Some(t) = state.transfers.cancel(tid) {
                    let _ = state.storage.save_transfer(&t.to_stored());
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: t.peer_id,
                            packet: Packet::FileCancel {
                                transfer_id: tid,
                                reason: "cancelled by user".into(),
                            },
                        })
                        .await;
                }
            }
        }
        "/drops" => {
            state.drops_selected = 0;
            state.overlay = OverlayView::Drops;
        }
        "/view" => {
            let query = if arg1.is_empty() { rest } else { arg1 };
            let Some(drop) = find_drop(state, query) else {
                state.push_notice(
                    "ERR",
                    "Usage: /view <DROP_ID|NAME> — or press F3 / /drops to browse completed drops.",
                );
                return Ok(());
            };
            request_open_drop(state, drop, OpenAction::View);
        }
        "/open" => {
            let query = if arg1.is_empty() { rest } else { arg1 };
            let Some(drop) = find_drop(state, query) else {
                state.push_notice(
                    "ERR",
                    "Usage: /open <DROP_ID|NAME> — or press F3 / /drops to browse completed drops.",
                );
                return Ok(());
            };
            request_open_drop(state, drop, OpenAction::Open);
        }
        "/edit" => {
            if arg1.is_empty() || rest.is_empty() {
                state.push_notice("ERR", "Usage: /edit <MSG_ID_PREFIX> <NEW_TEXT>");
                return Ok(());
            }
            let Some(msg) = state.find_message_by_short_id(arg1).cloned() else {
                state.push_notice("ERR", "Message ID not found in active conversation.");
                return Ok(());
            };
            if msg.sender_id != state.identity.installation_id {
                state.push_notice("ERR", "You can only edit your own messages.");
                return Ok(());
            }
            state.storage.edit_message(msg.msg_id, rest)?;
            if let SelectedConversation::DirectPeer(pid) = state.selected {
                if let Some(peer) = state.peers.get(&pid) {
                    let pkt = seal_direct_edit(
                        &state.identity,
                        &peer.identity,
                        msg.msg_id,
                        rest,
                        Utc::now(),
                    )?;
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: pid,
                            packet: pkt,
                        })
                        .await;
                }
            }
            state.reload_current_conversation();
        }
        "/delete" => {
            let Some(msg) = state.find_message_by_short_id(arg1).cloned() else {
                state.push_notice("ERR", "Usage: /delete <MSG_ID_PREFIX>");
                return Ok(());
            };
            if msg.sender_id != state.identity.installation_id {
                state.push_notice("ERR", "You can only delete your own messages.");
                return Ok(());
            }
            state.storage.delete_message(msg.msg_id)?;
            match state.selected {
                SelectedConversation::DirectPeer(pid) => {
                    let pkt = seal_delete(&state.identity, msg.msg_id, None);
                    let _ = net_cmd
                        .send(NetworkCommand::SendPacket {
                            peer_id: pid,
                            packet: pkt,
                        })
                        .await;
                }
                SelectedConversation::Room(rid) => {
                    let pkt = seal_delete(&state.identity, msg.msg_id, Some(rid));
                    let _ = net_cmd
                        .send(NetworkCommand::BroadcastPacket { packet: pkt })
                        .await;
                }
                _ => {}
            }
            state.reload_current_conversation();
        }
        "/react" => {
            if arg1.is_empty() || rest.is_empty() {
                state.push_notice("ERR", "Usage: /react <MSG_ID_PREFIX> <EMOJI>");
                return Ok(());
            }
            let Some(msg) = state.find_message_by_short_id(arg1).cloned() else {
                state.push_notice("ERR", "Message ID not found.");
                return Ok(());
            };
            let anonymous = state.anonymous_mode;
            let display_name = if anonymous {
                ANONYMOUS_DISPLAY_NAME
            } else {
                state.identity.username.as_str()
            };
            state.storage.toggle_reaction(
                msg.msg_id,
                rest,
                state.identity.installation_id,
                display_name,
                false,
            )?;
            let room_id = if msg.is_room {
                Some(msg.conversation_id)
            } else {
                None
            };
            let pkt = Packet::MessageReaction {
                msg_id: msg.msg_id,
                room_id,
                emoji: rest.to_string(),
                remove: false,
                timestamp: Utc::now(),
                anonymous,
            };
            if let SelectedConversation::DirectPeer(pid) = state.selected {
                let _ = net_cmd
                    .send(NetworkCommand::SendPacket {
                        peer_id: pid,
                        packet: pkt,
                    })
                    .await;
            } else {
                let _ = net_cmd
                    .send(NetworkCommand::BroadcastPacket { packet: pkt })
                    .await;
            }
            state.reload_current_conversation();
        }
        "/reply" => {
            if arg1.is_empty() || rest.is_empty() {
                state.push_notice("ERR", "Usage: /reply <MSG_ID_PREFIX> <TEXT>");
                return Ok(());
            }
            let Some(msg) = state.find_message_by_short_id(arg1).cloned() else {
                state.push_notice("ERR", "Message ID not found.");
                return Ok(());
            };
            let reply_text = format!("↩ [{}] {rest}", msg.sender_name);
            match state.selected.clone() {
                SelectedConversation::DirectPeer(pid) => {
                    send_direct_text(state, pid, reply_text, Some(msg.msg_id), net_cmd).await?;
                }
                SelectedConversation::Room(rid) => {
                    send_room_text(state, rid, reply_text, Some(msg.msg_id), net_cmd).await?;
                }
                _ => {}
            }
        }
        "/history" => {
            state.reload_current_conversation();
            state.scroll_offset = 0;
            state.status_hint =
                format!("Loaded {} messages from local SQLite", state.messages.len());
        }
        "/search" => {
            let query = if rest.is_empty() {
                arg1.to_string()
            } else {
                format!("{arg1} {rest}")
            };
            if query.is_empty() {
                state.push_notice("ERR", "Usage: /search <TEXT>");
                return Ok(());
            }
            let hits = state.storage.search_messages(&query, 20)?;
            state.select_conversation(SelectedConversation::SystemLog);
            state.push_notice(
                "INFO",
                format!("Search results for '{query}': {} match(es)", hits.len()),
            );
            for h in hits {
                state.push_notice(
                    "INFO",
                    format!(
                        "{} {}: {}",
                        h.timestamp
                            .with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M"),
                        h.sender_name,
                        h.content
                    ),
                );
            }
        }
        "/network" => {
            state.select_conversation(SelectedConversation::SystemLog);
            state.push_notice(
                "INFO",
                format!(
                    "Listening: {} | mDNS: {} | UDP fallback: {}",
                    state
                        .listen_addr
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "none".into()),
                    if state.mdns_active { "on" } else { "off" },
                    if state.udp_active { "on" } else { "off" }
                ),
            );
            if let Some(diag) = state.diagnostics.clone() {
                state.push_notice(
                    "INFO",
                    format!(
                        "TX: {} ({} frames) | RX: {} ({} frames) | Auth fails: {} | Rate drops: {}",
                        format_bytes(diag.bytes_sent),
                        diag.frames_sent,
                        format_bytes(diag.bytes_received),
                        diag.frames_received,
                        diag.handshake_failures,
                        diag.rate_limited_drops
                    ),
                );
                for iface in &diag.interfaces {
                    state.push_notice(
                        "INFO",
                        format!(
                            "  iface={} ip={} ({})",
                            iface.name,
                            iface.ip,
                            if iface.is_loopback { "loopback" } else { "lan" }
                        ),
                    );
                }
            }
        }
        "/ping" => {
            let Some(peer) = state.find_peer_by_query(arg1).cloned() else {
                state.push_notice("ERR", "Usage: /ping <USER>");
                return Ok(());
            };
            let _ = net_cmd
                .send(NetworkCommand::Ping {
                    peer_id: peer.identity.installation_id,
                })
                .await;
            state.status_hint = format!("Ping sent to @{}", peer.identity.username);
        }
        "/settings" => {
            state.overlay = OverlayView::Settings;
        }
        "/update" => {
            state.request_manual_update = true;
            state.status_hint = "Checking PyPI/GitHub for Offcord updates...".to_string();
        }
        "/phoenix" => {
            let theme = if arg1.is_empty() {
                None
            } else {
                Some(PhoenixTheme::parse(arg1))
            };
            state.phoenix.enter(theme);
            state.notifications.set_silent(true);
            state.overlay = OverlayView::None;
        }
        "/normal" => {
            state.phoenix.exit();
            state.notifications.set_silent(false);
        }
        "/quit" | "/exit" => {
            state.should_quit = true;
        }
        _ => {
            state.push_notice(
                "ERR",
                format!("Unknown command '{cmd}'. Type /help for options."),
            );
        }
    }
    Ok(())
}

fn find_transfer_id(state: &AppState, prefix: &str) -> Option<Uuid> {
    let needle = prefix.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    if let Ok(full) = Uuid::parse_str(&needle) {
        return state.transfers.get(full).map(|t| t.transfer_id);
    }
    state
        .transfers
        .list()
        .into_iter()
        .find(|t| t.transfer_id.to_string().starts_with(&needle))
        .map(|t| t.transfer_id)
}

/// Resolve a user-supplied upload path: strip matching quotes and expand `~` / `~/...`.
fn expand_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    if unquoted == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    } else if let Some(rest) = unquoted.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(unquoted)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|d| d.home_dir().to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_args_split_path_and_optional_password() {
        assert_eq!(
            parse_file_args("/tmp/a.txt", ""),
            ("/tmp/a.txt".to_string(), None)
        );
        assert_eq!(
            parse_file_args("/tmp/a.txt", "--password pw"),
            ("/tmp/a.txt".to_string(), Some("pw".to_string()))
        );
        // Quoted path followed by the password.
        assert_eq!(
            parse_file_args("\"my", "report.pdf\" hunter2"),
            ("\"my report.pdf\"".to_string(), Some("hunter2".to_string()))
        );
        // Legacy unquoted paths with spaces still work (no password).
        assert_eq!(
            parse_file_args("my", "file.txt"),
            ("my file.txt".to_string(), None)
        );
        // A bare --password with no value is treated as part of the path.
        assert_eq!(
            parse_file_args("file.txt", "--password"),
            ("file.txt --password".to_string(), None)
        );
    }

    #[test]
    fn upload_path_strips_quotes_and_expands_home() {
        let home = home_dir().expect("HOME should be available");
        assert_eq!(expand_user_path("~"), home);
        assert_eq!(
            expand_user_path("~/Downloads/file.txt"),
            home.join("Downloads/file.txt")
        );
        assert_eq!(
            expand_user_path("\"/tmp/my file.bin\""),
            PathBuf::from("/tmp/my file.bin")
        );
        assert_eq!(
            expand_user_path("'/tmp/my file.bin'"),
            PathBuf::from("/tmp/my file.bin")
        );
        assert_eq!(
            expand_user_path("  relative/path.txt  "),
            PathBuf::from("relative/path.txt")
        );
    }
}
