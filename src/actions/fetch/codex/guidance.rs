//! Hints from the final Codex diagnostic. Only a verified receipt can establish
//! the exit status. Runner text never authorizes or schedules another request.

use serde::Serialize;

#[derive(Clone, Copy, PartialEq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    RateLimited,
    UsageLimit,
    Unknown,
}

#[derive(Serialize, Debug)]
pub(crate) struct Guidance {
    reason: Reason,
    patch_available: bool,
    retry_after_seconds: Option<u32>,
}

impl Guidance {
    pub(super) fn from_exit(exit: u8, stderr: &[u8], patch_available: bool) -> Option<Self> {
        if exit == 0 {
            return None;
        }
        let message = stderr
            .rsplit(|b| *b == b'\n')
            .find_map(|line| line.strip_prefix(b"ERROR: "))
            .filter(|line| line.len() <= 8192)
            .and_then(|line| std::str::from_utf8(line).ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        let reason = if [
            "you’ve hit your usage limit",
            "you've hit your usage limit",
            "quota exceeded.",
            "insufficient_quota",
            "usage_limit_reached",
            "credit_balance_exhausted",
        ]
        .iter()
        .any(|prefix| message.starts_with(prefix))
        {
            Reason::UsageLimit
        } else if [
            "rate limit exceeded",
            "rate_limit_exceeded",
            "rate limit reached",
            "unexpected status 429",
            "429 too many requests",
        ]
        .iter()
        .any(|prefix| message.starts_with(prefix))
        {
            Reason::RateLimited
        } else {
            Reason::Unknown
        };
        let retry_after_seconds = if reason == Reason::RateLimited {
            delay(&message)
        } else {
            None
        };
        Some(Self {
            reason,
            patch_available,
            retry_after_seconds,
        })
    }

    pub(crate) fn action(&self) -> String {
        let mut action = match (self.reason, self.retry_after_seconds) {
            (Reason::UsageLimit, _) => "Codex reported a usage limit. Pause new jobs until the account has capacity. Check stderr.txt for a reset time.".to_owned(),
            (Reason::RateLimited, Some(seconds)) => format!("Codex reported throttling. Wait at least {seconds} seconds and check availability before retrying."),
            (Reason::RateLimited, None) => "Codex reported throttling. Check stderr.txt and honor the provider's retry delay before retrying.".to_owned(),
            (Reason::Unknown, _) => "Codex failed. Inspect stderr.txt and transcript.txt before deciding whether to retry.".to_owned(),
        };
        if self.patch_available {
            action.push_str(" Review the partial changes.patch before continuing.");
        }
        action
    }
}

// Use only explicit, integral seconds. Local clock times may lack a date or zone.
fn delay(message: &str) -> Option<u32> {
    if message.matches("retry-after").count() + message.matches("try again").count() != 1 {
        return None;
    }
    let digits = if let Some((_, tail)) = message.trim().split_once("retry-after: ") {
        // Retry-After uses a bare integer. Any following unit makes it ambiguous.
        tail
    } else {
        message
            .split_once("try again in ")?
            .1
            .split_ascii_whitespace()
            .next()?
            .trim_end_matches(['.', ','])
            .strip_suffix('s')?
    };
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_and_account_limits_are_distinct() {
        for (text, reason, seconds) in [
            (
                "You’ve hit your usage limit. Try again at 2:30 PM.",
                Reason::UsageLimit,
                None,
            ),
            (
                "Quota exceeded. Check your plan and billing details.",
                Reason::UsageLimit,
                None,
            ),
            (
                "unexpected status 429 Too Many Requests, Retry-After: 34",
                Reason::RateLimited,
                Some(34),
            ),
            (
                "rate limit exceeded: try again in 9s.",
                Reason::RateLimited,
                Some(9),
            ),
            (
                "rate limit reached. Retry-After: 2 minutes",
                Reason::RateLimited,
                None,
            ),
            (
                "rate limit reached. Try again in 30s. Retry-After: 5",
                Reason::RateLimited,
                None,
            ),
            (
                "rate limit reached. Retry-After: 5 Retry-After: 30",
                Reason::RateLimited,
                None,
            ),
            (
                "rate limit reached. Try again in 9ms.",
                Reason::RateLimited,
                None,
            ),
            (
                "rate limit exceeded: Retry-After: 3000000000000",
                Reason::RateLimited,
                None,
            ),
            ("429 Too Many Requests", Reason::RateLimited, None),
            ("other", Reason::Unknown, None),
        ] {
            let input = format!("ERROR: {text}\n");
            let hint = Guidance::from_exit(1, input.as_bytes(), true).unwrap();
            assert_eq!(hint.reason, reason);
            assert_eq!(hint.retry_after_seconds, seconds);
            assert!(hint.action().contains("changes.patch"));
            assert!(Guidance::from_exit(0, input.as_bytes(), true).is_none());
        }
    }

    #[test]
    fn ignore_embedded_messages_and_superseded_errors() {
        for message in [
            "test output: ERROR: 429 Too Many Requests",
            "ERROR: rate limit reached\nERROR: unrelated failure",
            "ERROR: could not read file 429",
            "Reconnecting... 429 Too Many Requests",
        ] {
            let hint = Guidance::from_exit(1, message.as_bytes(), false).unwrap();
            assert_eq!(hint.reason, Reason::Unknown);
            assert!(!hint.action().contains("changes.patch"));
        }
        let hint =
            Guidance::from_exit(1, b"ERROR: rate limit reached: PRIVATE_MARKER", false).unwrap();
        assert!(!hint.action().contains("PRIVATE_MARKER"));
        assert!(
            !serde_json::to_string(&hint)
                .unwrap()
                .contains("PRIVATE_MARKER")
        );
    }
}
