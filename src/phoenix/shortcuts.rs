use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Parsed configurable shortcut binding for Phoenix Mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoenixShortcut {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl PhoenixShortcut {
    pub fn parse(spec: &str) -> Option<Self> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return None;
        }
        let parts: Vec<&str> = trimmed.split('+').map(|p| p.trim()).collect();
        let mut modifiers = KeyModifiers::NONE;
        let key_part = parts.last()?;
        for m in &parts[..parts.len() - 1] {
            match m.to_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= KeyModifiers::CONTROL,
                "alt" | "meta" => modifiers |= KeyModifiers::ALT,
                "shift" => modifiers |= KeyModifiers::SHIFT,
                _ => {}
            }
        }
        let upper = key_part.to_uppercase();
        let code = if let Some(num) = upper.strip_prefix('F') {
            if let Ok(n) = num.parse::<u8>() {
                if (1..=12).contains(&n) {
                    KeyCode::F(n)
                } else {
                    return None;
                }
            } else {
                return None;
            }
        } else if key_part.len() == 1 {
            let ch = key_part.chars().next()?;
            KeyCode::Char(ch.to_ascii_lowercase())
        } else if upper == "ESC" || upper == "ESCAPE" {
            KeyCode::Esc
        } else {
            return None;
        };
        Some(Self { code, modifiers })
    }

    pub fn matches(&self, event: &KeyEvent) -> bool {
        if event.code != self.code {
            return false;
        }
        match self.code {
            KeyCode::F(_) => true, // Allow function keys even if terminal adds quirks.
            KeyCode::Char(c) => {
                let ev_char_ok = match event.code {
                    KeyCode::Char(ec) => ec.eq_ignore_ascii_case(&c),
                    _ => false,
                };
                ev_char_ok && event.modifiers.contains(self.modifiers)
            }
            _ => event.modifiers == self.modifiers,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ShortcutMatcher {
    pub activate: PhoenixShortcut,
    pub unlock: PhoenixShortcut,
    pub fallback: PhoenixShortcut,
}

impl ShortcutMatcher {
    pub fn from_config(activate_spec: &str, unlock_spec: &str, fallback_spec: &str) -> Self {
        let activate = PhoenixShortcut::parse(activate_spec).unwrap_or(PhoenixShortcut {
            code: KeyCode::F(12),
            modifiers: KeyModifiers::NONE,
        });
        let unlock = PhoenixShortcut::parse(unlock_spec).unwrap_or(PhoenixShortcut {
            code: KeyCode::F(12),
            modifiers: KeyModifiers::NONE,
        });
        let fallback = PhoenixShortcut::parse(fallback_spec).unwrap_or(PhoenixShortcut {
            code: KeyCode::Char('p'),
            modifiers: KeyModifiers::CONTROL,
        });
        Self {
            activate,
            unlock,
            fallback,
        }
    }

    pub fn should_toggle(&self, currently_active: bool, event: &KeyEvent) -> bool {
        if self.fallback.matches(event) {
            return true;
        }
        if currently_active {
            self.unlock.matches(event)
        } else {
            self.activate.matches(event)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f12_and_fallback_toggle_phoenix() {
        let m = ShortcutMatcher::from_config("F12", "F12", "Ctrl+P");
        let f12 = KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE);
        let ctrl_p = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        let letter_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);

        assert!(m.should_toggle(false, &f12));
        assert!(m.should_toggle(true, &f12));
        assert!(m.should_toggle(false, &ctrl_p));
        assert!(m.should_toggle(true, &ctrl_p));
        assert!(!m.should_toggle(false, &letter_a));
    }
}
