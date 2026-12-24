use std::time::Instant;

/// Simple token-bucket rate limiter to guard against flooding by malicious LAN peers.
pub struct RateLimiter {
    capacity: f64,
    tokens: f64,
    refill_per_sec: f64,
    last_refill: Instant,
}

impl RateLimiter {
    pub fn new(per_sec: u32) -> Self {
        let cap = (per_sec.max(5) * 3) as f64;
        Self {
            capacity: cap,
            tokens: cap,
            refill_per_sec: per_sec.max(1) as f64,
            last_refill: Instant::now(),
        }
    }

    pub fn allow(&mut self) -> bool {
        self.allow_cost(1.0)
    }

    /// Consume `cost` tokens at once (used to rate-limit raw frame bytes before parsing).
    pub fn allow_cost(&mut self, cost: f64) -> bool {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        self.tokens = (self.tokens + elapsed * self.refill_per_sec).min(self.capacity);
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

/// Sanitize an untrusted remote string for terminal display: strips all control
/// characters (including ANSI escape bytes) and bounds the character count.
pub fn sanitize_remote_text(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Validate a room name (lowercase/ASCII/Unicode safe, no control chars, bounded length).
pub fn validate_room_name(name: &str) -> Result<String, &'static str> {
    let trimmed = name.trim().trim_start_matches('#');
    if trimmed.is_empty() {
        return Err("room name cannot be empty");
    }
    if trimmed.len() > 32 {
        return Err("room name cannot exceed 32 bytes");
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("room name cannot contain whitespace or control characters");
    }
    Ok(trimmed.to_string())
}

/// Validate outgoing/incoming chat text (non-empty, bounded length, strips ANSI escapes).
pub fn validate_text_message(text: &str) -> Result<String, &'static str> {
    if text.len() > 16 * 1024 {
        return Err("message exceeds 16 KiB limit");
    }
    // Strip control chars except newline and tab to protect terminal UI rendering.
    let cleaned: String = text
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect();
    if cleaned.trim().is_empty() {
        return Err("message cannot be empty");
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limiter_blocks_burst_overflow() {
        let mut rl = RateLimiter::new(5);
        let mut allowed = 0;
        for _ in 0..30 {
            if rl.allow() {
                allowed += 1;
            }
        }
        assert!((10..=16).contains(&allowed));
    }

    #[test]
    fn validation_strips_escape_and_checks_room() {
        assert_eq!(validate_room_name("#linux").unwrap(), "linux");
        assert!(validate_room_name("bad room").is_err());
        assert_eq!(validate_text_message("hi\x1b[31m!").unwrap(), "hi[31m!");
    }
}
