use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};

use crate::phoenix::metrics::{format_uptime, SystemMetricsSnapshot};
use crate::phoenix::state::PhoenixTerminal;

const BG: Color = Color::Rgb(10, 12, 14);
const PANEL_BG: Color = Color::Rgb(14, 17, 20);
const GREEN: Color = Color::Rgb(120, 220, 120);
const AMBER: Color = Color::Rgb(245, 196, 94);
const TEXT: Color = Color::Rgb(220, 224, 228);
const MUTED: Color = Color::Rgb(130, 140, 150);
const BORDER: Color = Color::Rgb(55, 65, 75);

pub fn render(frame: &mut Frame<'_>, m: &SystemMetricsSnapshot, term: &PhoenixTerminal) {
    let area = frame.area();
    frame.render_widget(
        Block::default().style(Style::default().bg(BG).fg(TEXT)),
        area,
    );

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(6)])
        .split(area);

    let clock = chrono::Local::now().format("%H:%M:%S");
    let header = Line::from(vec![
        Span::styled(
            " apt ",
            Style::default()
                .bg(GREEN)
                .fg(BG)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "  terminal  ",
            Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{}  ", m.hostname), Style::default().fg(MUTED)),
        Span::styled(
            format!("up {}  ", format_uptime(m.uptime_secs)),
            Style::default().fg(MUTED),
        ),
        Span::styled(clock.to_string(), Style::default().fg(AMBER)),
    ]);
    frame.render_widget(
        Paragraph::new(header).style(Style::default().bg(PANEL_BG)),
        rows[0],
    );

    let mut lines: Vec<Line> = term
        .lines
        .iter()
        .map(|l| {
            // simple styling for realism
            let style = if l.text.starts_with("user@") || l.text.starts_with("root@") {
                Style::default().fg(TEXT)
            } else if l.text.starts_with("Reading ")
                || l.text.starts_with("Building ")
                || l.text.starts_with("Calculating ")
            {
                Style::default().fg(TEXT)
            } else if l.text.starts_with("Processing triggers")
                || l.text.starts_with("(Reading database")
            {
                Style::default().fg(MUTED)
            } else if l.text.starts_with("done.") || l.text.contains("up to date") {
                Style::default().fg(GREEN)
            } else if l.text.starts_with("bash:") {
                Style::default().fg(Color::Rgb(255, 120, 120))
            } else {
                Style::default().fg(TEXT)
            };
            Line::from(Span::styled(l.text.clone(), style))
        })
        .collect();

    // prompt + typed input (live)
    let input = &term.input;
    let cursor = term.cursor.min(input.chars().count());
    let (before, after) = split_at_char(input, cursor);
    let cursor_char = after
        .chars()
        .next()
        .map(|c| c.to_string())
        .unwrap_or_else(|| " ".to_string());
    let after_rest = after.chars().skip(1).collect::<String>();

    let mut prompt_spans = vec![
        Span::styled("user@", Style::default().fg(GREEN)),
        Span::styled(m.hostname.clone(), Style::default().fg(GREEN)),
        Span::styled(":~$ ", Style::default().fg(GREEN)),
        Span::styled(before.to_string(), Style::default().fg(TEXT)),
    ];
    if term.running {
        // while command is "running", show a plain prompt line without cursor block
        prompt_spans.push(Span::styled(after.to_string(), Style::default().fg(TEXT)));
    } else {
        prompt_spans.push(Span::styled(cursor_char, Style::default().bg(TEXT).fg(BG)));
        prompt_spans.push(Span::styled(after_rest, Style::default().fg(TEXT)));
    }
    // Keep prompt visible at bottom
    if term.running {
        // show spinner-like hint as a normal line
        lines.push(Line::from(vec![
            Span::styled("user@", Style::default().fg(GREEN)),
            Span::styled(m.hostname.clone(), Style::default().fg(GREEN)),
            Span::styled(":~$ ", Style::default().fg(GREEN)),
            Span::styled("(running...)", Style::default().fg(MUTED)),
        ]));
    } else {
        lines.push(Line::from(prompt_spans));
    }

    // Show tail that fits
    let max_lines = rows[1].height.saturating_sub(2) as usize;
    let visible: Vec<Line> = if max_lines > 0 && lines.len() > max_lines {
        let start = lines.len() - max_lines;
        lines[start..].to_vec()
    } else {
        lines
    };

    let panel = Paragraph::new(visible)
        .block(
            Block::default()
                .title(Span::styled(
                    " Terminal ",
                    Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(panel, rows[1]);
}

fn split_at_char(s: &str, char_idx: usize) -> (&str, &str) {
    let byte = s
        .char_indices()
        .nth(char_idx)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    s.split_at(byte)
}
