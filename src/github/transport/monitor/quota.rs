use super::super::{artifacts, backoff_requested};
use super::{Shared, now};
use serde::{Deserialize, Serialize};
use ureq::http::{HeaderMap, StatusCode};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Quota {
    pub(crate) limit: Option<u64>,
    pub(crate) remaining: Option<u64>,
    pub(crate) reset_at: Option<u64>,
    pub(crate) resource: Option<Resource>,
    pub(crate) retry_at: Option<u64>,
    // Bound a partial reading while waiting for a sibling to learn the reset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) partial_until: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Resource {
    Core,
    Other,
}

impl Quota {
    pub(super) fn sample(status: StatusCode, headers: &HeaderMap, now: u64) -> Option<Self> {
        let number = |name: &str| headers.get(name)?.to_str().ok()?.parse::<u64>().ok();
        let remaining = number("x-ratelimit-remaining");
        let retry_at = backoff_requested(status, headers).then(|| {
            now.saturating_add(artifacts::retry_seconds_at(headers, now))
                .saturating_add(1)
        });
        let reset_at = number("x-ratelimit-reset");
        if remaining.is_none() && retry_at.is_none() && reset_at.is_none() {
            return None;
        }
        let resource = headers
            .get("x-ratelimit-resource")
            .map(|value| match value.as_bytes() {
                b"core" => Resource::Core,
                _ => Resource::Other,
            });
        Some(Self {
            resource,
            limit: number("x-ratelimit-limit"),
            remaining,
            reset_at,
            retry_at,
            partial_until: (reset_at.is_none() && remaining.is_some_and(|n| n > 0))
                .then(|| retry_at.unwrap_or_else(|| now.saturating_add(300))),
        })
    }

    // A resetless zero tells us to stop, but has no primary window to
    // attach to. Its cooldown must neither replace nor extend a live count.
    fn primary(mut self, now: u64) -> Self {
        if self
            .reset_at
            .or(self.partial_until)
            .or(self.retry_at)
            .is_some_and(|at| at <= now)
        {
            return Self::default();
        }
        if self.reset_at.is_none() && self.remaining == Some(0) && self.retry_at.is_some() {
            self.remaining = None;
        }
        self.retry_at = None;
        self
    }

    pub(super) fn merge(self, prior: Option<Self>, now: u64) -> Self {
        let prior = prior.unwrap_or_default();
        let a = self.primary(now);
        let b = prior.primary(now);
        // Keep a known count in either arrival order. Within a live window a
        // larger count can be a delayed reply, so use the lower observation.
        let (mut live, other) = match (a.remaining, b.remaining) {
            (None, Some(_)) => (b, a),
            (Some(x), Some(y)) if y < x => (b, a),
            _ => (a, b),
        };
        live.reset_at = live.reset_at.or(other.reset_at);
        if live.reset_at.is_some() {
            live.partial_until = None;
        }
        live.limit = live.limit.or(other.limit);
        live.resource = live.resource.or(other.resource);
        live.retry_at = prior.retry_at.max(self.retry_at).filter(|at| *at > now);
        live
    }

    pub(crate) fn delay(self, now: u64, dispatch: bool) -> u64 {
        let mut until = self.retry_at.unwrap_or(0);
        if self.remaining == Some(0) || (dispatch && self.remaining.is_some_and(|left| left < 4)) {
            until = until.max(self.reset_at.or(self.partial_until).unwrap_or(0));
        }
        until.saturating_sub(now)
    }

    pub(super) fn preserve_dispatches(self, now: u64) -> bool {
        self.reset_at > Some(now) && self.remaining.is_some_and(|left| left <= 64)
    }
}

impl Shared {
    pub(super) fn record(&self, sample: Quota) -> std::io::Result<()> {
        let lock = self.lock("quota.lock")?;
        // This cache is advisory. A suspended writer must never block the caller.
        if lock.try_lock().is_err() {
            return Ok(());
        }
        let merged = sample.merge(self.load("quota.json").unwrap_or_default(), now());
        self.save("quota.json", &merged)
    }
}
