use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{Event as TermEvent, EventStream, KeyCode, KeyEventKind, KeyModifiers};
use futures::StreamExt;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};

use crate::config::APP_VERSION;
use crate::ui::terminal::TerminalGuard;

/// Total duration of the boot splash animation (~2.6s at ~30 FPS).
pub const SPLASH_DURATION: Duration = Duration::from_millis(2600);
const FRAME_INTERVAL: Duration = Duration::from_millis(32);

/// Full block-letter wordmark for terminals >= 64 columns wide.
const LOGO_LARGE: &[&str] = &[
    " ██████╗ ███████╗███████╗ ██████╗ ██████╗ ██████╗ ██████╗ ",
    "██╔═══██╗██╔════╝██╔════╝██╔════╝██╔═══██╗██╔══██╗██╔══██╗",
    "██║   ██║█████╗  █████╗  ██║     ██║   ██║██████╔╝██║  ██║",
    "██║   ██║██╔══╝  ██╔══╝  ██║     ██║   ██║██╔══██╗██║  ██║",
    "╚██████╔╝██║     ██║     ╚██████╗╚██████╔╝██║  ██║██████╔╝",
    " ╚═════╝ ╚═╝     ╚═╝      ╚═════╝ ╚═════╝ ╚═╝  ╚═╝╚═════╝ ",
];

/// Compact banner for narrow terminals (< 64 columns).
const LOGO_COMPACT: &[&str] = &[
    "╔═╗╔═╗╔═╗╔═╗╔═╗╦═╗╔╦╗",
    "║ ║╠╣ ╠╣ ║  ║ ║╠╦╝ ║║",
    "╚═╝╚  ╚  ╚═╝╚═╝╩╚══╩╝",
];

const CIPHER_GLYPHS: &[char] = &[
    '0', '1', '░', '▒', '▓', '◆', '◇', '⬡', '⬢', '╱', '╲', '╳', '◈', '▲', '▼',
];

const SPINNER_FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

const PARTIAL_BLOCKS: &[char] = &[' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

const BOOT_STEPS: &[&str] = &[
    "Initializing encrypted SQLite vault",
    "Verifying Ed25519 identity & TOFU keyring",
    "Configuring TLS 1.3 + ChaCha20-Poly1305",
    "Starting mDNS & UDP LAN discovery",
    "Joining #global encrypted mesh",
];

const BG: (u8, u8, u8) = (11, 15, 26); // #0B0F1A
const INDIGO: (u8, u8, u8) = (108, 132, 255); // #6C84FF
const CYAN: (u8, u8, u8) = (56, 189, 248); // #38BDF8
const GREEN: (u8, u8, u8) = (74, 222, 128); // #4ADE80
const VIOLET: (u8, u8, u8) = (167, 139, 250); // #A78BFA
const TEXT: (u8, u8, u8) = (241, 245, 249); // #F1F5F9
const MUTED: (u8, u8, u8) = (130, 142, 162); // #828EA2
const SUBTLE: (u8, u8, u8) = (32, 40, 62);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplashExit {
    /// Animation completed naturally or user pressed a key to skip.
    Continue,
    /// User pressed F12 / Ctrl+P to jump straight into Phoenix Mode.
    EnterPhoenix,
    /// User pressed Ctrl+C / Ctrl+Q to quit immediately.
    Quit,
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

/// Multi-stop brand gradient cycling smoothly across indigo → cyan → green → violet → indigo.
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

/// Deterministic fast hash for repeatable sparkle/cipher animation per cell.
#[inline]
fn cell_hash(x: usize, y: usize, seed: usize) -> usize {
    let mut h = x
        .wrapping_mul(374_761_393)
        .wrapping_add(y.wrapping_mul(668_265_263))
        .wrapping_add(seed.wrapping_mul(2_246_822_519));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

/// Ease-out cubic curve for crisp progress feel.
#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

/// Plays the animated Offcord loading screen on the given terminal guard.
/// Skippable with any key; F12 / Ctrl+P exits directly into Phoenix Mode.
pub async fn play_splash(guard: &mut TerminalGuard, username: &str) -> Result<SplashExit> {
    let mut events = EventStream::new();
    let mut ticker = tokio::time::interval(FRAME_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let start = Instant::now();
    let mut tick: usize = 0;

    loop {
        let elapsed = start.elapsed();
        let progress = (elapsed.as_secs_f32() / SPLASH_DURATION.as_secs_f32()).clamp(0.0, 1.0);

        guard
            .terminal
            .draw(|f| render_splash(f, progress, tick, username))?;

        if elapsed >= SPLASH_DURATION {
            let _ = guard.clear_screen();
            return Ok(SplashExit::Continue);
        }

        tokio::select! {
            _ = ticker.tick() => {
                tick = tick.wrapping_add(1);
            }
            maybe_evt = events.next() => {
                match maybe_evt {
                    Some(Ok(TermEvent::Key(key))) if key.kind != KeyEventKind::Release => {
                        let _ = guard.clear_screen();
                        if key.code == KeyCode::F(12)
                            || (key.code == KeyCode::Char('p')
                                && key.modifiers.contains(KeyModifiers::CONTROL))
                        {
                            return Ok(SplashExit::EnterPhoenix);
                        }
                        if key.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('q'))
                        {
                            return Ok(SplashExit::Quit);
                        }
                        return Ok(SplashExit::Continue);
                    }
                    Some(Ok(TermEvent::Resize(_, _))) => {
                        // Adapts automatically on next frame.
                    }
                    _ => {}
                }
            }
        }
    }
}

/// Pure, stateless splash renderer (safe to test with `TestBackend`).
/// `progress` ranges from `0.0` (start) to `1.0` (complete).
pub fn render_splash(frame: &mut Frame<'_>, progress: f32, tick: usize, username: &str) {
    let area = frame.area();
    if area.width < 12 || area.height < 6 {
        return;
    }

    let t = progress.clamp(0.0, 1.0);
    // Smooth fade-in (0..0.10) and silky fade-out (0.88..1.0).
    let master_alpha = if t < 0.10 {
        ease_out_cubic(t / 0.10)
    } else if t > 0.88 {
        1.0 - ((t - 0.88) / 0.12).clamp(0.0, 1.0)
    } else {
        1.0
    };

    // Base canvas fill.
    frame.render_widget(
        Block::default().style(Style::default().bg(to_color(BG))),
        area,
    );

    // 1. Live animated radar rings + aurora dot-grid background.
    render_background_fx(frame, area, t, tick, master_alpha);

    // 2. Top and bottom animated energy rails.
    render_energy_rail(
        frame,
        Rect::new(area.x, area.y, area.width, 1),
        tick,
        false,
        master_alpha,
    );
    if area.height >= 2 {
        render_energy_rail(
            frame,
            Rect::new(area.x, area.y + area.height - 1, area.width, 1),
            tick,
            true,
            master_alpha,
        );
    }

    // Choose large or compact wordmark based on viewport width.
    let use_large = area.width >= 64 && area.height >= 18;
    let logo = if use_large { LOGO_LARGE } else { LOGO_COMPACT };
    let logo_h = logo.len() as u16;
    let logo_w = logo[0].chars().count() as u16;

    // Calculate vertical stack height and center it nicely.
    let show_steps = area.height >= 22;
    let show_tagline = area.height >= 13;
    let show_badge = area.height >= 16;

    let mut stack_h: u16 = logo_h;
    if show_badge {
        stack_h += 2; // version pill + gap
    }
    if show_tagline {
        stack_h += 2; // gap + tagline
    }
    stack_h += 3; // gap + progress bar + percentage line
    if show_steps {
        stack_h += 2; // active status step + gap
    }
    stack_h += 2; // gap + credit caption

    let inner_h = area.height.saturating_sub(2);
    let mut y = area.y + 1 + inner_h.saturating_sub(stack_h) / 2;

    // 3. Version / protocol pill badge.
    if show_badge && y + 1 < area.y + area.height - 1 {
        let badge_alpha = ((t - 0.04) / 0.16).clamp(0.0, 1.0) * master_alpha;
        let pulse = 0.6 + 0.4 * ((tick as f32) * 0.22).sin();
        let dot_color = fade(GREEN, pulse * badge_alpha);
        let badge = Line::from(vec![
            Span::styled("● ", Style::default().fg(dot_color)),
            Span::styled(
                format!("v{APP_VERSION}"),
                Style::default()
                    .fg(fade(TEXT, badge_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  •  ", Style::default().fg(fade(MUTED, badge_alpha * 0.7))),
            Span::styled("TLS + E2EE", Style::default().fg(fade(CYAN, badge_alpha))),
            Span::styled("  •  ", Style::default().fg(fade(MUTED, badge_alpha * 0.7))),
            Span::styled(
                "OFFLINE LAN P2P",
                Style::default().fg(fade(INDIGO, badge_alpha)),
            ),
        ]);
        let badge_w = 38.min(area.width);
        let bx = area.x + area.width.saturating_sub(badge_w) / 2;
        frame.render_widget(
            Paragraph::new(badge).alignment(ratatui::layout::Alignment::Center),
            Rect::new(bx, y, badge_w, 1),
        );
        y += 2;
    }

    // 4. Hero OFFCORD wordmark (decrypt-in reveal + flowing gradient + specular glint).
    let logo_x = area.x + area.width.saturating_sub(logo_w) / 2;
    let reveal_end = 0.36;
    let shimmer_phase = (tick as f32) * 0.022;
    let glint_pos = ((tick as f32) * 0.045).rem_euclid(1.8) - 0.4;

    for (row_idx, row_str) in logo.iter().enumerate() {
        let ry = y + row_idx as u16;
        if ry >= area.y + area.height - 1 {
            break;
        }
        let mut spans = Vec::with_capacity(logo_w as usize);
        for (col_idx, target_ch) in row_str.chars().enumerate() {
            let nx = col_idx as f32 / (logo_w.max(1) as f32);
            let ny = row_idx as f32 / (logo_h.max(1) as f32);
            // Left-to-right diagonal wave reveal.
            let cell_unlock = (nx * 0.72 + ny * 0.28) * reveal_end;
            let settled = t >= cell_unlock + 0.05;
            let revealing = t >= cell_unlock && !settled;

            if target_ch == ' ' {
                spans.push(Span::raw(" "));
                continue;
            }

            if !settled && !revealing {
                // Dim pre-materialized silhouette hint.
                let h = cell_hash(col_idx, row_idx, tick / 3);
                if h % 13 == 0 {
                    let g = CIPHER_GLYPHS[h % CIPHER_GLYPHS.len()];
                    spans.push(Span::styled(
                        g.to_string(),
                        Style::default().fg(fade(SUBTLE, master_alpha)),
                    ));
                } else {
                    spans.push(Span::raw(" "));
                }
            } else if revealing {
                // Bright electric-cyan decrypt flash!
                let g = CIPHER_GLYPHS[cell_hash(col_idx, row_idx, tick) % CIPHER_GLYPHS.len()];
                spans.push(Span::styled(
                    g.to_string(),
                    Style::default()
                        .fg(fade(TEXT, master_alpha))
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                // Smooth multi-stop gradient flowing diagonally across the letters.
                let mut base = brand_gradient(nx * 0.85 + ny * 0.18 - shimmer_phase);
                // Specular highlight beam sweeping diagonally.
                let diag = nx * 0.9 + ny * 0.25;
                let dist = (diag - glint_pos).abs();
                if dist < 0.09 {
                    let boost = 1.0 - dist / 0.09;
                    base = lerp_rgb(base, (255, 255, 255), boost * 0.65);
                }
                // Slightly brighter on top strokes, deeper indigo on shadow strokes.
                let is_shadow = matches!(target_ch, '═' | '║' | '╗' | '╝' | '╚' | '╔');
                let shade = if is_shadow { 0.72 } else { 1.0 };
                let color = fade(base, master_alpha * shade);
                spans.push(Span::styled(
                    target_ch.to_string(),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(logo_x, ry, logo_w.min(area.width), 1),
        );
    }
    y += logo_h + 1;

    // 5. Tagline with smooth fade-in.
    if show_tagline && y < area.y + area.height - 1 {
        let tag_alpha = ((t - 0.16) / 0.20).clamp(0.0, 1.0) * master_alpha;
        let tagline = Line::from(vec![
            Span::styled(
                "NO INTERNET. ",
                Style::default()
                    .fg(fade(TEXT, tag_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "NO CLOUD. ",
                Style::default()
                    .fg(fade(CYAN, tag_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "JUST CONNECTION.",
                Style::default()
                    .fg(fade(GREEN, tag_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(tagline).alignment(ratatui::layout::Alignment::Center),
            Rect::new(area.x, y, area.width, 1),
        );
        y += 2;
    }

    // 6. High-precision sub-character gradient progress bar.
    let bar_w = (area.width.saturating_sub(14)).clamp(20, 52);
    let bar_x = area.x + area.width.saturating_sub(bar_w) / 2;
    let eased_p = ease_out_cubic((t / 0.90).clamp(0.0, 1.0));
    let fill_exact = eased_p * (bar_w as f32);
    let full_cells = fill_exact.floor() as usize;
    let rem_eighth = ((fill_exact - fill_exact.floor()) * 8.0).round() as usize;

    if y < area.y + area.height - 1 {
        let mut bar_spans = Vec::with_capacity(bar_w as usize + 2);
        for i in 0..bar_w as usize {
            let nx = i as f32 / (bar_w.max(1) as f32);
            if i < full_cells {
                let mut col = brand_gradient(nx * 0.7 - shimmer_phase * 1.4);
                // Bright photon pulse right at the leading edge.
                if full_cells.saturating_sub(i) <= 3 {
                    let glow = 1.0 - (full_cells - i) as f32 / 4.0;
                    col = lerp_rgb(col, (255, 255, 255), glow * 0.55);
                }
                bar_spans.push(Span::styled(
                    "█",
                    Style::default().fg(fade(col, master_alpha)),
                ));
            } else if i == full_cells && rem_eighth > 0 {
                let ch = PARTIAL_BLOCKS[rem_eighth.min(8)];
                bar_spans.push(Span::styled(
                    ch.to_string(),
                    Style::default().fg(fade((240, 250, 255), master_alpha)),
                ));
            } else {
                bar_spans.push(Span::styled(
                    "━",
                    Style::default().fg(fade(SUBTLE, master_alpha)),
                ));
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(bar_spans)),
            Rect::new(bar_x, y, bar_w, 1),
        );
        y += 1;
    }

    // 7. Percentage + active spinner / boot phase status line.
    if y < area.y + area.height - 1 {
        let pct = (eased_p * 100.0).round() as u16;
        let step_idx =
            ((eased_p * (BOOT_STEPS.len() as f32)).floor() as usize).min(BOOT_STEPS.len() - 1);
        let done = pct >= 100;
        let (icon, icon_col) = if done {
            ('✓', GREEN)
        } else {
            (SPINNER_FRAMES[(tick / 2) % SPINNER_FRAMES.len()], CYAN)
        };
        let label = if done {
            format!("Ready — welcome @{username}")
        } else {
            BOOT_STEPS[step_idx].to_string()
        };
        let status_line = Line::from(vec![
            Span::styled(
                format!("{icon} "),
                Style::default()
                    .fg(fade(icon_col, master_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(label, Style::default().fg(fade(MUTED, master_alpha))),
            Span::styled(
                format!("   {pct:>3}%"),
                Style::default()
                    .fg(fade(TEXT, master_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(status_line).alignment(ratatui::layout::Alignment::Center),
            Rect::new(area.x, y, area.width, 1),
        );
        y += if show_steps { 2 } else { 1 };
    }

    // 8. Completed mini-checklist line on taller terminals.
    if show_steps && y < area.y + area.height - 2 {
        let completed =
            ((eased_p * (BOOT_STEPS.len() as f32)).floor() as usize).min(BOOT_STEPS.len());
        let chips: &[&str] = &["VAULT", "ED25519", "TLS", "MDNS", "MESH"];
        let mut chip_spans = Vec::new();
        for (i, name) in chips.iter().enumerate() {
            if i > 0 {
                chip_spans.push(Span::styled("   ", Style::default()));
            }
            if i < completed {
                chip_spans.push(Span::styled(
                    format!("✓ {name}"),
                    Style::default().fg(fade(GREEN, master_alpha * 0.9)),
                ));
            } else if i == completed && eased_p < 1.0 {
                chip_spans.push(Span::styled(
                    format!("◈ {name}"),
                    Style::default()
                        .fg(fade(CYAN, master_alpha))
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                chip_spans.push(Span::styled(
                    format!("· {name}"),
                    Style::default().fg(fade(MUTED, master_alpha * 0.45)),
                ));
            }
        }
        frame.render_widget(
            Paragraph::new(Line::from(chip_spans)).alignment(ratatui::layout::Alignment::Center),
            Rect::new(area.x, y, area.width, 1),
        );
        y += 2;
    }

    // 9. Stylized credit caption: "Developed by Bunny & Lix".
    if y < area.y + area.height - 1 {
        let credit_alpha = ((t - 0.12) / 0.22).clamp(0.0, 1.0) * master_alpha;
        let star_pulse = 0.55 + 0.45 * ((tick as f32) * 0.18).sin();
        let name_glow = brand_gradient((tick as f32) * 0.015);
        let name_glow_b = brand_gradient((tick as f32) * 0.015 + 0.28);
        let caption = Line::from(vec![
            Span::styled(
                "✦  ",
                Style::default().fg(fade(CYAN, credit_alpha * star_pulse)),
            ),
            Span::styled(
                "Developed by ",
                Style::default().fg(fade(MUTED, credit_alpha)),
            ),
            Span::styled(
                "Bunny",
                Style::default()
                    .fg(fade(name_glow, credit_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" & ", Style::default().fg(fade(TEXT, credit_alpha))),
            Span::styled(
                "Lix",
                Style::default()
                    .fg(fade(name_glow_b, credit_alpha))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "  ✦",
                Style::default().fg(fade(GREEN, credit_alpha * star_pulse)),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(caption).alignment(ratatui::layout::Alignment::Center),
            Rect::new(area.x, y, area.width, 1),
        );
    }

    // 10. Quiet bottom skip hint right above bottom rail.
    if area.height >= 10 {
        let hint_y = area.y + area.height - 2;
        let hint_alpha = ((t - 0.20) / 0.20).clamp(0.0, 1.0) * master_alpha * 0.65;
        let hint = Line::from(vec![
            Span::styled(
                "Press any key to skip",
                Style::default().fg(fade(MUTED, hint_alpha)),
            ),
            Span::styled("  •  ", Style::default().fg(fade(SUBTLE, hint_alpha))),
            Span::styled(
                "F12 for Phoenix Mode",
                Style::default().fg(fade(MUTED, hint_alpha)),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(hint).alignment(ratatui::layout::Alignment::Center),
            Rect::new(area.x, hint_y, area.width, 1),
        );
    }
}

/// Renders an animated tri-color energy beam along the top or bottom border.
fn render_energy_rail(frame: &mut Frame<'_>, area: Rect, tick: usize, reverse: bool, alpha: f32) {
    let w = area.width as usize;
    let dir = if reverse { -1.0 } else { 1.0 };
    let phase = (tick as f32) * 0.025 * dir;
    let pulse_x = ((tick as f32) * 0.03 * dir).rem_euclid(1.0);
    let mut spans = Vec::with_capacity(w);
    for x in 0..w {
        let nx = x as f32 / (w.max(1) as f32);
        let mut col = brand_gradient(nx * 0.9 - phase);
        let dist = ((nx - pulse_x).abs()).min(1.0 - (nx - pulse_x).abs());
        if dist < 0.06 {
            let boost = 1.0 - dist / 0.06;
            col = lerp_rgb(col, (255, 255, 255), boost * 0.75);
        }
        spans.push(Span::styled(
            "▀",
            Style::default().fg(fade(col, alpha * 0.95)),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Renders subtle expanding sonar/mDNS rings + twinkling mesh constellation nodes.
fn render_background_fx(
    frame: &mut Frame<'_>,
    area: Rect,
    _progress: f32,
    tick: usize,
    alpha: f32,
) {
    if area.height < 6 || area.width < 20 {
        return;
    }
    let cx = area.width as f32 * 0.5;
    let cy = area.height as f32 * 0.5;
    let max_r = (cx.max(cy * 2.0)).max(12.0);
    let ring1 = ((tick as f32) * 0.85).rem_euclid(max_r);
    let ring2 = ((tick as f32) * 0.85 + max_r * 0.5).rem_euclid(max_r);

    let buf = frame.buffer_mut();
    for y in 1..area.height.saturating_sub(1) {
        let dy = (y as f32 - cy) * 2.0; // aspect ratio correction for terminal cells
        for x in 0..area.width {
            let dx = x as f32 - cx;
            let dist = (dx * dx + dy * dy).sqrt();

            // Check expanding sonar rings.
            let d1 = (dist - ring1).abs();
            let d2 = (dist - ring2).abs();
            let on_ring = d1 < 1.1 || d2 < 1.1;

            if on_ring {
                let ring_r = if d1 < d2 { ring1 } else { ring2 };
                let ring_fade = (1.0 - ring_r / max_r).clamp(0.0, 1.0);
                let col = lerp_rgb(INDIGO, CYAN, (ring_r / max_r).clamp(0.0, 1.0));
                let cell = &mut buf[(area.x + x, area.y + y)];
                cell.set_char('·');
                cell.set_fg(fade(col, alpha * ring_fade * 0.36));
                continue;
            }

            // Sparse twinkling outer constellation nodes (never clutter center).
            let norm_dist = (dist / max_r).clamp(0.0, 1.0);
            if norm_dist > 0.34 {
                let h = cell_hash(x as usize, y as usize, 42);
                if h % 79 == 0 {
                    let twinkle = 0.25
                        + 0.75 * (((tick as f32) * 0.14 + (h as f32) * 0.01).sin() * 0.5 + 0.5);
                    let glyph = if h % 3 == 0 {
                        '◇'
                    } else if h % 2 == 0 {
                        '·'
                    } else {
                        '+'
                    };
                    let col = if h % 2 == 0 { CYAN } else { INDIGO };
                    let cell = &mut buf[(area.x + x, area.y + y)];
                    cell.set_char(glyph);
                    cell.set_fg(fade(col, alpha * twinkle * 0.38));
                } else if x % 6 == 0 && y % 3 == 0 {
                    // Ultra-subtle architectural grid dots.
                    let cell = &mut buf[(area.x + x, area.y + y)];
                    cell.set_char('·');
                    cell.set_fg(fade(SUBTLE, alpha * 0.55));
                }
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
    fn splash_renders_caption_and_progress_without_panic() {
        for (w, h) in [(120, 36), (80, 24), (56, 16), (32, 10)] {
            let backend = TestBackend::new(w, h);
            let mut term = Terminal::new(backend).unwrap();
            for p in [0.0, 0.25, 0.55, 0.85, 1.0] {
                term.draw(|f| render_splash(f, p, (p * 60.0) as usize, "Bunny"))
                    .unwrap();
            }
            if w >= 56 && h >= 16 {
                term.draw(|f| render_splash(f, 0.75, 45, "Bunny")).unwrap();
                let text = buffer_text(&term);
                assert!(
                    text.contains("Developed by Bunny & Lix"),
                    "missing credit caption on {w}x{h}:\n{text}"
                );
                assert!(text.contains("Press any key to skip"));
            }
        }
    }
}
