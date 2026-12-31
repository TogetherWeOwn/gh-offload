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
        if remaining.is_none() && retry_at.is_none() {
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
            reset_at: number("x-ratelimit-reset"),
            retry_at,
        })
    }

    pub(super) fn merge(self, prior: Option<Self>, now: u64) -> Self {
        let Some(prior) = prior else {
            return self;
        };
        // A missing header says nothing about the remaining budget. Combine
        // live observations field by field, keeping counts out of expired windows.
        let current = |q: Self| q.reset_at.or(q.retry_at).is_none_or(|at| at > now);
        let mut merged = match (current(self), current(prior)) {
            (false, true) => prior,
            (true, true) => {
                let mut live = match (self.remaining, prior.remaining) {
                    (None, Some(_)) => prior,
                    (Some(a), Some(b)) if b < a => prior,
                    _ => self,
                };
                // A resetless zero is exhausted only through the cooldown.
                // A positive reading still counts in the active primary window,
                // independently of a shorter secondary cooldown.
                if live.remaining != Some(0) || live.retry_at.is_none() {
                    live.reset_at = live.reset_at.or(self.reset_at).or(prior.reset_at);
                }
                live.limit = live.limit.or(self.limit).or(prior.limit);
                live.resource = live.resource.or(self.resource).or(prior.resource);
                live
            }
            _ => self,
        };
        if !current(merged) {
            merged.remaining = None;
        }
        merged.retry_at = prior.retry_at.max(self.retry_at).filter(|at| *at > now);
        merged
    }

    pub(crate) fn delay(self, now: u64, dispatch: bool) -> u64 {
        let mut until = self.retry_at.unwrap_or(0);
        if self.remaining == Some(0) || (dispatch && self.remaining.is_some_and(|left| left < 4)) {
            until = until.max(self.reset_at.unwrap_or(0));
        }
        until.saturating_sub(now)
    }

    pub(super) fn preserve_dispatches(self, now: u64) -> bool {
        self.reset_at > Some(now) && self.remaining.is_some_and(|left| left <= 64)
    }
}

impl Shared {
    pub(super) fn record(&self, mut sample: Quota) -> std::io::Result<()> {
        // Keep the existing primary window during a resetless exhaustion.
        // The retry time alone enforces that temporary stop.
        if sample.reset_at.is_none() && sample.remaining == Some(0) {
            sample.remaining = None;
        }
        let lock = self.lock("quota.lock")?;
        // This cache is advisory. A suspended writer must never block the caller.
        if lock.try_lock().is_err() {
            return Ok(());
        }
        let mut merged = sample.merge(self.load("quota.json").unwrap_or_default(), now());
        // Only publish counts for a known window. Otherwise a single
        // incomplete response could permanently block future submissions.
        if merged.reset_at.is_none() {
            if merged.retry_at.is_none() {
                return Ok(());
            }
            merged.remaining = None;
        }
        self.save("quota.json", &merged)
    }
}
