/// Notification policy enforced while Phoenix Mode is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoenixNotificationPolicy {
    Silent,
}

impl PhoenixNotificationPolicy {
    pub fn suppress_visual_alerts(&self) -> bool {
        true
    }
}
