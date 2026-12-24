use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
    Frame,
};

use crate::app::state::{AppState, OverlayView, SelectedConversation};
use crate::identity::PeerTrust;
use crate::network::diagnostics::format_bytes;
use crate::rooms::{RoomStateBackend, GLOBAL_ROOM_ID};
use crate::transfer::TransferDirection;

const BG: Color = Color::Rgb(16, 18, 24);
const SIDEBAR_BG: Color = Color::Rgb(22, 25, 34);
const PANEL_BG: Color = Color::Rgb(18, 21, 28);
const ACCENT: Color = Color::Rgb(108, 132, 255);
const GREEN: Color = Color::Rgb(74, 222, 128);
const CYAN: Color = Color::Rgb(56, 189, 248);
const AMBER: Color = Color::Rgb(251, 191, 36);
const RED: Color = Color::Rgb(248, 113, 113);
const TEXT: Color = Color::Rgb(226, 232, 240);
const MUTED: Color = Color::Rgb(130, 142, 162);
const BORDER: Color = Color::Rgb(46, 52, 70);

use crate::ui::cmd_menu;

/// Interactive UI element hit-test result for terminal mouse clicks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickTarget {
    SelectConversation(SelectedConversation),
    CreateRoom,
    ConnectDiscovered(uuid::Uuid),
    CommandSuggestion(usize),
    OpenDrops,
    UpdateBadge,
}

/// Text of the bottom-right update badge, when a newer version is known.
fn update_badge_text(state: &AppState) -> Option<String> {
    state
        .update_available
        .as_ref()
        .map(|v| format!(" ↑ UPDATE {v} "))
}

/// Rectangle occupied by the update badge in the status bar (for drawing and clicks).
pub fn update_badge_rect(area: Rect, state: &AppState) -> Option<Rect> {
    let text = update_badge_text(state)?;
    let width = (text.chars().count() as u16).min(area.width);
    if width == 0 || area.height == 0 {
        return None;
    }
    Some(Rect::new(
        area.x + area.width.saturating_sub(width),
        area.y + area.height.saturating_sub(1),
        width,
        1,
    ))
}

fn workspace_layout(area: Rect, state: &AppState) -> (Rect, Rect, Rect, Option<Rect>, Rect) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Header
            Constraint::Min(8),    // Main workspace
            Constraint::Length(1), // Status bar
        ])
        .split(area);
    let wide_enough = area.width >= 96 && state.show_member_panel;
    let sidebar_w = if area.width < 68 { 16 } else { 24 };
    if wide_enough {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sidebar_w),
                Constraint::Min(30),
                Constraint::Length(26),
            ])
            .split(outer[1]);
        (outer[0], cols[0], cols[1], Some(cols[2]), outer[2])
    } else {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(sidebar_w), Constraint::Min(24)])
            .split(outer[1]);
        (outer[0], cols[0], cols[1], None, outer[2])
    }
}

fn center_chunks(center_area: Rect, state: &AppState) -> (Rect, Rect) {
    let has_toast = state.notifications.latest().is_some();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if has_toast {
            vec![
                Constraint::Min(5),
                Constraint::Length(1),
                Constraint::Length(3),
            ]
        } else {
            vec![Constraint::Min(5), Constraint::Length(3)]
        })
        .split(center_area);
    let composer_idx = if has_toast { 2 } else { 1 };
    (chunks[0], chunks[composer_idx])
}

/// Returns true if `(col, row)` falls inside the scrollable chat message pane.
pub fn is_in_chat_pane(area: Rect, state: &AppState, col: u16, row: u16) -> bool {
    let (_, _, center, _, _) = workspace_layout(area, state);
    let (msg_rect, _) = center_chunks(center, state);
    col >= msg_rect.x
        && col < msg_rect.x + msg_rect.width
        && row >= msg_rect.y
        && row < msg_rect.y + msg_rect.height
}

/// Hit-tests a left click at `(col, row)` against clickable sidebar items, members, and `/` popup.
pub fn hit_test(area: Rect, state: &AppState, col: u16, row: u16) -> Option<ClickTarget> {
    if state.overlay != OverlayView::None || state.room_prompt_active() {
        return None;
    }
    let (_, sidebar, center, right_panel, status) = workspace_layout(area, state);

    // 0. Update badge in the bottom-right corner of the status bar.
    if let Some(badge) = update_badge_rect(status, state) {
        if col >= badge.x
            && col < badge.x + badge.width
            && row >= badge.y
            && row < badge.y + badge.height
        {
            return Some(ClickTarget::UpdateBadge);
        }
    }

    // 1. Check floating `/` command autocomplete popup first (renders on top of chat pane).
    // The `@` mention popup reuses that space but is keyboard-driven only.
    if !state.cmd_menu_dismissed
        && !state.room_prompt_active()
        && state.mention_candidates().is_empty()
    {
        let matches = cmd_menu::matching_commands(&state.input);
        let (_, composer_rect) = center_chunks(center, state);
        if let Some((popup_rect, start, end)) =
            cmd_menu::popup_layout(composer_rect, matches.len(), state.cmd_menu_selected)
        {
            if col >= popup_rect.x + 1
                && col < popup_rect.x + popup_rect.width.saturating_sub(1)
                && row >= popup_rect.y + 1
                && row < popup_rect.y + popup_rect.height.saturating_sub(1)
            {
                let idx = start + (row - (popup_rect.y + 1)) as usize;
                if idx < end {
                    return Some(ClickTarget::CommandSuggestion(idx));
                }
            }
        }
    }

    // 2. Check left sidebar rows (matches `render_sidebar` line-for-line).
    if col > sidebar.x
        && col < sidebar.x + sidebar.width.saturating_sub(1)
        && row > sidebar.y
        && row < sidebar.y + sidebar.height.saturating_sub(1)
    {
        let mut r_idx: u16 = 0;
        let click_row = row - (sidebar.y + 1);
        r_idx += 1; // "WORKSPACE"
        if click_row == r_idx {
            return Some(ClickTarget::SelectConversation(
                SelectedConversation::SystemLog,
            ));
        }
        r_idx += 1; // "• status"
        r_idx += 1; // blank
        r_idx += 1; // "CHANNELS"
        if click_row == r_idx {
            return Some(ClickTarget::SelectConversation(SelectedConversation::Room(
                GLOBAL_ROOM_ID,
            )));
        }
        r_idx += 1; // "# global"
        for room in state.rooms.list_rooms() {
            if room.room_id == GLOBAL_ROOM_ID {
                continue;
            }
            if click_row == r_idx {
                return Some(ClickTarget::SelectConversation(SelectedConversation::Room(
                    room.room_id,
                )));
            }
            r_idx += 1;
        }
        if click_row == r_idx {
            return Some(ClickTarget::CreateRoom);
        }
        r_idx += 1; // "+ Create Room"
        r_idx += 1; // blank
        r_idx += 1; // "DIRECT MSGS"
        let peers = state.sorted_peers();
        if peers.is_empty() {
            r_idx += 1; // "scanning LAN..."
        } else {
            for p in peers {
                if click_row == r_idx {
                    return Some(ClickTarget::SelectConversation(
                        SelectedConversation::DirectPeer(p.identity.installation_id),
                    ));
                }
                r_idx += 1;
            }
        }
        if !state.discovered.is_empty() {
            r_idx += 1; // blank
            r_idx += 1; // "DISCOVERED"
            for d in state.discovered.values().take(6) {
                if click_row == r_idx {
                    return Some(ClickTarget::ConnectDiscovered(d.installation_id));
                }
                r_idx += 1;
            }
        }
    }

    // 3. Check right-hand MEMBERS panel rows (click any peer to open DM).
    if let Some(rp) = right_panel {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
            .split(rp);
        let mem = chunks[0];
        if col > mem.x
            && col < mem.x + mem.width.saturating_sub(1)
            && row > mem.y
            && row < mem.y + mem.height.saturating_sub(1)
        {
            let click_row = row - (mem.y + 1);
            // Row 0 is "(you)".
            if click_row >= 1 {
                let idx = (click_row - 1) as usize;
                match &state.selected {
                    SelectedConversation::Room(rid) if *rid != GLOBAL_ROOM_ID => {
                        if let Some(r) = state.rooms.get_room(*rid) {
                            let mut non_self = r
                                .members
                                .iter()
                                .filter(|m| m.peer_id != state.identity.installation_id);
                            if let Some(m) = non_self.nth(idx) {
                                return Some(ClickTarget::SelectConversation(
                                    SelectedConversation::DirectPeer(m.peer_id),
                                ));
                            }
                        }
                    }
                    _ => {
                        if let Some(p) = state.sorted_peers().get(idx) {
                            return Some(ClickTarget::SelectConversation(
                                SelectedConversation::DirectPeer(p.identity.installation_id),
                            ));
                        }
                    }
                }
            }
        }
        // Clicking anywhere in the DROPS panel opens the completed-drops viewer.
        let drops = chunks[1];
        if col > drops.x
            && col < drops.x + drops.width.saturating_sub(1)
            && row > drops.y
            && row < drops.y + drops.height.saturating_sub(1)
        {
            return Some(ClickTarget::OpenDrops);
        }
    }

    None
}

pub fn render_normal(frame: &mut Frame<'_>, state: &AppState) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BG).fg(TEXT)),
        area,
    );

    let (header_rect, sidebar_rect, center_rect, right_rect, status_rect) =
        workspace_layout(area, state);

    render_header(frame, header_rect, state);
    render_sidebar(frame, sidebar_rect, state);
    render_center(frame, center_rect, state);
    if let Some(rp) = right_rect {
        render_right_panel(frame, rp, state);
    }
    render_status_bar(frame, status_rect, state);

    // Floating `/` command or `@` mention autocomplete popup (no modal overlay active).
    if state.overlay == OverlayView::None
        && !state.cmd_menu_dismissed
        && !state.room_prompt_active()
    {
        let mentions = state.mention_candidates();
        if !mentions.is_empty() {
            let (_, composer_rect) = center_chunks(center_rect, state);
            cmd_menu::render_mention_menu(frame, composer_rect, &mentions, state.cmd_menu_selected);
        } else {
            let matches = cmd_menu::matching_commands(&state.input);
            if !matches.is_empty() {
                let (_, composer_rect) = center_chunks(center_rect, state);
                cmd_menu::render_cmd_menu(frame, composer_rect, &matches, state.cmd_menu_selected);
            }
        }
    }

    match state.overlay {
        OverlayView::Help => render_help_overlay(frame, area),
        OverlayView::Developers => render_developers_overlay(frame, area),
        OverlayView::Settings => render_settings_overlay(frame, area, state),
        OverlayView::Update => crate::ui::update_modal::render_update_modal(frame, area, state),
        OverlayView::ConnectRequest => render_connect_request_overlay(frame, area, state),
        OverlayView::Drops => render_drops_overlay(frame, area, state),
        OverlayView::FileText => render_file_text_overlay(frame, area, state),
        OverlayView::ConfirmDelete => render_delete_confirm(frame, area, state),
        OverlayView::FilePassword => render_file_password(frame, area, state),
        OverlayView::None => {
            if state.room_prompt_active() {
                render_room_prompt_popup(frame, area, state);
            }
        }
    }
}

fn render_header(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let online = state.online_peer_count();
    let lan_label = if online > 0 {
        Span::styled(
            format!(" LAN CONNECTED ({online}) "),
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        )
    } else if state.listen_addr.is_some() {
        Span::styled(" LAN LISTENING ", Style::default().fg(CYAN))
    } else {
        Span::styled(" STARTING ", Style::default().fg(AMBER))
    };

    let clock = chrono::Local::now().format("%H:%M:%S");
    let header = Line::from(vec![
        Span::styled(
            " OFFCORD ",
            Style::default()
                .bg(ACCENT)
                .fg(BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" v{} ", env!("CARGO_PKG_VERSION")),
            Style::default()
                .bg(Color::Rgb(20, 40, 52))
                .fg(Color::Rgb(45, 212, 191))
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if state.anonymous_mode {
                "  @Anonymous  ".to_string()
            } else {
                format!("  @{}  ", state.identity.username)
            },
            Style::default()
                .fg(if state.anonymous_mode { AMBER } else { TEXT })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if state.anonymous_mode { " ANON " } else { "" },
            Style::default()
                .bg(AMBER)
                .fg(BG)
                .add_modifier(Modifier::BOLD),
        ),
        lan_label,
        Span::styled(
            if state.config.security.require_tls {
                " • TLS+E2EE "
            } else {
                " • E2EE "
            },
            Style::default().fg(GREEN),
        ),
        Span::styled(format!("  {clock} "), Style::default().fg(MUTED)),
    ]);
    frame.render_widget(
        Paragraph::new(header).style(Style::default().bg(SIDEBAR_BG)),
        area,
    );
}

fn render_sidebar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let mut items: Vec<ListItem> = Vec::new();

    // System log
    let sys_active = state.selected == SelectedConversation::SystemLog;
    items.push(ListItem::new(Line::from(Span::styled(
        "WORKSPACE",
        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
    ))));
    items.push(ListItem::new(Line::from(Span::styled(
        if sys_active {
            "> • status"
        } else {
            "  • status"
        },
        if sys_active {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT)
        },
    ))));

    // Rooms / Channels
    items.push(ListItem::new(Line::from("")));
    items.push(ListItem::new(Line::from(Span::styled(
        "CHANNELS",
        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
    ))));
    let global_active = state.selected == SelectedConversation::Room(GLOBAL_ROOM_ID);
    let global_unread = if state.global_unread > 0 {
        format!(" ({})", state.global_unread)
    } else {
        String::new()
    };
    items.push(ListItem::new(Line::from(Span::styled(
        format!(
            "{} # global{global_unread}",
            if global_active { ">" } else { " " }
        ),
        if global_active {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT)
        },
    ))));
    for r in state.rooms.list_rooms() {
        if r.room_id == GLOBAL_ROOM_ID {
            continue;
        }
        let active = state.selected == SelectedConversation::Room(r.room_id);
        let marker = if r.host_offline { "!" } else { "#" };
        let prefix = if active { ">" } else { " " };
        let style = if active {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else if r.host_offline {
            Style::default().fg(AMBER)
        } else {
            Style::default().fg(TEXT)
        };
        items.push(ListItem::new(Line::from(Span::styled(
            format!("{prefix} {marker} {}", r.name),
            style,
        ))));
    }
    items.push(ListItem::new(Line::from(Span::styled(
        "  + Create Room",
        Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
    ))));

    // Direct Messages
    items.push(ListItem::new(Line::from("")));
    items.push(ListItem::new(Line::from(Span::styled(
        "DIRECT MSGS",
        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
    ))));
    let peers = state.sorted_peers();
    if peers.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "  scanning LAN...",
            Style::default().fg(MUTED),
        ))));
    } else {
        for p in peers {
            let active =
                state.selected == SelectedConversation::DirectPeer(p.identity.installation_id);
            let dot = if p.online {
                Span::styled("● ", Style::default().fg(GREEN))
            } else {
                Span::styled("○ ", Style::default().fg(MUTED))
            };
            let badge = match p.trust {
                PeerTrust::Blocked => " ✕",
                PeerTrust::Verified => " ✓",
                PeerTrust::Approved => "",
            };
            let unread = if p.unread > 0 {
                format!(" ({})", p.unread)
            } else {
                String::new()
            };
            let name_style = if active {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else if p.online {
                Style::default().fg(TEXT)
            } else {
                Style::default().fg(MUTED)
            };
            items.push(ListItem::new(Line::from(vec![
                Span::raw(if active { ">" } else { " " }),
                dot,
                Span::styled(
                    format!("@{}{badge}{unread}", p.identity.username),
                    name_style,
                ),
            ])));
        }
    }

    // Discovered but not yet connected
    if !state.discovered.is_empty() {
        items.push(ListItem::new(Line::from("")));
        items.push(ListItem::new(Line::from(Span::styled(
            "DISCOVERED",
            Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
        ))));
        for d in state.discovered.values().take(6) {
            items.push(ListItem::new(Line::from(Span::styled(
                format!("  + {} ({})", d.username, d.source),
                Style::default().fg(CYAN),
            ))));
        }
    }

    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(BORDER))
            .style(Style::default().bg(SIDEBAR_BG))
            .title(Span::styled(" NAV (Tab) ", Style::default().fg(MUTED))),
    );
    frame.render_widget(list, area);
}

fn render_center(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let has_toast = state.notifications.latest().is_some();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(if has_toast {
            vec![
                Constraint::Min(5),
                Constraint::Length(1),
                Constraint::Length(3),
            ]
        } else {
            vec![Constraint::Min(5), Constraint::Length(3)]
        })
        .split(area);

    let title = match &state.selected {
        SelectedConversation::SystemLog => {
            format!(
                " • status — {} ",
                state
                    .listen_addr
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "initializing".into())
            )
        }
        SelectedConversation::DirectPeer(pid) => {
            if let Some(p) = state.peers.get(pid) {
                let st = if p.online { "online" } else { "offline" };
                let tr = p.trust.as_str();
                format!(
                    " @{} — {st} | {tr} | fp:{} ",
                    p.identity.username,
                    p.identity.short_fingerprint()
                )
            } else {
                " @direct ".to_string()
            }
        }
        SelectedConversation::Room(rid) => {
            if *rid == GLOBAL_ROOM_ID {
                " #global — LAN chat (auto-joined, E2EE) ".to_string()
            } else if let Some(r) = state.rooms.get_room(*rid) {
                let host_flag = if r.host_offline {
                    " [HOST OFFLINE]"
                } else {
                    ""
                };
                let desc = if r.description.is_empty() {
                    String::new()
                } else {
                    format!(" — {}", r.description)
                };
                format!(" #{}{desc}{host_flag} ", r.name)
            } else {
                " #room ".to_string()
            }
        }
    };

    let mut lines: Vec<Line> = Vec::new();
    match &state.selected {
        SelectedConversation::SystemLog => {
            for n in &state.system_notices {
                let level_color = match n.level {
                    "OK" => GREEN,
                    "WARN" => AMBER,
                    "ERR" => RED,
                    "SEC" => CYAN,
                    _ => ACCENT,
                };
                let ts = n.timestamp.with_timezone(&chrono::Local).format("%H:%M:%S");
                lines.push(Line::from(vec![
                    Span::styled(format!("{ts} "), Style::default().fg(MUTED)),
                    Span::styled(
                        format!("[{:^4}] ", n.level),
                        Style::default()
                            .fg(level_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(n.text.clone(), Style::default().fg(TEXT)),
                ]));
            }
        }
        SelectedConversation::DirectPeer(pid) => {
            if state.messages.is_empty() {
                lines.push(Line::from(Span::styled(
                    "No messages yet. Say hello — messages are end-to-end encrypted (X25519 + ChaCha20-Poly1305).",
                    Style::default().fg(MUTED),
                )));
                lines.push(Line::from(Span::styled(
                    "Tip: if this peer is offline, messages are queued locally until they reconnect.",
                    Style::default().fg(MUTED),
                )));
            } else {
                render_message_lines(&mut lines, state);
            }
            if let Some(p) = state.peers.get(pid) {
                if let Some(until) = p.typing_until {
                    if until > std::time::Instant::now() {
                        let name = if p.typing_anonymous {
                            "Anonymous"
                        } else {
                            p.identity.username.as_str()
                        };
                        lines.push(Line::from(Span::styled(
                            format!("{name} is typing..."),
                            Style::default().fg(CYAN),
                        )));
                    }
                }
            }
        }
        SelectedConversation::Room(rid) => {
            if state.messages.is_empty() {
                if *rid == GLOBAL_ROOM_ID {
                    lines.push(Line::from(Span::styled(
                        "Welcome to #global! Connected LAN peers join automatically — no approval needed.",
                        Style::default().fg(MUTED),
                    )));
                    lines.push(Line::from(Span::styled(
                        "Messages are end-to-end encrypted (X25519 + ChaCha20-Poly1305). Type a message or /help.",
                        Style::default().fg(MUTED),
                    )));
                } else {
                    lines.push(Line::from(Span::styled(
                        "Room is quiet. Send a message or invite a peer with /invite <user>.",
                        Style::default().fg(MUTED),
                    )));
                }
            } else {
                render_message_lines(&mut lines, state);
            }
            let typers = state.active_room_typers(*rid);
            if !typers.is_empty() {
                let label = match typers.len() {
                    1 => format!("{} is typing...", typers[0]),
                    2 => format!("{} and {} are typing...", typers[0], typers[1]),
                    n => format!("{} and {} more are typing...", typers[0], n - 1),
                };
                lines.push(Line::from(Span::styled(label, Style::default().fg(CYAN))));
            }
        }
    }

    let visible_height = chunks[0].height.saturating_sub(2) as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(visible_height);
    let scroll_from_bottom = state.scroll_offset.min(max_scroll);
    let start = max_scroll.saturating_sub(scroll_from_bottom);
    let scroll_y = start as u16;

    let conv = Paragraph::new(lines)
        .block(
            Block::default()
                .title(Span::styled(
                    title,
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        )
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0));
    frame.render_widget(conv, chunks[0]);

    let composer_idx = if has_toast {
        if let Some(toast) = state.notifications.latest() {
            let color = if toast.is_error { RED } else { CYAN };
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(
                        format!(" {} ", toast.title),
                        Style::default()
                            .fg(BG)
                            .bg(color)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!(" {}", toast.body), Style::default().fg(TEXT)),
                ]))
                .style(Style::default().bg(SIDEBAR_BG)),
                chunks[1],
            );
        }
        2
    } else {
        1
    };

    // Composer input box (always normal — room creation uses its own small popup).
    let placeholder = match &state.selected {
        SelectedConversation::SystemLog => {
            "Type / for commands, /connect USER, or click sidebar..."
        }
        _ => "Type a message, @ to mention, or / for commands (Enter to send)...",
    };
    let composer_line = if state.input.is_empty() {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(placeholder, Style::default().fg(MUTED)),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "> ",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::styled(&state.input, Style::default().fg(TEXT)),
        ])
    };
    frame.render_widget(
        Paragraph::new(composer_line).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(SIDEBAR_BG)),
        ),
        chunks[composer_idx],
    );

    // Position terminal cursor inside composer unless the room-creation popup owns it.
    if !state.room_prompt_active() {
        let inner_x = chunks[composer_idx].x + 3;
        let inner_y = chunks[composer_idx].y + 1;
        let cursor_chars = state.input[..state.cursor_pos].chars().count() as u16;
        let max_x = chunks[composer_idx].x + chunks[composer_idx].width.saturating_sub(2);
        frame.set_cursor_position((inner_x.saturating_add(cursor_chars).min(max_x), inner_y));
    }
}

/// Splits message text into styled spans, highlighting `@mentions`.
/// Mentions of the local user get an amber badge so they stand out.
fn mention_spans(content: &str, base: Style, me: &str) -> Vec<Span<'static>> {
    crate::app::mentions::segments(content)
        .into_iter()
        .map(|(text, is_mention)| {
            if is_mention {
                let mine = text[1..].eq_ignore_ascii_case(me);
                let style = if mine {
                    Style::default()
                        .fg(BG)
                        .bg(AMBER)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD)
                };
                Span::styled(text.to_string(), style)
            } else {
                Span::styled(text.to_string(), base)
            }
        })
        .collect()
}

fn render_message_lines<'a>(out: &mut Vec<Line<'a>>, state: &'a AppState) {
    for msg in &state.messages {
        let ts = msg.timestamp.with_timezone(&chrono::Local).format("%H:%M");
        let short_id = &msg.msg_id.to_string()[..6];
        let is_me = msg.sender_id == state.identity.installation_id;
        let name_color = if is_me { CYAN } else { GREEN };
        let tick = if is_me {
            match msg.delivery_status.as_str() {
                "delivered" => " ✓✓",
                "read" => " ✓✓",
                "sent" => " ✓",
                "queued" => " ◷",
                "failed" => " ✕",
                _ => "",
            }
        } else {
            ""
        };
        let tick_color = match msg.delivery_status.as_str() {
            "delivered" | "read" => GREEN,
            "queued" => AMBER,
            "failed" => RED,
            _ => MUTED,
        };
        let edited_tag = if msg.edited && !msg.deleted {
            " (edited)"
        } else {
            ""
        };
        let content_style = if msg.deleted {
            Style::default().fg(MUTED)
        } else {
            Style::default().fg(TEXT)
        };

        let mut spans = vec![
            Span::styled(format!("{ts} "), Style::default().fg(MUTED)),
            Span::styled(
                format!("[{short_id}] "),
                Style::default().fg(Color::Rgb(80, 90, 112)),
            ),
            Span::styled(
                format!("{}: ", msg.sender_name),
                Style::default().fg(name_color).add_modifier(Modifier::BOLD),
            ),
        ];
        spans.extend(mention_spans(
            &msg.content,
            content_style,
            &state.identity.username,
        ));
        spans.extend([
            Span::styled(edited_tag, Style::default().fg(MUTED)),
            Span::styled(tick, Style::default().fg(tick_color)),
        ]);
        if !msg.reactions.is_empty() {
            let rx: Vec<String> = msg.reactions.iter().map(|r| r.emoji.clone()).collect();
            spans.push(Span::styled(
                format!("  {}", rx.join(" ")),
                Style::default().fg(AMBER),
            ));
        }
        out.push(Line::from(spans));
    }
}

fn render_right_panel(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(area);

    // Members panel
    let mut mem_lines: Vec<Line> = vec![Line::from(vec![
        Span::styled("● ", Style::default().fg(GREEN)),
        Span::styled(
            format!(
                "{} (you)",
                if state.anonymous_mode {
                    "Anonymous"
                } else {
                    state.identity.username.as_str()
                }
            ),
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ),
    ])];

    match &state.selected {
        SelectedConversation::Room(rid) if *rid != GLOBAL_ROOM_ID => {
            if let Some(r) = state.rooms.get_room(*rid) {
                for m in &r.members {
                    if m.peer_id == state.identity.installation_id {
                        continue;
                    }
                    let online = state
                        .peers
                        .get(&m.peer_id)
                        .map(|p| p.online)
                        .unwrap_or(false);
                    mem_lines.push(Line::from(vec![
                        Span::styled(
                            if online { "● " } else { "○ " },
                            Style::default().fg(if online { GREEN } else { MUTED }),
                        ),
                        Span::styled(
                            format!("{} [{}]", m.username, m.role),
                            Style::default().fg(if online { TEXT } else { MUTED }),
                        ),
                    ]));
                }
            }
        }
        _ => {
            for p in state.sorted_peers() {
                let rtt = p.rtt_ms.map(|ms| format!(" {ms}ms")).unwrap_or_default();
                mem_lines.push(Line::from(vec![
                    Span::styled(
                        if p.online { "● " } else { "○ " },
                        Style::default().fg(if p.online { GREEN } else { MUTED }),
                    ),
                    Span::styled(
                        format!("{}{rtt}", p.identity.username),
                        Style::default().fg(if p.online { TEXT } else { MUTED }),
                    ),
                ]));
            }
        }
    }

    frame.render_widget(
        Paragraph::new(mem_lines)
            .block(
                Block::default()
                    .title(Span::styled(
                        " MEMBERS ",
                        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
                    ))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(BORDER))
                    .style(Style::default().bg(SIDEBAR_BG)),
            )
            .wrap(Wrap { trim: true }),
        chunks[0],
    );

    // Transfers panel
    let mut tx_lines: Vec<Line> = Vec::new();
    let list = state.transfers.list();
    if list.is_empty() {
        tx_lines.push(Line::from(Span::styled(
            "No active drops.",
            Style::default().fg(MUTED),
        )));
        tx_lines.push(Line::from(Span::styled(
            "F3 / /drops to view received",
            Style::default().fg(MUTED),
        )));
    } else {
        for t in list.iter().take(6) {
            let arrow = match t.direction {
                TransferDirection::Send => "↑",
                TransferDirection::Receive => "↓",
            };
            let pct = (t.progress_ratio() * 100.0).round() as u32;
            let short = &t.transfer_id.to_string()[..6];
            tx_lines.push(Line::from(vec![
                Span::styled(format!("{arrow} [{short}] "), Style::default().fg(CYAN)),
                Span::styled(t.file_name.clone(), Style::default().fg(TEXT)),
            ]));
            tx_lines.push(Line::from(Span::styled(
                format!(
                    "  {pct}% {} ({})",
                    format_bytes(t.bytes_transferred),
                    t.state.as_str()
                ),
                Style::default().fg(MUTED),
            )));
        }
    }
    frame.render_widget(
        Paragraph::new(tx_lines)
            .block(
                Block::default()
                    .title(Span::styled(
                        " DROPS ",
                        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
                    ))
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(BORDER))
                    .style(Style::default().bg(SIDEBAR_BG)),
            )
            .wrap(Wrap { trim: true }),
        chunks[1],
    );
}

fn render_status_bar(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let online = state.online_peer_count();
    let disc = format!(
        "mDNS:{} UDP:{}",
        if state.mdns_active { "on" } else { "off" },
        if state.udp_active { "on" } else { "off" }
    );
    let bar = Line::from(vec![
        Span::styled(
            format!(" {online} PEERS "),
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        ),
        Span::styled("| LAN ONLY | ", Style::default().fg(CYAN)),
        Span::styled("ENCRYPTED ", Style::default().fg(GREEN)),
        Span::styled(format!("| {disc} "), Style::default().fg(MUTED)),
        Span::styled(
            if state.anonymous_mode {
                "| ANON ON (Alt+A) "
            } else {
                ""
            },
            Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("| {}", state.status_hint),
            Style::default().fg(MUTED),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(bar).style(Style::default().bg(SIDEBAR_BG)),
        area,
    );

    // Clickable update badge, pinned to the bottom-right corner.
    if let (Some(text), Some(rect)) = (update_badge_text(state), update_badge_rect(area, state)) {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                text,
                Style::default()
                    .bg(AMBER)
                    .fg(BG)
                    .add_modifier(Modifier::BOLD),
            ))),
            rect,
        );
    }
}

fn render_help_overlay(frame: &mut Frame<'_>, area: Rect) {
    let popup = centered_rect(76, 80, area);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled(
            "OFFCORD COMMANDS & SHORTCUTS",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  F12 / Ctrl+P      Toggle Phoenix Mode (System Monitor disguise)"),
        Line::from("  Alt+A / Ctrl+A    Toggle Anonymous Mode (hide your name from peers)"),
        Line::from("  @name             Mention a user (type @, ↑↓ to pick, Tab/Enter to insert)"),
        Line::from("  Tab / Shift+Tab   Switch conversation / channel"),
        Line::from("  PgUp / PgDn       Scroll message history"),
        Line::from("  F1                Toggle this help overlay"),
        Line::from("  F2                Toggle members/transfers panel"),
        Line::from("  F3                View/open received files (Drops)"),
        Line::from("  Ctrl+Q / Ctrl+C   Quit Offcord gracefully"),
        Line::from(""),
        Line::from("  /connect USER|IP  Request chat with user or connect to LAN IP"),
        Line::from("  /block USER       Block & disconnect a peer"),
        Line::from("  /disconnect USER  Disconnect active session"),
        Line::from("  /users            List known, online & discovered peers"),
        Line::from("  /msg USER TEXT    Send encrypted direct message"),
        Line::from("  /create ROOM [C]  Create a private room (prompts for secret code)"),
        Line::from("  /room CODE        Join a private room using its secret code"),
        Line::from("  /join [ROOM]      Join a room (asks for name & password if omitted)"),
        Line::from("  /clear            Clear local message history of this chat/room"),
        Line::from("  /invite USER      Invite a peer to the active room"),
        Line::from("  /kick USER        Remove member & rotate room key (host only)"),
        Line::from("  /leave            Leave the current room"),
        Line::from("  /deletechannel [ROOM]  Delete a channel you host (asks to confirm)"),
        Line::from("  /file PATH [PW]   Share a file (optional view password)"),
        Line::from("  /accept ID        Accept incoming file transfer"),
        Line::from("  /reject ID        Reject incoming file transfer"),
        Line::from("  /pause ID         Pause active file transfer"),
        Line::from("  /resume ID        Resume paused file transfer"),
        Line::from("  /cancel ID        Cancel file transfer"),
        Line::from("  /drops            Browse & view received file drops"),
        Line::from("  /view ID|NAME     Preview a received text file (asks password)"),
        Line::from("  /open ID|NAME     View received file or open it externally"),
        Line::from("  /edit ID TEXT     Edit your message (prefix ID shown in [brackets])"),
        Line::from("  /delete ID        Delete your message"),
        Line::from("  /react ID EMOJI   Add reaction to message"),
        Line::from("  /search TEXT      Search encrypted local message history"),
        Line::from("  /network          Show live LAN interfaces & traffic diagnostics"),
        Line::from("  /ping USER        Measure live peer RTT"),
        Line::from("  /me               Show your device identity & fingerprint"),
        Line::from("  /rename NAME      Change your username (must be unique)"),
        Line::from("  /about            Show Offcord about & developers"),
        Line::from("  /settings         Show current settings"),
        Line::from("  /update           Check PyPI/GitHub & auto-update Offcord"),
        Line::from("  /phoenix [THEME]  Enter Phoenix (monitor|file_manager|network|editor)"),
        Line::from("  /quit             Exit Offcord"),
        Line::from(""),
        Line::from(Span::styled(
            "Press Esc or F1 to close.",
            Style::default().fg(MUTED),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" HELP ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(ACCENT))
                    .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
            )
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_developers_overlay(frame: &mut Frame<'_>, area: Rect) {
    let popup = centered_rect(68, 52, area);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            "   ___  _____ _____ ____ ___  ____  ____  ",
            Style::default().fg(ACCENT),
        )),
        Line::from(Span::styled(
            "  / _ \\|  ___|  ___/ ___/ _ \\|  _ \\|  _ \\ ",
            Style::default().fg(ACCENT),
        )),
        Line::from(Span::styled(
            " | | | | |_  | |_ | |  | | | | |_) | | | |",
            Style::default().fg(ACCENT),
        )),
        Line::from(Span::styled(
            " | |_| |  _| |  _|| |__| |_| |  _ <| |_| |",
            Style::default().fg(ACCENT),
        )),
        Line::from(Span::styled(
            "  \\___/|_|   |_|   \\____\\___/|_| \\_\\____/ ",
            Style::default().fg(ACCENT),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Local-first encrypted chat for your LAN.",
            Style::default().fg(MUTED),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Developers",
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled("  lixdroid-404", Style::default().fg(GREEN)),
            Span::styled("   ", Style::default().fg(MUTED)),
            Span::styled(
                "https://github.com/lixdroid-404",
                Style::default().fg(ACCENT),
            ),
        ]),
        Line::from(vec![
            Span::styled("  primeXbunny ", Style::default().fg(GREEN)),
            Span::styled("   ", Style::default().fg(MUTED)),
            Span::styled(
                "https://github.com/primeXbunny",
                Style::default().fg(ACCENT),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "  No cloud. No accounts. Just peers.",
            Style::default().fg(MUTED),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "  Esc to close",
            Style::default().fg(MUTED),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::default()
                    .title(" About ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(ACCENT))
                    .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
            )
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn render_settings_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let popup = centered_rect(64, 60, area);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(Span::styled(
            "OFFCORD SETTINGS",
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!("Username:          {}", state.identity.username)),
        Line::from(format!("Device name:       {}", state.identity.device_name)),
        Line::from(format!(
            "Installation ID:   {}",
            state.identity.installation_id
        )),
        Line::from(format!(
            "Fingerprint:       {}",
            state.identity.short_fingerprint()
        )),
        Line::from(format!(
            "TCP Port:          {}",
            state.config.network.tcp_port
        )),
        Line::from(format!(
            "Discovery Port:    {}",
            state.config.network.discovery_port
        )),
        Line::from(format!(
            "TLS Required:      {}",
            state.config.security.require_tls
        )),
        Line::from(format!(
            "E2EE Enabled:      {}",
            state.config.security.require_e2ee
        )),
        Line::from(format!(
            "Encrypt at rest:   {}",
            state.config.storage.encrypt_at_rest
        )),
        Line::from(format!(
            "Download dir:      {}",
            state.config.transfer.download_dir.display()
        )),
        Line::from(format!(
            "Max file size:     {}",
            format_bytes(state.config.transfer.max_file_size_bytes)
        )),
        Line::from(format!(
            "Phoenix enabled:   {}",
            state.config.phoenix.enabled
        )),
        Line::from(format!(
            "Phoenix theme:     {}",
            state.phoenix.state.theme.as_str()
        )),
        Line::from(format!(
            "Phoenix key:       {} (fallback: {})",
            state.config.phoenix.activation_key, state.config.phoenix.fallback_key
        )),
        Line::from(format!(
            "Auto-update:       {} (every {}m)",
            state.config.update.auto_update, state.config.update.check_interval_mins
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Press Esc to close.",
            Style::default().fg(MUTED),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(" SETTINGS ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(ACCENT))
                .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
        ),
        popup,
    );
}

fn render_connect_request_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(req) = state.incoming_connect_requests.first() else {
        return;
    };

    let total = state.incoming_connect_requests.len();
    let card_w = 58u16.min(area.width.saturating_sub(4)).max(32);
    let card_h = if req.message.is_some() { 11u16 } else { 10u16 }
        .min(area.height.saturating_sub(2))
        .max(8);
    let card = Rect::new(
        area.x + area.width.saturating_sub(card_w) / 2,
        area.y + area.height.saturating_sub(card_h) / 2,
        card_w,
        card_h,
    );

    let title = if total > 1 {
        format!(" ● CONNECTION REQUEST (1/{total}) ")
    } else {
        " ● CONNECTION REQUEST ".to_string()
    };

    frame.render_widget(Clear, card);
    frame.render_widget(
        Block::default()
            .title(Span::styled(
                title,
                Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
            ))
            .title_alignment(ratatui::layout::Alignment::Center)
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(CYAN))
            .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
        card,
    );

    let inner = Rect::new(
        card.x + 2,
        card.y + 1,
        card.width.saturating_sub(4),
        card.height.saturating_sub(2),
    );
    if inner.height < 4 {
        return;
    }

    let mut lines = vec![
        Line::from(vec![
            Span::styled(
                format!("@{}", req.from_username),
                Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" wants to connect & chat", Style::default().fg(TEXT)),
        ]),
        Line::from(Span::styled(
            format!("Verified Ed25519 fp: {}", req.from_fingerprint),
            Style::default().fg(MUTED),
        )),
        Line::from(""),
    ];

    if let Some(msg) = &req.message {
        lines.push(Line::from(Span::styled(
            format!("\"{msg}\""),
            Style::default().fg(CYAN).add_modifier(Modifier::ITALIC),
        )));
        lines.push(Line::from(""));
    }

    lines.push(Line::from(vec![
        Span::styled(
            " [ Y / Enter ] Accept ",
            Style::default()
                .bg(GREEN)
                .fg(BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("     "),
        Span::styled(
            " [ N / Esc ] Decline ",
            Style::default().bg(RED).fg(BG).add_modifier(Modifier::BOLD),
        ),
    ]));

    frame.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(Wrap { trim: true }),
        inner,
    );
}

/// Password prompt shown before viewing/opening a protected file drop.
fn render_file_password(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some((drop, _)) = state.pending_open_drop.as_ref() else {
        return;
    };
    let popup = popup_rect(60, 9, area);
    frame.render_widget(Clear, popup);
    let value = if state.file_password_input.is_empty() {
        Span::styled("Enter password...", Style::default().fg(MUTED))
    } else {
        Span::styled(
            "•".repeat(state.file_password_input.chars().count()),
            Style::default().fg(TEXT),
        )
    };
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("Unlock {}", truncate_chars(&drop.file_name, 44)),
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        )),
        Line::from(vec![Span::styled("* ", Style::default().fg(AMBER)), value]),
        Line::from(""),
        Line::from(Span::styled(
            "This file was shared with a password.",
            Style::default().fg(MUTED),
        )),
        Line::from(Span::styled(
            " [Enter] Unlock    [Esc] Cancel ",
            Style::default().fg(AMBER),
        )),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(
                Block::default()
                    .title(Span::styled(
                        " FILE PASSWORD ",
                        Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
                    ))
                    .title_alignment(ratatui::layout::Alignment::Center)
                    .borders(Borders::ALL)
                    .border_type(ratatui::widgets::BorderType::Rounded)
                    .border_style(Style::default().fg(AMBER))
                    .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
            ),
        popup,
    );
}

/// Confirmation dialog shown before a host deletes a channel.
fn render_delete_confirm(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(rid) = state.pending_delete_room else {
        return;
    };
    let name = state
        .rooms
        .get_room(rid)
        .map(|r| r.name.clone())
        .unwrap_or_else(|| "channel".to_string());
    let popup = popup_rect(58, 9, area);
    frame.render_widget(Clear, popup);
    let lines = vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("Delete channel #{name}?"),
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Its members will be disconnected. This cannot be undone.",
            Style::default().fg(MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " [ Y / Enter ] Delete ",
                Style::default().bg(RED).fg(BG).add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(" [ N / Esc ] Cancel ", Style::default().bg(BORDER).fg(TEXT)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(lines)
            .alignment(ratatui::layout::Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(
                Block::default()
                    .title(Span::styled(
                        " DELETE CHANNEL ",
                        Style::default().fg(RED).add_modifier(Modifier::BOLD),
                    ))
                    .title_alignment(ratatui::layout::Alignment::Center)
                    .borders(Borders::ALL)
                    .border_type(ratatui::widgets::BorderType::Rounded)
                    .border_style(Style::default().fg(RED))
                    .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
            ),
        popup,
    );
}

fn popup_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width.saturating_sub(4)).max(20);
    let h = height.min(area.height.saturating_sub(2)).max(6);
    Rect::new(
        area.x + area.width.saturating_sub(w) / 2,
        area.y + area.height.saturating_sub(h) / 2,
        w,
        h,
    )
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    }
}

/// Small centered dialog for creating or joining a room (name, then masked code).
/// Rendered above the workspace so the message composer stays untouched.
fn render_room_prompt_popup(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let (title, border, lines) = if state.pending_join_name {
        let value = if state.input.is_empty() {
            Line::from(vec![
                Span::styled("# ", Style::default().fg(GREEN)),
                Span::styled("e.g. linux", Style::default().fg(MUTED)),
            ])
        } else {
            Line::from(vec![
                Span::styled("# ", Style::default().fg(GREEN)),
                Span::styled(&state.input, Style::default().fg(TEXT)),
            ])
        };
        (
            " JOIN ROOM ",
            GREEN,
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    "Room name to join:",
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                )),
                value,
                Line::from(""),
                Line::from(Span::styled(
                    "Next you'll enter the room password / secret code.",
                    Style::default().fg(MUTED),
                )),
                Line::from(Span::styled(
                    " [Enter] Continue    [Esc] Cancel ",
                    Style::default().fg(GREEN),
                )),
            ],
        )
    } else if let Some(ref room_name) = state.pending_room_join {
        let value = if state.input.is_empty() {
            Line::from(vec![
                Span::styled("* ", Style::default().fg(AMBER)),
                Span::styled(
                    "Enter password (or Enter to skip)...",
                    Style::default().fg(MUTED),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled("* ", Style::default().fg(AMBER)),
                Span::styled(
                    "•".repeat(state.input.chars().count()),
                    Style::default().fg(TEXT),
                ),
            ])
        };
        (
            " JOIN ROOM ",
            AMBER,
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("Password / secret code for #{room_name}:"),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                )),
                value,
                Line::from(""),
                Line::from(Span::styled(
                    "Leave empty and press Enter to request joining without a password.",
                    Style::default().fg(MUTED),
                )),
                Line::from(Span::styled(
                    " [Enter] Join room    [Esc] Cancel ",
                    Style::default().fg(AMBER),
                )),
            ],
        )
    } else if let Some(ref room_name) = state.pending_room_create {
        let value = if state.input.is_empty() {
            Line::from(vec![
                Span::styled("* ", Style::default().fg(AMBER)),
                Span::styled("Enter secret code...", Style::default().fg(MUTED)),
            ])
        } else {
            Line::from(vec![
                Span::styled("* ", Style::default().fg(AMBER)),
                Span::styled(
                    "•".repeat(state.input.chars().count()),
                    Style::default().fg(TEXT),
                ),
            ])
        };
        (
            " CREATE PRIVATE ROOM ",
            AMBER,
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("Secret code for #{room_name}:"),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                )),
                value,
                Line::from(""),
                Line::from(Span::styled(
                    "Share this code so peers can join with /room <code>",
                    Style::default().fg(MUTED),
                )),
                Line::from(Span::styled(
                    " [Enter] Create room    [Esc] Cancel ",
                    Style::default().fg(CYAN),
                )),
            ],
        )
    } else {
        let value = if state.input.is_empty() {
            Line::from(vec![
                Span::styled("# ", Style::default().fg(CYAN)),
                Span::styled("e.g. linux", Style::default().fg(MUTED)),
            ])
        } else {
            Line::from(vec![
                Span::styled("# ", Style::default().fg(CYAN)),
                Span::styled(&state.input, Style::default().fg(TEXT)),
            ])
        };
        (
            " CREATE PRIVATE ROOM ",
            CYAN,
            vec![
                Line::from(""),
                Line::from(Span::styled(
                    "Room name:",
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                )),
                value,
                Line::from(""),
                Line::from(Span::styled(
                    "Next you'll set a secret code for members to join.",
                    Style::default().fg(MUTED),
                )),
                Line::from(Span::styled(
                    " [Enter] Continue    [Esc] Cancel ",
                    Style::default().fg(CYAN),
                )),
            ],
        )
    };
    let popup = popup_rect(56, 10, area);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(Span::styled(
                    title,
                    Style::default().fg(border).add_modifier(Modifier::BOLD),
                ))
                .title_alignment(ratatui::layout::Alignment::Center)
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Rounded)
                .border_style(Style::default().fg(border))
                .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
        ),
        popup,
    );
    let inner = Rect::new(
        popup.x + 1,
        popup.y + 1,
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    );
    let cursor_chars = state.input[..state.cursor_pos].chars().count() as u16;
    let max_x = inner.x + inner.width.saturating_sub(1);
    frame.set_cursor_position(((inner.x + 2 + cursor_chars).min(max_x), inner.y + 2));
}

/// Browse completed verified Drops and view/open received files.
fn render_drops_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let drops = state.completed_drops();
    let popup = popup_rect(78, 16, area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = Vec::new();
    if drops.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "No completed drops yet.",
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(Span::styled(
            "Send a file with /file <PATH> from the other peer; verified drops appear here.",
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(""));
    } else {
        let max_show = 5usize;
        let start = state
            .drops_selected
            .saturating_sub(max_show - 1)
            .min(drops.len().saturating_sub(max_show));
        lines.push(Line::from(Span::styled(
            "Received files (newest first):",
            Style::default().fg(MUTED),
        )));
        for (i, d) in drops.iter().skip(start).take(max_show).enumerate() {
            let idx = start + i;
            let selected = idx == state.drops_selected;
            let short = &d.transfer_id.to_string()[..6];
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" {} ", if selected { ">" } else { " " }),
                    Style::default()
                        .fg(if selected { CYAN } else { MUTED })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("[{short}] "), Style::default().fg(CYAN)),
                Span::styled(
                    if d.password_hash.is_some() {
                        "[pw] "
                    } else {
                        ""
                    },
                    Style::default().fg(AMBER).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_chars(&d.file_name, 40),
                    Style::default()
                        .fg(if selected { TEXT } else { MUTED })
                        .add_modifier(if selected {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    format!(" ({})", format_bytes(d.file_size)),
                    Style::default().fg(MUTED),
                ),
            ]));
        }
        if let Some(d) = drops.get(state.drops_selected) {
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled("Path: ", Style::default().fg(MUTED)),
                Span::styled(
                    d.file_path.display().to_string(),
                    Style::default().fg(GREEN),
                ),
            ]));
            lines.push(Line::from(vec![
                Span::styled("SHA-256: ", Style::default().fg(MUTED)),
                Span::styled(
                    format!("{}…", &d.sha256[..d.sha256.len().min(20)]),
                    Style::default().fg(MUTED),
                ),
            ]));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        " [↑/↓] Select   [V/Enter] View text   [O] Open in app   [Esc] Close ",
        Style::default().fg(CYAN),
    )));

    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(
            Block::default()
                .title(Span::styled(
                    " COMPLETED DROPS ",
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                ))
                .title_alignment(ratatui::layout::Alignment::Center)
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Rounded)
                .border_style(Style::default().fg(CYAN))
                .style(Style::default().bg(SIDEBAR_BG).fg(TEXT)),
        ),
        popup,
    );
}

/// In-terminal scrollable text view of a received file.
fn render_file_text_overlay(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(ref preview) = state.file_preview else {
        return;
    };
    let popup = popup_rect(84, 24, area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .title(Span::styled(
            format!(" VIEW: {} ", truncate_chars(&preview.title, 56)),
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        ))
        .title_alignment(ratatui::layout::Alignment::Center)
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(GREEN))
        .style(Style::default().bg(SIDEBAR_BG).fg(TEXT));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    if inner.height == 0 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);
    let text_lines: Vec<Line> = preview
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            Line::from(vec![
                Span::styled(format!("{:>4} │ ", i + 1), Style::default().fg(MUTED)),
                Span::styled(l.clone(), Style::default().fg(TEXT)),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(text_lines)
            .scroll((preview.scroll, 0))
            .wrap(Wrap { trim: false }),
        chunks[0],
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                truncate_chars(&preview.path.display().to_string(), 46),
                Style::default().fg(MUTED),
            ),
            Span::styled(
                " [↑/↓/PgUp/PgDn] Scroll  [O] Open app  [Esc] Back ",
                Style::default().fg(CYAN),
            ),
        ])),
        chunks[1],
    );
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}
