use std::num::NonZeroU64;

use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::reconcile::{self, Resolution, RunQuery};
use super::workflow::{
    Dispatch, MAX_VALIDITY_SECONDS, PublicRequest, WorkflowError, WorkflowPolicy,
};
use crate::github::{API_VERSION, ReadIssue};
use crate::journal::{ClaimError, ClaimStatus, Id, Journal, claim_name};
use crate::request::CommitSha;

const RECORD_VERSION: u8 = 2;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

pub struct RunPage {
    pub response: Response,
    pub next_page: Option<u32>,
}

/// The caller verifies the repository, actor and installed workflow before submission.
/// An adapter must use authenticated GitHub responses, without redirects or POST retries.
pub trait ActionsTransport {
    fn post_dispatch(&mut self, version: &str, path: &str, body: &Dispatch<'_>)
    -> Option<Response>;

    /// Supply the next page number from a validated Link header. Reject malformed or
    /// conflicting links as a failed read. The library builds the next request path.
    fn list_runs(&mut self, version: &str, path: &str) -> Option<RunPage>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunBinding {
    pub run_id: NonZeroU64,
    pub attempt: u32,
}

impl RunBinding {
    pub(super) fn first(run_id: NonZeroU64) -> Self {
        Self { run_id, attempt: 1 }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Submission {
    Uncertain,
    Bound(RunBinding),
}

#[derive(Debug)]
pub enum SubmissionError {
    Request(WorkflowError),
    Journal(ClaimError),
    MissingClaim,
}

impl From<ClaimError> for SubmissionError {
    fn from(error: ClaimError) -> Self {
        Self::Journal(error)
    }
}

/// Claim and submit one public request. Reuse the intent ID only for the same
/// approved operation, including the same command. An existing claim never sends.
pub fn submit(
    journal: &Journal,
    policy: &WorkflowPolicy,
    workflow_id: NonZeroU64,
    intent_id: Id,
    request: PublicRequest<'_>,
    now: u64,
    transport: &mut impl ActionsTransport,
) -> Result<Submission, SubmissionError> {
    let request_id = request.id;
    let intent = Intent::new(policy, workflow_id, intent_id, &request)?;
    let name = claim_name(request_id);
    if let Some(record) = Record::read(journal, request_id)? {
        return record.resume(journal, &intent);
    }

    let body = policy
        .encode_request(request, now)
        .map_err(SubmissionError::Request)?;
    let record = Record {
        version: RECORD_VERSION,
        request_id: request_id.to_string(),
        claimed_at: now,
        intent,
    };
    if reconcile::timestamp(record.intent.expires_at).is_none() {
        return Err(SubmissionError::Request(WorkflowError::Deadline));
    }
    if journal.read(&record.binding_name())?.is_some()
        || journal.publish(&name, &encode_record(&record))? == ClaimStatus::Existing
    {
        let winner = Record::read(journal, request_id)?.ok_or(ClaimError::UnreadableClaim)?;
        return winner.resume(journal, &record.intent);
    }

    let path = format!("{}/dispatches", record.workflow_endpoint());
    let binding = transport
        .post_dispatch(API_VERSION, &path, &body)
        .and_then(|reply| parse_acknowledgement(&record, reply));
    Ok(record.finish(journal, binding)?)
}

/// Recover a previously claimed request using only the private journal and reads.
/// Call again after an uncertain result to check for delayed visibility.
pub fn recover(
    journal: &Journal,
    request_id: Id,
    transport: &mut impl ActionsTransport,
) -> Result<Submission, SubmissionError> {
    let record = Record::read(journal, request_id)?.ok_or(SubmissionError::MissingClaim)?;
    let result = record.resolve(journal, |query, page| {
        transport
            .list_runs(API_VERSION, &query.path(page))
            .ok_or(ReadIssue::TransportFailure)
    })?;
    Ok(match result {
        Resolution::Bound(binding) => Submission::Bound(binding),
        Resolution::Uncertain(_) | Resolution::Conflict => Submission::Uncertain,
    })
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    version: u8,
    pub(super) request_id: String,
    pub(super) claimed_at: u64,
    pub(super) intent: Intent,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    intent_id: String,
    pub(super) repository: String,
    pub(super) repository_id: NonZeroU64,
    pub(super) workflow_id: NonZeroU64,
    pub(super) actor_id: NonZeroU64,
    pub(super) branch: String,
    pub(super) workflow_sha: String,
    source_sha: String,
    issued_at: u64,
    pub(super) expires_at: u64,
}

impl Intent {
    fn new(
        policy: &WorkflowPolicy,
        workflow_id: NonZeroU64,
        intent_id: Id,
        request: &PublicRequest<'_>,
    ) -> Result<Self, SubmissionError> {
        let parse_sha = |sha, error| {
            CommitSha::parse(sha)
                .map(|sha| sha.as_str().to_owned())
                .ok_or(SubmissionError::Request(error))
        };
        Ok(Self {
            intent_id: intent_id.to_string(),
            repository: policy.repository.as_str().to_owned(),
            repository_id: policy.repository_id,
            workflow_id,
            actor_id: policy.actor_id,
            branch: policy.default_branch.clone(),
            workflow_sha: parse_sha(request.workflow_sha, WorkflowError::WorkflowRevision)?,
            source_sha: parse_sha(request.source_sha, WorkflowError::SourceRevision)?,
            issued_at: request.issued_at,
            expires_at: request.expires_at,
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BindingRecord {
    version: u8,
    request_id: String,
    intent_id: String,
    claimed_at: u64,
    binding: RunBinding,
}

impl Record {
    pub(crate) fn read(journal: &Journal, request_id: Id) -> Result<Option<Self>, ClaimError> {
        check_conflict(journal, &request_id.to_string())?;
        let Some(record) = read_record::<Self>(journal, &claim_name(request_id))? else {
            return Ok(None);
        };
        let intent = &record.intent;
        if record.version != RECORD_VERSION
            || record.request_id != request_id.to_string()
            || !intent
                .intent_id
                .parse::<Id>()
                .is_ok_and(|id| id.to_string() == intent.intent_id)
            || WorkflowPolicy::new(
                &intent.repository,
                intent.repository_id,
                intent.actor_id,
                &intent.branch,
                Some(&intent.source_sha),
            )
            .is_err()
            || !CommitSha::parse(&intent.workflow_sha)
                .is_some_and(|sha| sha.as_str() == intent.workflow_sha)
            || !(intent.issued_at <= record.claimed_at
                && record.claimed_at < intent.expires_at
                && intent.expires_at - intent.issued_at <= MAX_VALIDITY_SECONDS)
            || reconcile::timestamp(intent.expires_at).is_none()
        {
            return Err(ClaimError::UnreadableClaim);
        }
        Ok(Some(record))
    }

    fn resume(&self, journal: &Journal, intent: &Intent) -> Result<Submission, SubmissionError> {
        if self.intent != *intent {
            return Err(ClaimError::Conflict.into());
        }
        Ok(self.finish(journal, None)?)
    }

    pub(crate) fn repository(&self) -> (&str, NonZeroU64) {
        (&self.intent.repository, self.intent.repository_id)
    }

    pub(crate) fn resolve(
        &self,
        journal: &Journal,
        list: impl FnMut(&RunQuery, u32) -> Result<RunPage, ReadIssue>,
    ) -> Result<Resolution, ClaimError> {
        if let Some(binding) = self.binding(journal)? {
            return Ok(Resolution::Bound(binding));
        }
        let resolution = reconcile::scan(self, list).unwrap_or_else(Resolution::Uncertain);
        match resolution {
            Resolution::Conflict => Ok(resolution),
            Resolution::Uncertain(_) => {
                Ok(self.binding(journal)?.map_or(resolution, Resolution::Bound))
            }
            Resolution::Bound(binding) => {
                self.finish(journal, Some(binding))?;
                Ok(resolution)
            }
        }
    }

    pub(super) fn workflow_endpoint(&self) -> String {
        format!(
            "/repos/{}/actions/workflows/{}",
            self.intent.repository, self.intent.workflow_id
        )
    }

    fn binding_name(&self) -> String {
        format!("{}.run", self.request_id)
    }

    fn binding(&self, journal: &Journal) -> Result<Option<RunBinding>, ClaimError> {
        check_conflict(journal, &self.request_id)?;
        let Some(record) = read_record::<BindingRecord>(journal, &self.binding_name())? else {
            return Ok(None);
        };
        if record.version != RECORD_VERSION
            || record.request_id != self.request_id
            || record.intent_id != self.intent.intent_id
            || record.claimed_at != self.claimed_at
            || record.binding.attempt != 1
        {
            return Err(ClaimError::UnreadableClaim);
        }
        Ok(Some(record.binding))
    }

    fn finish(
        &self,
        journal: &Journal,
        observed: Option<RunBinding>,
    ) -> Result<Submission, ClaimError> {
        let Some(binding) = observed else {
            return Ok(self
                .binding(journal)?
                .map_or(Submission::Uncertain, Submission::Bound));
        };
        let bytes = encode_record(&BindingRecord {
            version: RECORD_VERSION,
            request_id: self.request_id.clone(),
            intent_id: self.intent.intent_id.clone(),
            claimed_at: self.claimed_at,
            binding,
        });
        if journal.publish(&self.binding_name(), &bytes)? == ClaimStatus::Existing
            && self.binding(journal)? != Some(binding)
        {
            // Preserve both observations so a restart cannot silently select the first one.
            journal.publish(&format!("{}.conflict", self.request_id), &bytes)?;
            return Err(ClaimError::Conflict);
        }
        Ok(Submission::Bound(binding))
    }
}

fn check_conflict(journal: &Journal, request_id: &str) -> Result<(), ClaimError> {
    if journal.read(&format!("{request_id}.conflict"))?.is_some() {
        return Err(ClaimError::Conflict);
    }
    Ok(())
}

fn encode_record(record: &impl Serialize) -> Vec<u8> {
    serde_json::to_vec(record).expect("record contains only serializable fields")
}

fn read_record<T: DeserializeOwned>(
    journal: &Journal,
    name: &str,
) -> Result<Option<T>, ClaimError> {
    journal
        .read(name)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| ClaimError::UnreadableClaim))
        .transpose()
}

fn parse_acknowledgement(record: &Record, reply: Response) -> Option<RunBinding> {
    #[derive(Deserialize)]
    struct Acknowledgement {
        workflow_run_id: NonZeroU64,
        run_url: String,
        html_url: String,
    }

    if reply.status != 200 || reply.body.len() > 16 * 1024 {
        return None;
    }
    let ack: Acknowledgement = serde_json::from_slice(&reply.body).ok()?;
    let repo = &record.intent.repository;
    let run = ack.workflow_run_id;
    (ack.run_url == format!("https://api.github.com/repos/{repo}/actions/runs/{run}")
        && ack.html_url == format!("https://github.com/{repo}/actions/runs/{run}"))
    .then(|| RunBinding::first(run))
}
