//! Transient status messages shown in the footer and detail view.

/// Lifetime of short notices (validation hints).
pub const NOTICE_SHORT_MS: u64 = 3_000;
/// Default lifetime of a notice.
pub const NOTICE_MS: u64 = 4_000;
/// Lifetime of notices about message delivery.
pub const NOTICE_LONG_MS: u64 = 5_000;
/// Lifetime of a failure, whose text can be long (it can also be read later, in the list of
/// errors).
pub const NOTICE_FAILURE_MS: u64 = 15_000;

/// Severity of a notice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// Progress or success.
    Info,
    /// Something failed.
    Error,
}

/// A message that disappears once `expires_at_ms` has passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Text to display.
    pub text: String,
    /// Severity.
    pub kind: NoticeKind,
    /// Unix time (ms) after which the notice is no longer shown.
    pub expires_at_ms: u64,
}

impl Notice {
    /// An informational notice living `ttl_ms` from `now_ms`.
    pub fn info(text: impl Into<String>, now_ms: u64, ttl_ms: u64) -> Self {
        Self {
            text: text.into(),
            kind: NoticeKind::Info,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        }
    }

    /// An error notice living `ttl_ms` from `now_ms`.
    pub fn error(text: impl Into<String>, now_ms: u64, ttl_ms: u64) -> Self {
        Self {
            kind: NoticeKind::Error,
            ..Self::info(text, now_ms, ttl_ms)
        }
    }

    /// Whether the notice is still visible at `now_ms`.
    pub fn is_active(&self, now_ms: u64) -> bool {
        now_ms < self.expires_at_ms
    }

    /// Whether the notice reports a failure.
    pub fn is_error(&self) -> bool {
        self.kind == NoticeKind::Error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_is_active_until_it_expires() {
        let notice = Notice::info("hi", 1_000, NOTICE_MS);
        assert!(notice.is_active(4_999));
        assert!(!notice.is_active(5_000));
    }

    #[test]
    fn error_notice_reports_error_kind() {
        assert!(Notice::error("boom", 0, 1).is_error());
        assert!(!Notice::info("ok", 0, 1).is_error());
    }

    #[test]
    fn expiry_saturates() {
        assert_eq!(
            Notice::info("x", u64::MAX, NOTICE_MS).expires_at_ms,
            u64::MAX
        );
    }
}
