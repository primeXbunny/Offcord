use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Sparkline, Table},
    Frame,
};

use crate::network::diagnostics::format_bytes;
use crate::phoenix::metrics::{format_uptime, SystemMetricsSnapshot};

const BG: Color = Color::Rgb(10, 14, 12);
const PANEL_BG: Color = Color::Rgb(13, 18, 16);
const GREEN: Color = Color::Rgb(74, 222, 128);
const CYAN: Color = Color::Rgb(56, 189, 248);
const AMBER: Color = Color::Rgb(251, 191, 36);
const TEXT: Color = Color::Rgb(210, 218, 214);
const MUTED: Color = Color::Rgb(110, 128, 120);
const BORDER: Color = Color::Rgb(36, 56, 48);

pub fn render(frame: &mut Frame<'_>, m: &SystemMetricsSnapshot) {
    let area = frame.area();
    let root_block = Block::default().style(Style::default().bg(BG).fg(TEXT));
    frame.render_widget(root_block, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(7),
            Constraint::Min(8),
            Constraint::Length(6),
            Constraint::Length(1),
        ])
        .split(area);

    // Top bar (strictly neutral system metrics header).
    let clock = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    let header = Line::from(vec![
        Span::styled(" SYSMON ", Style::default().bg(GREEN).fg(BG).add_modifier(Modifier::BOLD)),
        Span::styled(format!("  {}  ", m.hostname), Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("load: {:.2} {:.2} {:.2}  up: {}  ", m.load_avg[0], m.load_avg[1], m.load_avg[2], format_uptime(m.uptime_secs)),
            Style::default().fg(MUTED),
        ),
        Span::styled(clock.to_string(), Style::default().fg(CYAN)),
    ]);
    frame.render_widget(Paragraph::new(header).style(Style::default().bg(PANEL_BG)), rows[0]);

    // Row 1: CPU & MEMORY
    let top_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    let cpu_block = Block::default()
        .title(Span::styled(
            format!(" CPU ({} cores) ", m.core_count),
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(PANEL_BG));
    let cpu_inner = cpu_block.inner(top_cols[0]);
    frame.render_widget(cpu_block, top_cols[0]);

    let cpu_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(1)])
        .split(cpu_inner);
    let cpu_color = if m.cpu_percent > 85.0 { AMBER } else { GREEN };
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(cpu_color).bg(BG))
            .ratio((m.cpu_percent / 100.0).clamp(0.0, 1.0))
            .label(format!("{:.1}%", m.cpu_percent)),
        cpu_split[0],
    );
    if !m.cpu_history.is_empty() {
        frame.render_widget(
            Sparkline::default()
                .data(&m.cpu_history)
                .max(100)
                .style(Style::default().fg(GREEN)),
            cpu_split[1],
        );
    }

    let mem_block = Block::default()
        .title(Span::styled(
            " MEMORY ",
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ))
        .borders(Borders::ALL)
        .border_style(Style::default().fg(BORDER))
        .style(Style::default().bg(PANEL_BG));
    let mem_inner = mem_block.inner(top_cols[1]);
    frame.render_widget(mem_block, top_cols[1]);

    let mem_used_kb = m.mem_total_kb.saturating_sub(m.mem_available_kb);
    let mem_ratio = if m.mem_total_kb > 0 {
        mem_used_kb as f64 / m.mem_total_kb as f64
    } else {
        0.0
    };
    let swap_used_kb = m.swap_total_kb.saturating_sub(m.swap_free_kb);
    let swap_ratio = if m.swap_total_kb > 0 {
        swap_used_kb as f64 / m.swap_total_kb as f64
    } else {
        0.0
    };
    let mem_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(mem_inner);
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(if mem_ratio > 0.85 { AMBER } else { CYAN }).bg(BG))
            .ratio(mem_ratio.clamp(0.0, 1.0))
            .label(format!(
                "RAM {} / {}",
                format_bytes(mem_used_kb * 1024),
                format_bytes(m.mem_total_kb * 1024)
            )),
        mem_split[0],
    );
    frame.render_widget(
        Gauge::default()
            .gauge_style(Style::default().fg(MUTED).bg(BG))
            .ratio(swap_ratio.clamp(0.0, 1.0))
            .label(format!(
                "SWAP {} / {}",
                format_bytes(swap_used_kb * 1024),
                format_bytes(m.swap_total_kb * 1024)
            )),
        mem_split[2],
    );

    // Row 2: NETWORK & STORAGE
    let mid_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(60), Constraint::Percentage(40)])
        .split(rows[2]);

    let net_rows: Vec<Row> = m
        .interfaces
        .iter()
        .take(8)
        .map(|i| {
            Row::new(vec![
                Cell::from(i.name.clone()).style(Style::default().fg(CYAN)),
                Cell::from(format_bytes(i.rx_bytes)),
                Cell::from(format_bytes(i.tx_bytes)),
                Cell::from(format!("{}/s", format_bytes(i.rx_rate_bps as u64))).style(Style::default().fg(GREEN)),
                Cell::from(format!("{}/s", format_bytes(i.tx_rate_bps as u64))).style(Style::default().fg(AMBER)),
            ])
        })
        .collect();
    let net_table = Table::new(
        net_rows,
        [
            Constraint::Length(12),
            Constraint::Length(11),
            Constraint::Length(11),
            Constraint::Length(12),
            Constraint::Length(12),
        ],
    )
    .header(
        Row::new(vec!["IFACE", "RX TOTAL", "TX TOTAL", "RX RATE", "TX RATE"])
            .style(Style::default().fg(MUTED).add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .title(Span::styled(" NETWORK ", Style::default().fg(GREEN).add_modifier(Modifier::BOLD)))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(BORDER))
            .style(Style::default().bg(PANEL_BG)),
    );
    frame.render_widget(net_table, mid_cols[0]);

    let disk_lines: Vec<Line> = m
        .disks
        .iter()
        .map(|d| {
            let used = d.total_bytes.saturating_sub(d.available_bytes);
            let pct = if d.total_bytes > 0 {
                used as f64 / d.total_bytes as f64 * 100.0
            } else {
                0.0
            };
            let color = if pct > 85.0 { AMBER } else { GREEN };
            Line::from(vec![
                Span::styled(format!("{:<8}", d.mount), Style::default().fg(CYAN)),
                Span::styled(format!("{:.1}% ", pct), Style::default().fg(color)),
                Span::styled(
                    format!("{} / {}", format_bytes(used), format_bytes(d.total_bytes)),
                    Style::default().fg(TEXT),
                ),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(disk_lines).block(
            Block::default()
                .title(Span::styled(" STORAGE ", Style::default().fg(GREEN).add_modifier(Modifier::BOLD)))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        ),
        mid_cols[1],
    );

    // Row 3: SYSTEM INFORMATION & LOCAL SERVICES
    let bot_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(rows[3]);

    let sys_lines = vec![
        Line::from(vec![
            Span::styled("OS:     ", Style::default().fg(MUTED)),
            Span::styled(&m.os_pretty, Style::default().fg(TEXT)),
        ]),
        Line::from(vec![
            Span::styled("Kernel: ", Style::default().fg(MUTED)),
            Span::styled(&m.kernel, Style::default().fg(TEXT)),
        ]),
        Line::from(vec![
            Span::styled("Arch:   ", Style::default().fg(MUTED)),
            Span::styled(&m.arch, Style::default().fg(TEXT)),
        ]),
    ];
    frame.render_widget(
        Paragraph::new(sys_lines).block(
            Block::default()
                .title(Span::styled(" SYSTEM INFORMATION ", Style::default().fg(CYAN).add_modifier(Modifier::BOLD)))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        ),
        bot_cols[0],
    );

    let svc_lines: Vec<Line> = m
        .services
        .iter()
        .map(|(name, status)| {
            let color = if status == "active" { GREEN } else { MUTED };
            Line::from(vec![
                Span::styled(format!("{:<20}", name), Style::default().fg(TEXT)),
                Span::styled(status, Style::default().fg(color)),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(svc_lines).block(
            Block::default()
                .title(Span::styled(" LOCAL SERVICES ", Style::default().fg(GREEN).add_modifier(Modifier::BOLD)))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        ),
        bot_cols[1],
    );

    // Status bar (strictly neutral).
    let footer = Line::from(vec![
        Span::styled(" STATUS: nominal ", Style::default().fg(GREEN)),
        Span::styled("| ", Style::default().fg(BORDER)),
        Span::styled("MODE: live telemetry ", Style::default().fg(MUTED)),
        Span::styled("| ", Style::default().fg(BORDER)),
        Span::styled("F10: view  F12: toggle ", Style::default().fg(MUTED)),
    ]);
    frame.render_widget(Paragraph::new(footer).style(Style::default().bg(PANEL_BG)), rows[4]);
}
