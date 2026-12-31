use std::collections::HashSet;
use std::num::NonZeroU64;

use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::dispatch::{API_VERSION, ActionsTransport, Record, RunBinding};
use super::workflow::WORKFLOW_PATH;

const PER_PAGE: usize = 100;
const SEARCH_CAP: usize = 1000;

pub(super) fn timestamp(seconds: u64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(seconds.try_into().ok()?).ok()
}

pub(super) fn scan(record: &Record, transport: &mut impl ActionsTransport) -> Option<RunBinding> {
    let start = timestamp(record.claimed_at)?;
    let end = timestamp(record.intent.expires_at)?;
    let path = format!(
        "{}/runs?created={}..{}&per_page={PER_PAGE}",
        record.workflow_endpoint(),
        start.format(&Rfc3339).ok()?,
        end.format(&Rfc3339).ok()?
    );
    let title = format!("gh-offload {}", record.request_id);
    let mut total = None;
    let mut seen = HashSet::new();
    let mut candidate = None;

    for page in 1..=SEARCH_CAP.div_ceil(PER_PAGE) as u32 {
        let reply = transport.list_runs(API_VERSION, &format!("{path}&page={page}"))?;
        if reply.response.status != 200 || reply.response.body.len() > 8 * 1024 * 1024 {
            return None;
        }
        let runs: Listing = serde_json::from_slice(&reply.response.body).ok()?;
        if runs.total_count >= SEARCH_CAP
            || *total.get_or_insert(runs.total_count) != runs.total_count
        {
            return None;
        }
        let remaining = runs.total_count.checked_sub(seen.len())?;
        let expected_next = (remaining > PER_PAGE).then_some(page + 1);
        if runs.workflow_runs.len() != remaining.min(PER_PAGE) || reply.next_page != expected_next {
            return None;
        }
        for run in runs.workflow_runs {
            if !seen.insert(run.id) {
                return None;
            }
            if run.display_title == title {
                if candidate.is_some() || !run.matches(record, start, end) {
                    return None;
                }
                candidate = Some(RunBinding::first(run.id));
            }
        }
        if expected_next.is_none() {
            return candidate;
        }
    }
    None
}

#[derive(Deserialize)]
struct Listing {
    total_count: usize,
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Run {
    id: NonZeroU64,
    display_title: String,
    run_attempt: u32,
    workflow_id: NonZeroU64,
    event: String,
    path: String,
    head_branch: Option<String>,
    head_sha: String,
    created_at: String,
    repository: Repository,
    head_repository: Option<Repository>,
    actor: Option<Actor>,
    triggering_actor: Option<Actor>,
}

#[derive(Deserialize)]
struct Repository {
    id: NonZeroU64,
    full_name: String,
}

#[derive(Deserialize)]
struct Actor {
    id: NonZeroU64,
}

impl Run {
    fn matches(&self, record: &Record, start: OffsetDateTime, end: OffsetDateTime) -> bool {
        let expected = &record.intent;
        let repository_matches = |repo: &Repository| {
            repo.id == expected.repository_id
                && repo.full_name.eq_ignore_ascii_case(&expected.repository)
        };
        self.run_attempt == 1
            && self.workflow_id == expected.workflow_id
            && self.event == "workflow_dispatch"
            && self.path == WORKFLOW_PATH
            && self.head_branch.as_deref() == Some(expected.branch.as_str())
            && self.head_sha.eq_ignore_ascii_case(&expected.workflow_sha)
            && repository_matches(&self.repository)
            && self
                .head_repository
                .as_ref()
                .is_some_and(repository_matches)
            && self.actor.as_ref().map(|actor| actor.id) == Some(expected.actor_id)
            && self.triggering_actor.as_ref().map(|actor| actor.id) == Some(expected.actor_id)
            && OffsetDateTime::parse(&self.created_at, &Rfc3339)
                .is_ok_and(|created| start <= created && created < end)
    }
}
