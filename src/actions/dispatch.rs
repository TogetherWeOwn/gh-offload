use std::num::NonZeroU64;
use std::time::Duration;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use time::OffsetDateTime;

use super::PublicOutputs;
use super::reconcile::{self, Resolution, RunQuery};
use super::workflow::{
    Dispatch, MAX_VALIDITY_SECONDS, PublicRequest, WorkflowError, WorkflowPolicy,
};
use crate::github::installation::{Grant, Identity};
use crate::github::setup::Client;
use crate::github::transport::Http;
use crate::github::{API_VERSION, ReadIssue};
use crate::journal::{ClaimError, ClaimStatus, Id, Journal, claim_name};
use crate::request::{CommitSha, Repository};
use crate::snapshot::Digest;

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
    if let Some(record) = Record::read(journal, request_id)? {
        return record.resume(journal, &intent);
    }

    let body = policy
        .encode_request(request, now)
        .map_err(SubmissionError::Request)?;
    let record = Record::new(request_id, now, intent).map_err(SubmissionError::Request)?;
    match record.claim(journal, request_id)? {
        Some(winner) => winner.resume(journal, &record.intent),
        None => Ok(record.acknowledge(
            journal,
            transport.post_dispatch(API_VERSION, &record.dispatch_endpoint(), &body),
        )?),
    }
}

/// Recover a previously claimed request using only the private journal and reads.
/// Call again after an uncertain result to check for delayed visibility.
pub fn recover(
    journal: &Journal,
    request_id: Id,
    transport: &mut impl ActionsTransport,
) -> Result<Submission, SubmissionError> {
    let record = Record::read(journal, request_id)?.ok_or(SubmissionError::MissingClaim)?;
    if record.installation().is_some() {
        return Ok(Submission::Uncertain);
    }
    let result = record.resolve(journal, None, |query, page| {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) snapshot_digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    public_output_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installation: Option<Identity>,
    pub(super) repository: String,
    pub(super) repository_id: NonZeroU64,
    pub(super) workflow_id: NonZeroU64,
    pub(super) actor_id: NonZeroU64,
    pub(super) branch: String,
    pub(super) workflow_sha: String,
    pub(super) source_sha: String,
    issued_at: u64,
    pub(super) expires_at: u64,
}

impl Intent {
    pub(super) fn is_detached_command(&self) -> bool {
        self.command_fingerprint.is_some()
    }

    pub(super) fn new(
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
        let mut intent = Self {
            intent_id: intent_id.to_string(),
            command_fingerprint: None,
            snapshot_digest: None,
            public_output_fingerprint: None,
            installation: None,
            repository: policy.repository.as_str().to_owned(),
            repository_id: policy.repository_id,
            workflow_id,
            actor_id: policy.actor_id,
            branch: policy.default_branch.clone(),
            workflow_sha: parse_sha(request.workflow_sha, WorkflowError::WorkflowRevision)?,
            source_sha: parse_sha(request.source_sha, WorkflowError::SourceRevision)?,
            issued_at: request.issued_at,
            expires_at: request.expires_at,
        };
        intent.public_output_fingerprint = request
            .public_outputs
            .map(|paths| intent.fingerprint(paths));
        Ok(intent)
    }

    pub(super) fn with_command(mut self, argv: &[String], installation: Option<Identity>) -> Self {
        self.command_fingerprint = Some(self.fingerprint(argv));
        self.installation = installation;
        self
    }

    fn fingerprint(&self, value: &(impl Serialize + ?Sized)) -> String {
        use ring::digest::{Context, SHA256};
        use std::fmt::Write;

        let mut digest = Context::new(&SHA256);
        digest.update(self.intent_id.as_bytes());
        digest.update(&serde_json::to_vec(value).expect("intent input contains only strings"));
        let mut hex = String::with_capacity(64);
        for byte in digest.finish().as_ref() {
            write!(hex, "{byte:02x}").expect("write to string");
        }
        hex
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
    pub(super) fn new(
        request_id: Id,
        claimed_at: u64,
        intent: Intent,
    ) -> Result<Self, WorkflowError> {
        if reconcile::timestamp(intent.expires_at).is_none() {
            return Err(WorkflowError::Deadline);
        }
        Ok(Self {
            version: RECORD_VERSION,
            request_id: request_id.to_string(),
            claimed_at,
            intent,
        })
    }

    pub(super) fn claim(
        &self,
        journal: &Journal,
        request_id: Id,
    ) -> Result<Option<Self>, ClaimError> {
        if journal.read(&self.binding_name())?.is_some()
            || journal.publish(&claim_name(request_id), &encode_record(self))?
                == ClaimStatus::Existing
        {
            return Self::read(journal, request_id)?
                .ok_or(ClaimError::UnreadableClaim)
                .map(Some);
        }
        Ok(None)
    }

    pub(super) fn matches_command(
        &self,
        repo: &str,
        sha: &str,
        argv: &[String],
        public_outputs: Option<&PublicOutputs>,
    ) -> bool {
        self.intent.repository.eq_ignore_ascii_case(repo)
            && self.intent.source_sha == sha
            && self.intent.command_fingerprint.as_deref() == Some(&self.intent.fingerprint(argv))
            && self.intent.public_output_fingerprint
                == public_outputs.map(|paths| self.intent.fingerprint(paths))
    }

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
            || (intent.snapshot_digest.is_some() && !intent.is_detached_command())
            || intent
                .public_output_fingerprint
                .as_ref()
                .is_some_and(|fingerprint| {
                    fingerprint.len() != 64
                        || !fingerprint
                            .bytes()
                            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                })
            || intent
                .command_fingerprint
                .as_ref()
                .is_some_and(|fingerprint| {
                    fingerprint.len() != 64
                        || !fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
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

    pub(super) fn fingerprint(&self) -> [u8; 32] {
        ring::digest::digest(&ring::digest::SHA256, &encode_record(self))
            .as_ref()
            .try_into()
            .expect("SHA-256 contains 32 bytes")
    }

    pub(crate) fn snapshot_digest(&self) -> Option<&Digest> {
        self.intent.snapshot_digest.as_ref()
    }

    pub(crate) fn repository(&self) -> (&str, NonZeroU64) {
        (&self.intent.repository, self.intent.repository_id)
    }

    pub(super) fn expects_public_outputs(&self) -> bool {
        self.intent.public_output_fingerprint.is_some()
    }

    pub(super) fn matches_public_outputs(&self, paths: &[String]) -> bool {
        self.intent.public_output_fingerprint.as_deref() == Some(&self.intent.fingerprint(paths))
    }

    pub(crate) fn installation(&self) -> Option<Identity> {
        self.intent.installation
    }

    pub(crate) fn installation_http(
        &self,
        budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
    ) -> Result<Option<Http>, ReadIssue> {
        let Some(expected) = self.installation() else {
            return Ok(None);
        };
        let http = Http::authenticated()?;
        let grant = Grant::read(&http)?;
        if grant.identity() != expected {
            return Err(ReadIssue::IdentityMismatch);
        }
        let (repository, id) = self.repository();
        let repo = Repository::parse(repository).map_err(|_| ReadIssue::InvalidResponse)?;
        let mut get = |path: &str, media: &str| http.get_path_with_budget(path, media, budget()?);
        let mut client = Client::new(true, &mut get);
        let project = client.project(&repo)?;
        if project.metadata.id.nonzero() != id
            || grant.verify(&http, &project, &budget)?.nonzero() != self.intent.actor_id
        {
            return Err(ReadIssue::IdentityMismatch);
        }
        if !client.actions_enabled(&project)? {
            return Err(ReadIssue::ActionsDisabled);
        }
        grant.require_current(OffsetDateTime::now_utc())?;
        Ok(Some(http))
    }

    pub(crate) fn resolve(
        &self,
        journal: &Journal,
        acknowledged: Option<RunBinding>,
        list: impl FnMut(&RunQuery, u32) -> Result<RunPage, ReadIssue>,
    ) -> Result<Resolution, ClaimError> {
        let resolution = match self.binding(journal)? {
            Some(binding) if acknowledged.is_none_or(|ack| ack == binding) => {
                return Ok(Resolution::Bound(binding));
            }
            Some(_) => Resolution::Conflict,
            None => match reconcile::scan(self, list).unwrap_or_else(Resolution::Uncertain) {
                resolution @ Resolution::Uncertain(_) => {
                    self.binding(journal)?.map_or(resolution, Resolution::Bound)
                }
                resolution => resolution,
            },
        };
        let resolution = match resolution {
            Resolution::Bound(binding) if acknowledged.is_some_and(|ack| ack != binding) => {
                Resolution::Conflict
            }
            resolution => resolution,
        };
        match resolution {
            Resolution::Conflict => {
                journal.publish(
                    &format!("{}.conflict", self.request_id),
                    b"conflicting run listing\n",
                )?;
                Ok(resolution)
            }
            Resolution::Uncertain(_) => Ok(resolution),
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

    pub(super) fn dispatch_endpoint(&self) -> String {
        format!("{}/dispatches", self.workflow_endpoint())
    }

    pub(super) fn acknowledge(
        &self,
        journal: &Journal,
        reply: Option<Response>,
    ) -> Result<Submission, ClaimError> {
        let binding = if self.installation().is_none() {
            reply.as_ref().and_then(|reply| {
                parse_acknowledgement(&self.intent.repository, reply.status, &reply.body)
            })
        } else {
            None
        };
        self.finish(journal, binding)
    }

    fn binding_name(&self) -> String {
        format!("{}.run", self.request_id)
    }

    pub(crate) fn binding(&self, journal: &Journal) -> Result<Option<RunBinding>, ClaimError> {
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
        check_conflict(journal, &self.request_id)?;
        if journal.publish(&self.binding_name(), &bytes)? == ClaimStatus::Existing
            && self.binding(journal)? != Some(binding)
        {
            // Preserve both observations so a restart cannot silently select the first one.
            journal.publish(&format!("{}.conflict", self.request_id), &bytes)?;
            return Err(ClaimError::Conflict);
        }
        check_conflict(journal, &self.request_id)?;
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

pub(super) fn parse_acknowledgement(repo: &str, status: u16, body: &[u8]) -> Option<RunBinding> {
    #[derive(Deserialize)]
    struct Acknowledgement {
        workflow_run_id: NonZeroU64,
        run_url: String,
        html_url: String,
    }

    if status != 200 || body.len() > 16 * 1024 {
        return None;
    }
    let ack: Acknowledgement = serde_json::from_slice(body).ok()?;
    let run = ack.workflow_run_id;
    (ack.run_url == format!("https://api.github.com/repos/{repo}/actions/runs/{run}")
        && ack.html_url == format!("https://github.com/{repo}/actions/runs/{run}"))
    .then(|| RunBinding::first(run))
}
