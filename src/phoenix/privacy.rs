/// Privacy guard helpers for Phoenix Mode rendering.
/// Ensures no Offcord branding, chat names, sender names, or message previews
/// accidentally appear inside Phoenix buffers or status bars.
pub fn redact_status_text(raw: &str) -> String {
    let forbidden = [
        "offcord", "peer", "message", "room", "channel", "dm", "chat",
    ];
    let lower = raw.to_lowercase();
    if forbidden.iter().any(|w| lower.contains(w)) {
        "system ok".to_string()
    } else {
        raw.to_string()
    }
}

/// Explicitly document Phoenix's privacy boundary for audits/docs/tests.
pub const PHOENIX_LIMITATION_NOTICE: &str =
    "Phoenix Mode reduces accidental visual exposure only. It does not hide processes, files, network traffic, or terminal scrollback.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_strips_chat_terms() {
        assert_eq!(redact_status_text("3 peers connected"), "system ok");
        assert_eq!(redact_status_text("OFFCORD v0.1.0"), "system ok");
        assert_eq!(redact_status_text("nominal"), "nominal");
    }
}
