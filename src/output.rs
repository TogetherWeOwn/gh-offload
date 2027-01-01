use std::borrow::Cow;
use std::io::{self, Write};

use serde::Serialize;

#[cfg(unix)]
use crate::actions::cancel::{Observed as CancelObservation, Report as Cancellation};
#[cfg(unix)]
use crate::actions::collect::{Collected, Collection, Failure};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::actions::fetch::{Failure as FetchFailure, Retrieval};
#[cfg(unix)]
use crate::actions::logs::PublicLogs;
#[cfg(unix)]
use crate::actions::observe::{PublicOutputCollection, ReceiptProducer, Terminal, Timeline};
use crate::actions::{PublicOutputs, init};
use crate::cli::HELP;
use crate::github::{
    Authentication, CommitLookup, Metadata, Observation, ReadIssue, RepositoryMetadata, Workflow,
    WorkflowState,
};
use crate::journal::Id;
use crate::policy::{Plan, Preparation, Task};
use crate::request::{CommitSha, Publication, ReadMode, Repository};
#[cfg(unix)]
use crate::result::TaskOutcome;
use crate::snapshot;

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Terminal,
    Json,
    Jsonl,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Error {
    InvalidOption,
    OptionValueRequired,
    DuplicateOption,
    OutputFormatConflict,
    UnsupportedHost,
    SourceDecisionRequired,
    FullCommitRequired,
    CommandRequired,
    ProviderRequired,
    Unavailable,
    PublicDispatchOptInRequired,
    #[cfg(unix)]
    BatchOptInRequired,
    #[cfg(unix)]
    InvalidBatchCapacity,
    #[cfg(unix)]
    InvalidBatchManifest,
    PublicOutputOptInRequired,
    InvalidPublicOutput,
    #[cfg(unix)]
    PublicDispatchPreflight,
    #[cfg(unix)]
    InvalidPublicCommand,
    #[cfg(unix)]
    DispatchClockUnavailable,
    InvalidCredential,
    InvalidSetupApproval,
    RequestIdUnavailable,
    MetadataUnresolved,
    AgentUnavailable,
    ClaudeSmokeBlocked,
    AgentToolProvider,
    AgentToolOptInRequired,
    #[cfg(unix)]
    AgentToolReadUnavailable,
    #[serde(rename = "agent_unavailable")]
    AgentOfflinePreview,
    AgentPublicRequired,
    AgentPromptRequired,
    AgentOffline,
    InvalidAgentTimeout,
    InvalidAgentFastModel,
    InvalidAgentEffort,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AgentRepositoryMismatch,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AgentPreflight,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AgentInputsTooLarge,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AgentRunPending,
    InvalidRequestId,
    InvalidWaitTimeout,
    #[cfg(unix)]
    CancelUnsupportedRequest,
    #[cfg(unix)]
    CancelPreflight,
    #[cfg(unix)]
    WaitDetached,
    #[cfg(unix)]
    WaitUnavailable,
    #[cfg(unix)]
    WaitSignalUnavailable,
    #[cfg(unix)]
    SubmissionMissing,
    #[cfg(unix)]
    SubmissionConflict,
    #[cfg(unix)]
    SubmissionUncertain,
    #[cfg(unix)]
    RefreshNeedsBinding,
    #[cfg(unix)]
    RefreshUnavailable,
    #[cfg(unix)]
    LogsUnavailable,
    #[cfg(unix)]
    JournalUnavailable,
    #[cfg(not(unix))]
    JournalUnsupported,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(untagged)]
    Fetch(FetchFailure),
    #[serde(untagged)]
    Snapshot(snapshot::Error),
}

impl From<snapshot::Error> for Error {
    fn from(error: snapshot::Error) -> Self {
        Self::Snapshot(error)
    }
}

impl Error {
    fn message(self) -> &'static str {
        match self {
            Self::InvalidOption => "Use a supported command and its options.",
            Self::OptionValueRequired => "Supply a value for the selected option.",
            Self::DuplicateOption => "Specify each option or argument once.",
            Self::OutputFormatConflict => {
                "Choose one output mode from --stdio, --json, and --jsonl."
            }
            Self::UnsupportedHost => "This preview supports GitHub.com using --repo OWNER/PROJECT.",
            Self::SourceDecisionRequired => {
                "Select a GitHub.com repository explicitly with --repo OWNER/PROJECT."
            }
            Self::FullCommitRequired => {
                "Pin the source using --sha and a full 40-character commit SHA."
            }
            Self::CommandRequired => {
                "Put a nonempty executable after --. Arguments after it are passed literally into the preview."
            }
            Self::ProviderRequired => "Select --provider codex, claude-code, or antigravity.",
            Self::Unavailable => {
                "This operation is unavailable. Use --dry-run to preview or see --help for public dispatch."
            }
            #[cfg(unix)]
            Self::BatchOptInRequired => {
                "Batch requires --public and --disposable. Use --offline only with --dry-run."
            }
            #[cfg(unix)]
            Self::InvalidBatchCapacity => {
                "Set --ceiling from 1 to 500 and leave at least one slot after --headroom."
            }
            #[cfg(unix)]
            Self::InvalidBatchManifest => {
                "Supply a readable version 1 JSON batch manifest with 1 to 500 tasks and distinct request IDs. See docs/batch.md."
            }
            Self::PublicDispatchOptInRequired => {
                "Public dispatch requires --public, --disposable, and --detach."
            }
            Self::PublicOutputOptInRequired => {
                "--public-output requires a public run or a public preview without a snapshot."
            }
            Self::InvalidPublicOutput => {
                "Choose up to eight distinct relative file paths, each at most 240 bytes. Use letters, digits, underscores, hyphens, and dots within non-hidden path segments."
            }
            #[cfg(unix)]
            Self::PublicDispatchPreflight => {
                "The public dispatch prerequisites could not be verified."
            }
            #[cfg(unix)]
            Self::InvalidPublicCommand => {
                "The command must fit the workflow's limits for UTF-8 argument vectors."
            }
            #[cfg(unix)]
            Self::DispatchClockUnavailable => {
                "Could not read the UTC clock for the submission deadline."
            }
            Self::InvalidCredential => {
                "GH_OFFLOAD_GITHUB_TOKEN is set to an invalid bearer token value."
            }
            Self::InvalidSetupApproval => "Copy the approval value from the reviewed init preview.",
            Self::RequestIdUnavailable => "Could not generate a request ID.",
            Self::MetadataUnresolved => "The requested GitHub metadata could not be verified.",
            Self::ClaudeSmokeBlocked => {
                "The Claude Code smoke workflow is inactive. Protected environment setup and live authorization and privacy checks are required."
            }
            Self::AgentUnavailable => "Direct agent sign-in on an Actions runner is unavailable.",
            Self::AgentToolProvider => "The GitHub Actions stdio tool requires --provider codex.",
            Self::AgentToolOptInRequired => {
                "The GitHub Actions tool requires --public and --disposable."
            }
            #[cfg(unix)]
            Self::AgentToolReadUnavailable => {
                "Could not verify access to the saved public repository."
            }
            Self::AgentPublicRequired | Self::AgentOfflinePreview => {
                "Use --public to acknowledge that the prompt, reply and patch are public in the dispatch repository's Actions run."
            }
            Self::AgentPromptRequired => {
                "Provide one nonempty UTF-8 prompt with --prompt-stdin or after --. Use only one of these forms."
            }
            Self::AgentOffline => "Codex dispatch requires online GitHub access. Remove --offline.",
            Self::InvalidAgentFastModel => "Use --fast with --model gpt-6.3-astra.",
            Self::InvalidAgentEffort => {
                "Choose low, medium, high, xhigh, max, ultra or persistent for --effort."
            }
            Self::InvalidAgentTimeout => {
                "Supply a whole number of minutes from 5 to 300 for Codex."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentRepositoryMismatch => {
                "Codex must run in the target repository. Remove the conflicting --via or GH_OFFLOAD_AGENT_REPO setting."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentPreflight => {
                "Codex needs a public target with its own reviewed workflow and setup."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentInputsTooLarge => {
                "The encoded workflow inputs exceed 65,535 bytes. Shorten the prompt or other inputs."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentRunPending => {
                "The Codex workflow has not finished. Use wait with the same request ID."
            }
            Self::InvalidRequestId => {
                "Supply one request ID with 32 hexadecimal digits. The req_ prefix is optional."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Fetch(error) => error.message(),
            Self::InvalidWaitTimeout => "Supply a whole number of seconds from 1 to 3600.",
            #[cfg(unix)]
            Self::CancelUnsupportedRequest => {
                "Cancellation requires a saved user-submitted detached public command and its first attempt."
            }
            #[cfg(unix)]
            Self::CancelPreflight => {
                "Could not verify the GitHub Actions cancellation state or prerequisites."
            }
            #[cfg(unix)]
            Self::WaitDetached => {
                "Detached from the GitHub Actions attempt. The job can continue on GitHub."
            }
            #[cfg(unix)]
            Self::WaitUnavailable => "Could not continue reading the saved GitHub Actions attempt.",
            #[cfg(unix)]
            Self::WaitSignalUnavailable => "Could not configure Ctrl-C handling for this wait.",
            #[cfg(unix)]
            Self::SubmissionMissing => {
                "No submission claim exists in this journal for the request. A preview ID never records a submission."
            }
            #[cfg(unix)]
            Self::SubmissionConflict => {
                "Conflicting run or journal evidence prevents binding this submission."
            }
            #[cfg(unix)]
            Self::SubmissionUncertain => "The submission could not be bound to a run attempt.",
            #[cfg(unix)]
            Self::RefreshNeedsBinding => "This request has no saved run attempt to refresh.",
            #[cfg(unix)]
            Self::RefreshUnavailable => "The saved GitHub Actions attempt could not be refreshed.",
            #[cfg(unix)]
            Self::LogsUnavailable => "Could not read delayed public job logs.",
            #[cfg(unix)]
            Self::JournalUnavailable => {
                "The private submission journal could not be read or updated."
            }
            #[cfg(not(unix))]
            Self::JournalUnsupported => {
                "Submission, status, wait, logs, and cancel require the Unix journal."
            }
            Self::Snapshot(error) => error.message(),
        }
    }

    fn next_action(self) -> &'static str {
        match self {
            Self::InvalidCredential => {
                "Configure an approved GitHub read token or unset GH_OFFLOAD_GITHUB_TOKEN for public reads."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentPreflight => {
                "Check the target repository, codex-agent.yml, GH_OFFLOAD_CODEX_REPO_ID and token access. Do not retry on a different host."
            }
            Self::AgentOfflinePreview => Self::AgentOffline.message(),
            Self::AgentUnavailable => {
                "Check the provider's sign-in and output requirements for the GitHub runner before sending a prompt."
            }
            #[cfg(unix)]
            Self::AgentToolReadUnavailable => {
                "Check the saved repository's public visibility and your local GitHub access. Keep the original request ID."
            }
            Self::ClaudeSmokeBlocked => {
                "Review the inactive template with gh-offload claude-smoke --render-workflow."
            }
            Self::MetadataUnresolved => {
                "Check GitHub access and the exact repository and commit, then repeat the preview."
            }
            #[cfg(unix)]
            Self::PublicDispatchPreflight => {
                "Use gh-offload init --repo OWNER/PROJECT to inspect setup and check the requested commit and credential."
            }
            Self::RequestIdUnavailable => "Check that the operating system can supply randomness.",
            #[cfg(unix)]
            Self::SubmissionMissing => {
                "Use the original request ID on the machine that recorded its claim."
            }
            #[cfg(unix)]
            Self::SubmissionConflict => {
                "Review the original claim and GitHub run evidence before taking further action."
            }
            #[cfg(unix)]
            Self::SubmissionUncertain => {
                "Keep the original request ID and repeat status when GitHub is reachable and the run may be visible."
            }
            #[cfg(unix)]
            Self::RefreshNeedsBinding => {
                "Run gh-offload status with the original request ID to recover its binding."
            }
            #[cfg(unix)]
            Self::RefreshUnavailable => {
                "Open the saved attempt in GitHub or repeat status --refresh with the original request ID."
            }
            #[cfg(unix)]
            Self::CancelPreflight => {
                "Check the reported prerequisite and reconnect with the saved request ID using gh-offload status --refresh."
            }
            #[cfg(unix)]
            Self::LogsUnavailable => {
                "Check the saved attempt in GitHub. Repeat logs with the original request ID when its public log is available."
            }
            #[cfg(unix)]
            Self::JournalUnavailable => {
                "Check the local data directory, journal permissions, and record integrity."
            }
            #[cfg(not(unix))]
            Self::JournalUnsupported => {
                "Use the Unix client that recorded the original submission."
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Fetch(error) => error.next_action(),
            Self::Snapshot(snapshot::Error::SnapshotNotFound) => {
                "Use snapshot list with the intended repository, or select a retained revision by digest."
            }
            _ => "Run gh-offload --help to see the command syntax.",
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Diagnosed,
    Previewed,
    SetupPullVerified,
    Snapshot,
    Refused,
    Unknown,
    InfrastructureFailure,
    #[cfg(unix)]
    Bound,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Submitted,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Fetched,
    #[cfg(unix)]
    CancellationReady,
    #[cfg(unix)]
    Finished,
    #[cfg(unix)]
    LogsRead,
    #[cfg(unix)]
    Cancelled,
    #[cfg(unix)]
    TimedOut,
    #[cfg(unix)]
    CommandExited,
    #[cfg(unix)]
    CommandSignaled,
    Help,
    Version,
}

#[cfg(unix)]
pub(crate) enum WaitEnd {
    Pending,
    Terminal(Terminal),
    Collected(Collected),
    Read(ReadIssue),
}

#[derive(Serialize)]
struct Diagnostic {
    code: Error,
    message: &'static str,
    reason: Option<ReadIssue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_seconds: Option<u64>,
}

#[derive(Serialize)]
struct SourceReport {
    host: &'static str,
    repo: Repository,
    sha: Option<CommitSha>,
    lookup: Observation<CommitLookup>,
}

#[derive(Serialize)]
pub(crate) struct RemoteRun {
    pub(crate) run_id: String,
    pub(crate) attempt: u32,
    pub(crate) url: String,
}

#[derive(Serialize)]
pub(crate) struct Record {
    #[cfg(unix)]
    #[serde(skip)]
    pub(crate) quota_exhausted: bool,
    schema_version: u8,
    request_id: Option<String>,
    backend: &'static str,
    repo_id: Option<String>,
    source: Option<SourceReport>,
    snapshot_digest: Option<snapshot::Digest>,
    remote: Option<RemoteRun>,
    phase: &'static str,
    outcome: Outcome,
    exit_code: Option<i32>,
    outputs: Vec<String>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip)]
    reply: Option<String>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    codex_failure: Option<crate::actions::fetch::codex::Guidance>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    github_quota: Option<crate::github::transport::monitor::Quota>,
    error: Option<Diagnostic>,
    next_action: Option<Cow<'static, str>>,
    authentication: Option<Authentication>,
    repository: Option<Observation<RepositoryMetadata>>,
    workflow: Option<Observation<Workflow>>,
    plan: Option<Plan>,
    message: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    setup: Option<init::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snapshot: Option<snapshot::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    public_outputs: Option<PublicOutputs>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    provider: Option<Timeline>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    cancellation: Option<Cancellation>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<TaskOutcome>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    collection: Option<Collection>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    logs: Option<PublicLogs>,
    #[cfg(unix)]
    #[serde(skip_serializing_if = "Option::is_none")]
    public_output_collection: Option<PublicOutputCollection>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    retrieval: Option<Retrieval>,
}

/// Keep only bounded identifiers and outcomes, even for large job timelines.
#[cfg(unix)]
#[derive(Default, Serialize)]
pub(crate) struct BatchResult {
    #[serde(skip)]
    quota_exhausted: bool,
    pub(crate) outcome: Option<Outcome>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) collection: Option<Collection>,
    pub(crate) remote: Option<RemoteRun>,
    pub(crate) provider_status: Option<String>,
    repo_id: Option<String>,
    error: Option<Diagnostic>,
    next_action: Option<Cow<'static, str>>,
}

#[cfg(unix)]
impl BatchResult {
    pub(crate) fn message(&self) -> Option<&'static str> {
        if let Some(error) = &self.error {
            return Some(error.reason.map_or(error.message, ReadIssue::message));
        }
        match self.collection {
            Some(Collection::Failed { reason }) => Some(reason.message()),
            _ => None,
        }
    }

    pub(crate) fn rate_limited(&self) -> bool {
        self.quota_exhausted
            || self.error.as_ref().and_then(|error| error.reason) == Some(ReadIssue::RateLimited)
            || matches!(
                self.collection,
                Some(Collection::Failed {
                    reason: Failure::RateLimited { .. }
                })
            )
    }
}

impl Record {
    #[cfg(unix)]
    pub(crate) fn into_batch_result(self) -> BatchResult {
        BatchResult {
            quota_exhausted: self.quota_exhausted,
            outcome: Some(self.outcome),
            exit_code: self.exit_code,
            collection: self.collection,
            remote: self.remote,
            provider_status: self.provider.and_then(Timeline::into_status),
            repo_id: self.repo_id,
            error: self.error,
            next_action: self.next_action,
        }
    }

    fn new(phase: &'static str, outcome: Outcome) -> Self {
        Self {
            #[cfg(unix)]
            quota_exhausted: false,
            schema_version: 1,
            request_id: None,
            backend: "actions",
            repo_id: None,
            source: None,
            snapshot_digest: None,
            remote: None,
            phase,
            outcome,
            exit_code: None,
            outputs: Vec::new(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            reply: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            codex_failure: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            github_quota: None,
            error: None,
            next_action: None,
            authentication: None,
            repository: None,
            workflow: None,
            plan: None,
            message: None,
            setup: None,
            snapshot: None,
            public_outputs: None,
            #[cfg(unix)]
            provider: None,
            #[cfg(unix)]
            cancellation: None,
            #[cfg(unix)]
            command: None,
            #[cfg(unix)]
            collection: None,
            #[cfg(unix)]
            logs: None,
            #[cfg(unix)]
            public_output_collection: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            retrieval: None,
        }
    }

    pub(crate) fn prepared(prepared: Preparation) -> Self {
        let reason = prepared.unresolved();
        let (phase, outcome, error) = match &prepared.plan.task {
            Task::Agent {
                provider: crate::request::Provider::Codex,
                ..
            } if prepared.plan.mode == ReadMode::Offline => (
                "preview",
                Outcome::Refused,
                Some(Error::AgentOfflinePreview),
            ),
            Task::Agent { .. } => ("preview", Outcome::Refused, Some(Error::AgentUnavailable)),
            Task::Doctor if reason.is_some() => {
                ("doctor", Outcome::Unknown, Some(Error::MetadataUnresolved))
            }
            Task::Doctor => ("doctor", Outcome::Diagnosed, None),
            Task::Command { .. } if reason.is_some() => {
                ("preview", Outcome::Unknown, Some(Error::MetadataUnresolved))
            }
            Task::Command { .. } => ("preview", Outcome::Previewed, None),
        };
        let mut result = Self::new(phase, outcome);
        let Metadata {
            authentication,
            repository,
            commit,
            workflow,
        } = prepared.metadata;
        result.request_id = prepared.id.map(|id| format!("req_{id}"));
        result.repo_id = repository.value().map(|repo| repo.id.to_string());
        result.source = prepared.target.map(|target| SourceReport {
            host: "github.com",
            repo: target.repo,
            sha: target.sha,
            lookup: commit,
        });
        result.authentication = Some(authentication);
        result.repository = Some(repository);
        result.workflow = Some(workflow);
        result.plan = Some(prepared.plan);
        result.public_outputs = prepared.public_outputs;
        result.next_action = match outcome {
            Outcome::Diagnosed => {
                Some("Use run --dry-run with an explicit repository and full commit SHA.".into())
            }
            Outcome::Previewed => Some(
                "Review the prerequisites before considering submission in a later release.".into(),
            ),
            _ => None,
        };
        if let Some(report) = prepared.snapshot {
            result = result.with_snapshot(report);
        }
        result.with_error(error, reason)
    }

    pub(crate) fn setup(report: init::Report) -> Self {
        let outcome = match &report.state {
            _ if report.unresolved_attempt() => Outcome::Unknown,
            _ if report.verified_attempt() => Outcome::SetupPullVerified,
            _ if report.refused() => Outcome::Refused,
            init::State::Unsupported { .. } => Outcome::Refused,
            init::State::Unknown {
                reason: ReadIssue::Offline,
            } => Outcome::Diagnosed,
            init::State::Unknown { .. } => Outcome::Unknown,
            _ => Outcome::Previewed,
        };
        let mut record = Self::new("init", outcome);
        record.repo_id.clone_from(&report.repository_id);
        record.next_action = Some(report.next_action().into());
        record.setup = Some(report);
        record
    }

    pub(crate) fn error(error: Error) -> Self {
        let outcome = match error {
            Error::RequestIdUnavailable => Outcome::InfrastructureFailure,
            #[cfg(unix)]
            Error::DispatchClockUnavailable | Error::JournalUnavailable => {
                Outcome::InfrastructureFailure
            }
            Error::Snapshot(error) if error.infrastructure() => Outcome::InfrastructureFailure,
            _ => Outcome::Refused,
        };
        let mut record = Self::new("preparation", outcome);
        if matches!(error, Error::Snapshot(_)) {
            record.backend = "local";
            record.phase = "snapshot";
        }
        record.with_error(Some(error), None)
    }

    pub(crate) fn snapshot(report: snapshot::Report) -> Self {
        let mut record = Self::new("snapshot", Outcome::Snapshot).with_snapshot(report);
        record.backend = "local";
        record
    }

    #[cfg(unix)]
    pub(crate) fn with_snapshot_digest(mut self, digest: Option<&snapshot::Digest>) -> Self {
        self.snapshot_digest = digest.cloned();
        self
    }

    fn with_snapshot(mut self, report: snapshot::Report) -> Self {
        self.snapshot_digest = report.digest().cloned();
        self.snapshot = Some(report);
        self
    }

    pub(crate) fn status_error(
        request_id: Id,
        repo_id: Option<String>,
        error: Error,
        reason: Option<ReadIssue>,
    ) -> Self {
        let outcome = match error {
            #[cfg(unix)]
            Error::JournalUnavailable | Error::WaitSignalUnavailable => {
                Outcome::InfrastructureFailure
            }
            #[cfg(not(unix))]
            Error::JournalUnsupported => Outcome::Refused,
            _ => Outcome::Unknown,
        };
        let mut result = Self::new("status", outcome);
        result.request_id = Some(format!("req_{request_id}"));
        result.repo_id = repo_id;
        result.with_error(Some(error), reason)
    }

    #[cfg(unix)]
    pub(crate) fn bound(request_id: Id, repo_id: String, remote: RemoteRun) -> Self {
        let mut result = Self::new("status", Outcome::Bound);
        result.request_id = Some(format!("req_{request_id}"));
        result.repo_id = Some(repo_id);
        result.remote = Some(remote);
        result
    }

    #[cfg(unix)]
    pub(crate) fn with_refresh(mut self, result: Result<Timeline, ReadIssue>) -> Self {
        self.add_attempt_url();
        match result {
            Ok(provider) => {
                self.update_timeline(provider);
                self.next_action = Some(
                    "Repeat status --refresh with the original request ID to update the GitHub timeline.".into(),
                );
                self
            }
            Err(reason) => {
                self.outcome = Outcome::Unknown;
                let mut record = self.with_error(Some(Error::RefreshUnavailable), Some(reason));
                record.next_action = match reason {
                    ReadIssue::RateLimited => Some(
                        "Wait until GitHub's rate limit resets, then repeat status --refresh with the original request ID.".into(),
                    ),
                    ReadIssue::InvalidCredential
                    | ReadIssue::AuthenticationRequired
                    | ReadIssue::Forbidden
                    | ReadIssue::MissingOrInaccessible => Some(
                        "Check access to the saved attempt. Use an approved Actions read token or unset GH_OFFLOAD_GITHUB_TOKEN for public reads, then repeat status --refresh.".into(),
                    ),
                    _ => record.next_action,
                };
                record
            }
        }
    }

    pub(crate) fn into_wait(mut self) -> Self {
        self.phase = "wait";
        #[cfg(unix)]
        self.add_attempt_url();
        self
    }

    pub(crate) fn into_cancel(mut self) -> Self {
        self.phase = "cancel";
        self
    }

    pub(crate) fn into_logs(mut self) -> Self {
        self.phase = "logs";
        #[cfg(unix)]
        self.add_attempt_url();
        self
    }

    #[cfg(unix)]
    pub(crate) fn finish_cancel(
        mut self,
        report: Cancellation,
        failure: Option<(Error, Option<ReadIssue>)>,
    ) -> Self {
        self = self.into_cancel();
        self.outcome = match failure {
            Some((Error::JournalUnavailable, _)) => Outcome::InfrastructureFailure,
            Some(_) if report.claimed() => Outcome::Unknown,
            Some(_) => Outcome::Refused,
            None if report
                .observed
                .as_ref()
                .is_some_and(CancelObservation::cancelled) =>
            {
                Outcome::Cancelled
            }
            None if report
                .observed
                .as_ref()
                .is_some_and(CancelObservation::finished) =>
            {
                Outcome::Finished
            }
            None if report.claimed() => Outcome::Unknown,
            None => Outcome::CancellationReady,
        };
        if let Some((error, reason)) = failure {
            self = self.with_error(Some(error), reason);
        }
        if (failure.is_none() || report.claimed())
            && let Some(id) = &self.request_id
        {
            self.next_action = Some(report.next_action(id).into());
        }
        self.cancellation = Some(report);
        self
    }

    #[cfg(unix)]
    pub(crate) fn with_logs(mut self, result: Result<PublicLogs, ReadIssue>) -> Self {
        match result {
            Ok(logs) => {
                self.outcome = Outcome::LogsRead;
                self.logs = Some(logs);
                self
            }
            Err(reason) => {
                self.outcome = Outcome::Unknown;
                let mut record = self.with_error(Some(Error::LogsUnavailable), Some(reason));
                let action = match reason {
                    ReadIssue::RateLimited => Some(
                        "Wait until GitHub's rate limit resets, then repeat logs with the original request ID.",
                    ),
                    ReadIssue::AuthenticationRequired | ReadIssue::Forbidden => Some(
                        "Check access to the saved public repository. If authorized, retry with an approved Actions read credential in GH_OFFLOAD_GITHUB_TOKEN.",
                    ),
                    ReadIssue::InvalidCredential => Some(
                        "Check GH_OFFLOAD_GITHUB_TOKEN or unset it to try an anonymous public read.",
                    ),
                    ReadIssue::PublicLogRepositoryNotPublic | ReadIssue::IdentityMismatch => Some(
                        "Verify the saved repository and attempt in GitHub before retrying logs.",
                    ),
                    _ => None,
                };
                if let Some(action) = action {
                    record.next_action = Some(action.into());
                }
                record
            }
        }
    }

    #[cfg(unix)]
    fn add_attempt_url(&mut self) {
        if let Some(remote) = &mut self.remote {
            let suffix = format!("/attempts/{}", remote.attempt);
            if !remote.url.ends_with(&suffix) {
                remote.url.push_str(&suffix);
            }
        }
    }

    #[cfg(unix)]
    pub(crate) fn update_timeline(&mut self, timeline: Timeline) -> bool {
        if self.provider.as_ref() == Some(&timeline) {
            return false;
        }
        self.public_output_collection = timeline.public_output_collection();
        self.provider = Some(timeline);
        true
    }

    #[cfg(unix)]
    pub(crate) fn receipt_producer(&self) -> Option<ReceiptProducer<'_>> {
        self.provider.as_ref()?.receipt_producer()
    }

    #[cfg(unix)]
    pub(crate) fn finish_wait(mut self, end: WaitEnd) -> Self {
        let reconnect_after = match end {
            WaitEnd::Pending => return self,
            WaitEnd::Terminal(terminal) => {
                self.outcome = match terminal {
                    Terminal::Completed => Outcome::Unknown,
                    Terminal::Cancelled => Outcome::Cancelled,
                    Terminal::TimedOut => Outcome::TimedOut,
                };
                return self;
            }
            WaitEnd::Collected(result) => {
                match result {
                    Collected::Verified(command) => {
                        self.collection = Some(Collection::Verified);
                        self.set_command(command);
                        return self;
                    }
                    Collected::SaveFailed(command) => {
                        self.collection = Some(Collection::Failed {
                            reason: Failure::JournalUnavailable,
                        });
                        self.set_command(command);
                        self.outcome = Outcome::InfrastructureFailure;
                    }
                    Collected::Failed(reason) => {
                        self.collection = Some(Collection::Failed { reason });
                        self.outcome = if matches!(reason, Failure::JournalUnavailable) {
                            Outcome::InfrastructureFailure
                        } else {
                            Outcome::Unknown
                        };
                    }
                }
                ""
            }
            WaitEnd::Read(reason @ (ReadIssue::WaitTimedOut | ReadIssue::WaitInterrupted)) => {
                self.outcome = Outcome::Unknown;
                self = self.with_error(Some(Error::WaitDetached), Some(reason));
                ""
            }
            WaitEnd::Read(reason) => {
                self.outcome = Outcome::Unknown;
                self = self.with_error(Some(Error::WaitUnavailable), Some(reason));
                match reason {
                    ReadIssue::RateLimited => "Wait for GitHub's rate limit to reset. ",
                    ReadIssue::InvalidCredential
                    | ReadIssue::AuthenticationRequired
                    | ReadIssue::Forbidden
                    | ReadIssue::MissingOrInaccessible => "Check access to the saved attempt. ",
                    _ => "",
                }
            }
        };
        if let Some(id) = &self.request_id {
            self.next_action =
                Some(format!("{reconnect_after}Run gh-offload wait {id} to reconnect.").into());
        }
        self
    }

    #[cfg(unix)]
    fn set_command(&mut self, command: TaskOutcome) {
        self.command = Some(command);
        self.outcome = match command {
            TaskOutcome::Exited { exit_code } => {
                self.exit_code = Some(i32::from(exit_code));
                Outcome::CommandExited
            }
            TaskOutcome::StartFailed {} => Outcome::InfrastructureFailure,
            TaskOutcome::Signaled {} => Outcome::CommandSignaled,
        };
    }

    #[cfg(unix)]
    pub(crate) fn dispatch_refusal(id: Id, error: Error, reason: Option<ReadIssue>) -> Self {
        let mut result = Self::error(error);
        result.request_id = Some(format!("req_{id}"));
        result.with_error(Some(error), reason).into_dispatch()
    }

    #[cfg(unix)]
    pub(crate) fn into_dispatch(mut self) -> Self {
        self.phase = "dispatch";
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn into_fetch(mut self) -> Self {
        self.phase = "fetch";
        self.add_attempt_url();
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn with_retrieval(mut self, retrieval: Retrieval) -> Self {
        self.outcome = Outcome::Fetched;
        self.retrieval = Some(retrieval);
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn fetch_error(
        self,
        error: Error,
        reason: Option<ReadIssue>,
        retry: Option<u64>,
    ) -> Self {
        let mut record = self.with_error(Some(error), reason);
        record.outcome = match error {
            Error::JournalUnavailable
            | Error::WaitSignalUnavailable
            | Error::Fetch(FetchFailure::OutputDestinationUnavailable) => {
                Outcome::InfrastructureFailure
            }
            _ => Outcome::Unknown,
        };
        if let Some(diagnostic) = &mut record.error {
            diagnostic.retry_after_seconds = retry;
        }
        record
    }

    fn with_error(mut self, error: Option<Error>, reason: Option<ReadIssue>) -> Self {
        if let Some(code) = error {
            self.error = Some(Diagnostic {
                code,
                message: code.message(),
                reason,
                retry_after_seconds: None,
            });
            self.next_action = Some(code.next_action().into());
        }
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn submitted(id: Id, repo_id: String, remote: Option<RemoteRun>) -> Self {
        let mut record = Self::new("dispatch", Outcome::Submitted);
        record.request_id = Some(format!("req_{id}"));
        record.repo_id = Some(repo_id);
        record.remote = remote;
        record.next_action = Some(format!("gh-offload wait req_{id}").into());
        record
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn with_quota(
        mut self,
        monitor: &crate::github::transport::monitor::Monitor,
    ) -> Self {
        self.github_quota = monitor.quota();
        if let Some(error) = &mut self.error
            && self.phase == "dispatch"
            && matches!(error.code, Error::AgentPreflight)
            && matches!(
                error.reason,
                Some(ReadIssue::WaitTimedOut | ReadIssue::WaitInterrupted)
            )
        {
            error.message = "Codex preflight stopped before submission.";
            self.next_action = Some("No job was submitted. Start a new request when ready.".into());
            self.outcome = if error.reason == Some(ReadIssue::WaitInterrupted) {
                Outcome::Cancelled
            } else {
                Outcome::TimedOut
            };
        }
        if let Some(error) = &mut self.error
            && (error.reason == Some(ReadIssue::RateLimited)
                || matches!(error.code, Error::Fetch(FetchFailure::OutputRateLimited)))
        {
            error.retry_after_seconds = monitor
                .delay(self.phase == "dispatch")
                .max(monitor.storage_delay());
            if monitor.storage_delay().is_some() {
                error.message = "Artifact storage paused this download.";
                self.next_action = Some(
                    "Wait for the reported delay, then fetch with the original request ID.".into(),
                );
            } else if self.phase == "dispatch" && matches!(error.code, Error::AgentPreflight) {
                error.message = "GitHub API capacity is temporarily unavailable.";
                self.next_action =
                    Some("Wait for GitHub quota before starting a new dispatch.".into());
            }
        }
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn codex_reconnect(mut self) -> Self {
        if matches!(
            self.error.as_ref().and_then(|error| error.reason),
            Some(
                ReadIssue::AuthenticationRequired
                    | ReadIssue::Forbidden
                    | ReadIssue::InvalidCredential
                    | ReadIssue::MissingOrInaccessible
            )
        ) {
            self.next_action = Some(
                "Check the dispatch repository and set GH_OFFLOAD_GITHUB_TOKEN to an approved token with Actions read access. Retry with the same request ID.".into(),
            );
        }
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn codex_fetch_error(self, terminal: Terminal, failure: FetchFailure) -> Self {
        let mut record = self.fetch_error(Error::Fetch(failure), None, None);
        if matches!(
            failure,
            FetchFailure::InvalidOutputArtifact | FetchFailure::OutputArtifactMissing
        ) && let Some(error) = &mut record.error
        {
            error.message = match terminal {
                Terminal::Cancelled => {
                    "The GitHub Actions run was cancelled. No Codex result could be verified."
                }
                Terminal::TimedOut => {
                    "The GitHub Actions run timed out. No Codex result could be verified."
                }
                Terminal::Completed => return record,
            };
            record.next_action = Some(
                "Treat the task as incomplete. Check the original run before starting a new job."
                    .into(),
            );
        }
        record
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn codex_available(mut self) -> Self {
        self.outcome = Outcome::Finished;
        if let Some(id) = &self.request_id {
            self.next_action = Some(format!("gh-offload fetch {id}").into());
        }
        self
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn codex_finished(mut self, result: crate::actions::fetch::codex::Report) -> Self {
        self.outputs = result.paths;
        self.codex_failure = result.guidance;
        self.next_action = self.codex_failure.as_ref().map(|hint| hint.action().into());
        self.reply = Some(crate::actions::logs::display_text(&result.reply));
        self.set_command(TaskOutcome::Exited {
            exit_code: result.exit_code,
        });
        self
    }

    pub(crate) fn help() -> Self {
        let mut record = Self::new("local", Outcome::Help);
        record.message = Some(HELP);
        record
    }

    pub(crate) fn claude_smoke() -> Self {
        Self::new("preview", Outcome::Refused).with_error(Some(Error::ClaudeSmokeBlocked), None)
    }

    pub(crate) fn version() -> Self {
        let mut record = Self::new("local", Outcome::Version);
        record.message = Some(concat!("gh-offload ", env!("CARGO_PKG_VERSION")));
        record
    }

    pub(crate) fn code(&self) -> u8 {
        match self.outcome {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Outcome::Unknown
                if matches!(
                    self.error.as_ref().map(|error| error.code),
                    Some(Error::Fetch(FetchFailure::FetchInterrupted))
                ) =>
            {
                130
            }
            Outcome::Refused => 2,
            #[cfg(unix)]
            Outcome::CommandExited => match self.command {
                Some(TaskOutcome::Exited { exit_code }) => exit_code,
                _ => 3,
            },
            #[cfg(unix)]
            Outcome::CommandSignaled => 3,
            #[cfg(unix)]
            Outcome::Unknown
                if self.error.as_ref().and_then(|error| error.reason)
                    == Some(ReadIssue::WaitInterrupted) =>
            {
                130
            }
            Outcome::Unknown => 3,
            Outcome::InfrastructureFailure => 4,
            #[cfg(unix)]
            Outcome::Cancelled => 130,
            #[cfg(unix)]
            Outcome::TimedOut => 124,
            _ => 0,
        }
    }
}

pub(crate) fn write(out: &mut impl Write, format: Format, record: &Record) -> io::Result<()> {
    match format {
        Format::Terminal => terminal(out, record),
        Format::Json => {
            serde_json::to_writer(&mut *out, record)?;
            writeln!(out)
        }
        Format::Jsonl => event(out, 1, "result", record),
    }
}

pub(crate) fn event(
    out: &mut impl Write,
    sequence: u32,
    kind: &'static str,
    record: &Record,
) -> io::Result<()> {
    #[derive(Serialize)]
    struct Event<'a> {
        sequence: u32,
        event: &'static str,
        #[serde(flatten)]
        record: &'a Record,
    }
    serde_json::to_writer(
        &mut *out,
        &Event {
            sequence,
            event: kind,
            record,
        },
    )?;
    writeln!(out)
}

#[cfg(unix)]
pub(crate) fn wait_progress(out: &mut impl Write, record: &Record) -> io::Result<()> {
    if let Some(provider) = &record.provider {
        return timeline(out, provider);
    }
    if let Some(id) = &record.request_id {
        writeln!(out, "Waiting for {id}")?;
    }
    if let Some(remote) = &record.remote {
        target(out, remote)?;
    }
    Ok(())
}

fn target(out: &mut impl Write, remote: &RemoteRun) -> io::Result<()> {
    writeln!(
        out,
        "Bound to GitHub Actions run {}, attempt {}.",
        remote.run_id, remote.attempt
    )?;
    writeln!(out, "{}", remote.url)
}

#[cfg(unix)]
fn timeline(out: &mut impl Write, provider: &Timeline) -> io::Result<()> {
    writeln!(out, "GitHub Actions workflow {}", provider.run)?;
    if provider.jobs_loaded && provider.jobs.is_empty() {
        writeln!(out, "GitHub Actions returned no jobs for this attempt.")?;
    }
    for job in &provider.jobs {
        writeln!(out, "  Job {} {}", job.id, job.progress)?;
        for step in &job.steps {
            write!(out, "    Step {}", step.number)?;
            if let Some(name) = step.name {
                write!(out, " ({name})")?;
            }
            writeln!(out, " {}", step.progress)?;
        }
    }
    Ok(())
}

fn terminal(out: &mut impl Write, record: &Record) -> io::Result<()> {
    if let Some(setup) = &record.setup {
        return setup.terminal(out);
    }
    if let Some(message) = record.message {
        return writeln!(out, "{message}");
    }
    if let Some(id) = &record.request_id {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if matches!(record.outcome, Outcome::Submitted) {
            return writeln!(out, "{id}");
        }
        match record.phase {
            "status" => writeln!(out, "Submission status for {id}")?,
            "dispatch" => writeln!(out, "Submission request {id}")?,
            "wait" => writeln!(out, "Wait result for {id}")?,
            "cancel" => writeln!(out, "Cancellation for {id}")?,
            "logs" => writeln!(out, "Public job logs for {id}")?,
            "fetch" => writeln!(out, "Public output retrieval for {id}")?,
            _ => {}
        }
    }
    #[cfg(unix)]
    if let Some(cancellation) = &record.cancellation {
        if let Some(remote) = &record.remote {
            target(out, remote)?;
        }
        cancellation.terminal(out)?;
    }
    if record.phase != "cancel"
        && let Some(remote) = &record.remote
    {
        target(out, remote)?;
    }
    #[cfg(unix)]
    if let Some(logs) = &record.logs {
        writeln!(
            out,
            "Delayed public output from job {} (untrusted)",
            logs.job_id
        )?;
        for line in logs.text.split_terminator('\n') {
            writeln!(out, "| {line}")?;
        }
        writeln!(out, "End of public job log excerpt.")?;
        if logs.truncated {
            writeln!(out, "The log was truncated to its first 1 MiB.")?;
        }
        if logs.utf8_replaced {
            writeln!(out, "Invalid or incomplete UTF-8 bytes were replaced.")?;
        }
    }
    if record.remote.is_some() && record.phase != "logs" {
        #[cfg(unix)]
        if record.phase != "wait"
            && let Some(provider) = &record.provider
        {
            timeline(out, provider)?;
        }
        #[cfg(unix)]
        if record.phase == "wait"
            && (record.collection.is_some()
                || matches!(
                    record.outcome,
                    Outcome::Cancelled | Outcome::TimedOut | Outcome::Finished
                ))
            && let Some(provider) = &record.provider
        {
            writeln!(out, "GitHub Actions workflow {}", provider.run)?;
        }
        #[cfg(unix)]
        match record.outcome {
            Outcome::Cancelled => writeln!(out, "The GitHub Actions attempt was cancelled.")?,
            Outcome::TimedOut => writeln!(out, "The GitHub Actions attempt timed out.")?,
            _ => {}
        }
        #[cfg(unix)]
        match record.command {
            Some(TaskOutcome::Exited { exit_code }) => {
                writeln!(out, "Command exited with code {exit_code}.")?
            }
            Some(TaskOutcome::StartFailed {}) => writeln!(out, "The command could not start.")?,
            Some(TaskOutcome::Signaled {}) => writeln!(out, "A signal terminated the command.")?,
            None if record.phase != "fetch" => writeln!(out, "Task execution result is unknown.")?,
            None => {}
        }
        #[cfg(not(unix))]
        writeln!(out, "Task execution result is unknown.")?;
        #[cfg(unix)]
        match record.collection {
            Some(Collection::Verified) => writeln!(out, "Verified the public result receipt.")?,
            Some(Collection::Failed { reason }) => writeln!(out, "{}", reason.message())?,
            None => {}
        }
        #[cfg(unix)]
        if let Some(collection) = record.public_output_collection {
            writeln!(out, "{}", collection.message())?;
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(retrieval) = &record.retrieval {
        retrieval.summary(out)?;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(reply) = &record.reply {
        if !reply.is_empty() {
            writeln!(out, "{reply}")?;
        }
        if let Some(patch) = record
            .outputs
            .iter()
            .find(|p| p.ends_with("/changes.patch"))
        {
            writeln!(out, "Patch: {}", patch.escape_debug())?;
        }
    }
    if let Some(plan) = &record.plan {
        match plan.task {
            Task::Doctor => writeln!(out, "Read-only GitHub Actions diagnostics.")?,
            Task::Command { .. } => writeln!(out, "GitHub Actions dry run. The job did not run.")?,
            Task::Agent { .. } => {
                writeln!(out, "GitHub Actions agent preview. The job did not run.")?
            }
        }
        if let Some(id) = &record.request_id {
            writeln!(out, "Preview request {id}")?;
        }
        if plan.mode == ReadMode::Offline {
            writeln!(out, "Offline mode skipped GitHub and credentials.")?;
        }
        if let Some(source) = &record.source {
            writeln!(out, "Repository {}/{}", source.host, source.repo.as_str())?;
            if let Some(sha) = &source.sha {
                writeln!(out, "Requested commit {}", sha.as_str())?;
                match source.lookup {
                    Observation::Observed { .. } => {
                        writeln!(out, "GitHub returned the exact commit SHA.")?
                    }
                    Observation::Unknown { reason } => {
                        writeln!(out, "Commit lookup unknown. {}", reason.message())?
                    }
                };
            }
        }
        if let Some(metadata) = &record.repository {
            match metadata {
                Observation::Observed { value } => writeln!(
                    out,
                    "GitHub repository {} is {}. Default branch {}.",
                    value.id,
                    value.visibility,
                    value.default_branch.escape_default()
                )?,
                Observation::Unknown { reason } => {
                    writeln!(out, "Repository visibility unknown. {}", reason.message())?
                }
            }
        }
        if let Some(auth) = &record.authentication {
            match auth {
                Authentication::NotChecked => writeln!(out, "GitHub authentication unchecked.")?,
                Authentication::Anonymous => writeln!(
                    out,
                    "GitHub authentication absent. Public metadata can be read anonymously."
                )?,
                Authentication::User { user_id } => {
                    writeln!(out, "GitHub metadata caller has user ID {user_id}.")?
                }
                Authentication::CredentialIdentityUnknown { reason } => writeln!(
                    out,
                    "GitHub credential identity unknown. {}",
                    reason.message()
                )?,
            }
        }
        if let Some(workflow) = &record.workflow {
            match workflow {
                Observation::Observed { value } => {
                    let state = match value.state {
                        WorkflowState::Active => "active",
                        WorkflowState::Inactive => "inactive",
                    };
                    writeln!(
                        out,
                        "GitHub lists workflow {} as {state}. Its approved revision is unverified.",
                        value.id
                    )?;
                }
                Observation::Unknown { reason } => {
                    writeln!(out, "Workflow availability unknown. {}", reason.message())?
                }
            }
        }
        match &plan.task {
            Task::Command { command } => writeln!(
                out,
                "Executable and {} command arguments withheld.",
                command.argument_count()
            )?,
            Task::Agent { provider, decision } => {
                writeln!(out, "{}. {}", provider.name(), decision.message)?
            }
            Task::Doctor => {}
        }
        match plan.runner {
            Some(runner) => writeln!(out, "Proposed standard GitHub-hosted runner {runner}")?,
            None => writeln!(out, "No runner selected for this snapshot platform.")?,
        }
        writeln!(out, "{}", plan.billing.message())?;
        writeln!(out, "{}", plan.audience.message())?;
        if plan.publication == Publication::PublicAcknowledged {
            writeln!(
                out,
                "Public disclosure acknowledged for this preview. No task data was published."
            )?;
        }
        if let Some(outputs) = &record.public_outputs {
            writeln!(
                out,
                "Selected file paths and contents will be public on dispatch."
            )?;
            for path in outputs.paths() {
                writeln!(out, "  {path}")?;
            }
        }
        writeln!(out, "Still required before dispatch")?;
        for prerequisite in &plan.prerequisites {
            writeln!(out, "  - {}", prerequisite.message())?;
        }
    }
    if let Some(snapshot) = &record.snapshot {
        snapshot.terminal(out)?;
    } else if let Some(digest) = &record.snapshot_digest {
        writeln!(out, "Snapshot {digest}")?;
    }
    if let Some(error) = &record.error {
        writeln!(out, "{}", error.message)?;
        if matches!(
            record.phase,
            "status" | "dispatch" | "wait" | "cancel" | "fetch"
        ) && let Some(reason) = error.reason
        {
            writeln!(out, "{}", reason.message())?;
        }
        if let Some(seconds) = error.retry_after_seconds {
            writeln!(out, "Retry after {seconds} seconds.")?;
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(quota) = record.github_quota
        && let (Some(left), Some(limit), Some(reset)) =
            (quota.remaining, quota.limit, quota.reset_at)
    {
        writeln!(
            out,
            "GitHub API quota {left}/{limit} remaining, resets at Unix time {reset}."
        )?;
    }
    if let Some(next) = &record.next_action {
        writeln!(out, "{next}")?;
    }
    Ok(())
}
