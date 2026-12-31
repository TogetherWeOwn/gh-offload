use serde::Deserialize;

use super::transport::{Credential, Http};
use super::{
    Endpoint, InvalidCredential, ReadIssue, RepositoryMetadata, Workflow, decode, parse_repository,
    parse_user, parse_workflow,
};
use crate::actions::WORKFLOW_PATH;
use crate::request::{CommitSha, GitHubId, Repository};

mod proposal;
pub(crate) use proposal::{PostIssue, ProposalPull};

pub(crate) const SETUP_BRANCH: &str = "gh-offload/setup";
const JSON: &str = "application/vnd.github+json";
const RAW: &str = "application/vnd.github.raw+json";
type Get<'a> = dyn FnMut(&str, &str) -> Result<Vec<u8>, ReadIssue> + 'a;

pub(crate) struct Client<'a> {
    get: &'a mut Get<'a>,
    post: Option<&'a mut proposal::Post<'a>>,
    pub(crate) authenticated: bool,
}

pub(crate) struct Project {
    pub(crate) metadata: RepositoryMetadata,
    pub(crate) push: Option<bool>,
}

pub(crate) enum WorkflowFile {
    Missing,
    Conflict,
    Blob(CommitSha),
}

#[derive(PartialEq, Eq)]
pub(crate) struct Pull {
    number: GitHubId,
    head: CommitSha,
}

impl Pull {
    pub(crate) fn url(&self, project: &Project) -> String {
        format!(
            "https://github.com/{}/pull/{}",
            project.metadata.name, self.number
        )
    }
}

pub(crate) fn online<T>(
    #[cfg(unix)] approved: bool,
    inspect: impl FnOnce(Client<'_>) -> T,
) -> Result<T, InvalidCredential> {
    #[cfg(all(test, unix))]
    let fixture = super::transport::fixture::http();
    #[cfg(not(all(test, unix)))]
    let fixture = None;
    let http = match fixture {
        Some(http) => http,
        None => Http::new(Credential::from_environment()?),
    };
    #[cfg(unix)]
    if approved && http.has_credential() {
        let mut get = |path: &str, media: &str| http.get_path(path, media);
        let mut post = |path: &str, body| http.post_json(path, &body);
        return Ok(inspect(Client::new(true, &mut get).with_post(&mut post)));
    }
    Ok(Client::read_with(&http, inspect))
}

impl<'a> Client<'a> {
    pub(crate) fn new(authenticated: bool, get: &'a mut Get<'a>) -> Self {
        Self {
            get,
            post: None,
            authenticated,
        }
    }

    pub(crate) fn read_with<T>(http: &Http, read: impl FnOnce(Client<'_>) -> T) -> T {
        Self::read_with_budget(http, || Ok(None), read)
    }

    pub(crate) fn read_with_budget<T>(
        http: &Http,
        budget: impl Fn() -> Result<Option<std::time::Duration>, ReadIssue>,
        read: impl FnOnce(Client<'_>) -> T,
    ) -> T {
        let mut get = |path: &str, media: &str| http.get_path_with_budget(path, media, budget()?);
        read(Client::new(http.has_credential(), &mut get))
    }

    #[cfg(unix)]
    pub(crate) fn exact_source(
        &mut self,
        project: &Project,
        sha: &CommitSha,
    ) -> Result<(), ReadIssue> {
        let repository =
            Repository::parse(&project.metadata.name).map_err(|_| ReadIssue::IdentityMismatch)?;
        let endpoint = Endpoint::Commit(&repository, sha);
        super::verify_commit(sha, &(self.get)(&endpoint.path(), endpoint.media_type())?)?;
        Ok(())
    }

    pub(crate) fn actor(&mut self) -> Result<GitHubId, ReadIssue> {
        if !self.authenticated {
            return Err(ReadIssue::AuthenticationRequired);
        }
        parse_user(&(self.get)("/user", JSON)?)
    }

    pub(crate) fn project(&mut self, repo: &Repository) -> Result<Project, ReadIssue> {
        #[derive(Deserialize)]
        struct Access {
            permissions: Option<Permissions>,
        }
        #[derive(Deserialize)]
        struct Permissions {
            push: Option<bool>,
        }
        let body = (self.get)(&Endpoint::Repository(repo).path(), JSON)?;
        Ok(Project {
            metadata: parse_repository(repo, &body)?,
            push: decode::<Access>(&body)?
                .permissions
                .and_then(|value| value.push),
        })
    }

    pub(crate) fn actions_enabled(&mut self, project: &Project) -> Result<bool, ReadIssue> {
        #[derive(Deserialize)]
        struct Settings {
            enabled: bool,
        }
        if !self.authenticated {
            return Err(ReadIssue::AuthenticationRequired);
        }
        Ok(self
            .json::<Settings>(project, "/actions/permissions")?
            .enabled)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn verify_codex_workflow(
        &mut self,
        project: &Project,
        fast: bool,
    ) -> Result<(), ReadIssue> {
        use crate::actions::artifacts::sha256_hex;
        use sha2::{Digest, Sha256};

        #[derive(Deserialize)]
        struct Enrollment {
            name: String,
            value: String,
        }

        let repo = &project.metadata;
        let enrollment: Enrollment =
            self.json(project, "/actions/variables/GH_OFFLOAD_CODEX_REPO_ID")?;
        if enrollment.name != "GH_OFFLOAD_CODEX_REPO_ID" || enrollment.value != repo.id.to_string()
        {
            return Err(ReadIssue::IdentityMismatch);
        }
        let path = format!(
            "/repos/{}/contents/.github/workflows/codex-agent.yml",
            repo.name
        );
        let installed = (self.get)(&path, RAW)?;
        let expected = include_bytes!("../../.github/workflows/codex-agent.yml");
        if installed == expected {
            return Ok(());
        }
        let digest = |bytes: &[u8]| sha256_hex(&Sha256::digest(bytes));
        let pair = format!("{} {}", digest(expected), digest(&installed));
        if !include_str!("../../scripts/codex-workflows.sha256")
            .lines()
            .any(|line| line == pair)
        {
            return Err(ReadIssue::WorkflowDrift);
        }
        if fast {
            return Err(ReadIssue::FastWorkflowRequired);
        }
        Ok(())
    }

    pub(crate) fn workflow(&mut self, project: &Project) -> Result<Workflow, ReadIssue> {
        let path = format!(
            "/repos/{}/actions/workflows/gh-offload.yml",
            project.metadata.name
        );
        parse_workflow(&(self.get)(&path, JSON)?)
    }

    pub(crate) fn default_head(&mut self, project: &Project) -> Result<CommitSha, ReadIssue> {
        let branch = &project.metadata.default_branch;
        let reference: proposal::Reference =
            self.json(project, &format!("/git/ref/heads/{branch}"))?;
        reference.commit(branch)
    }

    pub(crate) fn workflow_file(
        &mut self,
        project: &Project,
        commit: &CommitSha,
    ) -> Result<WorkflowFile, ReadIssue> {
        #[derive(Deserialize)]
        struct Tree {
            sha: String,
            truncated: bool,
            tree: Vec<Entry>,
        }
        #[derive(Deserialize)]
        struct Entry {
            path: String,
            mode: String,
            #[serde(rename = "type")]
            kind: String,
            sha: String,
        }

        let mut tree_sha = self.git_commit(project, commit)?.tree()?;
        let mut components = WORKFLOW_PATH.split('/').peekable();
        while let Some(component) = components.next() {
            let tree: Tree = self.json(project, &format!("/git/trees/{}", tree_sha.as_str()))?;
            if !tree_sha.matches(&tree.sha) {
                return Err(ReadIssue::IdentityMismatch);
            }
            if tree.truncated {
                return Err(ReadIssue::InvalidResponse);
            }
            let is_file = components.peek().is_none();
            let mut candidates = tree.tree.iter().filter(|entry| {
                entry.path.eq_ignore_ascii_case(component)
                    || (is_file && entry.path.eq_ignore_ascii_case("gh-offload.yaml"))
            });
            let Some(entry) = candidates.next() else {
                return Ok(WorkflowFile::Missing);
            };
            if entry.path != component || candidates.next().is_some() {
                return Ok(WorkflowFile::Conflict);
            }
            match (is_file, entry.kind.as_str(), entry.mode.as_str()) {
                (false, "tree", "040000") => tree_sha = sha(&entry.sha)?,
                (true, "blob", "100644") => return Ok(WorkflowFile::Blob(sha(&entry.sha)?)),
                _ => return Ok(WorkflowFile::Conflict),
            }
        }
        unreachable!("workflow path has components")
    }

    pub(crate) fn blob(
        &mut self,
        project: &Project,
        blob: &CommitSha,
    ) -> Result<Vec<u8>, ReadIssue> {
        (self.get)(
            &format!(
                "/repos/{}/git/blobs/{}",
                project.metadata.name,
                blob.as_str()
            ),
            RAW,
        )
    }

    pub(crate) fn setup_pull(
        &mut self,
        project: &Project,
        base: &CommitSha,
    ) -> Result<Option<Pull>, ReadIssue> {
        #[derive(Deserialize)]
        struct Response {
            number: u64,
            state: String,
            head: Side,
            base: Side,
        }
        #[derive(Deserialize)]
        struct Side {
            #[serde(rename = "ref")]
            branch: String,
            sha: String,
            repo: RepoIdentity,
        }
        #[derive(Deserialize)]
        struct RepoIdentity {
            id: u64,
            full_name: String,
        }

        let (owner, _) = project
            .metadata
            .name
            .split_once('/')
            .ok_or(ReadIssue::InvalidResponse)?;
        let head = SETUP_BRANCH.replace('/', "%2F");
        let matches: Vec<Response> = self.json(
            project,
            &format!("/pulls?state=open&head={owner}%3A{head}&per_page=2"),
        )?;
        let pull = match matches.as_slice() {
            [] => return Ok(None),
            [pull] => pull,
            _ => return Err(ReadIssue::InvalidResponse),
        };
        let same_repo = |side: &Side| {
            GitHubId::new(side.repo.id) == Some(project.metadata.id)
                && side.repo.full_name == project.metadata.name
        };
        if pull.state != "open"
            || pull.head.branch != SETUP_BRANCH
            || pull.base.branch != project.metadata.default_branch
            || !same_repo(&pull.head)
            || !same_repo(&pull.base)
        {
            return Err(ReadIssue::IdentityMismatch);
        }
        if !base.matches(&pull.base.sha) {
            return Err(ReadIssue::Changed);
        }
        Ok(Some(Pull {
            number: GitHubId::new(pull.number).ok_or(ReadIssue::InvalidResponse)?,
            head: sha(&pull.head.sha)?,
        }))
    }

    pub(crate) fn setup_pull_blob(
        &mut self,
        project: &Project,
        base: &CommitSha,
        pull: &Pull,
    ) -> Result<Option<CommitSha>, ReadIssue> {
        self.addition_blob(project, base, &pull.head)
    }

    fn addition_blob(
        &mut self,
        project: &Project,
        base: &CommitSha,
        head: &CommitSha,
    ) -> Result<Option<CommitSha>, ReadIssue> {
        #[derive(Deserialize)]
        struct Comparison {
            status: String,
            base_commit: ComparedCommit,
            merge_base_commit: ComparedCommit,
            files: Vec<ChangedFile>,
        }
        #[derive(Deserialize)]
        struct ComparedCommit {
            sha: String,
        }
        let comparison: Comparison = self.json(
            project,
            &format!("/compare/{}...{}?per_page=1", base.as_str(), head.as_str()),
        )?;
        if !base.matches(&comparison.base_commit.sha) {
            return Err(ReadIssue::IdentityMismatch);
        }
        if comparison.status != "ahead" || !base.matches(&comparison.merge_base_commit.sha) {
            return Ok(None);
        }
        let Some(listed_blob) = added_workflow(&comparison.files)? else {
            return Ok(None);
        };
        match self.workflow_file(project, head)? {
            WorkflowFile::Blob(blob) if blob == listed_blob => Ok(Some(blob)),
            _ => Ok(None),
        }
    }

    fn json<T: for<'de> Deserialize<'de>>(
        &mut self,
        project: &Project,
        suffix: &str,
    ) -> Result<T, ReadIssue> {
        decode(&(self.get)(
            &format!("/repos/{}{suffix}", project.metadata.name),
            JSON,
        )?)
    }
}

#[derive(Deserialize)]
struct ChangedFile {
    filename: String,
    status: String,
    sha: String,
}

fn added_workflow(files: &[ChangedFile]) -> Result<Option<CommitSha>, ReadIssue> {
    match files {
        [file] if file.filename == WORKFLOW_PATH && file.status == "added" => {
            sha(&file.sha).map(Some)
        }
        _ => Ok(None),
    }
}

fn sha(value: &str) -> Result<CommitSha, ReadIssue> {
    CommitSha::parse(value).ok_or(ReadIssue::InvalidResponse)
}
