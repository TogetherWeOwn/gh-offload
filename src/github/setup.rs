use serde::Deserialize;

use super::transport::{Credential, Http};
use super::{
    Endpoint, InvalidCredential, ReadIssue, RepositoryMetadata, Workflow, decode, parse_repository,
    parse_user, parse_workflow,
};
use crate::actions::WORKFLOW_PATH;
use crate::request::{CommitSha, GitHubId, Repository};

pub(crate) const SETUP_BRANCH: &str = "gh-offload/setup";
const JSON: &str = "application/vnd.github+json";
const RAW: &str = "application/vnd.github.raw+json";
type Get<'a> = dyn FnMut(&str, &str) -> Result<Vec<u8>, ReadIssue> + 'a;

pub(crate) struct Client<'a> {
    get: &'a mut Get<'a>,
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

pub(crate) fn online<T>(inspect: impl FnOnce(Client<'_>) -> T) -> Result<T, InvalidCredential> {
    let http = Http::new(Credential::from_environment()?);
    let mut get = |path: &str, media: &str| http.get_path(path, media);
    Ok(inspect(Client::new(http.has_credential(), &mut get)))
}

impl<'a> Client<'a> {
    pub(crate) fn new(authenticated: bool, get: &'a mut Get<'a>) -> Self {
        Self { get, authenticated }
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

    pub(crate) fn workflow(&mut self, project: &Project) -> Result<Workflow, ReadIssue> {
        let path = format!(
            "/repos/{}/actions/workflows/gh-offload.yml",
            project.metadata.name
        );
        parse_workflow(&(self.get)(&path, JSON)?)
    }

    pub(crate) fn default_head(&mut self, project: &Project) -> Result<CommitSha, ReadIssue> {
        #[derive(Deserialize)]
        struct Reference {
            #[serde(rename = "ref")]
            name: String,
            object: RefObject,
        }
        #[derive(Deserialize)]
        struct RefObject {
            #[serde(rename = "type")]
            kind: String,
            sha: String,
        }

        let branch = &project.metadata.default_branch;
        let reference: Reference = self.json(project, &format!("/git/ref/heads/{branch}"))?;
        if reference.name != format!("refs/heads/{branch}") || reference.object.kind != "commit" {
            return Err(ReadIssue::IdentityMismatch);
        }
        sha(&reference.object.sha)
    }

    pub(crate) fn workflow_file(
        &mut self,
        project: &Project,
        commit: &CommitSha,
    ) -> Result<WorkflowFile, ReadIssue> {
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
            tree: Object,
        }
        #[derive(Deserialize)]
        struct Object {
            sha: String,
        }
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

        let object: Commit = self.json(project, &format!("/git/commits/{}", commit.as_str()))?;
        if !commit.matches(&object.sha) {
            return Err(ReadIssue::IdentityMismatch);
        }
        let mut tree_sha = sha(&object.tree.sha)?;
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
        #[derive(Deserialize)]
        struct ChangedFile {
            filename: String,
            status: String,
            sha: String,
        }

        let comparison: Comparison = self.json(
            project,
            &format!(
                "/compare/{}...{}?per_page=1",
                base.as_str(),
                pull.head.as_str()
            ),
        )?;
        if !base.matches(&comparison.base_commit.sha) {
            return Err(ReadIssue::IdentityMismatch);
        }
        if comparison.status != "ahead" || !base.matches(&comparison.merge_base_commit.sha) {
            return Ok(None);
        }
        let [file] = comparison.files.as_slice() else {
            return Ok(None);
        };
        if file.filename != WORKFLOW_PATH || file.status != "added" {
            return Ok(None);
        }
        let listed_blob = sha(&file.sha)?;
        match self.workflow_file(project, &pull.head)? {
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

fn sha(value: &str) -> Result<CommitSha, ReadIssue> {
    CommitSha::parse(value).ok_or(ReadIssue::InvalidResponse)
}
