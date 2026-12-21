use std::fs;

use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Paragraph, Row, Table},
    Frame,
};

use crate::network::diagnostics::format_bytes;
use crate::phoenix::metrics::SystemMetricsSnapshot;

pub fn render(frame: &mut Frame<'_>, m: &SystemMetricsSnapshot) {
    let area = frame.area();
    let bg = Color::Rgb(12, 14, 18);
    let fg = Color::Rgb(210, 214, 222);
    let accent = Color::Rgb(96, 165, 250);
    let muted = Color::Rgb(120, 130, 148);

    frame.render_widget(Block::default().style(Style::default().bg(bg).fg(fg)), area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .split(area);

    // Use a neutral directory (prefer /var/log or /etc) rather than the app's working directory
    // so Phoenix File Manager never inadvertently displays the repository folder name.
    let dir_path = std::path::PathBuf::from("/var/log");
    let dir_path = if dir_path.is_dir() {
        dir_path
    } else {
        std::path::PathBuf::from("/")
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" FM ", Style::default().bg(accent).fg(bg).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  {}  ({})", dir_path.display(), m.hostname), Style::default().fg(fg)),
        ])),
        layout[0],
    );

    let mut rows = Vec::new();
    if let Ok(rd) = fs::read_dir(&dir_path) {
        let mut entries: Vec<_> = rd.flatten().take(40).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().to_string();
            let meta = entry.metadata().ok();
            let is_dir = meta.as_ref().map(|x| x.is_dir()).unwrap_or(false);
            let size = meta
                .as_ref()
                .map(|x| if is_dir { "<DIR>".to_string() } else { format_bytes(x.len()) })
                .unwrap_or_else(|| "-".to_string());
            let kind = if is_dir { "dir" } else { "file" };
            rows.push(Row::new(vec![
                Cell::from(kind).style(Style::default().fg(muted)),
                Cell::from(size).style(Style::default().fg(fg)),
                Cell::from(name).style(Style::default().fg(if is_dir { accent } else { fg })),
            ]));
        }
    }

    let table = Table::new(
        rows,
        [Constraint::Length(6), Constraint::Length(12), Constraint::Min(10)],
    )
    .header(Row::new(vec!["TYPE", "SIZE", "NAME"]).style(Style::default().fg(muted).add_modifier(Modifier::BOLD)))
    .block(Block::default().borders(Borders::ALL).title(" DIRECTORY ").border_style(Style::default().fg(muted)));
    frame.render_widget(table, layout[1]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            " read-only view | F10: view | F12: toggle",
            Style::default().fg(muted),
        )),
        layout[2],
    );
}
