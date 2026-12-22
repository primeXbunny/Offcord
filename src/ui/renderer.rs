use ratatui::Frame;

use crate::app::state::AppState;
use crate::phoenix::themes::render_phoenix;
use crate::ui::normal::render_normal;

/// Strict rendering dispatcher.
/// When Phoenix Mode is active, ONLY the neutral Phoenix renderer receives control
/// and it is given ONLY neutral metrics + decoy terminal state (never chat state).
pub fn render_app(frame: &mut Frame<'_>, state: &AppState) {
    if state.phoenix.is_active() {
        render_phoenix(
            frame,
            state.phoenix.state.theme,
            &state.phoenix.metrics.latest,
            &state.phoenix.state.terminal,
        );
    } else {
        render_normal(frame, state);
    }
}
