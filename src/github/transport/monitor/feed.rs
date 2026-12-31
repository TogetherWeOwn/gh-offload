use std::io;
use std::num::NonZeroU64;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ureq::http::Uri;
use ureq::tls::TlsConfig;

use super::super::Http;
use super::{Clock, Monitor, ReadIssue, Shared, Timing, now};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    origin: String,
    read_token: String,
    repository_ids: Vec<NonZeroU64>,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
struct Event {
    id: NonZeroU64,
    repo: NonZeroU64,
    run: NonZeroU64,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Cache {
    events: Vec<Event>,
    refresh_at: u64,
    unavailable: bool,
}

#[derive(Deserialize)]
pub(super) struct Page {
    events: Vec<Event>,
}

impl Config {
    pub(super) fn parse(bytes: &[u8]) -> Option<Self> {
        let config: Self = serde_json::from_slice(bytes).ok()?;
        let url: Uri = config.origin.parse().ok()?;
        (url.scheme_str() == Some("https")
            && config.origin == format!("https://{}", url.host()?)
            && !config.repository_ids.is_empty()
            && config.read_token.len() == 64
            && config
                .read_token
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')))
        .then_some(config)
    }

    fn fetch(&self, after: u64, budget: Duration) -> Option<Page> {
        let client: ureq::Agent = Http::config(TlsConfig::default()).into();
        let mut response = client
            .get(format!("{}/v1/completions?after={after}", self.origin))
            .header("Authorization", format!("Bearer {}", self.read_token))
            .config()
            .timeout_global(Some(budget.min(Duration::from_secs(2))))
            .build()
            .call()
            .ok()?;
        if response.status() != 200 {
            return None;
        }
        let data = response
            .body_mut()
            .with_config()
            .limit(32 * 1024)
            .read_to_vec()
            .ok()?;
        serde_json::from_slice(&data).ok()
    }
}

impl Shared {
    pub(super) fn refresh(
        &self,
        time: u64,
        get: impl FnOnce(u64) -> Option<Page>,
    ) -> io::Result<Cache> {
        let mut cache: Cache = self.load("feed.json").unwrap_or_default();
        if cache.refresh_at > time && cache.refresh_at <= time + 60 {
            return Ok(cache);
        }
        let lock = self.lock("feed.lock")?;
        if lock.try_lock().is_err() {
            return Ok(cache);
        }
        cache = self.load("feed.json").unwrap_or_default();
        if cache.refresh_at > time && cache.refresh_at <= time + 60 {
            return Ok(cache);
        }
        let cursor = cache.events.last().map_or(0, |event| event.id.get());
        let next = get(cursor).filter(|page| {
            page.events.len() <= 256
                && page
                    .events
                    .first()
                    .is_none_or(|event| event.id.get() > cursor)
                && page.events.windows(2).all(|pair| pair[0].id < pair[1].id)
        });
        cache.unavailable = next.is_none();
        cache.refresh_at = time + if cache.unavailable { 30 } else { 5 };
        if let Some(page) = next {
            cache.events.extend(page.events);
            cache
                .events
                .drain(..cache.events.len().saturating_sub(1024));
        }
        self.save("feed.json", &cache)?;
        Ok(cache)
    }
}

impl Monitor {
    fn reserved(&self, time: u64) -> bool {
        self.quota().is_some_and(|q| q.preserve_dispatches(time))
            || self
                .shared
                .as_ref()
                .and_then(|shared| {
                    shared
                        .load::<Option<super::Quota>>("quota.json")
                        .ok()
                        .flatten()
                })
                .is_some_and(|q| q.preserve_dispatches(time))
    }

    // Only the periodic read and its retries use the reserve. Once GitHub
    // returns a run, collection and its retries are explicit verification.
    pub(crate) fn before_run_read(
        &self,
        repo: NonZeroU64,
        run: Option<NonZeroU64>,
        timing: &Timing<'_, impl Clock>,
    ) -> Result<(), ReadIssue> {
        if self.periodic.get()
            && let Some(run) = run
            && self.reserved(now())
        {
            self.wait_for_hint(repo, run, timing)?;
        }
        self.check(1)
    }

    pub(crate) fn run_observed(&self) {
        self.periodic.set(false);
    }

    pub(crate) fn wait_for_hint(
        &self,
        repo: NonZeroU64,
        run: NonZeroU64,
        timing: &Timing<'_, impl Clock>,
    ) -> Result<(), ReadIssue> {
        self.periodic.set(false);
        let Some(shared) = self
            .shared
            .as_ref()
            .filter(|s| s.feed.repository_ids.contains(&repo))
        else {
            return timing.pause();
        };
        // GitHub may lag a signed event. Verify once more on a pending response,
        // even at low quota. The regular cooldown check still precedes every read.
        if self.follow_up.replace(false) {
            return timing.pause_for(Duration::from_secs(10));
        }
        let started = timing.remaining()?;
        loop {
            timing.pause_for(Duration::from_secs(5))?;
            let budget = timing.remaining()?;
            let time = now();
            let cache = shared.refresh(time, |cursor| shared.feed.fetch(cursor, budget));
            if let Ok(cache) = &cache
                && let Some(hint) = cache
                    .events
                    .iter()
                    .rev()
                    .find(|e| e.repo == repo && e.run == run)
                && hint.id.get() > self.last_hint.get()
            {
                // A stale event must not keep waking this job if GitHub still reports pending.
                self.last_hint.set(hint.id.get());
                self.follow_up.set(true);
                return Ok(());
            }
            let fallback = if cache.is_ok_and(|c| !c.unavailable) {
                240
            } else {
                120
            };
            if started.saturating_sub(timing.remaining()?) >= Duration::from_secs(fallback)
                && !self.reserved(time)
            {
                self.periodic.set(true);
                return Ok(());
            }
        }
    }
}
