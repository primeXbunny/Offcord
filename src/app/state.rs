use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::config::AppConfig;
use crate::identity::{LocalIdentity, PeerIdentity, PeerTrust};
use crate::network::{DiscoveredPeer, NetworkDiagnostics};
use crate::notifications::NotificationManager;
use crate::phoenix::PhoenixController;
use crate::rooms::{RoomManager, RoomStateBackend, GLOBAL_ROOM_ID};
use crate::storage::{Storage, StoredMessage};
use crate::transfer::TransferManager;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectedConversation {
    SystemLog,
    DirectPeer(Uuid),
    Room(Uuid),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayView {
    None,
    Help,
    Developers,
    Settings,
    Update,
    ConnectRequest,
    /// Browser for completed Offcord Drops (view / open received files).
    Drops,
    /// Scrollable in-terminal text preview of a completed Drop.
    FileText,
    /// Confirmation dialog before deleting a channel.
    ConfirmDelete,
    /// Password prompt before viewing/opening a protected file drop.
    FilePassword,
}

/// What to do with a received file once its password (if any) is confirmed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    /// In-terminal text preview only.
    View,
    /// Text preview when possible, otherwise the system viewer.
    Open,
}

#[derive(Debug, Clone)]
pub struct FilePreview {
    pub title: String,
    pub path: std::path::PathBuf,
    pub lines: Vec<String>,
    pub scroll: u16,
}

#[derive(Debug, Clone)]
pub struct DropEntry {
    pub transfer_id: Uuid,
    pub file_name: String,
    pub file_path: std::path::PathBuf,
    pub file_size: u64,
    pub sha256: String,
    pub direction: String,
    /// Argon2id hash required to view the file, when the sender set a password.
    pub password_hash: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct IncomingConnectRequest {
    pub request_id: Uuid,
    pub from_peer_id: Uuid,
    pub from_username: String,
    pub from_fingerprint: String,
    pub message: Option<String>,
    pub received_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePopupStatus {
    Checking,
    Updated,
    Available,
    UpToDate,
    Error,
}

#[derive(Debug, Clone)]
pub struct UpdatePopup {
    pub status: UpdatePopupStatus,
    pub title: String,
    pub current_version: String,
    pub target_version: Option<String>,
    pub message: String,
    pub detail: Option<String>,
    pub started_at: Instant,
    pub restart_at: Option<Instant>,
    pub restart_total: std::time::Duration,
    pub rebuilt_path: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone)]
pub struct PeerEntry {
    pub identity: PeerIdentity,
    pub addr: Option<SocketAddr>,
    pub online: bool,
    pub trust: PeerTrust,
    pub rtt_ms: Option<u64>,
    pub encrypted_tls: bool,
    pub source: String, // "mdns", "udp", "manual", "saved"
    pub typing_until: Option<Instant>,
    pub typing_anonymous: bool,
    pub unread: usize,
}

#[derive(Debug, Clone)]
pub struct SystemNotice {
    pub timestamp: DateTime<Utc>,
    pub level: &'static str, // "INFO", "OK", "WARN", "ERR", "SEC"
    pub text: String,
}

pub struct AppState {
    pub config: AppConfig,
    /// Where to persist config changes (e.g. `/rename`); None for ephemeral runs.
    pub config_save_path: Option<std::path::PathBuf>,
    pub identity: LocalIdentity,
    pub storage: Storage,
    pub rooms: RoomManager,
    pub transfers: TransferManager,
    pub notifications: NotificationManager,
    pub phoenix: PhoenixController,

    pub listen_addr: Option<SocketAddr>,
    pub mdns_active: bool,
    pub udp_active: bool,
    pub diagnostics: Option<NetworkDiagnostics>,

    pub peers: HashMap<Uuid, PeerEntry>,
    pub discovered: HashMap<Uuid, DiscoveredPeer>,
    pub global_unread: usize,
    /// Active typing indicators per room: room_id -> (peer_id -> expires_at).
    pub room_typing: HashMap<Uuid, HashMap<Uuid, Instant>>,
    /// Throttle tracking for our own outgoing typing indicator packets.
    pub last_typing_sent: Option<(SelectedConversation, Instant)>,
    /// When set, the next Enter stores the new room name and prompts for its secret code.
    pub pending_room_name: bool,
    /// When set, the next Enter creates a room with this name using the typed secret code.
    pub pending_room_create: Option<String>,
    /// When set, the next Enter stores the room name to join and prompts for its password.
    pub pending_join_name: bool,
    /// When set, the next Enter joins this room using the typed password/secret code.
    pub pending_room_join: Option<String>,
    /// Selected index inside the `/` command autocomplete popup.
    pub cmd_menu_selected: usize,
    /// Temporarily hides the `/` autocomplete popup after Esc until input changes.
    pub cmd_menu_dismissed: bool,
    /// Set after `/rename` so the main loop refreshes live discovery announcements.
    pub request_identity_refresh: bool,
    /// Shared guard preventing overlapping `check_and_update` tasks.
    pub update_in_flight: Arc<AtomicBool>,
    /// Set by `/update` or the status-bar badge to trigger an immediate update check.
    pub request_manual_update: bool,
    /// Latest available version, shown as a clickable badge in the status bar.
    pub update_available: Option<String>,
    /// Active update popup content (shown when `overlay == OverlayView::Update`).
    pub update_popup: Option<UpdatePopup>,
    /// True if an update popup arrived while Phoenix Mode was active (deferred until exit).
    pub pending_update_popup: bool,
    /// Animation frame counter for the active update modal.
    pub update_anim_tick: usize,
    /// Set when Offcord should cleanly shut down and re-exec the newly installed binary.
    pub should_restart: bool,
    /// FIFO queue of incoming `/connect <username>` requests awaiting Accept/Decline.
    pub incoming_connect_requests: Vec<IncomingConnectRequest>,
    /// Optional greeting message to send as `ConnectRequest` right after `PeerConnected`.
    pub pending_connect_queue: HashMap<Uuid, Option<String>>,
    /// Outgoing request IDs awaiting response: request_id -> target peer_id.
    pub pending_outgoing_connects: HashMap<Uuid, Uuid>,
    /// Deferred flag when a connect request arrives during Phoenix Mode.
    pub pending_connect_popup: bool,
    /// Room awaiting host confirmation before deletion (`OverlayView::ConfirmDelete`).
    pub pending_delete_room: Option<Uuid>,
    /// Drop awaiting password entry, plus what to do once it is confirmed.
    pub pending_open_drop: Option<(DropEntry, OpenAction)>,
    /// Masked password buffer for `OverlayView::FilePassword`.
    pub file_password_input: String,
    /// Selected index inside the completed Drops popup.
    pub drops_selected: usize,
    /// In-terminal text preview shown when `overlay == OverlayView::FileText`.
    pub file_preview: Option<FilePreview>,
    /// First time each currently-discovered peer was seen (for fallback auto-dial).
    pub discovered_at: HashMap<Uuid, Instant>,
    /// Last automatic TCP dial timestamp per discovered peer (prevents beacon spam).
    pub last_auto_dial: HashMap<Uuid, Instant>,

    pub selected: SelectedConversation,
    pub messages: Vec<StoredMessage>,
    pub system_notices: Vec<SystemNotice>,

    pub input: String,
    pub cursor_pos: usize,
    pub input_history: Vec<String>,
    pub history_idx: Option<usize>,
    pub scroll_offset: usize,
    pub show_member_panel: bool,
    pub overlay: OverlayView,
    /// When true, outgoing messages display as "Anonymous" to both sender and peers.
    pub anonymous_mode: bool,
    pub should_quit: bool,
    pub status_hint: String,
}

impl AppState {
    pub fn new(config: AppConfig, identity: LocalIdentity, storage: Storage) -> Self {
        let mut rooms = RoomManager::new();
        if let Ok(saved_rooms) = storage.list_rooms() {
            for r in saved_rooms {
                if let Some(key) = r.room_key {
                    rooms.insert_existing(crate::rooms::RoomState {
                        room_id: r.room_id,
                        name: r.name,
                        description: r.description,
                        host_id: r.host_id,
                        is_private: r.is_private,
                        password_hash: r.password_hash,
                        key_epoch: r.key_epoch,
                        room_key: key,
                        members: Vec::new(),
                        created_at: r.created_at,
                        host_offline: r.host_id != identity.installation_id,
                    });
                }
            }
        }

        let mut peers = HashMap::new();
        if let Ok(saved_peers) = storage.list_peers() {
            for sp in saved_peers {
                let addr = sp.last_addr.and_then(|s| s.parse().ok());
                peers.insert(
                    sp.identity.installation_id,
                    PeerEntry {
                        identity: sp.identity,
                        addr,
                        online: false,
                        trust: sp.trust,
                        rtt_ms: None,
                        encrypted_tls: false,
                        source: "saved".to_string(),
                        typing_until: None,
                        typing_anonymous: false,
                        unread: 0,
                    },
                );
            }
        }

        let transfers = TransferManager::new(
            config.transfer.download_dir.clone(),
            config.transfer.max_file_size_bytes,
            config.transfer.chunk_size_bytes,
        );
        let phoenix = PhoenixController::from_config(&config.phoenix);
        let show_member_panel = config.ui.show_member_panel;

        let mut state = Self {
            config,
            config_save_path: None,
            identity,
            storage,
            rooms,
            transfers,
            notifications: NotificationManager::new(),
            phoenix,
            listen_addr: None,
            mdns_active: false,
            udp_active: false,
            diagnostics: None,
            peers,
            discovered: HashMap::new(),
            global_unread: 0,
            room_typing: HashMap::new(),
            last_typing_sent: None,
            pending_room_name: false,
            pending_room_create: None,
            pending_join_name: false,
            pending_room_join: None,
            cmd_menu_selected: 0,
            cmd_menu_dismissed: false,
            request_identity_refresh: false,
            update_in_flight: Arc::new(AtomicBool::new(false)),
            request_manual_update: false,
            update_available: None,
            update_popup: None,
            pending_update_popup: false,
            update_anim_tick: 0,
            should_restart: false,
            incoming_connect_requests: Vec::new(),
            pending_connect_queue: HashMap::new(),
            pending_outgoing_connects: HashMap::new(),
            pending_connect_popup: false,
            pending_delete_room: None,
            pending_open_drop: None,
            file_password_input: String::new(),
            drops_selected: 0,
            file_preview: None,
            discovered_at: HashMap::new(),
            last_auto_dial: HashMap::new(),
            selected: SelectedConversation::Room(GLOBAL_ROOM_ID),
            messages: Vec::new(),
            system_notices: Vec::new(),
            input: String::new(),
            cursor_pos: 0,
            input_history: Vec::new(),
            history_idx: None,
            scroll_offset: 0,
            show_member_panel,
            overlay: OverlayView::None,
            anonymous_mode: false,
            should_quit: false,
            status_hint: "#global (auto-joined) • /help for commands • F12: Phoenix Mode"
                .to_string(),
        };

        state.push_notice(
            "INFO",
            "Offcord initialized. NO INTERNET. NO CLOUD. JUST CONNECTION.",
        );
        state.push_notice(
            "SEC",
            format!(
                "Device ID: {} | Fingerprint: {}",
                state.identity.installation_id,
                state.identity.short_fingerprint()
            ),
        );
        state.select_conversation(SelectedConversation::Room(GLOBAL_ROOM_ID));
        state
    }

    pub fn push_notice(&mut self, level: &'static str, text: impl Into<String>) {
        let text = text.into();
        self.system_notices.push(SystemNotice {
            timestamp: Utc::now(),
            level,
            text,
        });
        if self.system_notices.len() > 300 {
            self.system_notices.remove(0);
        }
    }

    pub fn select_conversation(&mut self, conv: SelectedConversation) {
        self.selected = conv.clone();
        self.scroll_offset = 0;
        match conv {
            SelectedConversation::DirectPeer(pid) => {
                if let Some(p) = self.peers.get_mut(&pid) {
                    p.unread = 0;
                }
                self.messages = self
                    .storage
                    .get_conversation_messages(pid, 200)
                    .unwrap_or_default();
            }
            SelectedConversation::Room(rid) => {
                if rid == GLOBAL_ROOM_ID {
                    self.global_unread = 0;
                }
                self.messages = self
                    .storage
                    .get_conversation_messages(rid, 200)
                    .unwrap_or_default();
            }
            SelectedConversation::SystemLog => {
                self.messages.clear();
            }
        }
    }

    pub fn active_room_typers(&self, room_id: Uuid) -> Vec<String> {
        let now = Instant::now();
        let Some(map) = self.room_typing.get(&room_id) else {
            return Vec::new();
        };
        let mut names: Vec<String> = map
            .iter()
            .filter(|(_, exp)| **exp > now)
            .filter_map(|(pid, _)| {
                self.peers
                    .get(pid)
                    .filter(|p| p.online && p.trust != PeerTrust::Blocked)
                    .map(|p| p.identity.username.clone())
            })
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names
    }

    pub fn clear_peer_typing(&mut self, peer_id: Uuid) {
        if let Some(p) = self.peers.get_mut(&peer_id) {
            p.typing_until = None;
        }
        for map in self.room_typing.values_mut() {
            map.remove(&peer_id);
        }
    }

    pub fn reload_current_conversation(&mut self) {
        let current = self.selected.clone();
        self.select_conversation(current);
    }

    /// Returns a human-readable owner if `name` is already used by a known user.
    /// `except` ignores one installation (yourself on rename, the peer on reconnect).
    pub fn username_in_use(&self, name: &str, except: Option<Uuid>) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if except != Some(self.identity.installation_id)
            && self.identity.username.eq_ignore_ascii_case(name)
        {
            return Some(format!("@{} (you)", self.identity.username));
        }
        for p in self.peers.values() {
            if Some(p.identity.installation_id) != except
                && p.identity.username.eq_ignore_ascii_case(name)
            {
                return Some(format!("@{}", p.identity.username));
            }
        }
        for d in self.discovered.values() {
            if Some(d.installation_id) != except && d.username.eq_ignore_ascii_case(name) {
                return Some(format!("@{} (discovered)", d.username));
            }
        }
        for room in self.rooms.list_rooms() {
            for m in &room.members {
                if Some(m.peer_id) != except && m.username.eq_ignore_ascii_case(name) {
                    return Some(format!("@{}", m.username));
                }
            }
        }
        None
    }

    /// True while a create/join room popup owns the keyboard.
    pub fn room_prompt_active(&self) -> bool {
        self.pending_room_name
            || self.pending_room_create.is_some()
            || self.pending_join_name
            || self.pending_room_join.is_some()
    }

    pub fn online_peer_count(&self) -> usize {
        self.peers.values().filter(|p| p.online).count()
    }

    pub fn sorted_peers(&self) -> Vec<&PeerEntry> {
        let mut list: Vec<&PeerEntry> = self.peers.values().collect();
        list.sort_by(|a, b| {
            b.online.cmp(&a.online).then_with(|| {
                a.identity
                    .username
                    .to_lowercase()
                    .cmp(&b.identity.username.to_lowercase())
            })
        });
        list
    }

    /// Completed verified drops whose file still exists on disk, newest first.
    /// Uses SQLite so received files remain viewable after a restart.
    pub fn completed_drops(&self) -> Vec<DropEntry> {
        let Ok(rows) = self.storage.list_transfers(100) else {
            return Vec::new();
        };
        rows.into_iter()
            .filter(|t| t.state == "completed" && t.direction == "receive")
            .map(|t| DropEntry {
                transfer_id: t.transfer_id,
                file_name: t.file_name,
                file_path: std::path::PathBuf::from(t.file_path),
                file_size: t.file_size,
                sha256: t.sha256,
                direction: t.direction,
                password_hash: t.password_hash,
                updated_at: t.updated_at,
            })
            .filter(|d| d.file_path.is_file())
            .collect()
    }

    /// Usernames available for `@mention` autocomplete (self excluded, blocked peers skipped).
    pub fn mention_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .peers
            .values()
            .filter(|p| p.trust != PeerTrust::Blocked)
            .map(|p| p.identity.username.clone())
            .collect();
        for room in self.rooms.list_rooms() {
            for member in &room.members {
                if member.peer_id != self.identity.installation_id {
                    names.push(member.username.clone());
                }
            }
        }
        names.retain(|n| !n.eq_ignore_ascii_case(&self.identity.username) && !n.is_empty());
        names.sort_by_key(|n| n.to_lowercase());
        names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        names
    }

    /// Matching `@mention` suggestions for the token currently being typed.
    pub fn mention_candidates(&self) -> Vec<String> {
        if self.overlay != OverlayView::None || self.room_prompt_active() || self.cmd_menu_dismissed
        {
            return Vec::new();
        }
        let Some(query) = crate::app::mentions::query_before_cursor(&self.input, self.cursor_pos)
        else {
            return Vec::new();
        };
        crate::app::mentions::matches(query, &self.mention_names())
            .into_iter()
            .cloned()
            .collect()
    }

    pub fn find_peer_by_query(&self, query: &str) -> Option<&PeerEntry> {
        let q = query.trim().trim_start_matches('@').to_lowercase();
        if let Ok(uuid) = Uuid::parse_str(&q) {
            return self.peers.get(&uuid);
        }
        self.peers
            .values()
            .find(|p| p.identity.username.to_lowercase() == q)
            .or_else(|| {
                self.peers.values().find(|p| {
                    p.identity.username.to_lowercase().starts_with(&q)
                        || p.identity.installation_id.to_string().starts_with(&q)
                })
            })
    }

    pub fn cycle_conversation(&mut self, forward: bool) {
        let mut items = vec![
            SelectedConversation::Room(GLOBAL_ROOM_ID),
            SelectedConversation::SystemLog,
        ];
        for r in self.rooms.list_rooms() {
            if r.room_id != GLOBAL_ROOM_ID {
                items.push(SelectedConversation::Room(r.room_id));
            }
        }
        for p in self.sorted_peers() {
            items.push(SelectedConversation::DirectPeer(p.identity.installation_id));
        }
        if items.len() <= 1 {
            return;
        }
        let pos = items.iter().position(|i| i == &self.selected).unwrap_or(0);
        let next = if forward {
            (pos + 1) % items.len()
        } else {
            (pos + items.len() - 1) % items.len()
        };
        self.select_conversation(items[next].clone());
    }

    pub fn find_message_by_short_id(&self, short: &str) -> Option<&StoredMessage> {
        let needle = short.trim().to_lowercase();
        if let Ok(full) = Uuid::parse_str(&needle) {
            return self.messages.iter().find(|m| m.msg_id == full);
        }
        self.messages
            .iter()
            .rev()
            .find(|m| m.msg_id.to_string().starts_with(&needle))
    }

    pub fn insert_char(&mut self, ch: char) {
        if self.input.len() >= 4096 {
            return;
        }
        self.input.insert(self.cursor_pos, ch);
        self.cursor_pos += ch.len_utf8();
    }

    pub fn backspace(&mut self) {
        if self.cursor_pos == 0 {
            return;
        }
        let prev = self.input[..self.cursor_pos]
            .char_indices()
            .last()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.input.remove(prev);
        self.cursor_pos = prev;
    }

    pub fn delete_char(&mut self) {
        if self.cursor_pos >= self.input.len() {
            return;
        }
        self.input.remove(self.cursor_pos);
    }

    pub fn move_cursor_left(&mut self) {
        if self.cursor_pos == 0 {
            return;
        }
        self.cursor_pos = self.input[..self.cursor_pos]
            .char_indices()
            .last()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
    }

    pub fn move_cursor_right(&mut self) {
        if self.cursor_pos >= self.input.len() {
            return;
        }
        if let Some(ch) = self.input[self.cursor_pos..].chars().next() {
            self.cursor_pos += ch.len_utf8();
        }
    }

    pub fn take_input(&mut self) -> String {
        let text = std::mem::take(&mut self.input);
        self.cursor_pos = 0;
        self.history_idx = None;
        let is_secret = self.pending_room_create.is_some()
            || self.pending_room_join.is_some()
            || text.trim_start().to_lowercase().starts_with("/room ")
            || text.trim_start().to_lowercase().starts_with("/create ")
            || text.trim_start().to_lowercase().starts_with("/join ");
        if !text.trim().is_empty() && !is_secret {
            self.input_history.push(text.clone());
            if self.input_history.len() > 100 {
                self.input_history.remove(0);
            }
        }
        text
    }

    pub fn history_prev(&mut self) {
        if self.input_history.is_empty() {
            return;
        }
        let idx = match self.history_idx {
            None => self.input_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_idx = Some(idx);
        self.input = self.input_history[idx].clone();
        self.cursor_pos = self.input.len();
    }

    pub fn history_next(&mut self) {
        let Some(idx) = self.history_idx else {
            return;
        };
        if idx + 1 >= self.input_history.len() {
            self.history_idx = None;
            self.input.clear();
            self.cursor_pos = 0;
        } else {
            let next = idx + 1;
            self.history_idx = Some(next);
            self.input = self.input_history[next].clone();
            self.cursor_pos = self.input.len();
        }
    }
}
