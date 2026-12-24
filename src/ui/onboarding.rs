use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{Event as TermEvent, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use futures::StreamExt;
use ratatui::{
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};

use crate::config::{sanitize_username, APP_VERSION};
use crate::ui::terminal::TerminalGuard;

const FRAME_INTERVAL: Duration = Duration::from_millis(32);
const INTRO_DURATION: Duration = Duration::from_millis(420);
const CONFIRM_DURATION: Duration = Duration::from_millis(620);
const MAX_USERNAME_LEN: usize = 32;

const BG: (u8, u8, u8) = (11, 15, 26); // #0B0F1A
const CARD_BG: (u8, u8, u8) = (17, 22, 36); // #111624
const INPUT_BG: (u8, u8, u8) = (10, 14, 24); // #0A0E18
const INDIGO: (u8, u8, u8) = (108, 132, 255); // #6C84FF
const CYAN: (u8, u8, u8) = (56, 189, 248); // #38BDF8
const GREEN: (u8, u8, u8) = (74, 222, 128); // #4ADE80
const VIOLET: (u8, u8, u8) = (167, 139, 250); // #A78BFA
const AMBER: (u8, u8, u8) = (251, 191, 36); // #FBBF24
const TEXT: (u8, u8, u8) = (241, 245, 249); // #F1F5F9
const MUTED: (u8, u8, u8) = (130, 142, 162); // #828EA2
const SUBTLE: (u8, u8, u8) = (32, 40, 62);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingExit {
    /// User confirmed a display username.
    Confirmed(String),
    /// User pressed F12 / Ctrl+P to jump straight into Phoenix Mode.
    EnterPhoenix,
    /// User pressed Ctrl+C / Ctrl+Q to quit immediately.
    Quit,
}

pub struct OnboardingRenderState<'a> {
    pub input: &'a str,
    pub default_name: &'a str,
    pub tick: usize,
    /// 0.0..1.0 animated card entrance progress.
    pub intro: f32,
    /// Optional 0.0..1.0 confirmation burst progress after pressing Enter.
    pub confirm: Option<f32>,
    /// Optional transient validation notice (e.g. max length reached).
    pub notice: Option<&'a str>,
}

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
fn to_color(rgb: (u8, u8, u8)) -> Color {
    Color::Rgb(rgb.0, rgb.1, rgb.2)
}

#[inline]
fn fade(rgb: (u8, u8, u8), alpha: f32) -> Color {
    to_color(lerp_rgb(BG, rgb, alpha))
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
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

#[inline]
fn cell_hash(x: usize, y: usize, seed: usize) -> usize {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(2_246_822_519));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

/// Interactive first-run animated popup asking a new user to choose their display username.
pub async fn prompt_first_run_username(
    guard: &mut TerminalGuard,
    default_name: &str,
) -> Result<OnboardingExit> {
    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(FRAME_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let start = Instant::now();
    let mut tick: usize = 0;
    let mut input = String::new();
    let mut notice: Option<(String, Instant)> = None;
    let mut confirmed_at: Option<(String, Instant)> = None;

    loop {
        let intro = (start.elapsed().as_secs_f32() / INTRO_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        if let Some((_, at)) = &notice {
            if at.elapsed() > Duration::from_secs(2) {
                notice = None;
            }
        }
        let confirm = confirmed_at.as_ref().map(|(_, at)| {
            (at.elapsed().as_secs_f32() / CONFIRM_DURATION.as_secs_f32()).clamp(0.0, 1.0)
        });

        let view_input = confirmed_at
            .as_ref()
            .map(|(name, _)| name.as_str())
            .unwrap_or(input.as_str());

        let state = OnboardingRenderState {
            input: view_input,
            default_name,
            tick,
            intro,
            confirm,
            notice: notice.as_ref().map(|(s, _)| s.as_str()),
        };

        guard.terminal.draw(|f| render_onboarding(f, &state))?;

        if let Some((name, at)) = &confirmed_at {
            if at.elapsed() >= CONFIRM_DURATION {
                let _ = guard.clear_screen();
                return Ok(OnboardingExit::Confirmed(name.clone()));
            }
        }

        tokio::select! {
            _ = ticker.tick() => {
                tick = tick.wrapping_add(1);
            }
            maybe_evt = events.next() => {
                match maybe_evt {
                    Some(Ok(TermEvent::Key(key))) if key.kind != KeyEventKind::Release => {
                        if key.code == KeyCode::F(12)
                            || (key.code == KeyCode::Char('p')
                                && key.modifiers.contains(KeyModifiers::CONTROL))
                        {
                            let _ = guard.clear_screen();
                            return Ok(OnboardingExit::EnterPhoenix);
                        }
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
                        {
                            let _ = guard.clear_screen();
                            return Ok(OnboardingExit::Quit);
                        }
                        if confirmed_at.is_some() {
                            continue;
                        }
                        match key.code {
                            KeyCode::Enter => {
                                let raw = if input.trim().is_empty() {
                                    default_name
                                } else {
                                    input.as_str()
                                };
                                let chosen = sanitize_username(raw);
                                confirmed_at = Some((chosen, Instant::now()));
                                notice = None;
                            }
                            KeyCode::Backspace => {
                                input.pop();
                                notice = None;
                            }
                            KeyCode::Esc => {
                                input.clear();
                                notice = None;
                            }
                            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                if ch.is_control() {
                                    continue;
                                }
                                if input.chars().count() >= MAX_USERNAME_LEN {
                                    notice = Some((
                                        format!("Maximum {MAX_USERNAME_LEN} characters reached."),
                                        Instant::now(),
                                    ));
                                } else {
                                    input.push(ch);
                                    notice = None;
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(TermEvent::Resize(_, _))) => {}
                    _ => {}
                }
            }
        }
    }
}

/// Pure, stateless onboarding renderer (testable with `TestBackend`).
pub fn render_onboarding(frame: &mut Frame<'_>, st: &OnboardingRenderState<'_>) {
    let area = frame.area();
    if area.width < 20 || area.height < 10 {
        return;
    }

    let intro_eased = ease_out_cubic(st.intro);
    let outro_fade = st
        .confirm
        .map(|c| {
            if c > 0.72 {
                1.0 - ((c - 0.72) / 0.28).clamp(0.0, 1.0)
            } else {
                1.0
            }
        })
        .unwrap_or(1.0);
    let alpha = intro_eased * outro_fade;
    let is_confirmed = st.confirm.is_some();

    // Base background canvas.
    frame.render_widget(
        Block::default().style(Style::default().bg(to_color(BG))),
        area,
    );

    // Expanding sonar rings + twinkling outer nodes.
    render_background(frame, area, st.tick, alpha, is_confirmed);

    // Top and bottom animated rails.
    render_rail(
        frame,
        Rect::new(area.x, area.y, area.width, 1),
        st.tick,
        false,
        alpha,
        is_confirmed,
    );
    render_rail(
        frame,
        Rect::new(area.x, area.y + area.height - 1, area.width, 1),
        st.tick,
        true,
        alpha,
        is_confirmed,
    );

    // Animated expanding modal card.
    let target_w = 64u16.min(area.width.saturating_sub(4)).max(28);
    let target_h = 15u16.min(area.height.saturating_sub(4)).max(9);
    let cur_w = (lerp(target_w as f32 * 0.65, target_w as f32, intro_eased).round() as u16)
        .clamp(24, target_w);
    let cur_h = (lerp(target_h as f32 * 0.55, target_h as f32, intro_eased).round() as u16)
        .clamp(7, target_h);
    let card = Rect::new(
        area.x + area.width.saturating_sub(cur_w) / 2,
        area.y + area.height.saturating_sub(cur_h) / 2,
        cur_w,
        cur_h,
    );

    let border_rgb = if is_confirmed {
        GREEN
    } else if st.notice.is_some() {
        AMBER
    } else {
        brand_gradient((st.tick as f32) * 0.018)
    };

    frame.render_widget(Clear, card);
    frame.render_widget(
        Block::default()
            .title(Span::styled(
                if is_confirmed {
                    " ✓ IDENTITY READY "
                } else {
                    " ● FIRST-TIME SETUP "
                },
                Style::default()
                    .fg(fade(border_rgb, alpha))
                    .add_modifier(Modifier::BOLD),
            ))
            .title_alignment(Alignment::Center)
            .borders(Borders::ALL)
            .border_type(ratatui::widgets::BorderType::Rounded)
            .border_style(Style::default().fg(fade(border_rgb, alpha)))
            .style(Style::default().bg(to_color(lerp_rgb(BG, CARD_BG, alpha)))),
        card,
    );

    if card.width < 26 || card.height < 9 || intro_eased < 0.45 {
        return;
    }

    let inner = Rect::new(
        card.x + 2,
        card.y + 1,
        card.width.saturating_sub(4),
        card.height.saturating_sub(2),
    );
    let content_alpha = ((intro_eased - 0.45) / 0.55).clamp(0.0, 1.0) * outro_fade;
    let mut y = inner.y;

    // 1. Gradient hero title.
    let title_str = "WELCOME TO OFFCORD";
    let shimmer = (st.tick as f32) * 0.025;
    let mut title_spans = Vec::with_capacity(title_str.len());
    for (i, ch) in title_str.chars().enumerate() {
        let nx = i as f32 / (title_str.len().max(1) as f32);
        let col = if is_confirmed {
            lerp_rgb(GREEN, CYAN, nx)
        } else {
            brand_gradient(nx * 0.8 - shimmer)
        };
        title_spans.push(Span::styled(
            ch.to_string(),
            Style::default()
                .fg(fade(col, content_alpha))
                .add_modifier(Modifier::BOLD),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(title_spans)).alignment(Alignment::Center),
        Rect::new(inner.x, y, inner.width, 1),
    );
    y += 1;

    // 2. Subtitle.
    if y < inner.y + inner.height {
        let sub = if is_confirmed {
            format!("Encrypting your local device identity • v{APP_VERSION}")
        } else {
            "Choose the display name peers will see on your LAN.".to_string()
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                sub,
                Style::default().fg(fade(MUTED, content_alpha)),
            ))
            .alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 2;
    }

    // 3. Input field box (or animated confirmation banner).
    if y + 3 <= inner.y + inner.height {
        let box_w = inner.width.saturating_sub(4).clamp(20, 48);
        let box_x = inner.x + inner.width.saturating_sub(box_w) / 2;
        let box_rect = Rect::new(box_x, y, box_w, 3);

        if is_confirmed {
            let spinner = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
            let c_prog = st.confirm.unwrap_or(0.0);
            let lead = if c_prog > 0.7 {
                '✓'
            } else {
                spinner[(st.tick / 2) % spinner.len()]
            };
            frame.render_widget(
                Paragraph::new(Line::from(vec![Span::styled(
                    format!("{lead}  Welcome, @{}!", st.input),
                    Style::default()
                        .fg(fade(GREEN, content_alpha))
                        .add_modifier(Modifier::BOLD),
                )]))
                .alignment(Alignment::Center)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(ratatui::widgets::BorderType::Rounded)
                        .border_style(Style::default().fg(fade(GREEN, content_alpha)))
                        .style(Style::default().bg(to_color(INPUT_BG))),
                ),
                box_rect,
            );
        } else {
            let pulse = 0.65 + 0.35 * ((st.tick as f32) * 0.16).sin();
            let input_border = if st.notice.is_some() {
                fade(AMBER, content_alpha)
            } else {
                fade(lerp_rgb(INDIGO, CYAN, pulse), content_alpha)
            };

            let cursor_on = (st.tick / 12) % 2 == 0;
            let cursor = if cursor_on {
                Span::styled("▌", Style::default().fg(fade(CYAN, content_alpha)))
            } else {
                Span::raw(" ")
            };

            let mut spans = vec![Span::styled(
                " @ ",
                Style::default()
                    .fg(fade(CYAN, content_alpha))
                    .add_modifier(Modifier::BOLD),
            )];

            if st.input.is_empty() {
                spans.push(cursor);
                spans.push(Span::styled(
                    format!("e.g. {} (Enter to keep)", st.default_name),
                    Style::default().fg(fade(MUTED, content_alpha * 0.65)),
                ));
            } else {
                spans.push(Span::styled(
                    st.input,
                    Style::default()
                        .fg(fade(TEXT, content_alpha))
                        .add_modifier(Modifier::BOLD),
                ));
                spans.push(cursor);
            }

            let count_str = format!(" {}/{MAX_USERNAME_LEN} ", st.input.chars().count());
            frame.render_widget(
                Paragraph::new(Line::from(spans)).block(
                    Block::default()
                        .title_bottom(
                            Line::from(Span::styled(
                                count_str,
                                Style::default().fg(fade(
                                    if st.input.chars().count() >= MAX_USERNAME_LEN {
                                        AMBER
                                    } else {
                                        MUTED
                                    },
                                    content_alpha,
                                )),
                            ))
                            .alignment(Alignment::Right),
                        )
                        .borders(Borders::ALL)
                        .border_type(ratatui::widgets::BorderType::Rounded)
                        .border_style(Style::default().fg(input_border))
                        .style(Style::default().bg(to_color(INPUT_BG))),
                ),
                box_rect,
            );
        }
        y += 4;
    }

    // 4. Live peer preview or validation warning.
    if y < inner.y + inner.height {
        let preview_line = if is_confirmed {
            Line::from(Span::styled(
                "Generating Ed25519 keys & joining #global...",
                Style::default().fg(fade(CYAN, content_alpha)),
            ))
        } else if let Some(msg) = st.notice {
            Line::from(Span::styled(
                format!("▲ {msg}"),
                Style::default().fg(fade(AMBER, content_alpha)),
            ))
        } else {
            let effective = if st.input.trim().is_empty() {
                st.default_name
            } else {
                st.input.trim()
            };
            Line::from(vec![
                Span::styled(
                    "Peers see:  ",
                    Style::default().fg(fade(MUTED, content_alpha)),
                ),
                Span::styled(
                    format!("@{effective}"),
                    Style::default()
                        .fg(fade(GREEN, content_alpha))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("   •   ", Style::default().fg(fade(SUBTLE, content_alpha))),
                Span::styled("TLS + E2EE", Style::default().fg(fade(CYAN, content_alpha))),
                Span::styled("   •   ", Style::default().fg(fade(SUBTLE, content_alpha))),
                Span::styled("#global", Style::default().fg(fade(INDIGO, content_alpha))),
            ])
        };
        frame.render_widget(
            Paragraph::new(preview_line).alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 2;
    }

    // 5. Privacy reassurance line.
    if y < inner.y + inner.height && !is_confirmed {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "No account • No email • No cloud • Stored only on this device",
                Style::default().fg(fade(MUTED, content_alpha * 0.72)),
            ))
            .alignment(Alignment::Center),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }

    // 6. Controls hint inside bottom of card.
    if y < inner.y + inner.height && !is_confirmed {
        frame.render_widget(
            Paragraph::new(Span::styled(
                "Enter to continue  •  Esc to clear  •  F12 Phoenix Mode",
                Style::default().fg(fade(MUTED, content_alpha * 0.65)),
            ))
            .alignment(Alignment::Center),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
    }

    // Bottom credit caption outside card.
    if area.height >= 12 {
        let star_pulse = 0.55 + 0.45 * ((st.tick as f32) * 0.18).sin();
        let credit = Line::from(vec![
            Span::styled("✦  ", Style::default().fg(fade(CYAN, alpha * star_pulse))),
            Span::styled(
                "Developed by ",
                Style::default().fg(fade(MUTED, alpha * 0.85)),
            ),
            Span::styled(
                "Bunny",
                Style::default()
                    .fg(fade(brand_gradient((st.tick as f32) * 0.015), alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" & ", Style::default().fg(fade(TEXT, alpha * 0.85))),
            Span::styled(
                "Lix",
                Style::default()
                    .fg(fade(brand_gradient((st.tick as f32) * 0.015 + 0.28), alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ✦", Style::default().fg(fade(GREEN, alpha * star_pulse))),
        ]);
        frame.render_widget(
            Paragraph::new(credit).alignment(Alignment::Center),
            Rect::new(area.x, area.y + area.height - 2, area.width, 1),
        );
    }
}

fn render_rail(
    frame: &mut Frame<'_>,
    area: Rect,
    tick: usize,
    reverse: bool,
    alpha: f32,
    confirmed: bool,
) {
    let w = area.width as usize;
    let dir = if reverse { -1.0 } else { 1.0 };
    let phase = (tick as f32) * 0.025 * dir;
    let pulse_x = ((tick as f32) * 0.03 * dir).rem_euclid(1.0);
    let mut spans = Vec::with_capacity(w);
    for x in 0..w {
        let nx = x as f32 / (w.max(1) as f32);
        let mut col = if confirmed {
            lerp_rgb(GREEN, CYAN, nx)
        } else {
            brand_gradient(nx * 0.9 - phase)
        };
        let dist = ((nx - pulse_x).abs()).min(1.0 - (nx - pulse_x).abs());
        if dist < 0.06 {
            let boost = 1.0 - dist / 0.06;
            col = lerp_rgb(col, (255, 255, 255), boost * 0.72);
        }
        spans.push(Span::styled(
            "▀",
            Style::default().fg(fade(col, alpha * 0.95)),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_background(frame: &mut Frame<'_>, area: Rect, tick: usize, alpha: f32, confirmed: bool) {
    let cx = area.width as f32 * 0.5;
    let cy = area.height as f32 * 0.5;
    let max_r = (cx.max(cy * 2.0)).max(12.0);
    let ring1 = ((tick as f32) * 0.75).rem_euclid(max_r);
    let ring2 = ((tick as f32) * 0.75 + max_r * 0.5).rem_euclid(max_r);
    let buf = frame.buffer_mut();

    for y in 1..area.height.saturating_sub(1) {
        let dy = (y as f32 - cy) * 2.0;
        for x in 0..area.width {
            let dx = x as f32 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            let d1 = (dist - ring1).abs();
            let d2 = (dist - ring2).abs();
            if d1 < 1.0 || d2 < 1.0 {
                let r = if d1 < d2 { ring1 } else { ring2 };
                let ring_fade = (1.0 - r / max_r).clamp(0.0, 1.0);
                let col = if confirmed {
                    GREEN
                } else {
                    lerp_rgb(INDIGO, CYAN, (r / max_r).clamp(0.0, 1.0))
                };
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.set_char('·');
                cell.set_fg(fade(col, alpha * ring_fade * 0.34));
                continue;
            }
            let h = cell_hash(x as usize, y as usize, 99);
            if h % 83 == 0 {
                let twinkle =
                    0.25 + 0.75 * (((tick as f32) * 0.14 + (h as f32) * 0.01).sin() * 0.5 + 0.5);
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.set_char(if h % 2 == 0 { '◇' } else { '·' });
                cell.set_fg(fade(
                    if confirmed { GREEN } else { CYAN },
                    alpha * twinkle * 0.35,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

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
    fn onboarding_renders_prompt_and_confirmation_without_panic() {
        for (w, h) in [(120, 36), (80, 24), (60, 18)] {
            let backend = TestBackend::new(w, h);
            let mut term = Terminal::new(backend).unwrap();
            let st = OnboardingRenderState {
                input: "Bunny",
                default_name: "default_user",
                tick: 20,
                intro: 1.0,
                confirm: None,
                notice: None,
            };
            term.draw(|f| render_onboarding(f, &st)).unwrap();
            let text = buffer_text(&term);
            assert!(
                text.contains("WELCOME TO OFFCORD"),
                "missing title on {w}x{h}"
            );
            assert!(text.contains("@Bunny"), "missing typed preview on {w}x{h}");
            assert!(text.contains("Developed by Bunny & Lix"));

            let done = OnboardingRenderState {
                input: "Bunny",
                default_name: "default_user",
                tick: 40,
                intro: 1.0,
                confirm: Some(0.5),
                notice: None,
            };
            term.draw(|f| render_onboarding(f, &done)).unwrap();
            assert!(buffer_text(&term).contains("Welcome, @Bunny!"));
        }
    }
}
