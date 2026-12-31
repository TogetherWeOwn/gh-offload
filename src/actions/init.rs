use std::io::{self, Write};

use serde::Serialize;

use super::workflow::valid_branch;
use super::{WORKFLOW_PATH, WorkflowPolicy};
use crate::github::setup::{self, Client, Project, Pull, WorkflowFile};
use crate::github::{Authentication, Observation, ReadIssue, WorkflowState};
use crate::output::Error;
use crate::request::{CommitSha, GitHubId, ReadMode, Repository, Visibility};

mod store;
mod submission;
pub(crate) use submission::valid_approval;
use submission::{DISCLOSURE, Finding, Reason, Reviewed};

pub(crate) struct Request {
    pub(crate) repo: Repository,
    pub(crate) mode: ReadMode,
    pub(crate) intent: Intent,
}

pub(crate) enum Intent {
    Preview,
    OpenPullRequest,
    Approved(String),
    Status,
}

#[derive(Serialize)]
pub(crate) struct Report {
    repository: Repository,
    pub(crate) repository_id: Option<String>,
    visibility: Option<Visibility>,
    default_branch: Option<String>,
    base_sha: Option<CommitSha>,
    authentication: Authentication,
    repository_actions: Observation<bool>,
    repository_push: Option<bool>,
    write_permissions: WritePermissions,
    pub(crate) state: State,
    submission: Submission,
    #[serde(skip_serializing_if = "Option::is_none")]
    attempt: Option<Finding>,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum State {
    Unknown {
        reason: ReadIssue,
    },
    Unsupported {
        reason: Unsupported,
    },
    Missing {
        preview: Option<Preview>,
    },
    Pending {
        review_url: String,
        policy_matches_preview: Option<bool>,
    },
    Ready,
    Disabled,
    Drift {
        review_url: Option<String>,
    },
    SetupRequest,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Unsupported {
    NonPublic,
    Archived,
    Fork,
    DefaultBranch,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    path: &'static str,
    contents: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<String>,
    public_effects: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum WritePermissions {
    Unknown,
    Denied,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Submission {
    NotRequested,
    Blocked,
    ExistingPullRequest,
    Unresolved,
    Verified,
}

pub(crate) fn inspect(request: Request) -> Result<Report, Error> {
    if request.mode == ReadMode::Offline {
        return Ok(Report::new(
            request.repo,
            ReadIssue::Offline,
            &request.intent,
        ));
    }
    #[cfg(unix)]
    let approved = matches!(request.intent, Intent::Approved(_));
    setup::online(
        #[cfg(unix)]
        approved,
        |client| {
            #[cfg(all(test, unix))]
            let fixture_home = crate::github::transport::fixture::setup_home();
            #[cfg(not(all(test, unix)))]
            let fixture_home = None;
            let home = fixture_home.or_else(std::env::home_dir);
            inspect_with(request, client, home.as_deref())
        },
    )
    .map_err(|_| Error::InvalidCredential)
}

fn inspect_with(
    request: Request,
    mut client: Client<'_>,
    home: Option<&std::path::Path>,
) -> Report {
    let mut report = Report::new(
        request.repo,
        ReadIssue::RepositoryUnresolved,
        &request.intent,
    );
    let actor = client.actor();
    report.authentication = match (client.authenticated, actor) {
        (false, _) => Authentication::Anonymous,
        (true, Ok(id)) => Authentication::User {
            user_id: id.to_string(),
        },
        (true, Err(reason)) => Authentication::CredentialIdentityUnknown { reason },
    };
    let project = match client.project(&report.repository) {
        Ok(project) => project,
        Err(reason) => {
            report.state = State::Unknown { reason };
            return report;
        }
    };
    let metadata = &project.metadata;
    report.repository = Repository::parse(&metadata.name).expect("matched validated repository");
    report.repository_id = Some(metadata.id.to_string());
    report.visibility = Some(metadata.visibility);
    report.default_branch = Some(metadata.default_branch.clone());
    report.repository_push = project.push;
    if project.push == Some(false)
        || metadata.visibility != Visibility::Public
        || metadata.archived
        || metadata.fork
    {
        report.write_permissions = WritePermissions::Denied;
    }

    let unsupported = if metadata.visibility != Visibility::Public {
        Some(Unsupported::NonPublic)
    } else if metadata.archived {
        Some(Unsupported::Archived)
    } else if metadata.fork {
        Some(Unsupported::Fork)
    } else if !valid_branch(&metadata.default_branch) {
        Some(Unsupported::DefaultBranch)
    } else {
        None
    };
    if let Some(reason) = unsupported {
        report.state = State::Unsupported { reason };
        report.repository_actions = Observation::unknown(ReadIssue::NotRequested);
        return report;
    }
    if matches!(request.intent, Intent::Approved(_) | Intent::Status) {
        report.state = State::SetupRequest;
        report.repository_actions = Observation::unknown(ReadIssue::NotRequested);
        report.attempt = Some(match home {
            Some(home) => submission::process(
                &mut client,
                &store::Store::new(home, metadata.id),
                &report.repository,
                &project,
                actor,
                &request.intent,
            ),
            None => Finding::Unresolved {
                reason: Reason::LocalRecord,
            },
        });
        report.submission = match report.attempt {
            Some(Finding::Refused { .. }) => Submission::Blocked,
            Some(Finding::Unresolved { .. }) => Submission::Unresolved,
            Some(Finding::Verified { .. }) => Submission::Verified,
            _ => Submission::NotRequested,
        };
        return report;
    }
    report.state = match inspect_project(&mut client, &project, actor.ok(), &mut report) {
        Ok(state) => state,
        Err(reason) => State::Unknown { reason },
    };
    if matches!(report.state, State::Pending { .. })
        && matches!(request.intent, Intent::OpenPullRequest)
    {
        report.submission = Submission::ExistingPullRequest;
    }
    report
}

fn inspect_project(
    client: &mut Client<'_>,
    project: &Project,
    actor: Option<GitHubId>,
    report: &mut Report,
) -> Result<State, ReadIssue> {
    let base = client.default_head(project)?;
    let actions_enabled = client.actions_enabled(project);
    report.repository_actions = actions_enabled.into();
    let expected = actor.map(|id| {
        WorkflowPolicy::new(
            &project.metadata.name,
            project.metadata.id.nonzero(),
            id.nonzero(),
            &project.metadata.default_branch,
            None,
        )
        .expect("validated workflow policy")
        .render()
    });

    let mut observed_pull = None;
    let state = match client.workflow_file(project, &base)? {
        WorkflowFile::Missing => {
            let pull = client.setup_pull(project, &base)?;
            let state = match pull.as_ref() {
                Some(pull) => pending(client, project, &base, pull, expected.as_deref())?,
                None if matches!(actions_enabled, Ok(false)) => State::Disabled,
                None => State::Missing {
                    preview: expected.map(|contents| Preview {
                        path: WORKFLOW_PATH,
                        approval: match (actor, actions_enabled, project.push) {
                            (Some(actor), Ok(true), Some(true)) => {
                                Some(Reviewed::new(project, actor, &base, &contents).approval())
                            }
                            _ => None,
                        },
                        contents,
                        public_effects: DISCLOSURE,
                    }),
                },
            };
            observed_pull = Some(pull);
            state
        }
        WorkflowFile::Conflict => State::Drift { review_url: None },
        WorkflowFile::Blob(_) if matches!(actions_enabled, Ok(false)) => State::Disabled,
        WorkflowFile::Blob(blob) => {
            let workflow = client.workflow(project).map(|value| value.state);
            match (workflow, expected) {
                (Ok(WorkflowState::Inactive), _) => State::Disabled,
                (_, Some(contents)) if client.blob(project, &blob)? != contents.as_bytes() => {
                    State::Drift { review_url: None }
                }
                (Ok(WorkflowState::Active), Some(_)) => State::Ready,
                (Err(reason), _) => State::Unknown { reason },
                (_, None) => State::Unknown {
                    reason: ReadIssue::AuthenticationRequired,
                },
            }
        }
    };

    let current = client.project(&report.repository)?;
    if current.metadata.id != project.metadata.id
        || current.metadata.name != project.metadata.name
        || current.metadata.visibility != Visibility::Public
        || current.metadata.archived
        || current.metadata.fork
        || current.metadata.default_branch != project.metadata.default_branch
        || current.push != project.push
        || client.default_head(&current)? != base
    {
        return Err(ReadIssue::Changed);
    }
    if let Some(observed) = observed_pull
        && client.setup_pull(&current, &base)? != observed
    {
        return Err(ReadIssue::Changed);
    }
    report.base_sha = Some(base);
    Ok(state)
}

fn pending(
    client: &mut Client<'_>,
    project: &Project,
    base: &CommitSha,
    pull: &Pull,
    expected: Option<&str>,
) -> Result<State, ReadIssue> {
    let url = pull.url(project);
    let Some(blob) = client.setup_pull_blob(project, base, pull)? else {
        return Ok(State::Drift {
            review_url: Some(url),
        });
    };
    let policy_matches_preview = match expected {
        Some(contents) if client.blob(project, &blob)? == contents.as_bytes() => Some(true),
        Some(_) => {
            return Ok(State::Drift {
                review_url: Some(url),
            });
        }
        None => None,
    };
    Ok(State::Pending {
        review_url: url,
        policy_matches_preview,
    })
}

impl Report {
    fn new(repository: Repository, reason: ReadIssue, intent: &Intent) -> Self {
        Self {
            repository,
            repository_id: None,
            visibility: None,
            default_branch: None,
            base_sha: None,
            authentication: Authentication::NotChecked,
            repository_actions: Observation::unknown(reason),
            repository_push: None,
            write_permissions: WritePermissions::Unknown,
            state: State::Unknown { reason },
            submission: match intent {
                Intent::Preview | Intent::Status => Submission::NotRequested,
                Intent::OpenPullRequest | Intent::Approved(_) => Submission::Blocked,
            },
            attempt: None,
        }
    }

    pub(crate) fn refused(&self) -> bool {
        match self.attempt {
            Some(Finding::Refused { .. }) => true,
            Some(_) => false,
            None => matches!(self.submission, Submission::Blocked),
        }
    }

    pub(crate) fn unresolved_attempt(&self) -> bool {
        matches!(self.attempt, Some(Finding::Unresolved { .. }))
    }

    pub(crate) fn verified_attempt(&self) -> bool {
        matches!(self.attempt, Some(Finding::Verified { .. }))
    }

    pub(crate) fn next_action(&self) -> &'static str {
        if let Some(attempt) = &self.attempt {
            return attempt.next_action();
        }
        match &self.state {
            State::Unknown {
                reason: ReadIssue::Offline,
            } => "Run init online to check GitHub metadata.",
            State::Unknown {
                reason: ReadIssue::AuthenticationRequired,
            } => {
                "Use an approved GitHub user token to verify the workflow against your actor policy."
            }
            State::Unknown { .. } => {
                "Verify GitHub access and repeat init to refresh the setup state."
            }
            State::Unsupported { .. } => "Select an eligible public GitHub.com repository.",
            State::Missing { preview: None } => {
                "Use an approved GitHub user token to preview the workflow for your actor."
            }
            State::Missing { preview: Some(_) }
                if matches!(self.write_permissions, WritePermissions::Denied) =>
            {
                "Share the preview with a repository maintainer for review."
            }
            State::Missing { preview: Some(_) } => {
                "Review the proposed file and base commit with a repository maintainer."
            }
            State::Pending { .. } => "Review the existing setup pull request, then rerun init.",
            State::Ready => {
                "Review the repository Actions setting shown here before planning a job."
            }
            State::Disabled => "Ask a repository maintainer to check the Actions settings.",
            State::Drift { .. } => {
                "Ask a repository maintainer to review the existing setup for drift."
            }
            State::SetupRequest => "Run init --setup-status to check the recorded setup request.",
        }
    }

    pub(crate) fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        writeln!(out, "GitHub Actions setup for {}", self.repository.as_str())?;
        if let Some(visibility) = self.visibility {
            writeln!(out, "Repository visibility {visibility}.")?;
        }
        if let Some(branch) = &self.default_branch {
            writeln!(out, "Default branch {}.", branch.escape_default())?;
        }
        if let Some(base) = &self.base_sha {
            writeln!(out, "Base commit {}.", base.as_str())?;
        }
        match &self.authentication {
            Authentication::User { user_id } => writeln!(out, "GitHub actor ID {user_id}.")?,
            Authentication::Anonymous => writeln!(out, "GitHub actor unknown. Anonymous read.")?,
            Authentication::CredentialIdentityUnknown { reason } => {
                writeln!(out, "GitHub actor unknown. {}", reason.message())?;
            }
            Authentication::NotChecked => writeln!(out, "GitHub actor unchecked.")?,
        }
        if let Some(attempt) = &self.attempt {
            attempt.terminal(out)?;
            return writeln!(out, "{}", self.next_action());
        }
        match self.repository_actions {
            Observation::Observed { value: true } => writeln!(out, "Repository Actions enabled.")?,
            Observation::Observed { value: false } => {
                writeln!(out, "Repository Actions disabled.")?
            }
            Observation::Unknown { reason } => {
                writeln!(
                    out,
                    "Repository Actions setting unknown. {}",
                    reason.message()
                )?;
            }
        }
        match self.write_permissions {
            WritePermissions::Unknown => writeln!(out, "Setup write permissions unknown.")?,
            WritePermissions::Denied => {
                writeln!(out, "Setup writes denied for this repository or actor.")?
            }
        }
        match &self.state {
            State::Unknown { reason } => writeln!(out, "Setup unknown. {}", reason.message())?,
            State::Unsupported { reason } => writeln!(
                out,
                "Setup unsupported. {}",
                match reason {
                    Unsupported::NonPublic => "The repository must be public.",
                    Unsupported::Archived => "The repository is archived.",
                    Unsupported::Fork => "The repository is a fork.",
                    Unsupported::DefaultBranch =>
                        "The default branch name is outside the supported policy.",
                }
            )?,
            State::Missing { preview } => {
                writeln!(
                    out,
                    "The setup workflow is missing from the default branch."
                )?;
                writeln!(
                    out,
                    "GitHub Actions uses this file to define the public check and its allowed actor."
                )?;
                if let Some(preview) = preview {
                    writeln!(out, "Proposed new file {}.", preview.path)?;
                    out.write_all(preview.contents.as_bytes())?;
                    if let Some(approval) = &preview.approval {
                        writeln!(out, "{}", preview.public_effects)?;
                        writeln!(out, "Setup approval {approval}")?;
                    }
                }
            }
            State::Pending {
                review_url,
                policy_matches_preview,
            } => {
                writeln!(out, "Setup pull request pending. {review_url}")?;
                if policy_matches_preview.is_none() {
                    writeln!(out, "The pull request's actor policy is unverified.")?;
                }
            }
            State::Ready => writeln!(
                out,
                "The installed workflow matches your actor policy and GitHub reports it active."
            )?,
            State::Disabled => writeln!(out, "Actions or the setup workflow is disabled.")?,
            State::Drift { review_url } => {
                writeln!(
                    out,
                    "The existing setup differs from the proposed workflow."
                )?;
                if let Some(url) = review_url {
                    writeln!(out, "Inspect the existing pull request. {url}")?;
                }
            }
            State::SetupRequest => {}
        }
        if self.refused() {
            writeln!(
                out,
                "A new setup request requires explicit approval of the preview."
            )?;
        }
        writeln!(out, "{}", self.next_action())
    }
}

#[cfg(test)]
mod tests;
