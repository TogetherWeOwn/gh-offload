use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::PublicOutputs;
use super::dispatch::{Intent, Record as Claim, Response, Submission, parse_acknowledgement};
use super::workflow::{self, MAX_VALIDITY_SECONDS, PublicRequest, WorkflowPolicy, valid_branch};
use crate::github::installation::Grant;
use crate::github::setup::{Client, Project, WorkflowFile};
use crate::github::transport::Http;
use crate::github::{ReadIssue, WorkflowState};
use crate::journal::{self, ClaimError, Id, Journal};
use crate::output::{Error, Record};
use crate::request::{Argv, CommitSha, GitHubId, ReadMode, Repository, Visibility};
use crate::{snapshot, status};

pub(crate) struct Request {
    pub(crate) repo: Repository,
    pub(crate) sha: CommitSha,
    pub(crate) argv: Argv,
    pub(crate) id: Option<Id>,
    pub(crate) mode: ReadMode,
    pub(crate) public_outputs: Option<PublicOutputs>,
    pub(crate) github_app: bool,
    pub(crate) snapshot: Option<(snapshot::Selector, snapshot::Digest)>,
}

pub(crate) struct Command {
    pub(crate) repo: Repository,
    pub(crate) sha: CommitSha,
    argv: Vec<String>,
    snapshot_digest: Option<snapshot::Digest>,
    container: bool,
    public_outputs: Option<PublicOutputs>,
    github_app: bool,
}

struct Target {
    project: Project,
    actor: GitHubId,
    workflow: NonZeroU64,
    head: CommitSha,
}

pub(crate) fn run(request: Request, progress: &mut impl Write) -> io::Result<Record> {
    let id = match request.id.or_else(|| Id::generate().ok()) {
        Some(id) => id,
        None => return Ok(Record::error(Error::RequestIdUnavailable).into_dispatch()),
    };
    let mut command = match Command::new(
        request.repo,
        request.sha,
        request.argv,
        request.public_outputs,
        request.github_app,
    ) {
        Ok(command) => command,
        Err(error) => return Ok(Record::dispatch_refusal(id, error, None)),
    };
    if let Some((selector, approval)) = request.snapshot
        && let Err(error) = command.apply_snapshot(selector, approval)
    {
        return Ok(Record::dispatch_refusal(id, error, None));
    }
    progress.write_all(format!("Submission request req_{id}\n").as_bytes())?;
    progress.flush()?;
    Ok(dispatch(id, &command, request.mode, |journal, claim| {
        status::resolve(id, request.mode, journal, claim, None)
    }))
}

impl Command {
    pub(crate) fn new(
        repo: Repository,
        sha: CommitSha,
        argv: Argv,
        public_outputs: Option<PublicOutputs>,
        github_app: bool,
    ) -> Result<Self, Error> {
        let argv = argv.into_utf8().ok_or(Error::InvalidPublicCommand)?;
        Ok(Self {
            repo,
            sha,
            argv,
            snapshot_digest: None,
            container: false,
            public_outputs,
            github_app,
        })
    }

    fn apply_snapshot(
        &mut self,
        selector: snapshot::Selector,
        approval: snapshot::Digest,
    ) -> Result<(), Error> {
        if !workflow::valid_argv(&self.argv) {
            return Err(Error::InvalidPublicCommand);
        }
        let snapshot::live::Bootstrap {
            mut argv,
            container,
        } = snapshot::live::resolve(&self.repo, selector, &approval)?;
        argv.append(&mut self.argv);
        // Reject oversized arguments locally. encode_request checks the full envelope
        // once the reviewed workflow ref and GitHub identities are known.
        if !workflow::valid_argv(&argv)
            || serde_json::to_vec(&(&argv, &self.public_outputs))
                .expect("arguments and output paths are UTF-8 strings")
                .len()
                > workflow::MAX_REQUEST_BYTES
        {
            return Err(Error::InvalidPublicCommand);
        }
        self.argv = argv;
        self.container = container;
        self.snapshot_digest = Some(approval);
        Ok(())
    }

    pub(crate) fn verify_claim(&self, claim: &Claim) -> Result<(), Error> {
        if claim.snapshot_digest() != self.snapshot_digest.as_ref()
            || claim.installation().is_some() != self.github_app
            || !claim.matches_command(
                self.repo.as_str(),
                self.sha.as_str(),
                &self.argv,
                self.public_outputs.as_ref(),
            )
        {
            return Err(Error::SubmissionConflict);
        }
        Ok(())
    }
}

pub(crate) fn dispatch(
    id: Id,
    command: &Command,
    mode: ReadMode,
    recover: impl FnOnce(&Journal, &Claim) -> Record,
) -> Record {
    dispatch_with_budget(id, command, mode, || Ok(None), recover)
}

pub(super) fn dispatch_with_budget(
    id: Id,
    command: &Command,
    mode: ReadMode,
    budget: impl Fn() -> Result<Option<std::time::Duration>, ReadIssue>,
    recover: impl FnOnce(&Journal, &Claim) -> Record,
) -> Record {
    let resume = |journal: &Journal, claim: &Claim| match command.verify_claim(claim) {
        Ok(()) => recover(journal, claim),
        Err(error) => Record::status_error(id, None, error, None)
            .with_snapshot_digest(claim.snapshot_digest()),
    };
    let journal_error =
        |error| Record::status_error(id, None, status::journal_error(error), None).into_dispatch();
    let preflight = |reason| {
        Record::dispatch_refusal(id, Error::PublicDispatchPreflight, Some(reason))
            .with_snapshot_digest(command.snapshot_digest.as_ref())
    };
    let path = match journal::request_path() {
        Ok(path) => path,
        Err(error) => return journal_error(error),
    };
    let lookup = Journal::open_existing(&path).and_then(|journal| {
        let Some(journal) = journal else {
            return Ok(None);
        };
        Ok(Claim::read(&journal, id)?.map(|claim| (journal, claim)))
    });
    match lookup {
        Ok(Some((journal, claim))) => return resume(&journal, &claim),
        Ok(None) => {}
        Err(error) => return journal_error(error),
    }
    if mode == ReadMode::Offline {
        return preflight(ReadIssue::Offline);
    }

    let http = match Http::authenticated() {
        Ok(http) => http,
        Err(reason) => return preflight(reason),
    };
    let installation = match command.github_app.then(|| Grant::read(&http)).transpose() {
        Ok(installation) => installation,
        Err(reason) => return preflight(reason),
    };
    let prepared = Client::read_with_budget(&http, &budget, |mut client| {
        let target = Target::inspect(&mut client, &http, command, installation.as_ref())?;
        let policy = reviewed_policy(
            &mut client,
            &target.project,
            target.actor,
            &target.head,
            &command.sha,
            command.public_outputs.is_some(),
            command.container,
        )?;
        Ok((target, policy))
    });
    let (target, policy) = match prepared {
        Ok(pair) => pair,
        Err(reason) => return preflight(reason),
    };
    let journal = match open_journal(&path) {
        Ok(journal) => journal,
        Err(error) => return journal_error(error),
    };
    let fresh = Client::read_with_budget(&http, &budget, |mut client| {
        Target::inspect(&mut client, &http, command, installation.as_ref())
    });
    match fresh {
        Ok(current) if target.same_as(&current) => {}
        Ok(_) => return preflight(ReadIssue::Changed),
        Err(reason) => return preflight(reason),
    }

    if let Some(grant) = &installation
        && let Err(reason) = grant.require_current(time::OffsetDateTime::now_utc())
    {
        return preflight(reason);
    }
    let (claim, wire) = match prepare_claim(id, command, &target, &policy, installation.as_ref()) {
        Ok(prepared) => prepared,
        Err(error) => return Record::dispatch_refusal(id, error, None),
    };
    if let Err(reason) = budget() {
        return preflight(reason);
    }
    match claim.claim(&journal, id) {
        Ok(Some(winner)) => return resume(&journal, &winner),
        Ok(None) => {}
        Err(error) => return journal_error(error),
    }

    let response = budget().and_then(|_| http.post_json(&claim.dispatch_endpoint(), &wire));
    let (reply, mut reason) = match response {
        Ok(response) => (
            Some(Response {
                status: response.status,
                body: response.body,
            }),
            response.issue,
        ),
        Err(reason) => (None, Some(reason)),
    };
    if installation.is_some() && reason.is_none() {
        if let Some(ack) = reply.as_ref().and_then(|reply| {
            parse_acknowledgement(claim.repository().0, reply.status, &reply.body)
        }) {
            return status::resolve(id, mode, &journal, &claim, Some(ack)).into_dispatch();
        }
        reason = Some(ReadIssue::InvalidResponse);
    }
    let (_, repo_id) = claim.repository();
    let mut record = match claim.acknowledge(&journal, reply) {
        Ok(Submission::Bound(binding)) => status::bound(id, &claim, binding),
        Ok(Submission::Uncertain) => Record::status_error(
            id,
            Some(repo_id.to_string()),
            Error::SubmissionUncertain,
            reason,
        ),
        Err(error) => Record::status_error(
            id,
            Some(repo_id.to_string()),
            status::journal_error(error),
            None,
        ),
    }
    .with_snapshot_digest(claim.snapshot_digest())
    .into_dispatch();
    record.quota_exhausted = http.exhausted();
    record
}

pub(super) fn open_journal(path: &Path) -> Result<Journal, ClaimError> {
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let base = path.parent().ok_or(ClaimError::UnreadableClaim)?;
    DirBuilder::new().recursive(true).mode(0o700).create(base)?;
    let metadata = fs::symlink_metadata(base)?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
    {
        return Err(ClaimError::UnreadableClaim);
    }
    Journal::open(path)
}

fn prepare_claim<'a>(
    id: Id,
    command: &Command,
    target: &Target,
    policy: &'a WorkflowPolicy,
    installation: Option<&Grant>,
) -> Result<(Claim, super::Dispatch<'a>), Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::DispatchClockUnavailable)?
        .as_secs();
    let intent_id = Id::generate().map_err(|_| Error::RequestIdUnavailable)?;
    let public = PublicRequest {
        id,
        workflow_sha: target.head.as_str(),
        source_sha: command.sha.as_str(),
        issued_at: now,
        expires_at: now
            .checked_add(MAX_VALIDITY_SECONDS)
            .ok_or(Error::DispatchClockUnavailable)?,
        argv: &command.argv,
        public_outputs: command.public_outputs.as_ref(),
    };
    let mut intent = Intent::new(policy, target.workflow, intent_id, &public)
        .map_err(|_| Error::DispatchClockUnavailable)?
        .with_command(&command.argv, installation.map(Grant::identity));
    intent.snapshot_digest.clone_from(&command.snapshot_digest);
    let wire = policy
        .encode_request(public, now)
        .map_err(|_| Error::InvalidPublicCommand)?;
    let claim = Claim::new(id, now, intent).map_err(|_| Error::DispatchClockUnavailable)?;
    Ok((claim, wire))
}

impl Target {
    fn inspect(
        client: &mut Client<'_>,
        http: &Http,
        command: &Command,
        installation: Option<&Grant>,
    ) -> Result<Self, ReadIssue> {
        let user = installation.is_none().then(|| client.actor()).transpose()?;
        let project = client.project(&command.repo)?;
        let metadata = &project.metadata;
        if metadata.visibility != Visibility::Public
            || metadata.archived
            || metadata.fork
            || !valid_branch(&metadata.default_branch)
        {
            return Err(ReadIssue::RepositoryIneligible);
        }
        let actor = match (installation, user) {
            (Some(grant), _) => grant.verify(http, &project, || Ok(None))?,
            (None, Some(actor)) if project.push == Some(true) => actor,
            _ => return Err(ReadIssue::PushPermissionUnverified),
        };
        if !client.actions_enabled(&project)? {
            return Err(ReadIssue::ActionsDisabled);
        }
        let workflow = client.workflow(&project)?;
        if !matches!(workflow.state, WorkflowState::Active) {
            return Err(ReadIssue::WorkflowInactive);
        }
        let workflow = workflow
            .id
            .parse()
            .map_err(|_| ReadIssue::InvalidResponse)?;
        client.exact_source(&project, &command.sha)?;
        let head = client.default_head(&project)?;
        Ok(Self {
            project,
            actor,
            workflow,
            head,
        })
    }

    fn same_as(&self, current: &Self) -> bool {
        let expected = &self.project.metadata;
        let actual = &current.project.metadata;
        self.actor == current.actor
            && self.workflow == current.workflow
            && self.head == current.head
            && expected.id == actual.id
            && expected.name == actual.name
            && expected.default_branch == actual.default_branch
    }
}

pub(super) fn reviewed_policy(
    client: &mut Client<'_>,
    project: &Project,
    actor: GitHubId,
    workflow_commit: &CommitSha,
    source: &CommitSha,
    needs_outputs: bool,
    needs_container: bool,
) -> Result<WorkflowPolicy, ReadIssue> {
    let blob = match client.workflow_file(project, workflow_commit)? {
        WorkflowFile::Blob(blob) => blob,
        WorkflowFile::Conflict => return Err(ReadIssue::WorkflowDrift),
        WorkflowFile::Missing => return Err(ReadIssue::MissingOrInaccessible),
    };
    let contents = client.blob(project, &blob)?;
    let metadata = &project.metadata;
    let render = |source| {
        WorkflowPolicy::new(
            &metadata.name,
            metadata.id.nonzero(),
            actor.nonzero(),
            &metadata.default_branch,
            source,
        )
        .map_err(|_| ReadIssue::WorkflowDrift)
    };
    if workflow_commit == source {
        let policy = render(None)?;
        if policy.matches_installed(&contents, needs_outputs, needs_container) {
            return Ok(policy);
        }
    }
    let policy = render(Some(source.as_str()))?;
    if !policy.matches_installed(&contents, needs_outputs, needs_container) {
        return Err(ReadIssue::WorkflowDrift);
    }
    Ok(policy)
}

#[cfg(test)]
pub(super) mod tests;
