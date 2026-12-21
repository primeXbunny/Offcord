use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct Notification {
    pub title: String,
    pub body: String,
    pub is_error: bool,
}

/// Manages transient UI notifications.
/// When silent mode is enabled (e.g. Phoenix Mode), chat notifications are suppressed
/// and never surfaced or leaked to the terminal screen.
pub struct NotificationManager {
    queue: VecDeque<Notification>,
    silent: bool,
    max_items: usize,
}

impl Default for NotificationManager {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationManager {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            silent: false,
            max_items: 8,
        }
    }

    pub fn set_silent(&mut self, silent: bool) {
        self.silent = silent;
        if silent {
            // Immediately drop any visible toast previews when entering Phoenix Mode.
            self.queue.clear();
        }
    }

    pub fn is_silent(&self) -> bool {
        self.silent
    }

    pub fn push(&mut self, title: impl Into<String>, body: impl Into<String>, is_error: bool) {
        if self.silent {
            return;
        }
        if self.queue.len() >= self.max_items {
            self.queue.pop_front();
        }
        self.queue.push_back(Notification {
            title: title.into(),
            body: body.into(),
            is_error,
        });
    }

    pub fn latest(&self) -> Option<&Notification> {
        if self.silent {
            None
        } else {
            self.queue.back()
        }
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }
}
