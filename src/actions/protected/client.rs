use super::super::{dispatch::parse_acknowledgement, workflow::valid_branch};
use super::*;
use crate::github::{setup::Client as GitHub, transport::Http};
use crate::request::{Repository, Visibility};
use std::env;
use std::time::Duration;
use ureq::{Agent, http::HeaderValue};

const CONFIG: &str = "storage_configuration";
const NETWORK: &str = "storage_unavailable";
const CHECK: &str = "private_preflight";
const FILE: &str = "gh-offload-private.yml";
const WORKFLOW: &str = ".github/workflows/gh-offload-private.yml";
const LAUNCHER: &str = "services/launcher/launch.py";

pub(super) fn origin() -> Result<String> {
    checked_origin(&env::var("GH_OFFLOAD_STORAGE_URL").map_err(|_| CONFIG)?)
}
pub(super) fn checked_origin(value: &str) -> Result<String> {
    let value = value.strip_suffix('/').unwrap_or(value);
    let host = value.strip_prefix("https://").ok_or(CONFIG)?;
    if host.len() > 253
        || !host.contains('.')
        || host.split('.').any(|part| {
            part.is_empty()
                || part.len() > 63
                || part.starts_with('-')
                || part.ends_with('-')
                || !part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Err(CONFIG);
    }
    Ok(value.to_owned())
}

pub(super) trait Remote {
    fn origin(&self) -> &str;
    fn preflight(&self, task: &Task) -> Result<Identity>;
    fn post(&self, path: &str, data: &Value) -> Result<Value>;
    fn dispatch(&self, task: &Task, saved: &Saved) -> Result<u64>;
}

pub(super) struct Client {
    origin: String,
    owner: HeaderValue,
    agent: Agent,
}
impl Client {
    pub fn new(origin: &str) -> Result<Self> {
        let token = env::var("GH_OFFLOAD_STORAGE_TOKEN").map_err(|_| CONFIG)?;
        if token.len() < 32 || token.len() > 1024 || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CONFIG);
        }
        let mut owner = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| CONFIG)?;
        owner.set_sensitive(true);
        let agent = Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        Ok(Self {
            origin: origin.to_owned(),
            owner,
            agent,
        })
    }
    fn url(&self, path: &str) -> String {
        let base = format!("{}/v1/requests", self.origin);
        if path.is_empty() {
            base
        } else {
            format!("{base}/{path}")
        }
    }
    pub fn file(&self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let mut response = self
            .agent
            .get(self.url(path))
            .header("Authorization", self.owner.clone())
            .call()
            .map_err(|_| NETWORK)?;
        if response.status() != 200 {
            return Err(NETWORK);
        }
        response
            .body_mut()
            .with_config()
            .limit(limit as u64)
            .read_to_vec()
            .map_err(|_| NETWORK)
    }
    pub fn get(&self, path: &str) -> Result<Value> {
        serde_json::from_slice(&self.file(path, 5 * 1024 * 1024)?).map_err(|_| NETWORK)
    }
}

impl Remote for Client {
    fn origin(&self) -> &str {
        &self.origin
    }
    fn post(&self, path: &str, data: &Value) -> Result<Value> {
        let bytes = serde_json::to_vec(data).map_err(|_| INVALID)?;
        let mut response = self
            .agent
            .post(self.url(path))
            .header("Authorization", self.owner.clone())
            .header("Content-Type", "application/json")
            .send(bytes.as_slice())
            .map_err(|_| NETWORK)?;
        if response.status() != if path.is_empty() { 201 } else { 200 } {
            return Err(NETWORK);
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(16384)
            .read_to_vec()
            .map_err(|_| NETWORK)?;
        serde_json::from_slice(&bytes).map_err(|_| NETWORK)
    }
    fn preflight(&self, task: &Task) -> Result<Identity> {
        let http = Http::authenticated().map_err(|_| CHECK)?;
        let repo = Repository::parse(&task.repo).map_err(|_| INVALID)?;
        let identity = GitHub::read_with(&http, |mut api| {
            let actor = api.actor().map_err(|_| CHECK)?;
            let project = api.project(&repo).map_err(|_| CHECK)?;
            let meta = &project.metadata;
            if meta.name != task.repo
                || meta.fork
                || meta.archived
                || meta.visibility != Visibility::Private
                || project.push != Some(true)
                || !valid_branch(&meta.default_branch)
                || api.default_head(&project).map_err(|_| CHECK)?.as_str() != task.sha
                || !api.actions_enabled(&project).map_err(|_| CHECK)?
            {
                return Err(CHECK);
            }
            Ok(Identity {
                repository_id: meta.id.to_string(),
                actor_id: actor.to_string(),
                workflow_ref: format!(
                    "{}/{WORKFLOW}@refs/heads/{}",
                    meta.name, meta.default_branch
                ),
                workflow_sha: task.sha.clone(),
            })
        })?;
        for (path, expected) in [
            (
                WORKFLOW,
                include_bytes!("../../../templates/protected.yml").as_slice(),
            ),
            (
                LAUNCHER,
                include_bytes!("../../../services/launcher/launch.py").as_slice(),
            ),
        ] {
            let url = format!("/repos/{}/contents/{path}?ref={}", task.repo, task.sha);
            let actual = http
                .get_path_with_budget(&url, "application/vnd.github.raw+json", None)
                .map_err(|_| CHECK)?;
            if actual != expected {
                return Err(CHECK);
            }
        }
        Ok(identity)
    }
    fn dispatch(&self, task: &Task, saved: &Saved) -> Result<u64> {
        let http = Http::authenticated().map_err(|_| CHECK)?;
        let path = format!("/repos/{}/actions/workflows/{FILE}/dispatches", task.repo);
        let body = dispatch_body(saved)?;
        let reply = http.post_json(&path, &body).map_err(|_| UNCONFIRMED)?;
        parse_acknowledgement(&task.repo, reply.status, &reply.body)
            .map(|a| a.run_id.get())
            .ok_or(UNCONFIRMED)
    }
}

pub(super) fn dispatch_body(saved: &Saved) -> Result<Value> {
    let (_, branch) = saved
        .identity
        .workflow_ref
        .rsplit_once("@refs/heads/")
        .ok_or(CHECK)?;
    if !valid_branch(branch) || identifier(&saved.worker).is_none() {
        return Err(CHECK);
    }
    Ok(json!({"ref":branch,"inputs":{"request_id":saved.worker}}))
}
