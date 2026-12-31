use std::io::{self, Write};

use serde::Serialize;

use super::dispatch::{Record as Claim, RunBinding};
use super::observe::{AttemptResponse, read_jobs};
use super::public_run::reviewed_policy;
use crate::github::setup::{Client, Project};
use crate::github::transport::{Http, observe::AttemptReader};
use crate::github::{ReadIssue, WorkflowState};
use crate::journal::{ClaimError, ClaimStatus, Id, Journal};
use crate::output::{Error, Record};
use crate::request::{CommitSha, GitHubId, Repository, Visibility};
use crate::status;

const SCOPE_NOTICE: &str = "GitHub cancels the entire workflow run. A rerun could start between the final check and the cancellation request.";

#[derive(Serialize)]
pub(crate) struct Report {
    scope: &'static str,
    request: Request,
    http_status: Option<u16>,
    pub(crate) observed: Option<Observed>,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Request {
    NotSent,
    Accepted,
    Conflict,
    Rejected,
    Unconfirmed,
}

#[derive(Serialize)]
pub(crate) struct Observed {
    status: String,
    conclusion: Option<String>,
}

impl Report {
    fn new() -> Self {
        Self {
            scope: "workflow_run",
            request: Request::NotSent,
            http_status: None,
            observed: None,
        }
    }

    fn set_request(&mut self, status: Option<u16>) {
        self.http_status = status;
        self.request = match status {
            Some(202) => Request::Accepted,
            Some(409) => Request::Conflict,
            Some(401 | 403 | 404 | 429) => Request::Rejected,
            _ => Request::Unconfirmed,
        };
    }

    pub(crate) fn claimed(&self) -> bool {
        self.request != Request::NotSent
    }

    pub(crate) fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(out, "{SCOPE_NOTICE}")?;
        write!(
            out,
            "{}",
            match self.request {
                Request::NotSent => "This command sent no cancellation request",
                Request::Accepted => "GitHub accepted the cancellation request",
                Request::Conflict => "GitHub reported a cancellation conflict",
                Request::Rejected => "GitHub rejected the cancellation request",
                Request::Unconfirmed => "Delivery of the cancellation request is unconfirmed",
            }
        )?;
        if let Some(status) = self.http_status {
            write!(out, " (HTTP {status})")?;
        }
        writeln!(out, ".")?;
        if let Some(observed) = &self.observed {
            write!(out, "Observed GitHub workflow status {}", observed.status)?;
            if let Some(conclusion) = &observed.conclusion {
                write!(out, ", conclusion {conclusion}")?;
            }
            writeln!(out, ".")?;
        }
        Ok(())
    }

    pub(crate) fn next_action(&self, id: &str) -> String {
        if self.observed.as_ref().is_some_and(Observed::finished) {
            return format!("Run gh-offload wait {id} to reconnect to the saved attempt.");
        }
        match self.request {
            Request::NotSent => format!(
                "To authorize cancellation of the entire run, repeat gh-offload cancel {id} --ack-run-scope."
            ),
            Request::Rejected if self.http_status == Some(429) => format!(
                "After the rate limit resets, run gh-offload cancel {id} to check again without sending another request."
            ),
            Request::Rejected => format!(
                "Check the approved actor's access and token permissions. Run gh-offload cancel {id} to check again without sending another request."
            ),
            _ => format!(
                "Run gh-offload cancel {id} to check again without sending another request, or gh-offload wait {id} to reconnect."
            ),
        }
    }
}

impl Observed {
    pub(crate) fn finished(&self) -> bool {
        self.status == "completed"
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.conclusion.as_deref() == Some("cancelled")
    }
}

enum Failure {
    Local(Error),
    Remote(ReadIssue),
    Output(io::Error),
}

impl From<ReadIssue> for Failure {
    fn from(reason: ReadIssue) -> Self {
        Self::Remote(reason)
    }
}

impl From<ClaimError> for Failure {
    fn from(error: ClaimError) -> Self {
        Self::Local(status::journal_error(error))
    }
}

pub(crate) fn run(id: Id, ack: bool, progress: &mut impl Write) -> io::Result<Record> {
    let mut report = Report::new();
    let (record, result) = match status::load(id) {
        Ok((journal, claim)) => match status::saved_binding(&journal, &claim) {
            Ok(binding) => (
                status::bound(id, &claim, binding),
                Target {
                    journal: &journal,
                    claim: &claim,
                    binding,
                }
                .cancel(ack, &mut report, progress),
            ),
            Err(error) => (
                Record::status_error(id, Some(claim.repository().1.to_string()), error, None),
                Err(Failure::Local(error)),
            ),
        },
        Err(error) => (
            Record::status_error(id, None, error, None),
            Err(Failure::Local(error)),
        ),
    };
    let failure = match result {
        Ok(()) => None,
        Err(Failure::Local(error)) => Some((error, None)),
        Err(Failure::Remote(reason)) => Some((Error::CancelPreflight, Some(reason))),
        Err(Failure::Output(error)) => return Err(error),
    };
    Ok(record.finish_cancel(report, failure))
}

struct Target<'a> {
    journal: &'a Journal,
    claim: &'a Claim,
    binding: RunBinding,
}

impl Target<'_> {
    fn cancel(
        &self,
        ack: bool,
        report: &mut Report,
        progress: &mut impl Write,
    ) -> Result<(), Failure> {
        if self.binding.attempt != 1
            || !self.claim.intent.is_detached_command()
            || self.claim.installation().is_some()
        {
            return Err(Failure::Local(Error::CancelUnsupportedRequest));
        }
        let (repo, repo_id) = self.claim.repository();
        let marker = format!("{}-{}.cancel", repo_id, self.binding.run_id);
        let reply = format!("{marker}.reply");
        let intent = format!("v1 {}\n", self.claim.request_id);
        let claimed = self.read_claim(&marker, &reply, &intent, report)?;
        let http = Http::authenticated()?;
        let (actor, project) = Client::read_with(&http, |mut client| self.project(&mut client))?;
        let reader = AttemptReader::with_http(self.claim.repository(), self.binding, http);
        report.observed = Some(self.observe(&reader)?);
        if claimed || report.observed.as_ref().is_some_and(Observed::finished) {
            return Ok(());
        }

        Client::read_with(reader.http(), |mut client| {
            self.verify_policy(&mut client, actor, &project)
        })?;
        let jobs = read_jobs(self.claim, self.binding, &reader, || Ok(None))?;
        if !matches!(jobs.as_slice(), [job] if job.is_active_public_check()) {
            return Err(ReadIssue::CancellationJobsUnverified.into());
        }
        if !ack {
            return Ok(());
        }

        writeln!(
            progress,
            "Cancellation for {repo} workflow run {}, saved attempt 1.\n{SCOPE_NOTICE}",
            self.binding.run_id
        )
        .and_then(|_| progress.flush())
        .map_err(Failure::Output)?;

        report.observed = None;
        let latest = self.read_run(reader.latest()?)?;
        if latest.finished() {
            let observed = self.observe(&reader)?;
            if latest.conclusion != observed.conclusion {
                return Err(ReadIssue::Changed.into());
            }
            report.observed = Some(observed);
            return Ok(());
        }
        if self.claim.binding(self.journal)? != Some(self.binding) {
            return Err(ClaimError::Conflict.into());
        }
        if self.journal.publish(&marker, intent.as_bytes())? == ClaimStatus::Existing {
            if !self.read_claim(&marker, &reply, &intent, report)? {
                return Err(ClaimError::UnreadableClaim.into());
            }
            report.observed = Some(self.observe(&reader)?);
            return Ok(());
        }

        report.set_request(None);
        if let Ok(status) = reader.cancel() {
            report.set_request(Some(status));
            if self
                .journal
                .publish(&reply, status.to_string().as_bytes())?
                != ClaimStatus::Acquired
            {
                return Err(ClaimError::Conflict.into());
            }
        }
        if report.request != Request::Rejected {
            report.observed = Some(self.observe(&reader)?);
        }
        Ok(())
    }

    fn read_claim(
        &self,
        marker: &str,
        reply: &str,
        intent: &str,
        report: &mut Report,
    ) -> Result<bool, ClaimError> {
        let reply = self.journal.read(reply)?;
        let saved = self.journal.read(marker)?;
        match saved {
            None if reply.is_some() => return Err(ClaimError::UnreadableClaim),
            None => return Ok(false),
            Some(bytes) if bytes != intent.as_bytes() => return Err(ClaimError::Conflict),
            Some(_) => {}
        }
        let status = reply
            .map(|bytes| {
                std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(|value| value.parse::<u16>().ok())
                    .filter(|status| (100..=599).contains(status))
                    .ok_or(ClaimError::UnreadableClaim)
            })
            .transpose()?;
        report.set_request(status);
        Ok(true)
    }

    fn project(&self, client: &mut Client<'_>) -> Result<(GitHubId, Project), ReadIssue> {
        let intent = &self.claim.intent;
        let actor = client.actor()?;
        if actor.nonzero() != intent.actor_id {
            return Err(ReadIssue::IdentityMismatch);
        }
        let repo = Repository::parse(&intent.repository).map_err(|_| ReadIssue::InvalidResponse)?;
        let project = client.project(&repo)?;
        if project.metadata.id.nonzero() != intent.repository_id {
            return Err(ReadIssue::IdentityMismatch);
        }
        Ok((actor, project))
    }

    fn verify_policy(
        &self,
        client: &mut Client<'_>,
        actor: GitHubId,
        project: &Project,
    ) -> Result<(), ReadIssue> {
        let intent = &self.claim.intent;
        let metadata = &project.metadata;
        if metadata.visibility != Visibility::Public || metadata.archived || metadata.fork {
            return Err(ReadIssue::RepositoryIneligible);
        }
        if metadata.default_branch != intent.branch {
            return Err(ReadIssue::WorkflowDrift);
        }
        if project.push != Some(true) {
            return Err(ReadIssue::PushPermissionUnverified);
        }
        let workflow = client.workflow(project)?;
        if workflow.id.parse().ok() != Some(intent.workflow_id) {
            return Err(ReadIssue::IdentityMismatch);
        }
        if !matches!(workflow.state, WorkflowState::Active) {
            return Err(ReadIssue::WorkflowInactive);
        }
        let workflow_commit =
            CommitSha::parse(&intent.workflow_sha).ok_or(ReadIssue::InvalidResponse)?;
        let source = CommitSha::parse(&intent.source_sha).ok_or(ReadIssue::InvalidResponse)?;
        reviewed_policy(
            client,
            project,
            actor,
            &workflow_commit,
            &source,
            self.claim.expects_public_outputs(),
            false, // Existing runs remain cancellable on earlier approved templates.
        )?;
        Ok(())
    }

    fn observe(&self, reader: &AttemptReader) -> Result<Observed, ReadIssue> {
        let attempt = self.read_run(reader.attempt(None)?)?;
        let latest = self.read_run(reader.latest()?)?;
        if attempt.conclusion != latest.conclusion {
            return Err(ReadIssue::Changed);
        }
        Ok(latest)
    }

    fn read_run(&self, bytes: Vec<u8>) -> Result<Observed, ReadIssue> {
        let response: AttemptResponse =
            serde_json::from_slice(&bytes).map_err(|_| ReadIssue::InvalidResponse)?;
        if response.run.id == self.binding.run_id && response.run.run_attempt > self.binding.attempt
        {
            return Err(ReadIssue::CancellationRerun);
        }
        if !response.run.matches_binding(self.claim, self.binding) {
            return Err(ReadIssue::IdentityMismatch);
        }
        response.state.validate()?;
        let status = response.state.status.ok_or(ReadIssue::InvalidResponse)?;
        let conclusion = response.state.conclusion;
        if (status == "completed") != conclusion.is_some() {
            return Err(ReadIssue::InvalidResponse);
        }
        Ok(Observed { status, conclusion })
    }
}

#[cfg(test)]
mod tests;
