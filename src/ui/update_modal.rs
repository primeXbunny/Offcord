use ratatui::{
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
    Frame,
};

use crate::app::state::{AppState, UpdatePopupStatus};

const CARD_BG: (u8, u8, u8) = (17, 22, 36); // #111624
const BAR_BG: (u8, u8, u8) = (28, 35, 54);
const INDIGO: (u8, u8, u8) = (108, 132, 255); // #6C84FF
const CYAN: (u8, u8, u8) = (56, 189, 248); // #38BDF8
const GREEN: (u8, u8, u8) = (74, 222, 128); // #4ADE80
const VIOLET: (u8, u8, u8) = (167, 139, 250); // #A78BFA
const AMBER: (u8, u8, u8) = (251, 191, 36); // #FBBF24
const RED: (u8, u8, u8) = (248, 113, 113); // #F87171
const TEXT: (u8, u8, u8) = (241, 245, 249); // #F1F5F9
const MUTED: (u8, u8, u8) = (130, 142, 162); // #828EA2
const SUBTLE: (u8, u8, u8) = (44, 54, 78);

const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
const PARTIAL_BLOCKS: &[char] = &[' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        lerp(a.0 as f32, b.0 as f32, t).round() as u8,
        lerp(a.1 as f32, b.1 as f32, t).round() as u8,
        lerp(a.2 as f32, b.2 as f32, t).round() as u8,
    )
}

#[inline]
fn rgb(c: (u8, u8, u8)) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}

fn brand_gradient(phase: f32) -> (u8, u8, u8) {
    let p = phase.rem_euclid(1.0) * 4.0;
    let idx = p.floor() as usize;
    let frac = p.fract();
    match idx % 4 {
        0 => lerp_rgb(INDIGO, CYAN, frac),
        1 => lerp_rgb(CYAN, GREEN, frac),
        2 => lerp_rgb(GREEN, VIOLET, frac),
        _ => lerp_rgb(VIOLET, INDIGO, frac),
    }
}

/// Renders the compact, animated Update Progress / Restart modal.
pub fn render_update_modal(frame: &mut Frame<'_>, area: Rect, state: &AppState) {
    let Some(data) = &state.update_popup else {
        return;
    };

    let tick = state.update_anim_tick;
    let elapsed_s = data.started_at.elapsed().as_secs_f32();
    let restart_remaining = data
        .restart_at
        .map(|at| at.saturating_duration_since(std::time::Instant::now()));

    // Tight, balanced card dimensions (no wasted black space).
    let target_w = 64u16.min(area.width.saturating_sub(4)).max(34);
    let target_h = match data.status {
        UpdatePopupStatus::Checking => 13,
        UpdatePopupStatus::Updated => 14,
        UpdatePopupStatus::Available => 13,
        UpdatePopupStatus::UpToDate => 10,
        UpdatePopupStatus::Error => 12,
    }
    .min(area.height.saturating_sub(2))
    .max(8);

    let card = Rect::new(
        area.x + area.width.saturating_sub(target_w) / 2,
        area.y + area.height.saturating_sub(target_h) / 2,
        target_w,
        target_h,
    );

    let border_col = match data.status {
        UpdatePopupStatus::Checking => brand_gradient((tick as f32) * 0.03),
        UpdatePopupStatus::Updated => {
            let p = 0.5 + 0.5 * ((tick as f32) * 0.16).sin();
            lerp_rgb(GREEN, CYAN, p * 0.45)
        }
        UpdatePopupStatus::Available => {
            let p = 0.5 + 0.5 * ((tick as f32) * 0.14).sin();
            lerp_rgb(AMBER, (255, 224, 130), p * 0.35)
        }
        UpdatePopupStatus::UpToDate => CYAN,
        UpdatePopupStatus::Error => RED,
    };

    frame.render_widget(Clear, card);
    frame.render_widget(
        Block::default()
            .title(Span::styled(
                match data.status {
                    UpdatePopupStatus::Checking => " ● OFFCORD UPDATER ",
                    UpdatePopupStatus::Updated => " ✓ UPDATE READY ",
                    UpdatePopupStatus::Available => " ▲ UPDATE AVAILABLE ",
                    UpdatePopupStatus::UpToDate => " ✓ UP TO DATE ",
                    UpdatePopupStatus::Error => " ✗ UPDATE ERROR ",
                },
                Style::default()
                    .fg(rgb(border_col))
                    .add_modifier(Modifier::BOLD),
            ))
            .title_alignment(Alignment::Center)
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(rgb(border_col)))
            .style(Style::default().bg(rgb(CARD_BG)).fg(rgb(TEXT))),
        card,
    );

    let inner = Rect::new(
        card.x + 2,
        card.y + 1,
        card.width.saturating_sub(4),
        card.height.saturating_sub(2),
    );
    if inner.height < 4 || inner.width < 20 {
        return;
    }

    let mut y = inner.y;

    // 1. Slim animated shimmer bar across the top of the card body.
    render_shimmer_line(
        frame,
        Rect::new(inner.x, y, inner.width, 1),
        tick,
        data.status,
    );
    y += 1;

    // 2. Hero title line with animated spinner / icon + elapsed timer.
    let (icon, icon_col) = match data.status {
        UpdatePopupStatus::Checking => (SPINNER[(tick / 2) % SPINNER.len()], CYAN),
        UpdatePopupStatus::Updated => ('✓', GREEN),
        UpdatePopupStatus::Available => ('▲', AMBER),
        UpdatePopupStatus::UpToDate => ('✓', GREEN),
        UpdatePopupStatus::Error => ('✗', RED),
    };

    let header_line = if data.status == UpdatePopupStatus::Checking {
        let dots = ".".repeat((tick / 8) % 4);
        let title_spans =
            gradient_spans(&format!("{}  {}", icon, data.title), (tick as f32) * 0.035);
        let mut all = title_spans;
        all.push(Span::styled(
            format!("{dots:<3}  "),
            Style::default().fg(rgb(CYAN)),
        ));
        all.push(Span::styled(
            format!("{elapsed_s:>4.1}s"),
            Style::default().fg(rgb(MUTED)),
        ));
        Line::from(all)
    } else {
        Line::from(vec![
            Span::styled(
                format!("{icon}  "),
                Style::default()
                    .fg(rgb(icon_col))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                data.title.as_str(),
                Style::default().fg(rgb(TEXT)).add_modifier(Modifier::BOLD),
            ),
        ])
    };
    frame.render_widget(
        Paragraph::new(header_line).alignment(Alignment::Center),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 2;

    // 3. Version badge row.
    if y < inner.y + inner.height {
        let ver_line = if let Some(target) = &data.target_version {
            Line::from(vec![
                Span::styled(
                    format!(" {} ", data.current_version),
                    Style::default().bg(rgb(BAR_BG)).fg(rgb(MUTED)),
                ),
                Span::styled(
                    "  ━━▸  ",
                    Style::default()
                        .fg(rgb(border_col))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {} ", target),
                    Style::default()
                        .bg(rgb(lerp_rgb(CARD_BG, GREEN, 0.25)))
                        .fg(rgb(GREEN))
                        .add_modifier(Modifier::BOLD),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled("Current:  ", Style::default().fg(rgb(MUTED))),
                Span::styled(
                    format!(" {} ", data.current_version),
                    Style::default()
                        .bg(rgb(BAR_BG))
                        .fg(rgb(CYAN))
                        .add_modifier(Modifier::BOLD),
                ),
            ])
        };
        frame.render_widget(
            Paragraph::new(ver_line).alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 2;
    }

    // 4. Live animated progress bar (Checking: aurora sweep; Updated: restart countdown drain!).
    if matches!(
        data.status,
        UpdatePopupStatus::Checking | UpdatePopupStatus::Updated
    ) && y < inner.y + inner.height
    {
        let bar_w = inner.width.saturating_sub(4).clamp(16, 48);
        let bar_x = inner.x + inner.width.saturating_sub(bar_w) / 2;
        let bar_rect = Rect::new(bar_x, y, bar_w, 1);

        if data.status == UpdatePopupStatus::Checking {
            render_indeterminate_bar(frame, bar_rect, tick);
            y += 1;
            if y < inner.y + inner.height {
                let stage = ((elapsed_s * 0.7).floor() as usize).min(2);
                let stages = ["CONNECT", "VERIFY", "INSTALL"];
                let mut spans = Vec::new();
                for (i, label) in stages.iter().enumerate() {
                    if i > 0 {
                        spans.push(Span::styled("   ─   ", Style::default().fg(rgb(SUBTLE))));
                    }
                    if i < stage {
                        spans.push(Span::styled(
                            format!("✓ {label}"),
                            Style::default().fg(rgb(GREEN)),
                        ));
                    } else if i == stage {
                        spans.push(Span::styled(
                            format!("◈ {label}"),
                            Style::default().fg(rgb(CYAN)).add_modifier(Modifier::BOLD),
                        ));
                    } else {
                        spans.push(Span::styled(
                            format!("· {label}"),
                            Style::default().fg(rgb(MUTED)),
                        ));
                    }
                }
                spans.push(Span::styled("   ─   ", Style::default().fg(rgb(SUBTLE))));
                spans.push(Span::styled("· RESTART", Style::default().fg(rgb(MUTED))));
                frame.render_widget(
                    Paragraph::new(Line::from(spans)).alignment(Alignment::Center),
                    Rect::new(inner.x, y, inner.width, 1),
                );
                y += 1;
            }
        } else if let Some(rem) = restart_remaining {
            let total = data.restart_total.as_secs_f32().max(0.1);
            let ratio = (rem.as_secs_f32() / total).clamp(0.0, 1.0);
            render_countdown_bar(frame, bar_rect, ratio, tick);
            y += 1;
            if y < inner.y + inner.height {
                let secs = rem.as_secs_f32().ceil() as u64;
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            format!("{}  ", SPINNER[(tick / 2) % SPINNER.len()]),
                            Style::default().fg(rgb(GREEN)).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("Auto-restarting in {secs}s..."),
                            Style::default().fg(rgb(GREEN)).add_modifier(Modifier::BOLD),
                        ),
                    ]))
                    .alignment(Alignment::Center),
                    Rect::new(inner.x, y, inner.width, 1),
                );
                y += 1;
            }
        } else {
            render_countdown_bar(frame, bar_rect, 1.0, tick);
            y += 1;
        }
        y += 1;
    }

    // 5. Message & optional detail line (compact, wrapped nicely).
    if y < inner.y + inner.height.saturating_sub(1) {
        let mut msg_lines = vec![Line::from(Span::styled(
            data.message.as_str(),
            Style::default().fg(rgb(TEXT)),
        ))];
        if let Some(detail) = &data.detail {
            msg_lines.push(Line::from(Span::styled(
                detail.as_str(),
                Style::default().fg(rgb(match data.status {
                    UpdatePopupStatus::Updated => GREEN,
                    UpdatePopupStatus::Available => AMBER,
                    UpdatePopupStatus::Error => RED,
                    _ => CYAN,
                })),
            )));
        }
        let avail_h = (inner.y + inner.height).saturating_sub(y + 1).max(1);
        frame.render_widget(
            Paragraph::new(msg_lines)
                .alignment(Alignment::Center)
                .wrap(Wrap { trim: true }),
            Rect::new(inner.x, y, inner.width, avail_h),
        );
    }

    // 6. Clean footer actions pinned to bottom row of card.
    let footer_y = inner.y + inner.height - 1;
    let footer = match data.status {
        UpdatePopupStatus::Updated if restart_remaining.is_some() => Line::from(vec![
            Span::styled(
                "R",
                Style::default().fg(rgb(GREEN)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" / ", Style::default().fg(rgb(SUBTLE))),
            Span::styled(
                "Enter",
                Style::default().fg(rgb(GREEN)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Restart now   •   ", Style::default().fg(rgb(MUTED))),
            Span::styled(
                "Esc",
                Style::default().fg(rgb(TEXT)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Cancel restart", Style::default().fg(rgb(MUTED))),
        ]),
        UpdatePopupStatus::Updated => Line::from(vec![
            Span::styled(
                "R",
                Style::default().fg(rgb(GREEN)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Restart now   •   ", Style::default().fg(rgb(MUTED))),
            Span::styled(
                "Esc",
                Style::default().fg(rgb(TEXT)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Close   •   ", Style::default().fg(rgb(MUTED))),
            Span::styled("Ctrl+Q", Style::default().fg(rgb(MUTED))),
            Span::styled(" Quit", Style::default().fg(rgb(MUTED))),
        ]),
        UpdatePopupStatus::Checking => Line::from(vec![
            Span::styled(
                "Esc",
                Style::default().fg(rgb(TEXT)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " Hide in background   •   ",
                Style::default().fg(rgb(MUTED)),
            ),
            Span::styled("✦ Bunny & Lix", Style::default().fg(rgb(SUBTLE))),
        ]),
        _ => Line::from(vec![
            Span::styled(
                "Enter",
                Style::default().fg(rgb(CYAN)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" / ", Style::default().fg(rgb(SUBTLE))),
            Span::styled(
                "Esc",
                Style::default().fg(rgb(CYAN)).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Close", Style::default().fg(rgb(MUTED))),
        ]),
    };
    frame.render_widget(
        Paragraph::new(footer).alignment(Alignment::Center),
        Rect::new(inner.x, footer_y, inner.width, 1),
    );
}

fn gradient_spans(text: &str, phase: f32) -> Vec<Span<'static>> {
    let len = text.chars().count().max(1) as f32;
    text.chars()
        .enumerate()
        .map(|(i, ch)| {
            let nx = i as f32 / len;
            Span::styled(
                ch.to_string(),
                Style::default()
                    .fg(rgb(brand_gradient(nx * 0.7 - phase)))
                    .add_modifier(Modifier::BOLD),
            )
        })
        .collect()
}

fn render_shimmer_line(frame: &mut Frame<'_>, area: Rect, tick: usize, status: UpdatePopupStatus) {
    let w = area.width as usize;
    let phase = (tick as f32) * 0.04;
    let pulse = ((tick as f32) * 0.05).rem_euclid(1.0);
    let mut spans = Vec::with_capacity(w);
    for x in 0..w {
        let nx = x as f32 / (w.max(1) as f32);
        let mut col = match status {
            UpdatePopupStatus::Checking => brand_gradient(nx * 0.85 - phase),
            UpdatePopupStatus::Updated => lerp_rgb(GREEN, CYAN, (nx - phase).rem_euclid(1.0)),
            UpdatePopupStatus::Available => {
                lerp_rgb(AMBER, (255, 224, 130), (nx - phase).rem_euclid(1.0))
            }
            UpdatePopupStatus::UpToDate => lerp_rgb(INDIGO, CYAN, nx),
            UpdatePopupStatus::Error => lerp_rgb(RED, AMBER, nx * 0.5),
        };
        if matches!(
            status,
            UpdatePopupStatus::Checking | UpdatePopupStatus::Updated
        ) {
            let dist = (nx - pulse).abs().min(1.0 - (nx - pulse).abs());
            if dist < 0.09 {
                col = lerp_rgb(col, (255, 255, 255), (1.0 - dist / 0.09) * 0.7);
            }
        }
        spans.push(Span::styled("▀", Style::default().fg(rgb(col))));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_indeterminate_bar(frame: &mut Frame<'_>, area: Rect, tick: usize) {
    let w = area.width as usize;
    let seg_len = (w as f32 * 0.34).max(6.0);
    let span = w as f32 + seg_len;
    let head = ((tick as f32) * 1.4).rem_euclid(span);
    let tail = head - seg_len;

    let mut spans = Vec::with_capacity(w);
    for i in 0..w {
        let pos = i as f32;
        if pos >= tail && pos <= head {
            let local_t = ((pos - tail) / seg_len).clamp(0.0, 1.0);
            let mut col = brand_gradient(local_t * 0.65 - (tick as f32) * 0.025);
            if local_t > 0.78 {
                col = lerp_rgb(col, (255, 255, 255), (local_t - 0.78) / 0.22 * 0.65);
            }
            spans.push(Span::styled("█", Style::default().fg(rgb(col))));
        } else {
            spans.push(Span::styled("━", Style::default().fg(rgb(SUBTLE))));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_countdown_bar(frame: &mut Frame<'_>, area: Rect, ratio: f32, tick: usize) {
    let w = area.width as usize;
    let exact = ratio.clamp(0.0, 1.0) * (w as f32);
    let full = exact.floor() as usize;
    let rem = ((exact - exact.floor()) * 8.0).round() as usize;
    let phase = (tick as f32) * 0.03;

    let mut spans = Vec::with_capacity(w);
    for i in 0..w {
        let nx = i as f32 / (w.max(1) as f32);
        if i < full {
            let col = lerp_rgb(GREEN, CYAN, (nx * 0.7 + phase).rem_euclid(1.0));
            spans.push(Span::styled("█", Style::default().fg(rgb(col))));
        } else if i == full && rem > 0 {
            spans.push(Span::styled(
                PARTIAL_BLOCKS[rem.min(8)].to_string(),
                Style::default().fg(rgb((230, 255, 240))),
            ));
        } else {
            spans.push(Span::styled("━", Style::default().fg(rgb(SUBTLE))));
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};
    use std::time::{Duration, Instant};

    use crate::app::state::{OverlayView, UpdatePopup};
    use crate::config::AppConfig;
    use crate::identity::LocalIdentity;
    use crate::storage::Storage;

    fn buffer_text(term: &Terminal<TestBackend>) -> String {
        let buf = term.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_all_update_modal_statuses_without_panic() {
        let cfg = AppConfig::default();
        let storage = Storage::open_in_memory().unwrap();
        let id = LocalIdentity::generate("Bunny".into(), "host".into());
        let mut state = AppState::new(cfg, id, storage);
        state.overlay = OverlayView::Update;
        state.update_anim_tick = 14;

        let backend = TestBackend::new(100, 30);
        let mut term = Terminal::new(backend).unwrap();

        for (status, title, expected) in [
            (
                UpdatePopupStatus::Checking,
                "CHECKING FOR UPDATES",
                "CONNECT",
            ),
            (
                UpdatePopupStatus::Updated,
                "OFFCORD UPDATED",
                "Auto-restarting",
            ),
            (
                UpdatePopupStatus::Available,
                "UPDATE AVAILABLE",
                "UPDATE AVAILABLE",
            ),
            (
                UpdatePopupStatus::UpToDate,
                "YOU'RE UP TO DATE",
                "UP TO DATE",
            ),
            (UpdatePopupStatus::Error, "UPDATE FAILED", "UPDATE ERROR"),
        ] {
            state.update_popup = Some(UpdatePopup {
                status,
                title: title.into(),
                current_version: "v0.1.3".into(),
                target_version: Some("v0.1.4".into()),
                message: "Status message".into(),
                detail: Some("Method: pipx upgrade offcord".into()),
                started_at: Instant::now(),
                restart_at: if status == UpdatePopupStatus::Updated {
                    Some(Instant::now() + Duration::from_secs(3))
                } else {
                    None
                },
                restart_total: Duration::from_secs(3),
                rebuilt_path: None,
            });
            term.draw(|f| render_update_modal(f, f.area(), &state))
                .unwrap();
            let text = buffer_text(&term);
            assert!(
                text.contains(expected),
                "missing '{expected}' for {status:?}:\n{text}"
            );
        }
    }
}
