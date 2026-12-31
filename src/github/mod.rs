#[cfg(unix)]
pub(crate) mod installation;
pub(crate) mod setup;
pub(crate) mod transport;

use serde::{Deserialize, Serialize};

use crate::request::{CommitSha, GitHubId, ReadMode, Repository, Target, Visibility};
use transport::{Credential, Http};

use crate::actions::WORKFLOW_PATH;

#[cfg(unix)]
pub(crate) use transport::{API_VERSION, RunReader};

pub(crate) struct PostResponse {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
    pub(crate) issue: Option<ReadIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadIssue {
    Offline,
    NotRequested,
    RepositoryUnresolved,
    TransportFailure,
    Redirected,
    AuthenticationRequired,
    Forbidden,
    RateLimited,
    MissingOrInaccessible,
    UnexpectedStatus,
    InvalidResponse,
    IdentityMismatch,
    #[cfg(unix)]
    InvalidCredential,
    InvalidPagination,
    #[cfg(unix)]
    IncompleteListing,
    #[cfg(unix)]
    IncompleteTimeline,
    #[cfg(unix)]
    TimelineLimit,
    #[cfg(unix)]
    PublicLogPending,
    #[cfg(unix)]
    PublicLogJobUnverified,
    #[cfg(unix)]
    PublicLogRepositoryNotPublic,
    #[cfg(unix)]
    PublicLogUnavailable,
    #[cfg(unix)]
    PublicLogExpired,
    #[cfg(unix)]
    UnsafeLogRedirect,
    #[cfg(unix)]
    InvalidLogResponse,
    #[cfg(unix)]
    WaitTimedOut,
    #[cfg(unix)]
    WaitInterrupted,
    #[cfg(unix)]
    SearchLimit,
    #[cfg(unix)]
    NoMatchingRun,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    MultipleMatchingRuns,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    AgentTargetNotPublic,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    FastWorkflowRequired,
    #[cfg(unix)]
    RepositoryIneligible,
    #[cfg(unix)]
    PushPermissionUnverified,
    #[cfg(unix)]
    InstallationGrantUnverified,
    #[cfg(unix)]
    InstallationRepositoryUnverified,
    #[cfg(unix)]
    ActionsDisabled,
    #[cfg(unix)]
    WorkflowInactive,
    #[cfg(unix)]
    WorkflowDrift,
    #[cfg(unix)]
    CancellationRerun,
    #[cfg(unix)]
    CancellationJobsUnverified,
    Changed,
}

impl ReadIssue {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Offline => "Offline mode skipped this check.",
            Self::NotRequested => "This check was outside the selected preview.",
            Self::RepositoryUnresolved => "Resolve the repository before checking this metadata.",
            Self::TransportFailure => "The direct HTTPS request to GitHub failed.",
            Self::Redirected => "GitHub returned a redirect. Verify the canonical OWNER/PROJECT.",
            Self::AuthenticationRequired => {
                "GitHub rejected the credential or requires authentication."
            }
            Self::Forbidden => "GitHub refused access to this metadata.",
            Self::RateLimited => "GitHub limited reads. Try again after the rate limit resets.",
            Self::MissingOrInaccessible => {
                "GitHub did not expose this resource. It may be missing or inaccessible."
            }
            Self::UnexpectedStatus => "GitHub returned an unexpected HTTP status.",
            Self::InvalidResponse => {
                "GitHub did not return valid, bounded metadata for this resource."
            }
            Self::IdentityMismatch => {
                "GitHub returned metadata that did not match the requested resource."
            }
            #[cfg(unix)]
            Self::InvalidCredential => "GH_OFFLOAD_GITHUB_TOKEN contains an invalid bearer token.",
            Self::InvalidPagination => "GitHub returned an invalid pagination link.",
            #[cfg(unix)]
            Self::IncompleteListing => {
                "GitHub returned an incomplete or changing workflow run listing."
            }
            #[cfg(unix)]
            Self::IncompleteTimeline => "GitHub returned an incomplete or changing job timeline.",
            #[cfg(unix)]
            Self::TimelineLimit => "The GitHub job timeline exceeded the refresh limit.",
            #[cfg(unix)]
            Self::PublicLogPending => {
                "The saved GitHub Actions attempt is still running or queued."
            }
            #[cfg(unix)]
            Self::PublicLogJobUnverified => {
                "GitHub did not verify exactly one completed public-check job on the saved attempt."
            }
            #[cfg(unix)]
            Self::PublicLogRepositoryNotPublic => {
                "GitHub did not confirm that the saved repository is still public."
            }
            #[cfg(unix)]
            Self::PublicLogUnavailable => {
                "The job log has not appeared, is inaccessible, or has expired."
            }
            #[cfg(unix)]
            Self::PublicLogExpired => "The GitHub job log or its download link has expired.",
            #[cfg(unix)]
            Self::UnsafeLogRedirect => "GitHub returned an unsupported job log download location.",
            #[cfg(unix)]
            Self::InvalidLogResponse => {
                "The job log download returned an invalid or incomplete response."
            }
            #[cfg(unix)]
            Self::WaitTimedOut => "The local wait timed out.",
            #[cfg(unix)]
            Self::WaitInterrupted => "Ctrl-C detached the local wait.",
            #[cfg(unix)]
            Self::SearchLimit => "The workflow run search reached GitHub's 1,000-result limit.",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::MultipleMatchingRuns => "Multiple workflow runs match this Codex job ID.",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::AgentTargetNotPublic => "Codex can only run against a public GitHub repository.",
            #[cfg(unix)]
            Self::NoMatchingRun => "No matching run was visible in the submission window.",
            #[cfg(unix)]
            Self::RepositoryIneligible => {
                "Use a public, unarchived, non-fork repository with a supported default branch."
            }
            #[cfg(unix)]
            Self::PushPermissionUnverified => {
                "GitHub did not confirm repository push permission for this caller."
            }
            #[cfg(unix)]
            Self::InstallationGrantUnverified => {
                "The trusted launcher must supply a current GitHub App grant for this exact token."
            }
            #[cfg(unix)]
            Self::InstallationRepositoryUnverified => {
                "GitHub did not confirm that the token has installation access to exactly the approved repository."
            }
            #[cfg(unix)]
            Self::ActionsDisabled => "GitHub Actions is disabled for this repository.",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::FastWorkflowRequired => {
                "Update the target's codex-agent.yml before using --fast."
            }
            #[cfg(unix)]
            Self::WorkflowInactive => "The gh-offload workflow is inactive.",
            #[cfg(unix)]
            Self::WorkflowDrift => {
                "The installed workflow differs from the exact policy for this repository, actor, ref, and source."
            }
            #[cfg(unix)]
            Self::CancellationRerun => "GitHub reported a newer attempt for the saved run.",
            #[cfg(unix)]
            Self::CancellationJobsUnverified => {
                "The saved attempt does not show exactly one active public-check job."
            }
            Self::Changed => "GitHub metadata changed during inspection. Repeat the preview.",
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Observation<T> {
    Observed { value: T },
    Unknown { reason: ReadIssue },
}

impl<T> Observation<T> {
    pub(crate) fn value(&self) -> Option<&T> {
        match self {
            Self::Observed { value } => Some(value),
            Self::Unknown { .. } => None,
        }
    }

    pub(crate) fn unknown(reason: ReadIssue) -> Self {
        Self::Unknown { reason }
    }
}

impl<T> From<Result<T, ReadIssue>> for Observation<T> {
    fn from(result: Result<T, ReadIssue>) -> Self {
        match result {
            Ok(value) => Self::Observed { value },
            Err(reason) => Self::unknown(reason),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Authentication {
    NotChecked,
    Anonymous,
    User { user_id: String },
    CredentialIdentityUnknown { reason: ReadIssue },
}

#[derive(Serialize)]
pub(crate) struct RepositoryMetadata {
    #[serde(skip)]
    pub(crate) id: GitHubId,
    pub(crate) name: String,
    pub(crate) visibility: Visibility,
    pub(crate) default_branch: String,
    pub(crate) fork: bool,
    pub(crate) archived: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CommitLookup {
    ExactShaReturned,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkflowState {
    Active,
    Inactive,
}

#[derive(Serialize)]
pub(crate) struct Workflow {
    pub(crate) id: String,
    pub(crate) state: WorkflowState,
}

#[derive(Serialize)]
pub(crate) struct Metadata {
    pub(crate) authentication: Authentication,
    pub(crate) repository: Observation<RepositoryMetadata>,
    pub(crate) commit: Observation<CommitLookup>,
    pub(crate) workflow: Observation<Workflow>,
}

impl Metadata {
    pub(crate) fn inspect(
        mode: ReadMode,
        target: Option<&Target>,
        check_workflow: bool,
    ) -> Result<Self, InvalidCredential> {
        if mode == ReadMode::Offline {
            return Ok(Self {
                authentication: Authentication::NotChecked,
                repository: Observation::unknown(ReadIssue::Offline),
                commit: Observation::unknown(ReadIssue::Offline),
                workflow: Observation::unknown(ReadIssue::Offline),
            });
        }
        let http = Http::new(Credential::from_environment()?);
        Ok(read(
            target,
            check_workflow,
            http.has_credential(),
            |endpoint| http.get(endpoint),
        ))
    }
}

pub(crate) struct InvalidCredential;

enum Endpoint<'a> {
    User,
    Repository(&'a Repository),
    Commit(&'a Repository, &'a CommitSha),
    Workflow(&'a Repository),
}

impl Endpoint<'_> {
    fn path(&self) -> String {
        match self {
            Self::User => "/user".to_owned(),
            Self::Repository(repo) => format!("/repos/{}", repo.as_str()),
            Self::Commit(repo, sha) => format!("/repos/{}/commits/{}", repo.as_str(), sha.as_str()),
            Self::Workflow(repo) => {
                format!("/repos/{}/actions/workflows/gh-offload.yml", repo.as_str())
            }
        }
    }

    fn media_type(&self) -> &'static str {
        match self {
            Self::Commit(_, _) => "application/vnd.github.sha",
            _ => transport::JSON,
        }
    }
}

fn read(
    target: Option<&Target>,
    check_workflow: bool,
    has_credential: bool,
    mut get: impl FnMut(Endpoint<'_>) -> Result<Vec<u8>, ReadIssue>,
) -> Metadata {
    let authentication = if has_credential {
        match get(Endpoint::User).and_then(|body| parse_user(&body)) {
            Ok(id) => Authentication::User {
                user_id: id.to_string(),
            },
            Err(reason) => Authentication::CredentialIdentityUnknown { reason },
        }
    } else {
        Authentication::Anonymous
    };

    let repository = target.map_or_else(
        || Observation::unknown(ReadIssue::NotRequested),
        |target| {
            get(Endpoint::Repository(&target.repo))
                .and_then(|body| parse_repository(&target.repo, &body))
                .into()
        },
    );
    let commit = match target.and_then(|target| target.sha.as_ref().map(|sha| (&target.repo, sha)))
    {
        Some((repo, sha)) if repository.value().is_some() => get(Endpoint::Commit(repo, sha))
            .and_then(|body| verify_commit(sha, &body))
            .into(),
        Some(_) => Observation::unknown(ReadIssue::RepositoryUnresolved),
        None => Observation::unknown(ReadIssue::NotRequested),
    };
    let workflow = match target.filter(|_| check_workflow) {
        Some(target) if repository.value().is_some() => get(Endpoint::Workflow(&target.repo))
            .and_then(|body| parse_workflow(&body))
            .into(),
        Some(_) => Observation::unknown(ReadIssue::RepositoryUnresolved),
        None => Observation::unknown(ReadIssue::NotRequested),
    };
    Metadata {
        authentication,
        repository,
        commit,
        workflow,
    }
}

fn decode<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, ReadIssue> {
    serde_json::from_slice(body).map_err(|_| ReadIssue::InvalidResponse)
}

fn parse_user(body: &[u8]) -> Result<GitHubId, ReadIssue> {
    #[derive(Deserialize)]
    struct User {
        id: u64,
    }
    let user: User = decode(body)?;
    GitHubId::new(user.id).ok_or(ReadIssue::InvalidResponse)
}

fn parse_repository(requested: &Repository, body: &[u8]) -> Result<RepositoryMetadata, ReadIssue> {
    #[derive(Deserialize)]
    struct Repo {
        id: u64,
        full_name: String,
        visibility: String,
        private: bool,
        default_branch: String,
        fork: bool,
        archived: bool,
    }
    let repo: Repo = decode(body)?;
    if !requested.matches(&repo.full_name) {
        return Err(ReadIssue::IdentityMismatch);
    }
    let visibility = match (repo.visibility.as_str(), repo.private) {
        ("public", false) => Visibility::Public,
        ("private", true) => Visibility::Private,
        ("internal", true) => Visibility::Internal,
        _ => return Err(ReadIssue::InvalidResponse),
    };
    if repo.default_branch.is_empty()
        || repo.default_branch.len() > 1024
        || repo.default_branch.chars().any(char::is_control)
    {
        return Err(ReadIssue::InvalidResponse);
    }
    Ok(RepositoryMetadata {
        id: GitHubId::new(repo.id).ok_or(ReadIssue::InvalidResponse)?,
        name: repo.full_name,
        visibility,
        default_branch: repo.default_branch,
        fork: repo.fork,
        archived: repo.archived,
    })
}

fn verify_commit(sha: &CommitSha, body: &[u8]) -> Result<CommitLookup, ReadIssue> {
    let actual = std::str::from_utf8(body).map_err(|_| ReadIssue::InvalidResponse)?;
    if !sha.matches(actual.trim_end_matches(['\r', '\n'])) {
        return Err(ReadIssue::IdentityMismatch);
    }
    Ok(CommitLookup::ExactShaReturned)
}

fn parse_workflow(body: &[u8]) -> Result<Workflow, ReadIssue> {
    #[derive(Deserialize)]
    struct WorkflowResponse {
        id: u64,
        path: String,
        state: String,
    }
    let workflow: WorkflowResponse = decode(body)?;
    if workflow.path != WORKFLOW_PATH {
        return Err(ReadIssue::IdentityMismatch);
    }
    let state = match workflow.state.as_str() {
        "active" => WorkflowState::Active,
        "disabled_fork" | "disabled_inactivity" | "disabled_manually" | "deleted" => {
            WorkflowState::Inactive
        }
        _ => return Err(ReadIssue::InvalidResponse),
    };
    let id = GitHubId::new(workflow.id)
        .ok_or(ReadIssue::InvalidResponse)?
        .to_string();
    Ok(Workflow { id, state })
}

#[cfg(test)]
mod tests;
