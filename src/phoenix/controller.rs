use crossterm::event::KeyEvent;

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
        let shortcuts = ShortcutMatcher::from_config(
            &cfg.activation_key,
            &cfg.unlock_key,
            &cfg.fallback_key,
        );
        Self {
            state,
            shortcuts,
            metrics: SystemMetricsCollector::new(),
            needs_terminal_clear: false,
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
        }
    }

    pub fn exit(&mut self) {
        if self.state.active {
            self.state.active = false;
            self.needs_terminal_clear = true;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyModifiers};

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
