use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ChangedFile, Client, Project, SETUP_BRANCH, added_workflow, sha};
use crate::actions::WORKFLOW_PATH;
use crate::github::{PostResponse, ReadIssue, decode};
use crate::request::{CommitSha, GitHubId};

pub(super) type Post<'a> = dyn FnMut(&str, Value) -> Result<PostResponse, ReadIssue> + 'a;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub(crate) enum PostIssue {
    TransportDisabled,
    Response {
        status: u16,
        #[serde(skip_serializing_if = "Option::is_none")]
        issue: Option<ReadIssue>,
    },
    Unverified {
        issue: ReadIssue,
    },
}

#[derive(Deserialize)]
struct Object {
    sha: String,
}

#[derive(Deserialize)]
pub(super) struct Reference {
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

impl Reference {
    pub(super) fn commit(&self, branch: &str) -> Result<CommitSha, ReadIssue> {
        if self.name != format!("refs/heads/{branch}") || self.object.kind != "commit" {
            return Err(ReadIssue::IdentityMismatch);
        }
        sha(&self.object.sha)
    }
}

#[derive(Deserialize)]
pub(crate) struct GitCommit {
    sha: String,
    tree: Object,
    parents: Option<Vec<Object>>,
}

impl GitCommit {
    pub(crate) fn tree(&self) -> Result<CommitSha, ReadIssue> {
        sha(&self.tree.sha)
    }

    pub(crate) fn is_child_of(&self, base: &CommitSha) -> bool {
        matches!(self.parents.as_deref(), Some([parent]) if base.matches(&parent.sha))
    }
}

#[derive(Deserialize)]
pub(crate) struct ProposalPull {
    pub(crate) number: u64,
    pub(crate) state: String,
    draft: bool,
    body: String,
    user: PullActor,
    head: Side,
    base: Side,
}

#[derive(Deserialize)]
struct PullActor {
    id: u64,
}

#[derive(Deserialize)]
struct Side {
    #[serde(rename = "ref")]
    branch: String,
    sha: String,
    repo: PullRepo,
}

#[derive(Deserialize)]
struct PullRepo {
    id: u64,
    full_name: String,
}

impl ProposalPull {
    pub(crate) fn matches(
        &self,
        project: &Project,
        base: &CommitSha,
        head: &CommitSha,
        actor: GitHubId,
        body: &str,
    ) -> bool {
        let repo = &project.metadata;
        let same_repo = |side: &Side| {
            GitHubId::new(side.repo.id) == Some(repo.id) && side.repo.full_name == repo.name
        };
        self.number != 0
            && matches!(self.state.as_str(), "open" | "closed")
            && self.draft
            && self.user.id == actor.nonzero().get()
            && self.body == body
            && self.head.branch == SETUP_BRANCH
            && self.base.branch == repo.default_branch
            && same_repo(&self.head)
            && same_repo(&self.base)
            && base.matches(&self.base.sha)
            && head.matches(&self.head.sha)
    }
}

impl<'a> Client<'a> {
    #[cfg(unix)]
    pub(crate) fn with_post(mut self, post: &'a mut Post<'a>) -> Self {
        self.post = Some(post);
        self
    }

    pub(crate) fn can_post(&self) -> bool {
        self.post.is_some()
    }

    pub(crate) fn git_commit(
        &mut self,
        project: &Project,
        commit: &CommitSha,
    ) -> Result<GitCommit, ReadIssue> {
        let object: GitCommit = self.json(project, &format!("/git/commits/{}", commit.as_str()))?;
        if !commit.matches(&object.sha) {
            return Err(ReadIssue::IdentityMismatch);
        }
        Ok(object)
    }

    pub(crate) fn root_tree(
        &mut self,
        project: &Project,
        commit: &CommitSha,
    ) -> Result<CommitSha, ReadIssue> {
        self.git_commit(project, commit)?.tree()
    }

    pub(crate) fn setup_head(&mut self, project: &Project) -> Result<Option<CommitSha>, ReadIssue> {
        let refs: Vec<Reference> =
            self.json(project, &format!("/git/matching-refs/heads/{SETUP_BRANCH}"))?;
        match refs.as_slice() {
            [] => Ok(None),
            [reference] => reference.commit(SETUP_BRANCH).map(Some),
            _ => Err(ReadIssue::IdentityMismatch),
        }
    }

    pub(crate) fn proposal_pulls<T: for<'de> Deserialize<'de>>(
        &mut self,
        project: &Project,
    ) -> Result<Vec<T>, ReadIssue> {
        let (owner, _) = project
            .metadata
            .name
            .split_once('/')
            .ok_or(ReadIssue::InvalidResponse)?;
        self.json(
            project,
            &format!(
                "/pulls?state=all&head={owner}%3A{}&per_page=2",
                SETUP_BRANCH.replace('/', "%2F")
            ),
        )
    }

    pub(crate) fn proposal_pull(
        &mut self,
        project: &Project,
        number: u64,
    ) -> Result<ProposalPull, ReadIssue> {
        self.json(project, &format!("/pulls/{number}"))
    }

    pub(crate) fn proposal_blob(
        &mut self,
        project: &Project,
        base: &CommitSha,
        head: &CommitSha,
    ) -> Result<Option<CommitSha>, ReadIssue> {
        if !self.git_commit(project, head)?.is_child_of(base) {
            return Ok(None);
        }
        self.addition_blob(project, base, head)
    }

    pub(crate) fn pull_blob(
        &mut self,
        project: &Project,
        number: u64,
    ) -> Result<Option<CommitSha>, ReadIssue> {
        let files: Vec<ChangedFile> =
            self.json(project, &format!("/pulls/{number}/files?per_page=2"))?;
        added_workflow(&files)
    }

    pub(crate) fn create_tree(
        &mut self,
        project: &Project,
        base_tree: &CommitSha,
        contents: &str,
    ) -> Result<CommitSha, PostIssue> {
        let tree: Object = self.post_json(project, "/git/trees", json!({
            "base_tree": base_tree,
            "tree": [{"path": WORKFLOW_PATH, "mode": "100644", "type": "blob", "content": contents}]
        }))?;
        sha(&tree.sha).map_err(unverified)
    }

    pub(crate) fn create_commit(
        &mut self,
        project: &Project,
        base: &CommitSha,
        tree: &CommitSha,
        message: &str,
    ) -> Result<CommitSha, PostIssue> {
        let commit: GitCommit = self.post_json(
            project,
            "/git/commits",
            json!({
                "message": message, "tree": tree, "parents": [base]
            }),
        )?;
        if commit.tree().map_err(unverified)? != *tree || !commit.is_child_of(base) {
            return Err(unverified(ReadIssue::IdentityMismatch));
        }
        sha(&commit.sha).map_err(unverified)
    }

    pub(crate) fn create_setup_ref(
        &mut self,
        project: &Project,
        head: &CommitSha,
    ) -> Result<(), PostIssue> {
        let reference: Reference = self.post_json(
            project,
            "/git/refs",
            json!({
                "ref": format!("refs/heads/{SETUP_BRANCH}"), "sha": head
            }),
        )?;
        if reference.commit(SETUP_BRANCH).map_err(unverified)? != *head {
            return Err(unverified(ReadIssue::IdentityMismatch));
        }
        Ok(())
    }

    pub(crate) fn create_setup_pull(
        &mut self,
        project: &Project,
        body: &str,
    ) -> Result<ProposalPull, PostIssue> {
        self.post_json(
            project,
            "/pulls",
            json!({
                "title": "Propose gh-offload setup",
                "body": body,
                "head": SETUP_BRANCH,
                "base": project.metadata.default_branch,
                "draft": true,
                "maintainer_can_modify": false
            }),
        )
    }

    fn post_json<T: for<'de> Deserialize<'de>>(
        &mut self,
        project: &Project,
        suffix: &str,
        body: Value,
    ) -> Result<T, PostIssue> {
        let post = self.post.as_mut().ok_or(PostIssue::TransportDisabled)?;
        let response =
            post(&format!("/repos/{}{suffix}", project.metadata.name), body).map_err(unverified)?;
        if response.status != 201 {
            return Err(PostIssue::Response {
                status: response.status,
                issue: response.issue,
            });
        }
        decode(&response.body).map_err(unverified)
    }
}

fn unverified(issue: ReadIssue) -> PostIssue {
    PostIssue::Unverified { issue }
}
