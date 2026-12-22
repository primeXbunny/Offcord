pub mod monitor;

use ratatui::Frame;

use crate::phoenix::metrics::SystemMetricsSnapshot;
use crate::phoenix::state::{PhoenixTerminal, PhoenixTheme};

/// Render the active Phoenix Mode screen.
/// PRIVACY INVARIANT: This signature intentionally accepts NO chat state, NO peer list,
/// NO room list, NO message history, and NO notification queue — making accidental leakage
/// impossible at the type level.
pub fn render_phoenix(
    frame: &mut Frame<'_>,
    _theme: PhoenixTheme,
    metrics: &SystemMetricsSnapshot,
    terminal: &PhoenixTerminal,
) {
    // Single realistic terminal screen (old decoy theme animations removed).
    monitor::render(frame, metrics, terminal);
}
