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
pub struct PhoenixState {
    pub enabled: bool,
    pub active: bool,
    pub theme: PhoenixTheme,
    pub clear_terminal_on_enter: bool,
    pub show_branding: bool,
    pub silent_notifications: bool,
    pub activation_count: u64,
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
        }
    }
}
