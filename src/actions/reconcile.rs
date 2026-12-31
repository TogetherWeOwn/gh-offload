use std::collections::HashSet;
use std::num::NonZeroU64;

use serde::Deserialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::dispatch::{Record, RunBinding, RunPage};
use super::workflow::WORKFLOW_PATH;
use crate::github::ReadIssue;

pub(crate) const PAGE_SIZE: usize = 100;
pub(crate) const PAGE_BYTES: usize = 8 * 1024 * 1024;
pub(super) const SEARCH_CAP: usize = 1000;

pub(crate) enum Resolution {
    Bound(RunBinding),
    Uncertain(ReadIssue),
    Conflict,
}

pub(crate) struct RunQuery {
    pub(crate) route: String,
    pub(crate) repository_id_route: String,
    pub(crate) filter: (&'static str, String),
}

impl RunQuery {
    pub(crate) fn path(&self, page: u32) -> String {
        format!(
            "{}?{}={}&per_page={PAGE_SIZE}&page={page}",
            self.route, self.filter.0, self.filter.1
        )
    }
}

pub(super) fn timestamp(seconds: u64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(seconds.try_into().ok()?).ok()
}

pub(super) fn scan(
    record: &Record,
    mut list: impl FnMut(&RunQuery, u32) -> Result<RunPage, ReadIssue>,
) -> Result<Resolution, ReadIssue> {
    let start = timestamp(record.claimed_at).ok_or(ReadIssue::InvalidResponse)?;
    let end = timestamp(record.intent.expires_at).ok_or(ReadIssue::InvalidResponse)?;
    let rfc3339 = |time: OffsetDateTime| {
        time.format(&Rfc3339)
            .map_err(|_| ReadIssue::InvalidResponse)
    };
    let query = RunQuery {
        route: format!("{}/runs", record.workflow_endpoint()),
        repository_id_route: format!(
            "/repositories/{}/actions/workflows/{}/runs",
            record.intent.repository_id, record.intent.workflow_id
        ),
        filter: ("created", format!("{}..{}", rfc3339(start)?, rfc3339(end)?)),
    };
    let title = format!("gh-offload {}", record.request_id);
    let mut total = None;
    let mut seen = HashSet::new();
    let mut candidate = None;

    for page in 1..=SEARCH_CAP.div_ceil(PAGE_SIZE) as u32 {
        let reply = list(&query, page)?;
        if reply.response.status != 200 {
            return Err(ReadIssue::UnexpectedStatus);
        }
        if reply.response.body.len() > PAGE_BYTES {
            return Err(ReadIssue::InvalidResponse);
        }
        let runs: Listing =
            serde_json::from_slice(&reply.response.body).map_err(|_| ReadIssue::InvalidResponse)?;
        if runs.total_count >= SEARCH_CAP {
            return Err(ReadIssue::SearchLimit);
        }
        if *total.get_or_insert(runs.total_count) != runs.total_count {
            return Err(ReadIssue::IncompleteListing);
        }
        let remaining = runs
            .total_count
            .checked_sub(seen.len())
            .ok_or(ReadIssue::IncompleteListing)?;
        let expected_next = (remaining > PAGE_SIZE).then_some(page + 1);
        if runs.workflow_runs.len() != remaining.min(PAGE_SIZE) || reply.next_page != expected_next
        {
            return Err(ReadIssue::IncompleteListing);
        }
        for run in runs.workflow_runs {
            if !seen.insert(run.id) {
                return Err(ReadIssue::IncompleteListing);
            }
            if run.display_title == title {
                if candidate.is_some() || !run.matches(record, start, end) {
                    return Ok(Resolution::Conflict);
                }
                candidate = Some(RunBinding::first(run.id));
            }
        }
        if expected_next.is_none() {
            return Ok(candidate.map_or(
                Resolution::Uncertain(ReadIssue::NoMatchingRun),
                Resolution::Bound,
            ));
        }
    }
    Err(ReadIssue::SearchLimit)
}

#[derive(Deserialize)]
struct Listing {
    total_count: usize,
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
pub(super) struct Run {
    pub(super) id: NonZeroU64,
    pub(super) display_title: String,
    pub(super) run_attempt: u32,
    workflow_id: NonZeroU64,
    event: String,
    path: String,
    head_branch: Option<String>,
    pub(super) head_sha: String,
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
    private: Option<bool>,
    visibility: Option<String>,
}

#[derive(Deserialize)]
struct Actor {
    id: NonZeroU64,
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl Run {
    pub(super) fn matches_binding(&self, record: &Record, binding: RunBinding) -> bool {
        let Some((start, end)) =
            timestamp(record.claimed_at).zip(timestamp(record.intent.expires_at))
        else {
            return false;
        };
        self.id == binding.run_id
            && self.run_attempt == binding.attempt
            && self.display_title == format!("gh-offload {}", record.request_id)
            && self.matches(record, start, end)
    }

    pub(super) fn matches(
        &self,
        record: &Record,
        start: OffsetDateTime,
        end: OffsetDateTime,
    ) -> bool {
        let expected = &record.intent;
        let installation = record.installation().is_some();
        let repository_matches = |repo: &Repository| {
            repo.id == expected.repository_id
                && repo.full_name.eq_ignore_ascii_case(&expected.repository)
                && (!installation
                    || (repo.private == Some(false)
                        && repo
                            .visibility
                            .as_deref()
                            .is_none_or(|value| value == "public")))
        };
        let actor_matches = |actor: &Actor| {
            actor.id == expected.actor_id && (!installation || actor.kind.as_deref() == Some("Bot"))
        };
        let workflow_path_matches = match self.path.split_once('@') {
            None => self.path == WORKFLOW_PATH,
            Some((path, reference)) => {
                path == WORKFLOW_PATH
                    && (reference == expected.branch
                        || reference.strip_prefix("refs/heads/") == Some(expected.branch.as_str()))
            }
        };
        self.run_attempt == 1
            && self.workflow_id == expected.workflow_id
            && self.event == "workflow_dispatch"
            && workflow_path_matches
            && self.head_branch.as_deref() == Some(expected.branch.as_str())
            && self.head_sha.eq_ignore_ascii_case(&expected.workflow_sha)
            && repository_matches(&self.repository)
            && self
                .head_repository
                .as_ref()
                .is_some_and(repository_matches)
            && self.actor.as_ref().is_some_and(actor_matches)
            && self.triggering_actor.as_ref().is_some_and(actor_matches)
            && OffsetDateTime::parse(&self.created_at, &Rfc3339)
                .is_ok_and(|created| start <= created && created < end)
    }
}
