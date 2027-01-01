//! Shared Codex wait state. Completion events are hints to re-read GitHub.
use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Serialize, de::DeserializeOwned};
use ureq::http::{HeaderMap, StatusCode};

use crate::github::ReadIssue;
use crate::journal::{self, Journal};
use crate::wait::{Clock, Timing};

mod feed;
mod quota;
pub(crate) use quota::Quota;

#[derive(Default)]
pub(crate) struct Monitor {
    pub(super) active: bool,
    last_hint: Cell<u64>,
    follow_up: Cell<bool>,
    periodic: Cell<bool>,
    preflight_cost: Cell<u64>,
    secondary_limits: Cell<u8>,
    storage_delay: Cell<Option<u64>>,
    shared: Option<Shared>,
    quota: Cell<Option<Quota>>,
}

struct Shared {
    dir: PathBuf,
    feed: feed::Config,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Shared {
    fn open() -> Option<Self> {
        let dir = journal::request_path()
            .ok()?
            .with_file_name("codex-monitor");
        let private = Journal::open_existing(&dir).ok()??;
        let bytes = private.read("config.json").ok()??;
        Some(Self {
            dir,
            feed: feed::Config::parse(&bytes)?,
        })
    }

    fn lock(&self, name: &str) -> io::Result<File> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join(name))
    }

    fn load<T: DeserializeOwned + Default>(&self, name: &str) -> io::Result<T> {
        let file = match File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join(name))
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
            Err(e) => return Err(e),
        };
        let mut bytes = vec![];
        file.take(128 * 1024).read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn save(&self, name: &str, data: &impl Serialize) -> io::Result<()> {
        let temp = tempfile::NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&temp, data)?;
        temp.persist(self.dir.join(name))?;
        Ok(())
    }
}

impl Monitor {
    pub(crate) fn open() -> Self {
        Self {
            active: true,
            shared: Shared::open(),
            ..Self::default()
        }
    }

    pub(super) fn observe(&self, status: StatusCode, headers: &HeaderMap, secondary: bool) {
        if !self.active {
            return;
        }
        let time = now();
        let mut sample = Quota::sample(status, headers, time);
        if secondary
            || (matches!(status.as_u16(), 403 | 429)
                && super::backoff_requested(status, headers)
                && !super::exhausted(headers))
        {
            let count = self.secondary_limits.get().saturating_add(1);
            self.secondary_limits.set(count);
            let quota = sample.get_or_insert_with(Quota::default);
            // Preserve a longer server delay. With no guidance, start at a minute.
            if count > 1 || quota.retry_at.is_none() {
                let seconds = 60_u64 << (count - 1).min(3);
                quota.retry_at = quota.retry_at.max(Some(time + seconds + 1));
            }
        }
        if let Some(sample) = sample {
            // A sibling may have learned the reset while this read was in flight.
            self.refresh_quota();
            self.quota.set(Some(sample.merge(self.quota.get(), time)));
            if let Some(shared) = &self.shared {
                let _ = shared.record(sample);
            }
        }
    }

    pub(crate) fn quota(&self) -> Option<Quota> {
        self.quota.get()
    }

    fn refresh_quota(&self) {
        let recent = self
            .shared
            .as_ref()
            .and_then(|shared| shared.load::<Option<Quota>>("quota.json").ok().flatten());
        // Both readers and writers use the same merge rules. Even with a
        // busy writer or an unavailable cache, retain local observations.
        if let Some(sample) = recent.or(self.quota.get()) {
            self.quota.set(Some(sample.merge(self.quota.get(), now())));
        }
    }

    pub(crate) fn check(&self, cost: u64) -> Result<(), ReadIssue> {
        self.refresh_quota();
        let time = now();
        if self.quota.get().is_some_and(|q| {
            q.delay(time, false) > 0
                // Zero remaining already has a bounded cooldown, even without
                // a reset header. Do not turn that into a permanent veto.
                || (q.remaining.is_some_and(|left| left > 0 && left < cost)
                    && q.reset_at.or(q.retry_at).is_none_or(|reset| reset > time))
        }) {
            return Err(ReadIssue::RateLimited);
        }
        Ok(())
    }

    pub(crate) fn begin_preflight(&self) {
        // Project, enrollment and workflow reads, plus one dispatch POST.
        self.preflight_cost.set(4);
    }

    fn periodic_reserved(&self) -> bool {
        self.periodic.get() && self.quota().is_some_and(|q| q.preserve_dispatches(now()))
    }

    // The final refresh before a GET can observe a lower sibling count.
    // Apply the full operation cost and polling policy to that observation.
    pub(super) fn admit_get(&self) -> Result<(), ReadIssue> {
        if !self.active {
            return Ok(());
        }
        let cost = self.preflight_cost.get();
        self.check(cost.max(1))?;
        if self.periodic_reserved() {
            return Err(ReadIssue::RateLimited);
        }
        self.preflight_cost.set(cost.saturating_sub(1));
        Ok(())
    }

    pub(crate) fn delay(&self, dispatch: bool) -> Option<u64> {
        self.quota()
            .map(|q| q.delay(now(), dispatch))
            .filter(|n| *n > 0)
    }

    // The redirected download uses a different host and budget. Keep its
    // cooldown local to this result, outside the shared GitHub quota.
    pub(super) fn note_storage_limit(&self, delay: Duration) {
        if self.active {
            self.storage_delay.set(Some(delay.as_secs().max(1)));
        }
    }

    pub(crate) fn storage_delay(&self) -> Option<u64> {
        self.storage_delay.get()
    }

    pub(crate) fn retry(
        &self,
        timing: &Timing<'_, impl Clock>,
        dispatch: bool,
    ) -> Result<bool, ReadIssue> {
        if self.secondary_limits.get() > 3 {
            return Ok(false);
        }
        let Some(seconds) = self.delay(dispatch) else {
            // Only a local reserve refusal can resume without a cooldown.
            // before_run_read will wait for a hint or an available budget.
            return Ok(!dispatch && self.periodic_reserved());
        };
        let mut jitter = [0; 1];
        let _ = getrandom::fill(&mut jitter);
        let delay = Duration::from_secs(seconds)
            .saturating_add(Duration::from_millis(u64::from(jitter[0]) * 8));
        if delay >= timing.remaining()? {
            return Ok(false);
        }
        timing.pause_for(delay)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
