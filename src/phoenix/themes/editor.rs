use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};

use crate::phoenix::metrics::SystemMetricsSnapshot;

pub fn render(frame: &mut Frame<'_>, m: &SystemMetricsSnapshot) {
    let area = frame.area();
    let bg = Color::Rgb(16, 16, 18);
    let fg = Color::Rgb(210, 210, 210);
    let gutter = Color::Rgb(95, 95, 110);
    let bar = Color::Rgb(34, 34, 42);

    frame.render_widget(Block::default().style(Style::default().bg(bg).fg(fg)), area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(area);

    let sample = [
        "# System maintenance checklist",
        "",
        "1. Verify kernel release and disk headroom.",
        "2. Check interface counters after DHCP renewal.",
        "3. Confirm local backup integrity on removable media.",
        "4. Review journal entries for service restarts.",
        "",
        "~",
        "~",
    ];
    let lines: Vec<Line> = sample
        .iter()
        .enumerate()
        .map(|(i, text)| {
            if *text == "~" {
                Line::from(Span::styled("~", Style::default().fg(gutter)))
            } else {
                Line::from(vec![
                    Span::styled(format!("{:>3} ", i + 1), Style::default().fg(gutter)),
                    Span::styled(*text, Style::default().fg(fg)),
                ])
            }
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), layout[0]);

    let status = Line::from(vec![
        Span::styled(
            " NORMAL ",
            Style::default().bg(Color::Rgb(110, 140, 110)).fg(bg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("  notes.txt [RO]  {}  utf-8  unix  F10: view  F12: toggle", m.hostname),
            Style::default().fg(fg),
        ),
    ]);
    frame.render_widget(Paragraph::new(status).style(Style::default().bg(bar)), layout[1]);
}
