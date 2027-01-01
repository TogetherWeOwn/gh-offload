use std::fmt;
use std::num::NonZeroU64;

use serde::Serialize;

use super::PublicOutputs;
use crate::journal::Id;
use crate::request::{CommitSha, Repository};

pub const WORKFLOW_PATH: &str = ".github/workflows/gh-offload.yml";

const TEMPLATE: &str = include_str!("../../templates/actions/gh-offload.yml");
const EMPTY_POLICY: &str = "          GH_OFFLOAD_POLICY: >-\n            {}";
pub(super) const MAX_REQUEST_BYTES: usize = 8192;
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
    pub(super) fn matches_installed(
        &self,
        bytes: &[u8],
        needs_outputs: bool,
        needs_container: bool,
    ) -> bool {
        use ring::digest::{SHA256, digest};

        // The exact receipt-only template shipped before public output selection.
        const RECEIPT_ONLY_TEMPLATE_SHA256: [u8; 32] = [
            0x5c, 0xbb, 0xef, 0xff, 0x6e, 0xc5, 0x31, 0x06, 0x51, 0x27, 0x9d, 0xa9, 0x02, 0xb3,
            0x5c, 0x6d, 0x9e, 0x2c, 0x3c, 0x02, 0xe9, 0xfa, 0xc9, 0xb3, 0xd5, 0x84, 0x64, 0x66,
            0x76, 0xb1, 0x1a, 0xe7,
        ];

        if bytes == self.render().as_bytes() {
            return true;
        }
        // The last output-capable template had only two seconds to stop
        // the launcher. Keep it usable for checks without a container.
        const SHORT_GRACE_TEMPLATE_SHA256: [u8; 32] = [
            0x1f, 0x13, 0x5f, 0xe2, 0xb8, 0x01, 0x19, 0xcf, 0xc0, 0x1b, 0x59, 0x2c, 0xd8, 0x27,
            0x0e, 0x62, 0x35, 0x7b, 0xf7, 0x82, 0xea, 0x5c, 0xae, 0x5f, 0xd6, 0x9f, 0x03, 0x59,
            0x11, 0x0f, 0xc4, 0x22,
        ];
        if needs_container {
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
        let hash = digest(&SHA256, template.as_bytes());
        hash.as_ref() == SHORT_GRACE_TEMPLATE_SHA256
            || (!needs_outputs && hash.as_ref() == RECEIPT_ONLY_TEMPLATE_SHA256)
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
        if !valid_argv(request.argv) {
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

pub(super) fn valid_argv(argv: &[String]) -> bool {
    (1..=MAX_ARGS).contains(&argv.len())
        && !argv[0].is_empty()
        && !argv[0].starts_with('-')
        && argv
            .iter()
            .all(|arg| arg.len() <= MAX_ARG_BYTES && !arg.contains('\0'))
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
