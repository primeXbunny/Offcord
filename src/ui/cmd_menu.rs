use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Frame,
};

const BG: Color = Color::Rgb(16, 18, 24);
const POPUP_BG: Color = Color::Rgb(20, 24, 36);
const ACCENT: Color = Color::Rgb(108, 132, 255);
const CYAN: Color = Color::Rgb(56, 189, 248);
const GREEN: Color = Color::Rgb(74, 222, 128);
const TEXT: Color = Color::Rgb(226, 232, 240);
const MUTED: Color = Color::Rgb(130, 142, 162);

pub const MAX_VISIBLE_CMDS: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct SlashCmd {
    pub name: &'static str,
    pub usage: &'static str,
    pub desc: &'static str,
    pub takes_args: bool,
}

pub const SLASH_COMMANDS: &[SlashCmd] = &[
    SlashCmd {
        name: "/connect",
        usage: "/connect <USER|IP> [MSG]",
        desc: "Request chat or connect to LAN IP",
        takes_args: true,
    },
    SlashCmd {
        name: "/create",
        usage: "/create <ROOM> [CODE]",
        desc: "Create a private secret-code room",
        takes_args: true,
    },
    SlashCmd {
        name: "/room",
        usage: "/room <CODE>",
        desc: "Join private room using secret code",
        takes_args: true,
    },
    SlashCmd {
        name: "/join",
        usage: "/join [ROOM] [CODE]",
        desc: "Join a room (prompts for name & password)",
        takes_args: true,
    },
    SlashCmd {
        name: "/invite",
        usage: "/invite <USER>",
        desc: "Invite a peer to the active room",
        takes_args: true,
    },
    SlashCmd {
        name: "/kick",
        usage: "/kick <USER>",
        desc: "Remove member & rotate key (host)",
        takes_args: true,
    },
    SlashCmd {
        name: "/leave",
        usage: "/leave",
        desc: "Leave the current room",
        takes_args: false,
    },
    SlashCmd {
        name: "/deletechannel",
        usage: "/deletechannel [ROOM]",
        desc: "Delete a channel you host (confirmed)",
        takes_args: true,
    },
    SlashCmd {
        name: "/msg",
        usage: "/msg <USER> <TEXT>",
        desc: "Send an encrypted direct message",
        takes_args: true,
    },
    SlashCmd {
        name: "/rename",
        usage: "/rename <NAME>",
        desc: "Change your username (must be unique)",
        takes_args: true,
    },
    SlashCmd {
        name: "/file",
        usage: "/file <PATH> [PW]",
        desc: "Share a file (optional view password)",
        takes_args: true,
    },
    SlashCmd {
        name: "/accept",
        usage: "/accept <ID>",
        desc: "Accept incoming file transfer",
        takes_args: true,
    },
    SlashCmd {
        name: "/reject",
        usage: "/reject <ID>",
        desc: "Reject incoming file transfer",
        takes_args: true,
    },
    SlashCmd {
        name: "/pause",
        usage: "/pause <ID>",
        desc: "Pause active file transfer",
        takes_args: true,
    },
    SlashCmd {
        name: "/resume",
        usage: "/resume <ID>",
        desc: "Resume paused file transfer",
        takes_args: true,
    },
    SlashCmd {
        name: "/cancel",
        usage: "/cancel <ID>",
        desc: "Cancel file transfer",
        takes_args: true,
    },
    SlashCmd {
        name: "/clear",
        usage: "/clear",
        desc: "Clear local history of this chat/room",
        takes_args: false,
    },
    SlashCmd {
        name: "/drops",
        usage: "/drops",
        desc: "Browse/view completed file drops",
        takes_args: false,
    },
    SlashCmd {
        name: "/view",
        usage: "/view <ID|NAME>",
        desc: "View a received file in the terminal",
        takes_args: true,
    },
    SlashCmd {
        name: "/open",
        usage: "/open <ID|NAME>",
        desc: "View/open a received file (asks password)",
        takes_args: true,
    },
    SlashCmd {
        name: "/edit",
        usage: "/edit <ID> <TEXT>",
        desc: "Edit your message",
        takes_args: true,
    },
    SlashCmd {
        name: "/delete",
        usage: "/delete <ID>",
        desc: "Delete your message",
        takes_args: true,
    },
    SlashCmd {
        name: "/reply",
        usage: "/reply <ID> <TEXT>",
        desc: "Reply to a message",
        takes_args: true,
    },
    SlashCmd {
        name: "/react",
        usage: "/react <ID> <EMOJI>",
        desc: "Add reaction emoji to a message",
        takes_args: true,
    },
    SlashCmd {
        name: "/search",
        usage: "/search <TEXT>",
        desc: "Search local encrypted history",
        takes_args: true,
    },
    SlashCmd {
        name: "/users",
        usage: "/users",
        desc: "List online, saved & discovered peers",
        takes_args: false,
    },
    SlashCmd {
        name: "/network",
        usage: "/network",
        desc: "Show live LAN interfaces & stats",
        takes_args: false,
    },
    SlashCmd {
        name: "/ping",
        usage: "/ping <USER>",
        desc: "Measure peer round-trip latency",
        takes_args: true,
    },
    SlashCmd {
        name: "/block",
        usage: "/block <USER>",
        desc: "Block & disconnect a peer",
        takes_args: true,
    },
    SlashCmd {
        name: "/disconnect",
        usage: "/disconnect <USER>",
        desc: "Disconnect active session",
        takes_args: true,
    },
    SlashCmd {
        name: "/me",
        usage: "/me",
        desc: "Show your device ID & fingerprint",
        takes_args: false,
    },
    SlashCmd {
        name: "/about",
        usage: "/about",
        desc: "Show Offcord about & developers",
        takes_args: false,
    },
    SlashCmd {
        name: "/settings",
        usage: "/settings",
        desc: "Show current Offcord settings",
        takes_args: false,
    },
    SlashCmd {
        name: "/update",
        usage: "/update",
        desc: "Check PyPI/GitHub & auto-update",
        takes_args: false,
    },
    SlashCmd {
        name: "/phoenix",
        usage: "/phoenix [THEME]",
        desc: "Enter Phoenix Mode decoy screen",
        takes_args: false,
    },
    SlashCmd {
        name: "/help",
        usage: "/help",
        desc: "Open commands & shortcuts help",
        takes_args: false,
    },
    SlashCmd {
        name: "/quit",
        usage: "/quit",
        desc: "Exit Offcord gracefully",
        takes_args: false,
    },
];

/// Returns matching commands when the composer holds a slash command prefix with no spaces yet.
pub fn matching_commands(input: &str) -> Vec<&'static SlashCmd> {
    if !input.starts_with('/') || input.contains(' ') {
        return Vec::new();
    }
    let prefix = input.to_lowercase();
    SLASH_COMMANDS
        .iter()
        .filter(|c| c.name.starts_with(&prefix))
        .collect()
}

/// Computes the popup rectangle and visible window `(start, end)` anchored above `composer_rect`.
pub fn popup_layout(
    composer_rect: Rect,
    total_matches: usize,
    selected: usize,
) -> Option<(Rect, usize, usize)> {
    if total_matches == 0 || composer_rect.width < 20 || composer_rect.y < 3 {
        return None;
    }
    let visible = total_matches
        .min(MAX_VISIBLE_CMDS)
        .min((composer_rect.y.saturating_sub(2)) as usize);
    if visible == 0 {
        return None;
    }
    let sel = selected.min(total_matches - 1);
    let start = if sel >= visible {
        (sel + 1 - visible).min(total_matches - visible)
    } else {
        0
    };
    let end = (start + visible).min(total_matches);
    let h = visible as u16 + 2;
    let w = composer_rect.width.min(72).max(28);
    let rect = Rect::new(composer_rect.x, composer_rect.y.saturating_sub(h), w, h);
    Some((rect, start, end))
}

/// Renders the floating `/` command autocomplete popup right above the composer.
pub fn render_cmd_menu(
    frame: &mut Frame<'_>,
    composer_rect: Rect,
    matches: &[&SlashCmd],
    selected: usize,
) {
    let Some((rect, start, end)) = popup_layout(composer_rect, matches.len(), selected) else {
        return;
    };
    let sel = selected.min(matches.len().saturating_sub(1));

    let title = format!(" COMMANDS ({}/{}) • ↑↓ Tab Enter ", sel + 1, matches.len());
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(CYAN))
        .style(Style::default().bg(POPUP_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let usage_w = 24usize.min((inner.width as usize).saturating_sub(6));
    let mut lines = Vec::with_capacity(end - start);
    for (idx, cmd) in matches.iter().enumerate().take(end).skip(start) {
        let is_sel = idx == sel;
        let padded_usage = format!("{:<width$}", cmd.usage, width = usage_w);
        if is_sel {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("▸ {padded_usage} "),
                    Style::default()
                        .bg(ACCENT)
                        .fg(BG)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(cmd.desc, Style::default().bg(ACCENT).fg(BG)),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {padded_usage} "),
                    Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
                ),
                Span::styled(cmd.desc, Style::default().fg(MUTED)),
            ]));
        }
    }
    // Fill remaining row background on selected item nicely via Paragraph default style.
    let _ = TEXT;
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Renders the floating `@` mention autocomplete popup right above the composer.
pub fn render_mention_menu(
    frame: &mut Frame<'_>,
    composer_rect: Rect,
    matches: &[String],
    selected: usize,
) {
    let Some((rect, start, end)) = popup_layout(composer_rect, matches.len(), selected) else {
        return;
    };
    let sel = selected.min(matches.len().saturating_sub(1));

    let title = format!(" MENTION ({}/{}) • ↑↓ Tab Enter ", sel + 1, matches.len());
    frame.render_widget(Clear, rect);
    let block = Block::default()
        .title(Span::styled(
            title,
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(GREEN))
        .style(Style::default().bg(POPUP_BG));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);

    let mut lines = Vec::with_capacity(end - start);
    for (idx, name) in matches.iter().enumerate().take(end).skip(start) {
        let is_sel = idx == sel;
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} @{name} ", if is_sel { "▸" } else { " " }),
                if is_sel {
                    Style::default()
                        .bg(GREEN)
                        .fg(BG)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT)
                },
            ),
            Span::styled(
                if is_sel { "Tab/Enter to insert " } else { "" },
                Style::default().fg(MUTED),
            ),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_slash_commands_by_prefix_and_closes_on_space() {
        let all = matching_commands("/");
        assert_eq!(all.len(), SLASH_COMMANDS.len());

        let c_cmds: Vec<&str> = matching_commands("/c").iter().map(|c| c.name).collect();
        assert_eq!(c_cmds, vec!["/connect", "/create", "/cancel", "/clear"]);

        assert!(matching_commands("/update")
            .iter()
            .any(|c| c.name == "/update"));
        assert!(matching_commands("/msg alice ").is_empty());
        assert!(matching_commands("hello").is_empty());
    }
}
