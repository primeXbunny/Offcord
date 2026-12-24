use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::config::PhoenixConfig;
use crate::phoenix::metrics::SystemMetricsCollector;
use crate::phoenix::shortcuts::ShortcutMatcher;
use crate::phoenix::state::{PhoenixState, PhoenixTheme};

/// Coordinates Phoenix Mode transitions without touching networking or storage.
pub struct PhoenixController {
    pub state: PhoenixState,
    pub shortcuts: ShortcutMatcher,
    pub metrics: SystemMetricsCollector,
    pub needs_terminal_clear: bool,
    /// Decoy commands executed automatically on entering Phoenix Mode.
    auto_queue: Vec<String>,
}

impl PhoenixController {
    pub fn from_config(cfg: &PhoenixConfig) -> Self {
        let silent = cfg.notifications.eq_ignore_ascii_case("silent");
        let state = PhoenixState::new(
            cfg.enabled,
            PhoenixTheme::parse(&cfg.default_theme),
            cfg.clear_terminal_on_enter,
            cfg.show_branding,
            silent,
        );
        let shortcuts =
            ShortcutMatcher::from_config(&cfg.activation_key, &cfg.unlock_key, &cfg.fallback_key);
        Self {
            state,
            shortcuts,
            metrics: SystemMetricsCollector::new(),
            needs_terminal_clear: false,
            auto_queue: Vec::new(),
        }
    }

    pub fn is_active(&self) -> bool {
        self.state.active
    }

    pub fn handle_key(&mut self, event: &KeyEvent) -> bool {
        if !self.state.enabled {
            return false;
        }
        if self.shortcuts.should_toggle(self.state.active, event) {
            self.toggle();
            return true;
        }
        false
    }

    pub fn enter(&mut self, theme_override: Option<PhoenixTheme>) {
        if !self.state.enabled {
            return;
        }
        if let Some(t) = theme_override {
            self.state.theme = t;
        }
        if !self.state.active {
            self.state.active = true;
            self.state.activation_count = self.state.activation_count.saturating_add(1);
            if self.state.clear_terminal_on_enter {
                self.needs_terminal_clear = true;
            }
            self.metrics.refresh();
            self.bootstrap_terminal();
            // No typing needed: the decoy immediately runs an apt update + upgrade.
            self.auto_queue.clear();
            if !self.state.terminal.running {
                self.auto_queue.push("sudo apt update".to_string());
                self.auto_queue.push("sudo apt upgrade -y".to_string());
                self.run_next_auto();
            }
        }
    }

    pub fn exit(&mut self) {
        if self.state.active {
            self.state.active = false;
            self.needs_terminal_clear = true;
            self.state.terminal.running = false;
            self.state.terminal.sim_command = None;
            self.state.terminal.sim_started_ms = None;
            self.state.terminal.sim_next_idx = 0;
            self.auto_queue.clear();
        }
    }

    pub fn toggle(&mut self) {
        if self.state.active {
            self.exit();
        } else {
            self.enter(None);
        }
    }

    pub fn cycle_theme(&mut self) {
        self.state.theme = self.state.theme.next();
    }

    pub fn set_theme(&mut self, theme: PhoenixTheme) {
        self.state.theme = theme;
    }

    pub fn take_clear_request(&mut self) -> bool {
        let req = self.needs_terminal_clear;
        self.needs_terminal_clear = false;
        req
    }

    pub fn tick_metrics(&mut self) {
        if self.state.active {
            self.metrics.refresh();
        }
    }

    fn now_ms() -> u64 {
        chrono::Local::now().timestamp_millis().max(0) as u64
    }

    fn prompt(&self) -> String {
        format!("user@{}:~$ ", self.metrics.latest.hostname)
    }

    fn bootstrap_terminal(&mut self) {
        let t = &mut self.state.terminal;
        if !t.lines.is_empty() || t.running || t.sim_command.is_some() {
            return;
        }
        // Start with a normal shell prompt only (no app branding / no hints).
        t.push_line("");
    }

    pub fn handle_terminal_key(&mut self, key: &KeyEvent) -> bool {
        if !self.is_active() {
            return false;
        }
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.state.terminal.running {
                    self.auto_queue.clear();
                    let t = &mut self.state.terminal;
                    t.running = false;
                    t.sim_command = None;
                    t.sim_started_ms = None;
                    t.sim_next_idx = 0;
                    t.push_line("^C");
                } else {
                    let line = format!("{}{}", self.prompt(), self.state.terminal.input.clone());
                    let t = &mut self.state.terminal;
                    t.push_line(line);
                    t.input.clear();
                    t.cursor = 0;
                }
                true
            }
            KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.state.terminal.lines.clear();
                true
            }
            KeyCode::Enter => {
                self.submit_terminal_input();
                true
            }
            KeyCode::Backspace => {
                self.state.terminal.backspace();
                true
            }
            KeyCode::Delete => {
                self.state.terminal.delete();
                true
            }
            KeyCode::Left => {
                self.state.terminal.move_left();
                true
            }
            KeyCode::Right => {
                self.state.terminal.move_right();
                true
            }
            KeyCode::Home => {
                self.state.terminal.move_home();
                true
            }
            KeyCode::End => {
                self.state.terminal.move_end();
                true
            }
            KeyCode::Char(ch) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.state.terminal.insert_char(ch);
                true
            }
            _ => false,
        }
    }

    fn submit_terminal_input(&mut self) {
        if self.state.terminal.running {
            return;
        }
        let cmd_raw = self.state.terminal.take_input();
        let cmd = cmd_raw.trim().to_string();
        let prompt = self.prompt();
        self.state.terminal.push_line(format!("{prompt}{cmd_raw}"));

        if cmd.is_empty() {
            return;
        }

        let lower = cmd.to_lowercase();
        match lower.as_str() {
            "help" => {
                self.state.terminal.push_line(
                    "Commands: sudo apt update, sudo apt upgrade -y, clear, help, uname -a",
                );
            }
            "clear" => {
                self.state.terminal.lines.clear();
            }
            "uname -a" => {
                let m = &self.metrics.latest;
                self.state.terminal.push_line(format!(
                    "Linux {} {} {} GNU/Linux",
                    m.hostname, m.kernel, m.arch
                ));
            }
            "ls" => {
                self.state
                    .terminal
                    .push_line("Desktop  Documents  Downloads  projects  notes.txt");
            }
            "pwd" => {
                self.state.terminal.push_line("/home/user");
            }
            "whoami" => {
                self.state.terminal.push_line("user");
            }
            "sudo apt update" | "apt update" => {
                self.start_simulation("update");
            }
            "sudo apt upgrade"
            | "sudo apt upgrade -y"
            | "apt upgrade"
            | "apt upgrade -y"
            | "sudo apt update && sudo apt upgrade -y" => {
                self.start_simulation("upgrade");
            }
            _ if lower.starts_with("sudo apt ") || lower.starts_with("apt ") => {
                self.start_simulation("update");
            }
            _ => {
                self.state
                    .terminal
                    .push_line(format!("bash: {}: command not found", cmd));
            }
        }
    }

    /// Runs the next queued decoy command, printing it after a shell prompt first.
    fn run_next_auto(&mut self) {
        if self.state.terminal.running {
            return;
        }
        if self.auto_queue.is_empty() {
            return;
        }
        let cmd = self.auto_queue.remove(0);
        let prompt = self.prompt();
        self.state.terminal.push_line(format!("{prompt}{cmd}"));
        let kind = if cmd.contains("upgrade") {
            "upgrade"
        } else {
            "update"
        };
        self.start_simulation(kind);
    }

    fn start_simulation(&mut self, kind: &str) {
        let t = &mut self.state.terminal;
        t.running = true;
        t.sim_command = Some(kind.to_string());
        t.sim_started_ms = Some(Self::now_ms());
        t.sim_next_idx = 0;
    }

    fn script_for(kind: &str) -> Vec<(u64, &'static str)> {
        match kind {
            "update" => vec![
                (0, "[sudo] password for user: "),
                (250, "Hit:1 http://archive.ubuntu.com/ubuntu noble InRelease"),
                (450, "Get:2 http://archive.ubuntu.com/ubuntu noble-updates InRelease [126 kB]"),
                (700, "Get:3 http://security.ubuntu.com/ubuntu noble-security InRelease [126 kB]"),
                (950, "Get:4 http://archive.ubuntu.com/ubuntu noble-updates/main amd64 Packages [1,482 kB]"),
                (1200, "Get:5 http://archive.ubuntu.com/ubuntu noble-updates/universe amd64 Packages [1,106 kB]"),
                (1500, "Fetched 2,840 kB in 1s (2,913 kB/s)"),
                (1700, "Reading package lists... Done"),
                (1900, "Building dependency tree... Done"),
                (2100, "Reading state information... Done"),
                (2300, "All packages are up to date."),
            ],
            _ => vec![
                (0, "Reading package lists... Done"),
                (150, "Building dependency tree... Done"),
                (300, "Reading state information... Done"),
                (450, "Calculating upgrade... Done"),
                (600, "The following packages will be upgraded:"),
                (700, "  libssl3t64 openssl ca-certificates curl libcurl4t64 tzdata systemd libsystemd0"),
                (850, "8 upgraded, 0 newly installed, 0 to remove and 0 not upgraded."),
                (1000, "Need to get 6,214 kB of archives."),
                (1150, "After this operation, 12.3 kB of additional disk space will be used."),
                (1300, "Get:1 http://archive.ubuntu.com/ubuntu noble-updates/main amd64 libsystemd0 amd64 255.4-1ubuntu8.6 [433 kB]"),
                (1450, "Get:2 http://archive.ubuntu.com/ubuntu noble-updates/main amd64 systemd amd64 255.4-1ubuntu8.6 [3,470 kB]"),
                (1600, "Get:3 http://archive.ubuntu.com/ubuntu noble-updates/main amd64 libssl3t64 amd64 3.0.13-0ubuntu3.5 [1,940 kB]"),
                (1750, "Get:4 http://archive.ubuntu.com/ubuntu noble-updates/main amd64 openssl amd64 3.0.13-0ubuntu3.5 [1,003 kB]"),
                (1900, "Fetched 6,214 kB in 1s (7,821 kB/s)"),
                (2050, "(Reading database ... 184321 files and directories currently installed.)"),
                (2200, "Preparing to unpack .../libsystemd0_255.4-1ubuntu8.6_amd64.deb ..."),
                (2350, "Unpacking libsystemd0:amd64 (255.4-1ubuntu8.6) over (255.4-1ubuntu8.4) ..."),
                (2500, "Setting up libsystemd0:amd64 (255.4-1ubuntu8.6) ..."),
                (2650, "Preparing to unpack .../openssl_3.0.13-0ubuntu3.5_amd64.deb ..."),
                (2800, "Unpacking openssl (3.0.13-0ubuntu3.5) over (3.0.13-0ubuntu3.4) ..."),
                (2950, "Setting up openssl (3.0.13-0ubuntu3.5) ..."),
                (3100, "Processing triggers for man-db (2.12.0-4build2) ..."),
                (3250, "Processing triggers for libc-bin (2.39-0ubuntu8.3) ..."),
                (3400, "done."),
            ],
        }
    }

    pub fn tick_terminal(&mut self) {
        if !self.state.active || !self.state.terminal.running {
            return;
        }
        let Some(start) = self.state.terminal.sim_started_ms else {
            return;
        };
        let Some(kind) = self.state.terminal.sim_command.clone() else {
            return;
        };
        let script = Self::script_for(&kind);
        let elapsed = Self::now_ms().saturating_sub(start);

        while self.state.terminal.sim_next_idx < script.len() {
            let (at, line) = script[self.state.terminal.sim_next_idx];
            if elapsed < at {
                break;
            }
            self.state.terminal.push_line(line);
            self.state.terminal.sim_next_idx += 1;
        }

        if self.state.terminal.sim_next_idx >= script.len() {
            self.state.terminal.running = false;
            self.state.terminal.sim_command = None;
            self.state.terminal.sim_started_ms = None;
            self.state.terminal.sim_next_idx = 0;
            // Chain straight into the next queued command (update -> upgrade).
            self.run_next_auto();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};

    #[test]
    fn entering_phoenix_auto_runs_update_then_upgrade() {
        let cfg = PhoenixConfig::default();
        let mut ctrl = PhoenixController::from_config(&cfg);
        ctrl.enter(None);

        // First command is printed and starts running without any typing.
        assert!(ctrl.state.terminal.running);
        assert_eq!(ctrl.state.terminal.sim_command.as_deref(), Some("update"));
        assert!(ctrl
            .state
            .terminal
            .lines
            .last()
            .unwrap()
            .text
            .ends_with("sudo apt update"));

        // Force the update script to finish: upgrade starts automatically.
        ctrl.state.terminal.sim_started_ms = Some(0);
        ctrl.tick_terminal();
        assert_eq!(ctrl.state.terminal.sim_command.as_deref(), Some("upgrade"));
        assert!(ctrl
            .state
            .terminal
            .lines
            .iter()
            .any(|l| l.text.ends_with("sudo apt upgrade -y")));

        // Finishing the upgrade ends the auto sequence.
        ctrl.state.terminal.sim_started_ms = Some(0);
        ctrl.tick_terminal();
        assert!(!ctrl.state.terminal.running);
        assert!(ctrl.auto_queue.is_empty());

        // Ctrl+C during the sequence cancels the rest of the queue.
        ctrl.exit();
        ctrl.enter(None);
        assert!(ctrl.state.terminal.running);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(ctrl.handle_terminal_key(&ctrl_c));
        assert!(!ctrl.state.terminal.running);
        assert!(ctrl.auto_queue.is_empty());
    }

    #[test]
    fn repeated_f12_toggles_cleanly() {
        let cfg = PhoenixConfig::default();
        let mut ctrl = PhoenixController::from_config(&cfg);
        let f12 = KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE);

        assert!(!ctrl.is_active());
        assert!(ctrl.handle_key(&f12));
        assert!(ctrl.is_active());
        assert!(ctrl.take_clear_request());
        assert_eq!(ctrl.state.activation_count, 1);

        assert!(ctrl.handle_key(&f12));
        assert!(!ctrl.is_active());
        assert!(ctrl.take_clear_request());

        for _ in 0..10 {
            assert!(ctrl.handle_key(&f12));
        }
        assert!(!ctrl.is_active());
        assert_eq!(ctrl.state.activation_count, 6);
    }
}
