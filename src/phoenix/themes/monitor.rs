use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Gauge, Paragraph, Wrap},
    Frame,
};

use crate::phoenix::metrics::{format_uptime, SystemMetricsSnapshot};

const BG: Color = Color::Rgb(10, 12, 14);
const PANEL_BG: Color = Color::Rgb(14, 17, 20);
const GREEN: Color = Color::Rgb(120, 220, 120);
const AMBER: Color = Color::Rgb(245, 196, 94);
const RED: Color = Color::Rgb(255, 120, 120);
const TEXT: Color = Color::Rgb(220, 224, 228);
const MUTED: Color = Color::Rgb(130, 140, 150);
const BORDER: Color = Color::Rgb(55, 65, 75);

struct Pkg<'a> {
    name: &'a str,
    old: &'a str,
    new: &'a str,
    size_kb: u64,
}

pub fn render(frame: &mut Frame<'_>, m: &SystemMetricsSnapshot) {
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(BG).fg(TEXT)), area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(3),
            Constraint::Length(1),
        ])
        .split(area);

    let clock = chrono::Local::now().format("%H:%M:%S");
    let header = Line::from(vec![
        Span::styled(" apt ", Style::default().bg(GREEN).fg(BG).add_modifier(Modifier::BOLD)),
        Span::styled("  package manager  ", Style::default().fg(TEXT).add_modifier(Modifier::BOLD)),
        Span::styled(format!("host: {}  ", m.hostname), Style::default().fg(MUTED)),
        Span::styled(format!("up: {}  ", format_uptime(m.uptime_secs)), Style::default().fg(MUTED)),
        Span::styled(clock.to_string(), Style::default().fg(AMBER)),
    ]);
    frame.render_widget(Paragraph::new(header).style(Style::default().bg(PANEL_BG)), rows[0]);

    let packages: Vec<Pkg<'static>> = vec![
        Pkg { name: "libsystemd0", old: "255.4-1ubuntu8.4", new: "255.4-1ubuntu8.6", size_kb: 433 },
        Pkg { name: "libnss-systemd", old: "255.4-1ubuntu8.4", new: "255.4-1ubuntu8.6", size_kb: 159 },
        Pkg { name: "systemd", old: "255.4-1ubuntu8.4", new: "255.4-1ubuntu8.6", size_kb: 3470 },
        Pkg { name: "udev", old: "255.4-1ubuntu8.4", new: "255.4-1ubuntu8.6", size_kb: 1870 },
        Pkg { name: "libssl3t64", old: "3.0.13-0ubuntu3.4", new: "3.0.13-0ubuntu3.5", size_kb: 1940 },
        Pkg { name: "openssl", old: "3.0.13-0ubuntu3.4", new: "3.0.13-0ubuntu3.5", size_kb: 1003 },
        Pkg { name: "ca-certificates", old: "20240203", new: "20240203ubuntu1", size_kb: 160 },
        Pkg { name: "openssh-client", old: "1:9.6p1-3ubuntu13.4", new: "1:9.6p1-3ubuntu13.5", size_kb: 905 },
        Pkg { name: "curl", old: "8.5.0-2ubuntu10.4", new: "8.5.0-2ubuntu10.5", size_kb: 227 },
        Pkg { name: "libcurl4t64", old: "8.5.0-2ubuntu10.4", new: "8.5.0-2ubuntu10.5", size_kb: 341 },
        Pkg { name: "tzdata", old: "2024a-2ubuntu1", new: "2024a-3ubuntu1.1", size_kb: 273 },
        Pkg { name: "linux-firmware", old: "20240318.git3b128b60-0ubuntu2.3", new: "20240318.git3b128b60-0ubuntu2.4", size_kb: 47200 },
    ];

    let total_kb: u64 = packages.iter().map(|p| p.size_kb).sum();
    let total = packages.len();
    let now_ms = chrono::Local::now().timestamp_millis().max(0) as u64;
    let cycle_ms: u64 = 38_000; // full demo cycle (sped up)
    let t = now_ms % cycle_ms;
    // 0: prep, 1: download, 2: install/unpack, 3: done
    let phase = if t < 1_200 { 0 } else if t < 8_500 { 1 } else if t < 32_000 { 2 } else { 3 };

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("root@", Style::default().fg(GREEN)),
        Span::styled(m.hostname.clone(), Style::default().fg(GREEN)),
        Span::styled(":~# ", Style::default().fg(GREEN)),
        Span::styled("sudo apt-get upgrade -y", Style::default().fg(TEXT)),
    ]));
    lines.push(Line::from(Span::styled("Reading package lists... Done", Style::default().fg(TEXT))));
    lines.push(Line::from(Span::styled("Building dependency tree... Done", Style::default().fg(TEXT))));
    lines.push(Line::from(Span::styled("Reading state information... Done", Style::default().fg(TEXT))));
    lines.push(Line::from(Span::styled("Calculating upgrade... Done", Style::default().fg(TEXT))));
    lines.push(Line::from(Span::styled(
        format!("The following packages will be upgraded:"),
        Style::default().fg(TEXT),
    )));
    lines.push(Line::from(Span::styled(
        format!("  {}", packages.iter().map(|p| p.name).collect::<Vec<_>>().join(" ")),
        Style::default().fg(AMBER),
    )));
    lines.push(Line::from(Span::styled(
        format!("{total} upgraded, 0 newly installed, 0 to remove and 0 not upgraded."),
        Style::default().fg(TEXT),
    )));
    lines.push(Line::from(Span::styled(
        format!("Need to get {} MB of archives.", total_kb / 1024),
        Style::default().fg(TEXT),
    )));
    lines.push(Line::from(Span::styled(
        "After this operation, 52.2 kB of additional disk space will be used.",
        Style::default().fg(MUTED),
    )));
    lines.push(Line::from(""));

    let (done_count, overall, status_label): (usize, f64, String);

    if phase == 0 {
        lines.push(Line::from(Span::styled("Get:0 preparing repositories...", Style::default().fg(MUTED))));
        done_count = 0;
        overall = 0.01;
        status_label = "Preparing...".to_string();
    } else if phase == 1 {
        // Download phase
        let dl_tick_ms = t.saturating_sub(1_200);
        let dl_span_ms = 7_300u64;
        let dl_tick = (dl_tick_ms / 1000) as u64;
        let dl_progress = (dl_tick_ms as f64 / dl_span_ms as f64).clamp(0.0, 1.0);
        let downloaded_kb = (total_kb as f64 * dl_progress) as u64;
        let speed_kb_s = 8200u64 + ((now_ms / 500) % 8) * 450;
        let eta = total_kb.saturating_sub(downloaded_kb) / speed_kb_s.max(1);

        // Show last few Get lines
        let visible_gets = ((dl_progress * total as f64).ceil() as usize).min(total).max(1);
        let start = visible_gets.saturating_sub(5);
        for (i, p) in packages.iter().enumerate().take(visible_gets).skip(start) {
            let mirror = "http://archive.ubuntu.com/ubuntu";
            lines.push(Line::from(vec![
                Span::styled(format!("Get:{} ", i + 1), Style::default().fg(MUTED)),
                Span::styled(format!("{mirror} noble-updates/main amd64 {} amd64 {}", p.name, p.new), Style::default().fg(TEXT)),
                Span::styled(format!("[{} kB]", p.size_kb), Style::default().fg(AMBER)),
            ]));
        }

        lines.push(Line::from(""));
        let bar_w: usize = 28;
        let filled = ((dl_progress * bar_w as f64).round() as usize).min(bar_w);
        let mut bar = String::new();
        for i in 0..bar_w { bar.push(if i < filled { '#' } else { '.' }); }
        lines.push(Line::from(vec![
            Span::styled("Progress: ", Style::default().fg(MUTED)),
            Span::styled(format!("[{bar}]"), Style::default().fg(GREEN)),
            Span::styled(format!(" {:>3.0}% ", dl_progress * 100.0), Style::default().fg(TEXT)),
            Span::styled(format!("{:.1}/{:.1} MB  {speed_kb_s} kB/s", downloaded_kb as f64 / 1024.0, total_kb as f64 / 1024.0), Style::default().fg(MUTED)),
        ]));
        lines.push(Line::from(Span::styled(
            format!("Fetched {:.1} MB in {}s ({} kB/s)", downloaded_kb as f64 / 1024.0, dl_tick.max(1), speed_kb_s),
            Style::default().fg(GREEN),
        )));
        if dl_progress < 1.0 {
            lines.push(Line::from(Span::styled(format!("ETA {eta}s remaining..."), Style::default().fg(MUTED))));
        } else {
            lines.push(Line::from(Span::styled("Download complete.", Style::default().fg(GREEN))));
        }
        done_count = 0;
        overall = dl_progress * 0.45; // download is 45% of overall
        status_label = format!("Downloading packages... {:.0}%", dl_progress * 100.0);
    } else if phase == 2 {
        // Install / unpack phase (realistic dpkg flow)
        let inst_tick_ms = t.saturating_sub(8_500);
        let inst_span_ms = 23_500u64;
        let inst_progress = (inst_tick_ms as f64 / inst_span_ms as f64).clamp(0.0, 1.0);
        done_count = ((inst_progress * total as f64).floor() as usize).min(total);
        let current_idx = done_count.min(total.saturating_sub(1));
        let pkg_progress = ((inst_progress * total as f64) - done_count as f64).clamp(0.0, 1.0);

        lines.push(Line::from(Span::styled(
            format!("Fetched {:.1} MB in 6s ({} kB/s)", total_kb as f64 / 1024.0, 8200u64 + ((now_ms / 500) % 8) * 450),
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(Span::styled(
            "Reading changelogs... Done",
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(Span::styled(
            "(Reading database ... 184321 files and directories currently installed.)",
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(Span::styled(
            "Preconfiguring packages ...",
            Style::default().fg(MUTED),
        )));

        // Show recently completed packages (compact, like real terminal scroll)
        let show_start = done_count.saturating_sub(2);
        for p in packages.iter().take(done_count).skip(show_start) {
            lines.push(Line::from(vec![
                Span::styled("Preparing to unpack ", Style::default().fg(MUTED)),
                Span::styled(format!(".../{}_{}_amd64.deb ...", p.name, p.new), Style::default().fg(TEXT)),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Unpacking ", Style::default().fg(TEXT)),
                Span::styled(format!("{} ({})", p.name, p.new), Style::default().fg(TEXT)),
                Span::styled(format!(" over ({}) ...", p.old), Style::default().fg(MUTED)),
            ]));
            lines.push(Line::from(vec![
                Span::styled("Setting up ", Style::default().fg(TEXT)),
                Span::styled(format!("{} ({}) ...", p.name, p.new), Style::default().fg(GREEN)),
            ]));
        }

        let mut current_action = "Finalizing".to_string();
        if done_count < total {
            let p = &packages[current_idx];
            lines.push(Line::from(vec![
                Span::styled("Preparing to unpack ", Style::default().fg(MUTED)),
                Span::styled(format!(".../{}_{}_amd64.deb ...", p.name, p.new), Style::default().fg(TEXT)),
            ]));
            if pkg_progress < 0.45 {
                current_action = format!("Unpacking {}", p.name);
                lines.push(Line::from(vec![
                    Span::styled("Unpacking ", Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("{} ({})", p.name, p.new), Style::default().fg(AMBER)),
                    Span::styled(format!(" over ({}) ...", p.old), Style::default().fg(MUTED)),
                ]));
            } else if pkg_progress < 0.85 {
                current_action = format!("Setting up {}", p.name);
                lines.push(Line::from(vec![
                    Span::styled("Unpacking ", Style::default().fg(TEXT)),
                    Span::styled(format!("{} ({})", p.name, p.new), Style::default().fg(TEXT)),
                    Span::styled(format!(" over ({}) ...", p.old), Style::default().fg(MUTED)),
                ]));
                lines.push(Line::from(vec![
                    Span::styled("Setting up ", Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("{} ({}) ...", p.name, p.new), Style::default().fg(AMBER)),
                ]));
            } else {
                current_action = format!("Processing triggers for {}", p.name);
                lines.push(Line::from(vec![
                    Span::styled("Setting up ", Style::default().fg(TEXT)),
                    Span::styled(format!("{} ({}) ...", p.name, p.new), Style::default().fg(GREEN)),
                ]));
                lines.push(Line::from(vec![
                    Span::styled("Processing triggers for ", Style::default().fg(MUTED)),
                    Span::styled("libc-bin (2.39-0ubuntu8.3) ...", Style::default().fg(MUTED)),
                ]));
            }

            // In-terminal style per-package progress bar (like dpkg/apt progress line)
            let bar_w: usize = 28;
            let filled = ((pkg_progress * bar_w as f64).round() as usize).min(bar_w);
            let mut bar = String::new();
            for i in 0..bar_w { bar.push(if i < filled { '#' } else { '.' }); }
            let pct = (pkg_progress * 100.0) as u8;
            lines.push(Line::from(vec![
                Span::styled("Progress: ", Style::default().fg(MUTED)),
                Span::styled(format!("[{bar}]"), Style::default().fg(GREEN)),
                Span::styled(format!(" {pct:>3}% "), Style::default().fg(TEXT)),
                Span::styled(format!("({}/{})", done_count + 1, total), Style::default().fg(MUTED)),
            ]));
        }

        status_label = if done_count < total {
            format!("{current_action} ({}/{})", done_count + 1, total)
        } else {
            "Processing triggers...".to_string()
        };
        overall = 0.45 + inst_progress * 0.55;
    } else {
        // Done
        done_count = total;
        overall = 1.0;
        lines.push(Line::from(Span::styled(
            format!("Fetched {:.1} MB in 11s (5200 kB/s)", total_kb as f64 / 1024.0),
            Style::default().fg(MUTED),
        )));
        lines.push(Line::from(Span::styled(
            "(Reading database ... 184321 files and directories currently installed.)",
            Style::default().fg(MUTED),
        )));
        // show last 2 packages summary
        for p in packages.iter().rev().take(2).rev() {
            lines.push(Line::from(vec![
                Span::styled("Setting up ", Style::default().fg(TEXT)),
                Span::styled(format!("{} ({}) ...", p.name, p.new), Style::default().fg(GREEN)),
            ]));
        }
        lines.push(Line::from(Span::styled("Processing triggers for man-db (2.12.0-4build2) ...", Style::default().fg(MUTED))));
        lines.push(Line::from(Span::styled("Processing triggers for libc-bin (2.39-0ubuntu8.3) ...", Style::default().fg(MUTED))));
        lines.push(Line::from(Span::styled("Processing triggers for ca-certificates (20240203ubuntu1) ...", Style::default().fg(MUTED))));
        lines.push(Line::from(Span::styled("Updating certificates in /etc/ssl/certs... 0 added, 0 removed; done.", Style::default().fg(MUTED))));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "✔ Done. 0 packages can be upgraded.",
            Style::default().fg(GREEN).add_modifier(Modifier::BOLD),
        )));
        status_label = "Finished".to_string();
    }

    // Keep the log readable on small terminals: show the tail.
    let max_lines = rows[1].height.saturating_sub(2) as usize; // border
    let visible: Vec<Line> = if lines.len() > max_lines && max_lines > 0 {
        lines.split_off(lines.len() - max_lines)
    } else {
        lines
    };

    let title = if phase == 1 {
        " Downloading packages "
    } else if phase == 2 {
        " Installing updates "
    } else if phase == 3 {
        " Installation complete "
    } else {
        " apt upgrade "
    };

    let log = Paragraph::new(visible)
        .block(
            Block::default()
                .title(Span::styled(title, Style::default().fg(GREEN).add_modifier(Modifier::BOLD)))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(log, rows[1]);

    let pct = (overall * 100.0).clamp(0.0, 100.0);
    let label = format!(" {status_label}  [{}/{}] {pct:.0}% ", done_count.min(total), total);
    let gauge_color = if phase == 3 { GREEN } else if pct > 90.0 { AMBER } else { GREEN };
    let gauge = Gauge::default()
        .block(
            Block::default()
                .title(Span::styled(" Progress ", Style::default().fg(MUTED)))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(BORDER))
                .style(Style::default().bg(PANEL_BG)),
        )
        .gauge_style(Style::default().fg(gauge_color).bg(Color::Rgb(30, 40, 35)))
        .ratio(overall.clamp(0.0, 1.0))
        .label(label);
    frame.render_widget(gauge, rows[2]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" Progress: ", Style::default().fg(MUTED)),
            Span::styled(format!("[{:.0}%] ", pct), Style::default().fg(GREEN)),
            Span::styled("Reading package lists... ", Style::default().fg(MUTED)),
            Span::styled("F10", Style::default().fg(AMBER)),
            Span::styled(" view  ", Style::default().fg(MUTED)),
            Span::styled("F12", Style::default().fg(AMBER)),
            Span::styled(" toggle", Style::default().fg(MUTED)),
        ]))
        .style(Style::default().bg(PANEL_BG)),
        rows[3],
    );

    // avoid unused warning in some builds
    let _ = RED;
}
