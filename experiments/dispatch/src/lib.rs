use std::collections::HashSet;
use std::num::NonZeroU64;
use std::ops::RangeInclusive;

use chrono::{DateTime, Utc};
use serde::Deserialize;

pub const API_VERSION: &str = "2026-03-10";

pub type RunId = NonZeroU64;

pub struct Intent {
    pub display_title: String,
    pub repository_id: u64,
    pub repository_slug: String,
    pub workflow_id: u64,
    pub workflow_path: String,
    pub head_branch: String,
    pub actor_id: u64,
    pub head_sha: String,
    pub created: RangeInclusive<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ambiguity {
    NoReply,
    MalformedReply,
    UnexpectedStatus(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Submission {
    Ready,
    Returned(RunId),
    Refused(u16),
    Ambiguous(Ambiguity),
    RecoveredFirstAttempt(RunId),
}

pub struct Reply<'a> {
    pub status: u16,
    pub body: &'a str,
}

pub struct Page<'a> {
    pub reply: Reply<'a>,
    pub next_page: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    Skipped,
    Recovered(RunId),
    Absent,
    Conflict,
    Incomplete,
}

pub struct Request {
    intent: Intent,
    state: Submission,
}

impl Request {
    pub fn new(intent: Intent) -> Self {
        Self {
            intent,
            state: Submission::Ready,
        }
    }

    pub fn state(&self) -> Submission {
        self.state
    }

    pub fn submit<'a>(
        &mut self,
        post: impl FnOnce(&str, &Intent) -> Option<Reply<'a>>,
    ) -> Submission {
        if self.state == Submission::Ready {
            self.state = Submission::Ambiguous(Ambiguity::NoReply);
            self.state = classify(
                post(API_VERSION, &self.intent),
                &self.intent.repository_slug,
            );
        }
        self.state
    }

    pub fn recover<'a>(
        &mut self,
        mut list: impl FnMut(&str, &Intent, usize) -> Option<Page<'a>>,
    ) -> Recovery {
        if !matches!(self.state, Submission::Ambiguous(_)) {
            return Recovery::Skipped;
        }

        let mut candidate = None;
        let mut seen = HashSet::new();
        let mut expected_total = None;
        let mut number = 1;
        loop {
            let Some(page) = list(API_VERSION, &self.intent, number) else {
                return Recovery::Incomplete;
            };
            let Ok(body) = serde_json::from_str::<RunList>(page.reply.body) else {
                return Recovery::Incomplete;
            };
            if page.reply.status != 200
                || body.total_count >= 1000
                || *expected_total.get_or_insert(body.total_count) != body.total_count
            {
                return Recovery::Incomplete;
            }
            let count_before = seen.len();
            for run in body.workflow_runs {
                if !seen.insert(run.id) {
                    return Recovery::Incomplete;
                }
                if run.display_title == self.intent.display_title {
                    if candidate.is_some() || !run.matches(&self.intent) {
                        return Recovery::Conflict;
                    }
                    candidate = Some(run.id);
                }
            }

            match page.next_page {
                Some(next)
                    if next == number + 1
                        && seen.len() > count_before
                        && seen.len() < body.total_count =>
                {
                    number = next;
                }
                None if seen.len() == body.total_count => {
                    return match candidate {
                        Some(id) => {
                            self.state = Submission::RecoveredFirstAttempt(id);
                            Recovery::Recovered(id)
                        }
                        None => Recovery::Absent,
                    };
                }
                _ => return Recovery::Incomplete,
            }
        }
    }
}

#[derive(Deserialize)]
struct DispatchDetails {
    workflow_run_id: RunId,
    run_url: String,
    html_url: String,
}

#[derive(Deserialize)]
struct ApiError {
    message: String,
}

fn classify(reply: Option<Reply<'_>>, repository: &str) -> Submission {
    let Some(Reply { status, body }) = reply else {
        return Submission::Ambiguous(Ambiguity::NoReply);
    };
    match status {
        200 => match serde_json::from_str::<DispatchDetails>(body) {
            Ok(details) => {
                let path = format!("{repository}/actions/runs/{}", details.workflow_run_id);
                if details.run_url == format!("https://api.github.com/repos/{path}")
                    && details.html_url == format!("https://github.com/{path}")
                {
                    Submission::Returned(details.workflow_run_id)
                } else {
                    Submission::Ambiguous(Ambiguity::MalformedReply)
                }
            }
            _ => Submission::Ambiguous(Ambiguity::MalformedReply),
        },
        403 | 429 => match serde_json::from_str::<ApiError>(body) {
            Ok(error) if !error.message.trim().is_empty() => Submission::Refused(status),
            _ => Submission::Ambiguous(Ambiguity::MalformedReply),
        },
        _ => Submission::Ambiguous(Ambiguity::UnexpectedStatus(status)),
    }
}

#[derive(Deserialize)]
struct RunList {
    total_count: usize,
    workflow_runs: Vec<Run>,
}

#[derive(Deserialize)]
struct Identity {
    id: u64,
}

#[derive(Deserialize)]
struct Run {
    id: RunId,
    display_title: String,
    repository: Identity,
    workflow_id: u64,
    path: String,
    event: String,
    actor: Option<Identity>,
    triggering_actor: Option<Identity>,
    run_attempt: u32,
    head_branch: Option<String>,
    head_sha: String,
    created_at: DateTime<Utc>,
}

impl Run {
    fn matches(&self, intent: &Intent) -> bool {
        self.repository.id == intent.repository_id
            && self.workflow_id == intent.workflow_id
            && self.path == intent.workflow_path
            && self.event == "workflow_dispatch"
            && self.actor.as_ref().map(|actor| actor.id) == Some(intent.actor_id)
            && self.triggering_actor.as_ref().map(|actor| actor.id) == Some(intent.actor_id)
            && self.run_attempt == 1
            && self.head_branch.as_deref() == Some(intent.head_branch.as_str())
            && self.head_sha == intent.head_sha
            && intent.created.contains(&self.created_at)
    }
}
