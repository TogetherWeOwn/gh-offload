use std::io::{self, Write};

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

use super::store::{Claim, Store};
use super::{Intent, WORKFLOW_PATH, WorkflowPolicy, valid_branch};
use crate::github::ReadIssue;
use crate::github::setup::{Client, PostIssue, Project, ProposalPull, WorkflowFile};
use crate::request::{CommitSha, GitHubId, Repository, Visibility};

pub(super) const DISCLOSURE: &str = "Approval can create a public setup branch and draft pull request and may trigger ordinary repository CI.";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Reviewed {
    repository: String,
    repository_id: String,
    actor_id: String,
    branch: String,
    base: String,
    file: String,
    contents_sha256: String,
}

impl Reviewed {
    pub(super) fn new(
        project: &Project,
        actor: GitHubId,
        base: &CommitSha,
        contents: &str,
    ) -> Self {
        let repo = &project.metadata;
        Self {
            repository: repo.name.clone(),
            repository_id: repo.id.to_string(),
            actor_id: actor.to_string(),
            branch: repo.default_branch.clone(),
            base: base.as_str().to_owned(),
            file: WORKFLOW_PATH.to_owned(),
            contents_sha256: sha256(contents.as_bytes()),
        }
    }

    pub(super) fn approval(&self) -> String {
        let encoded = serde_json::to_vec(self).expect("review contains only strings");
        format!("v1-{}", sha256(&encoded))
    }

    fn matches(&self, project: &Project, actor: GitHubId) -> bool {
        let repo = &project.metadata;
        self.repository == repo.name
            && self.repository_id == repo.id.to_string()
            && self.actor_id == actor.to_string()
            && self.branch == repo.default_branch
            && self.file == WORKFLOW_PATH
            && repo.visibility == Visibility::Public
            && !repo.archived
            && !repo.fork
            && valid_branch(&repo.default_branch)
    }
}

fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(64);
    for byte in digest(&SHA256, bytes).as_ref() {
        write!(hex, "{byte:02x}").expect("write to string");
    }
    hex
}

pub(crate) fn valid_approval(text: &str) -> bool {
    text.strip_prefix("v1-").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    })
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum Finding {
    NoRequest,
    Refused { reason: Reason },
    Unresolved { reason: Reason },
    Verified { review_url: String, closed: bool },
}

#[derive(Debug, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub(crate) enum Reason {
    ApprovalChanged,
    TransportDisabled,
    LocalRecord,
    PushDenied,
    PushUnknown,
    ActionsDisabled,
    ExistingBranch,
    ExistingPull,
    HeadUnconfirmed,
    PullUnconfirmed,
    RemoteChanged,
    Read { issue: ReadIssue },
    Write { step: Step, issue: PostIssue },
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    Tree,
    Commit,
    Ref,
    Pull,
}

impl Step {
    fn message(self) -> &'static str {
        match self {
            Self::Tree => "create the Git tree",
            Self::Commit => "create the Git commit",
            Self::Ref => "create the setup branch",
            Self::Pull => "open the draft pull request",
        }
    }
}

impl Reason {
    fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        let message = match self {
            Self::ApprovalChanged => {
                "The approval does not match the setup request. Review a fresh preview or check the recorded request."
            }
            Self::TransportDisabled => "GitHub setup writes are unavailable on this platform.",
            Self::LocalRecord => "The local setup record could not be verified or saved.",
            Self::PushDenied => "GitHub reports that this actor lacks repository push access.",
            Self::PushUnknown => "GitHub did not report repository push access for this actor.",
            Self::ActionsDisabled => "GitHub reports Actions are disabled for this repository.",
            Self::ExistingBranch => "The setup branch already exists. Its ownership is unverified.",
            Self::ExistingPull => "A pull request from the setup branch already exists.",
            Self::HeadUnconfirmed => {
                "The setup commit or branch is unconfirmed. The request may have been interrupted."
            }
            Self::PullUnconfirmed => {
                "The pull request is unconfirmed. GitHub may have received the request."
            }
            Self::RemoteChanged => {
                "The repository, refs, or pull request differ from the recorded setup. A pull request may exist."
            }
            Self::Read { issue } => issue.message(),
            Self::Write { step, issue } => {
                write!(
                    out,
                    "GitHub could not confirm the request to {}. ",
                    step.message()
                )?;
                return match issue {
                    PostIssue::Response { status: 401, .. } => {
                        writeln!(out, "The credential was rejected.")
                    }
                    PostIssue::Response {
                        issue: Some(ReadIssue::RateLimited),
                        ..
                    } => writeln!(out, "GitHub rate-limited the request."),
                    PostIssue::Response {
                        issue: Some(ReadIssue::Redirected),
                        ..
                    } => writeln!(out, "GitHub returned a redirect."),
                    PostIssue::Response { status: 403, .. } => writeln!(
                        out,
                        "GitHub refused access. The exact permission is unverified."
                    ),
                    PostIssue::Response { status: 404, .. } => writeln!(
                        out,
                        "The endpoint or repository is missing or inaccessible."
                    ),
                    PostIssue::Response { status, .. } => writeln!(out, "HTTP {status}."),
                    PostIssue::Unverified {
                        issue: ReadIssue::TransportFailure,
                    } => {
                        writeln!(out, "GitHub did not return a response.")
                    }
                    PostIssue::Unverified { issue } => writeln!(out, "{}", issue.message()),
                    PostIssue::TransportDisabled => writeln!(out, "Setup writes are disabled."),
                };
            }
        };
        writeln!(out, "{message}")
    }

    fn drift(&self) -> bool {
        matches!(
            self,
            Self::RemoteChanged
                | Self::Read {
                    issue: ReadIssue::Changed | ReadIssue::IdentityMismatch
                }
                | Self::Write {
                    issue: PostIssue::Unverified {
                        issue: ReadIssue::IdentityMismatch
                    },
                    ..
                }
        )
    }
}

impl From<ReadIssue> for Reason {
    fn from(issue: ReadIssue) -> Self {
        Self::Read { issue }
    }
}

impl Finding {
    pub(super) fn terminal(&self, out: &mut impl Write) -> io::Result<()> {
        match self {
            Self::NoRequest => writeln!(out, "No local setup request was found."),
            Self::Refused { reason } | Self::Unresolved { reason } => reason.terminal(out),
            Self::Verified {
                review_url,
                closed: true,
            } => writeln!(out, "Verified closed setup pull request. {review_url}"),
            Self::Verified {
                review_url,
                closed: false,
            } => writeln!(out, "Verified draft setup pull request. {review_url}"),
        }
    }

    pub(super) fn next_action(&self) -> &'static str {
        match self {
            Self::NoRequest => "Run init to inspect setup and any existing pull request.",
            Self::Refused {
                reason: Reason::TransportDisabled,
            } => "Use init to share the preview with a maintainer.",
            Self::Refused { .. } => "Run init to check the current setup and permissions.",
            Self::Unresolved { .. } => {
                "Use init --setup-status to reconcile the recorded request with GitHub."
            }
            Self::Verified { .. } => "Review the setup pull request in GitHub.",
        }
    }
}

pub(super) fn process(
    client: &mut Client<'_>,
    store: &Store,
    repo: &Repository,
    project: &Project,
    actor: Result<GitHubId, ReadIssue>,
    intent: &Intent,
) -> Finding {
    let claim = match store.load() {
        Ok(claim) => claim,
        Err(_) => {
            return Finding::Unresolved {
                reason: Reason::LocalRecord,
            };
        }
    };
    if let Some(claim) = claim {
        return resume(client, store, repo, actor, intent, &claim);
    }
    let Intent::Approved(approval) = intent else {
        return Finding::NoRequest;
    };
    let ready = actor.map_err(Reason::from).and_then(|actor| {
        prepare(client, project, actor, approval).map(|prepared| (actor, prepared))
    });
    let (actor, prepared) = match ready {
        Ok(ready) => ready,
        Err(reason) => return Finding::Refused { reason },
    };
    if !client.can_post() {
        return Finding::Refused {
            reason: Reason::TransportDisabled,
        };
    }
    let Ok(marker) = crate::journal::Id::generate() else {
        return Finding::Refused {
            reason: Reason::LocalRecord,
        };
    };
    let claim = Claim {
        review: prepared.review,
        marker: marker.to_string(),
    };
    match store.claim(&claim) {
        Ok(true) => {}
        Ok(false) => {
            return match store.load() {
                Ok(Some(claim)) => resume(client, store, repo, Ok(actor), intent, &claim),
                _ => Finding::Unresolved {
                    reason: Reason::LocalRecord,
                },
            };
        }
        Err(_) => {
            return Finding::Unresolved {
                reason: Reason::LocalRecord,
            };
        }
    }
    match submit(
        client,
        store,
        repo,
        &claim,
        actor,
        &prepared.base,
        &prepared.contents,
    ) {
        Ok(finding) => finding,
        Err(reason) => {
            if reason.drift() && store.mark_drift().is_err() {
                return Finding::Unresolved {
                    reason: Reason::LocalRecord,
                };
            }
            if matches!(
                reason,
                Reason::Write {
                    issue: PostIssue::Response {
                        status: 401 | 403,
                        issue,
                    },
                    ..
                } if issue != Some(ReadIssue::RateLimited)
            ) {
                Finding::Refused { reason }
            } else {
                Finding::Unresolved { reason }
            }
        }
    }
}

fn resume(
    client: &mut Client<'_>,
    store: &Store,
    repo: &Repository,
    actor: Result<GitHubId, ReadIssue>,
    intent: &Intent,
    claim: &Claim,
) -> Finding {
    if let Intent::Approved(approval) = intent
        && *approval != claim.review.approval()
    {
        return Finding::Refused {
            reason: Reason::ApprovalChanged,
        };
    }
    actor
        .map_err(Reason::from)
        .and_then(|actor| reconcile(client, store, repo, claim, actor))
        .unwrap_or_else(|reason| Finding::Unresolved { reason })
}

struct Prepared {
    base: CommitSha,
    contents: String,
    review: Reviewed,
}

fn prepare(
    client: &mut Client<'_>,
    project: &Project,
    actor: GitHubId,
    approval: &str,
) -> Result<Prepared, Reason> {
    let base = client.default_head(project)?;
    let meta = &project.metadata;
    let contents = WorkflowPolicy::new(
        &meta.name,
        meta.id.nonzero(),
        actor.nonzero(),
        &meta.default_branch,
        None,
    )
    .map_err(|_| Reason::RemoteChanged)?
    .render();
    let review = Reviewed::new(project, actor, &base, &contents);
    if approval != review.approval() {
        return Err(Reason::ApprovalChanged);
    }
    writable(client, project)?;
    vacant(client, project)?;
    missing_workflow(client, project, &base)?;
    Ok(Prepared {
        base,
        contents,
        review,
    })
}

fn writable(client: &mut Client<'_>, project: &Project) -> Result<(), Reason> {
    match project.push {
        Some(true) => {}
        Some(false) => return Err(Reason::PushDenied),
        None => return Err(Reason::PushUnknown),
    }
    if !client.actions_enabled(project)? {
        return Err(Reason::ActionsDisabled);
    }
    Ok(())
}

fn vacant(client: &mut Client<'_>, project: &Project) -> Result<(), Reason> {
    if client.setup_head(project)?.is_some() {
        return Err(Reason::ExistingBranch);
    }
    no_pulls(client, project)
}

fn no_pulls(client: &mut Client<'_>, project: &Project) -> Result<(), Reason> {
    if !client
        .proposal_pulls::<serde::de::IgnoredAny>(project)?
        .is_empty()
    {
        return Err(Reason::ExistingPull);
    }
    Ok(())
}

fn project_at(
    client: &mut Client<'_>,
    repo: &Repository,
    claim: &Claim,
    actor: GitHubId,
    base: &CommitSha,
) -> Result<Project, Reason> {
    let project = client.project(repo)?;
    if client.actor()? != actor
        || !claim.review.matches(&project, actor)
        || client.default_head(&project)? != *base
    {
        return Err(Reason::RemoteChanged);
    }
    Ok(project)
}

fn missing_workflow(
    client: &mut Client<'_>,
    project: &Project,
    base: &CommitSha,
) -> Result<(), Reason> {
    if !matches!(client.workflow_file(project, base)?, WorkflowFile::Missing) {
        return Err(Reason::RemoteChanged);
    }
    Ok(())
}

fn submit(
    client: &mut Client<'_>,
    store: &Store,
    repo: &Repository,
    claim: &Claim,
    actor: GitHubId,
    base: &CommitSha,
    contents: &str,
) -> Result<Finding, Reason> {
    let project = project_at(client, repo, claim, actor, base)?;
    writable(client, &project)?;
    vacant(client, &project)?;
    missing_workflow(client, &project, base)?;
    let base_tree = client.root_tree(&project, base)?;
    let tree = client
        .create_tree(&project, &base_tree, contents)
        .map_err(write_failure(Step::Tree))?;
    let project = project_at(client, repo, claim, actor, base)?;
    writable(client, &project)?;
    let message = format!("Propose gh-offload setup\n\nSetup request {}", claim.marker);
    let head = client
        .create_commit(&project, base, &tree, &message)
        .map_err(write_failure(Step::Commit))?;
    let blob = verified_blob(client, &project, claim, base, &head)?;
    if client.root_tree(&project, &head)? != tree {
        return Err(Reason::RemoteChanged);
    }
    store.save_head(&head).map_err(|_| Reason::LocalRecord)?;

    let project = project_at(client, repo, claim, actor, base)?;
    writable(client, &project)?;
    vacant(client, &project)?;
    client
        .create_setup_ref(&project, &head)
        .map_err(write_failure(Step::Ref))?;

    let project = project_at(client, repo, claim, actor, base)?;
    writable(client, &project)?;
    no_pulls(client, &project)?;
    require_head(client, &project, &head)?;
    let pull = client
        .create_setup_pull(&project, &pull_body(claim))
        .map_err(write_failure(Step::Pull))?;
    if pull.state != "open" || !pull.matches(&project, base, &head, actor, &pull_body(claim)) {
        return Err(Reason::RemoteChanged);
    }

    let target = Target {
        repo,
        claim,
        actor,
        base,
        head: &head,
    };
    verify_pull(client, &target, &blob, Some(pull.number))
}

fn write_failure(step: Step) -> impl FnOnce(PostIssue) -> Reason {
    move |issue| Reason::Write { step, issue }
}

fn reconcile(
    client: &mut Client<'_>,
    store: &Store,
    repo: &Repository,
    claim: &Claim,
    actor: GitHubId,
) -> Result<Finding, Reason> {
    if store.drifted().map_err(|_| Reason::LocalRecord)? {
        return Err(Reason::RemoteChanged);
    }
    let base = CommitSha::parse(&claim.review.base).ok_or(Reason::LocalRecord)?;
    let project = project_at(client, repo, claim, actor, &base)?;
    let head = store
        .load_head()
        .map_err(|_| Reason::LocalRecord)?
        .ok_or(Reason::HeadUnconfirmed)?;
    require_head(client, &project, &head)?;
    let blob = verified_blob(client, &project, claim, &base, &head)?;
    let target = Target {
        repo,
        claim,
        actor,
        base: &base,
        head: &head,
    };
    let finding = verify_pull(client, &target, &blob, None)?;
    if store.drifted().map_err(|_| Reason::LocalRecord)? {
        return Err(Reason::RemoteChanged);
    }
    Ok(finding)
}

fn verified_blob(
    client: &mut Client<'_>,
    project: &Project,
    claim: &Claim,
    base: &CommitSha,
    head: &CommitSha,
) -> Result<CommitSha, Reason> {
    let blob = client
        .proposal_blob(project, base, head)?
        .ok_or(Reason::RemoteChanged)?;
    if sha256(&client.blob(project, &blob)?) != claim.review.contents_sha256 {
        return Err(Reason::RemoteChanged);
    }
    Ok(blob)
}

fn require_head(
    client: &mut Client<'_>,
    project: &Project,
    head: &CommitSha,
) -> Result<(), Reason> {
    match client.setup_head(project)? {
        Some(current) if current == *head => Ok(()),
        Some(_) => Err(Reason::RemoteChanged),
        None => Err(Reason::HeadUnconfirmed),
    }
}

fn pull_body(claim: &Claim) -> String {
    format!(
        "Proposes the single reviewed gh-offload workflow for manual review.\n\nSetup request {}",
        claim.marker
    )
}

struct Target<'a> {
    repo: &'a Repository,
    claim: &'a Claim,
    actor: GitHubId,
    base: &'a CommitSha,
    head: &'a CommitSha,
}

fn verify_pull(
    client: &mut Client<'_>,
    target: &Target<'_>,
    blob: &CommitSha,
    number: Option<u64>,
) -> Result<Finding, Reason> {
    let Target {
        repo,
        claim,
        actor,
        base,
        head,
    } = *target;
    let project = project_at(client, repo, claim, actor, base)?;
    require_head(client, &project, head)?;
    let body = pull_body(claim);
    let pulls: Vec<ProposalPull> = client.proposal_pulls(&project)?;
    let listed = match pulls.as_slice() {
        [] => return Err(Reason::PullUnconfirmed),
        [pull] => pull,
        _ => return Err(Reason::RemoteChanged),
    };
    if number.is_some_and(|number| listed.number != number)
        || !listed.matches(&project, base, head, actor, &body)
    {
        return Err(Reason::RemoteChanged);
    }
    let pull_number = listed.number;
    let pull = client.proposal_pull(&project, pull_number)?;
    if !consistent_pull(&pull, listed, &project, target, &body)
        || client.pull_blob(&project, pull_number)?.as_ref() != Some(blob)
    {
        return Err(Reason::RemoteChanged);
    }
    let current = client.proposal_pull(&project, pull_number)?;
    if !consistent_pull(&current, &pull, &project, target, &body) {
        return Err(Reason::RemoteChanged);
    }
    let project = project_at(client, repo, claim, actor, base)?;
    require_head(client, &project, head)?;
    Ok(Finding::Verified {
        review_url: format!(
            "https://github.com/{}/pull/{pull_number}",
            project.metadata.name
        ),
        closed: current.state == "closed",
    })
}

fn consistent_pull(
    pull: &ProposalPull,
    previous: &ProposalPull,
    project: &Project,
    target: &Target<'_>,
    body: &str,
) -> bool {
    pull.number == previous.number
        && pull.state == previous.state
        && pull.matches(project, target.base, target.head, target.actor, body)
}
