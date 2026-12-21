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
    let bg = Color::Rgb(8, 12, 16);
    let cyan = Color::Rgb(56, 189, 248);
    let green = Color::Rgb(74, 222, 128);
    let muted = Color::Rgb(115, 130, 145);

    frame.render_widget(Block::default().style(Style::default().bg(bg)), area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(4),
            Constraint::Length(1),
        ])
        .split(area);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" NETSTAT ", Style::default().bg(cyan).fg(bg).add_modifier(Modifier::BOLD)),
            Span::styled(format!("  host={}  kernel={}", m.hostname, m.kernel), Style::default().fg(muted)),
        ])),
        layout[0],
    );

    let rows: Vec<Row> = m
        .interfaces
        .iter()
        .map(|i| {
            Row::new(vec![
                Cell::from(i.name.clone()).style(Style::default().fg(cyan)),
                Cell::from(i.rx_packets.to_string()),
                Cell::from(i.tx_packets.to_string()),
                Cell::from(format_bytes(i.rx_bytes)).style(Style::default().fg(green)),
                Cell::from(format_bytes(i.tx_bytes)).style(Style::default().fg(Color::Rgb(251, 191, 36))),
                Cell::from(format!("{}/s", format_bytes(i.rx_rate_bps as u64))),
                Cell::from(format!("{}/s", format_bytes(i.tx_rate_bps as u64))),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(12),
            Constraint::Length(13),
            Constraint::Length(13),
        ],
    )
    .header(
        Row::new(vec!["INTERFACE", "RX PKTS", "TX PKTS", "RX BYTES", "TX BYTES", "RX/s", "TX/s"])
            .style(Style::default().fg(muted).add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .title(" INTERFACE COUNTERS (/proc/net/dev) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(muted)),
    );
    frame.render_widget(table, layout[1]);

    frame.render_widget(
        Paragraph::new(Span::styled(
            " source: /proc/net/dev | F10: view | F12: toggle",
            Style::default().fg(muted),
        )),
        layout[2],
    );
}
