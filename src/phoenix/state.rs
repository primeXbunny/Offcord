use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PhoenixTheme {
    #[default]
    Monitor,
    FileManager,
    Network,
    Editor,
}

impl PhoenixTheme {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "file_manager" | "files" | "fm" => PhoenixTheme::FileManager,
            "network" | "net" => PhoenixTheme::Network,
            "editor" | "edit" | "vi" => PhoenixTheme::Editor,
            _ => PhoenixTheme::Monitor,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            PhoenixTheme::Monitor => "monitor",
            PhoenixTheme::FileManager => "file_manager",
            PhoenixTheme::Network => "network",
            PhoenixTheme::Editor => "editor",
        }
    }

    pub fn next(&self) -> Self {
        match self {
            PhoenixTheme::Monitor => PhoenixTheme::FileManager,
            PhoenixTheme::FileManager => PhoenixTheme::Network,
            PhoenixTheme::Network => PhoenixTheme::Editor,
            PhoenixTheme::Editor => PhoenixTheme::Monitor,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PhoenixTerminalLine {
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct PhoenixTerminal {
    pub lines: Vec<PhoenixTerminalLine>,
    pub input: String,
    pub cursor: usize,
    pub running: bool,
    pub sim_command: Option<String>,
    pub sim_started_ms: Option<u64>,
    pub sim_next_idx: usize,
}

impl Default for PhoenixTerminal {
    fn default() -> Self {
        Self {
            lines: Vec::new(),
            input: String::new(),
            cursor: 0,
            running: false,
            sim_command: None,
            sim_started_ms: None,
            sim_next_idx: 0,
        }
    }
}

impl PhoenixTerminal {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn push_line<S: Into<String>>(&mut self, text: S) {
        self.lines.push(PhoenixTerminalLine { text: text.into() });
        if self.lines.len() > 400 {
            let drain = self.lines.len() - 400;
            self.lines.drain(0..drain);
        }
    }

    pub fn insert_char(&mut self, ch: char) {
        if self.running {
            return;
        }
        let byte_idx = self
            .input
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.input.len());
        self.input.insert(byte_idx, ch);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.running || self.cursor == 0 {
            return;
        }
        let prev = self.cursor - 1;
        if let Some((byte_idx, ch)) = self.input.char_indices().nth(prev) {
            let end = byte_idx + ch.len_utf8();
            self.input.drain(byte_idx..end);
            self.cursor = prev;
        }
    }

    pub fn delete(&mut self) {
        if self.running {
            return;
        }
        if let Some((byte_idx, ch)) = self.input.char_indices().nth(self.cursor) {
            let end = byte_idx + ch.len_utf8();
            self.input.drain(byte_idx..end);
        }
    }

    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn move_right(&mut self) {
        let len = self.input.chars().count();
        if self.cursor < len {
            self.cursor += 1;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.input.chars().count();
    }

    pub fn take_input(&mut self) -> String {
        let s = std::mem::take(&mut self.input);
        self.cursor = 0;
        s
    }
}

#[derive(Debug, Clone)]
pub struct PhoenixState {
    pub enabled: bool,
    pub active: bool,
    pub theme: PhoenixTheme,
    pub clear_terminal_on_enter: bool,
    pub show_branding: bool,
    pub silent_notifications: bool,
    pub activation_count: u64,
    pub terminal: PhoenixTerminal,
}

impl PhoenixState {
    pub fn new(
        enabled: bool,
        theme: PhoenixTheme,
        clear_terminal_on_enter: bool,
        show_branding: bool,
        silent_notifications: bool,
    ) -> Self {
        Self {
            enabled,
            active: false,
            theme,
            clear_terminal_on_enter,
            show_branding,
            silent_notifications,
            activation_count: 0,
            terminal: PhoenixTerminal::default(),
        }
    }
}
