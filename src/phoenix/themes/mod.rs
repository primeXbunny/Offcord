pub mod editor;
pub mod file_manager;
pub mod monitor;
pub mod network;

use ratatui::Frame;

use crate::phoenix::metrics::SystemMetricsSnapshot;
use crate::phoenix::state::PhoenixTheme;

/// Render the active Phoenix Mode theme.
/// PRIVACY INVARIANT: This signature intentionally accepts NO chat state, NO peer list,
/// NO room list, NO message history, and NO notification queue — making accidental leakage
/// impossible at the type level.
pub fn render_phoenix(frame: &mut Frame<'_>, theme: PhoenixTheme, metrics: &SystemMetricsSnapshot) {
    match theme {
        PhoenixTheme::Monitor => monitor::render(frame, metrics),
        PhoenixTheme::FileManager => file_manager::render(frame, metrics),
        PhoenixTheme::Network => network::render(frame, metrics),
        PhoenixTheme::Editor => editor::render(frame, metrics),
    }
}
