use std::fmt;
use std::num::NonZeroU64;

use serde::Serialize;

use super::PublicOutputs;
use crate::journal::Id;
use crate::request::{CommitSha, Repository};

pub const WORKFLOW_PATH: &str = ".github/workflows/gh-offload.yml";

const TEMPLATE: &str = include_str!("../../templates/actions/gh-offload.yml");
const EMPTY_POLICY: &str = "          GH_OFFLOAD_POLICY: >-\n            {}";
const MAX_REQUEST_BYTES: usize = 8192;
const MAX_ARG_BYTES: usize = 4096;
const MAX_ARGS: usize = 64;
pub(super) const MAX_VALIDITY_SECONDS: u64 = 900;

/// Policy embedded in the workflow before project review.
#[derive(Serialize)]
pub struct WorkflowPolicy {
    pub(super) repository: Repository,
    pub(super) repository_id: NonZeroU64,
    pub(super) actor_id: NonZeroU64,
    pub(super) default_branch: String,
    workflow_ref: String,
    source_sha: Option<CommitSha>,
}

/// A disposable check whose arguments and output have been approved for publication.
pub struct PublicRequest<'a> {
    pub id: Id,
    pub workflow_sha: &'a str,
    pub source_sha: &'a str,
    pub issued_at: u64,
    pub expires_at: u64,
    pub argv: &'a [String],
    pub public_outputs: Option<&'a PublicOutputs>,
}

/// JSON body for the workflow dispatch endpoint at [`WORKFLOW_PATH`].
#[derive(Serialize)]
pub struct Dispatch<'a> {
    #[serde(rename = "ref")]
    pub ref_name: &'a str,
    pub inputs: DispatchInputs,
}

/// Public workflow inputs. `request` is an encoded JSON object.
#[derive(Serialize)]
pub struct DispatchInputs {
    pub marker: String,
    pub request: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkflowError {
    Repository,
    DefaultBranch,
    WorkflowRevision,
    SourceRevision,
    Deadline,
    Argv,
    RequestSize,
}

impl fmt::Display for WorkflowError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Repository => "expected a canonical GitHub owner/repository",
            Self::DefaultBranch => "unsupported default branch name",
            Self::WorkflowRevision => "expected a full workflow commit SHA",
            Self::SourceRevision => "source commit is invalid or absent from workflow policy",
            Self::Deadline => "invalid or expired request deadline",
            Self::Argv => "invalid public argument vector",
            Self::RequestSize => "public request exceeds 8192 bytes",
        })
    }
}

impl std::error::Error for WorkflowError {}

#[derive(Serialize)]
struct WireRequest<'a> {
    version: u8,
    publication: &'static str,
    repository_id: String,
    actor_id: String,
    workflow_ref: &'a str,
    workflow_sha: CommitSha,
    source_sha: CommitSha,
    marker: &'a str,
    issued_at: u64,
    expires_at: u64,
    argv: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    public_outputs: Option<&'a PublicOutputs>,
}

impl WorkflowPolicy {
    /// Use the canonical GitHub repository name and immutable repository and actor IDs.
    /// Without a pinned source, only the approved default branch's dispatch commit can run.
    pub fn new(
        repository: &str,
        repository_id: NonZeroU64,
        actor_id: NonZeroU64,
        default_branch: &str,
        source_sha: Option<&str>,
    ) -> Result<Self, WorkflowError> {
        let repository = Repository::parse(repository).map_err(|_| WorkflowError::Repository)?;
        if !valid_branch(default_branch) {
            return Err(WorkflowError::DefaultBranch);
        }
        let source_sha = source_sha
            .map(|sha| CommitSha::parse(sha).ok_or(WorkflowError::SourceRevision))
            .transpose()?;
        let workflow_ref = format!(
            "{}/{WORKFLOW_PATH}@refs/heads/{default_branch}",
            repository.as_str()
        );
        Ok(Self {
            repository,
            repository_id,
            actor_id,
            default_branch: default_branch.to_owned(),
            workflow_ref,
            source_sha,
        })
    }

    /// Render the workflow bytes for review or local verification.
    pub fn render(&self) -> String {
        // A Windows checkout may have expanded the template's line endings.
        TEMPLATE
            .replace("\r\n", "\n")
            .replacen(EMPTY_POLICY, &self.policy_yaml(), 1)
    }

    fn policy_yaml(&self) -> String {
        let json = serde_json::to_string(self).expect("policy has only JSON primitives");
        format!("          GH_OFFLOAD_POLICY: >-\n            {json}")
    }

    #[cfg(unix)]
    pub(super) fn matches_installed(&self, bytes: &[u8], needs_outputs: bool) -> bool {
        use sha2::{Digest, Sha256};

        if bytes == self.render().as_bytes() {
            return true;
        }
        if needs_outputs {
            return false;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return false;
        };
        let policy = self.policy_yaml();
        if !text.contains(&policy) {
            return false;
        }
        let template = text.replacen(&policy, EMPTY_POLICY, 1);
        // The exact receipt-only template shipped before public output selection.
        format!("{:x}", Sha256::digest(template.as_bytes()))
            == "5cbbefff6ec5310651279da902b35c6d9e2c3c02e9fac9b3d584646676b11ae7"
    }

    /// Encode a request after verifying the reviewed remote workflow and public source.
    /// Times use Unix seconds. Pass the current time as `now`.
    pub fn encode_request(
        &self,
        request: PublicRequest<'_>,
        now: u64,
    ) -> Result<Dispatch<'_>, WorkflowError> {
        let workflow_sha =
            CommitSha::parse(request.workflow_sha).ok_or(WorkflowError::WorkflowRevision)?;
        let source_sha =
            CommitSha::parse(request.source_sha).ok_or(WorkflowError::SourceRevision)?;
        let approved_source = self.source_sha.as_ref().unwrap_or(&workflow_sha);
        if approved_source.as_str() != source_sha.as_str() {
            return Err(WorkflowError::SourceRevision);
        }
        if !(request.issued_at <= now
            && now < request.expires_at
            && request.expires_at - request.issued_at <= MAX_VALIDITY_SECONDS)
        {
            return Err(WorkflowError::Deadline);
        }
        if !(1..=MAX_ARGS).contains(&request.argv.len())
            || request.argv[0].is_empty()
            || request.argv[0].starts_with('-')
            || request
                .argv
                .iter()
                .any(|arg| arg.len() > MAX_ARG_BYTES || arg.contains('\0'))
        {
            return Err(WorkflowError::Argv);
        }
        let marker = request.id.to_string();
        let body = serde_json::to_string(&WireRequest {
            version: 1,
            publication: "public",
            repository_id: self.repository_id.to_string(),
            actor_id: self.actor_id.to_string(),
            workflow_ref: &self.workflow_ref,
            workflow_sha,
            source_sha,
            marker: &marker,
            issued_at: request.issued_at,
            expires_at: request.expires_at,
            argv: request.argv,
            public_outputs: request.public_outputs,
        })
        .expect("request has only JSON primitives");
        if body.len() > MAX_REQUEST_BYTES {
            return Err(WorkflowError::RequestSize);
        }
        Ok(Dispatch {
            ref_name: &self.default_branch,
            inputs: DispatchInputs {
                marker,
                request: body,
            },
        })
    }
}

pub(crate) fn valid_branch(branch: &str) -> bool {
    !branch.is_empty()
        && branch.len() <= 200
        && branch != "HEAD"
        && !branch.starts_with('-')
        && !branch.ends_with('.')
        && !branch.contains("..")
        && branch
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/'))
        && branch.split('/').all(|segment| {
            !segment.is_empty() && !segment.starts_with('.') && !segment.ends_with(".lock")
        })
}
