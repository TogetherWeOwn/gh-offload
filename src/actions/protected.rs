use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::artifacts::sha256_hex;
use super::public_run::open_journal;
use crate::journal::{self, ClaimStatus, Id, Journal};
use crate::output::{Error, Format};

mod client;
mod input;
mod observation;

use client::{Client, Remote};
use input::Task;

type Result<T> = std::result::Result<T, &'static str>;
const LOCAL: &str = "private_journal_unavailable";
const INVALID: &str = "invalid_private_request";
const UNCONFIRMED: &str = "dispatch_unconfirmed_input_sealed";
const BAD_BINDING: &str = "private_identity_mismatch";

pub(crate) enum Command {
    Preview,
    Submit(Id, String),
    Status(Id),
    Bind(Id),
    Events(Id, u64),
    Recover(Id, PathBuf),
    Checkpoint(Id, PathBuf),
}

fn identifier(value: &str) -> Option<Id> {
    let id = value.parse::<Id>().ok()?;
    (id.to_string() == value).then_some(id)
}

pub(crate) fn parse(args: &[OsString]) -> std::result::Result<Command, Error> {
    let invalid = Error::InvalidOption;
    let words = args
        .iter()
        .map(|arg| arg.to_str().ok_or(invalid))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let id = |text: &str| {
        text.strip_prefix("req_")
            .and_then(identifier)
            .ok_or(invalid)
    };
    Ok(match words.as_slice() {
        ["preview"] => Command::Preview,
        ["submit", "--approve", token] => {
            let (nonce, digest) = token.split_once('.').ok_or(invalid)?;
            Command::Submit(identifier(nonce).ok_or(invalid)?, digest.to_string())
        }
        ["status", key] => Command::Status(id(key)?),
        ["bind", key] => Command::Bind(id(key)?),
        ["events", key] => Command::Events(id(key)?, 0),
        ["events", key, "--after", after] => {
            Command::Events(id(key)?, after.parse().map_err(|_| invalid)?)
        }
        ["checkpoint", key, "--output", dir] if !dir.is_empty() => {
            Command::Checkpoint(id(key)?, PathBuf::from(dir))
        }
        ["recover", key, "--output", dir] if !dir.is_empty() => {
            Command::Recover(id(key)?, PathBuf::from(dir))
        }
        _ => return Err(invalid),
    })
}

pub(crate) fn run(
    command: Command,
    stdin: impl Read,
    out: &mut impl Write,
    progress: &mut impl Write,
    format: Format,
) -> io::Result<u8> {
    let mut record = json!({
        "schema_version": 1, "backend": "actions", "phase": "private",
        "request_id": null, "repo_id": null, "source": null, "snapshot_digest": null,
        "exit_code": null, "remote": null, "error": null, "outputs": [], "next_action": null
    });
    if matches!(format, Format::Jsonl) {
        record["event"] = json!("result");
        record["sequence"] = json!(1);
    }
    let code = match perform(command, stdin, progress, &mut record) {
        Ok(status) => {
            record["outcome"] = json!(status);
            match status {
                "partial_recovery" | "process_failed" => 3,
                _ => record["exit_code"].as_u64().unwrap_or(0) as u8,
            }
        }
        Err(reason) => {
            let refused = matches!(
                reason,
                INVALID
                    | "approval_mismatch"
                    | "storage_configuration"
                    | "private_preflight"
                    | "invalid_local_input"
            );
            record["outcome"] = json!(if refused { "refused" } else { "unknown" });
            record["error"] = json!({"code":reason});
            if refused { 2 } else { 3 }
        }
    };
    writeln!(out, "{record}")?;
    Ok(code)
}

fn perform(
    command: Command,
    stdin: impl Read,
    progress: &mut impl Write,
    record: &mut Value,
) -> Result<&'static str> {
    let origin = client::origin()?;
    if matches!(command, Command::Preview) {
        let task = Task::read(stdin)?;
        let id = Id::generate().map_err(|_| LOCAL)?;
        record["plan"] = json!({
            "repo": task.repo, "sha": task.sha, "storage": origin,
            "files": task.files.len(), "outputs": task.outputs.len(),
            "restore_tracked_changes": task.restore_patch.is_some(),
            "timeout_seconds": task.timeout_seconds, "billing": "unknown",
            "approval": format!("{id}.{}", task.approval(id, &origin)?)
        });
        return Ok("previewed");
    }
    let id = match &command {
        Command::Preview => unreachable!(),
        Command::Submit(id, _)
        | Command::Status(id)
        | Command::Bind(id)
        | Command::Events(id, _)
        | Command::Checkpoint(id, _)
        | Command::Recover(id, _) => *id,
    };
    record["request_id"] = json!(format!("req_{id}"));
    let task = if let Command::Submit(_, ref approval) = command {
        let task = Task::read(stdin)?;
        if task.approval(id, &origin)? != *approval {
            return Err("approval_mismatch");
        }
        Some((task, approval))
    } else {
        None
    };
    let journal = open_journal(&journal::request_path().map_err(|_| LOCAL)?).map_err(|_| LOCAL)?;
    let remote = Client::new(&origin)?;
    if let Some((task, approval)) = task {
        writeln!(progress, "Private request req_{id}")
            .and_then(|_| progress.flush())
            .map_err(|_| LOCAL)?;
        return submit(&journal, id, &remote, &task, approval, record);
    }
    let saved = Saved::load(&journal, id, &origin)?;
    let run = saved.run(&journal, id)?;
    record["remote"] = json!({"run_id":run.to_string(),"attempt":1});
    if matches!(command, Command::Bind(_)) {
        saved.bind(&remote, run)?;
        return Ok("bound");
    }
    let status = remote.get(&saved.worker)?;
    saved.verify(&status, run)?;
    let state = observation::bound_state(&status)?;
    record["state"] = json!(state);
    match command {
        Command::Status(_) if matches!(state, "bound" | "running") => {
            observation::status(&saved, run, record, || remote.get(&saved.worker))
        }
        Command::Events(_, after) => {
            record["page"] = remote.get(&format!("{}/events?after={after}", saved.worker))?;
            Ok("events_read")
        }
        Command::Checkpoint(_, output) => {
            let names: Vec<String> =
                serde_json::from_value(status["outputs"].clone()).map_err(|_| BAD_BINDING)?;
            let point = super::fetch::protected::checkpoint(
                &saved.worker,
                saved.repository()?,
                &saved.identity.workflow_sha,
                &saved.selected,
                &output,
                &names,
                |name, limit| {
                    remote
                        .file(&format!("{}/outputs/{name}", saved.worker), limit)
                        .ok()
                },
            )
            .map_err(|_| "no_verified_checkpoint")?;
            record["checkpoint"] = json!(point);
            record["outputs"] = json!([output]);
            record["next_action"] = json!(
                "Inspect the checkpoint. Later edits may be missing. Use private recover for the final command result."
            );
            Ok("checkpoint_saved")
        }
        Command::Recover(_, output) => {
            let code = status["exit_code"]
                .as_u64()
                .and_then(|n| u8::try_from(n).ok())
                .ok_or("no_completed_result")?;
            if !matches!((state, code), ("succeeded", 0) | ("failed", 1..=255)) {
                return Err("no_completed_result");
            }
            use super::fetch::protected::{self, Process};
            let recovery = protected::recover(
                &saved.worker,
                saved.repository()?,
                &saved.identity.workflow_sha,
                code,
                &saved.selected,
                &output,
                |name, limit| {
                    remote
                        .file(&format!("{}/outputs/{name}", saved.worker), limit)
                        .ok()
                },
            )
            .map_err(|_| "private_recovery_failed")?;
            record["process"] = json!(recovery.process);
            record["outputs"] = json!([output]);
            if let Process::Exited(exit) = recovery.process {
                record["exit_code"] = json!(exit);
            }
            if recovery.partial {
                Ok("partial_recovery")
            } else if matches!(recovery.process, Process::Exited(_)) {
                Ok("command_exited")
            } else {
                Ok("process_failed")
            }
        }
        _ => Ok("observed"),
    }
}

#[derive(Serialize, Deserialize, PartialEq, Debug)]
struct Identity {
    repository_id: String,
    workflow_ref: String,
    workflow_sha: String,
    actor_id: String,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    worker: String,
    storage: String,
    identity: Identity,
    selected: Vec<String>,
}

impl Saved {
    fn repository(&self) -> Result<&str> {
        self.identity
            .workflow_ref
            .split_once("/.github/workflows/")
            .map(|(repo, _)| repo)
            .ok_or(BAD_BINDING)
    }

    fn load(journal: &Journal, id: Id, origin: &str) -> Result<Self> {
        let bytes = journal
            .read(&format!("{id}.private"))
            .map_err(|_| LOCAL)?
            .ok_or("private_request_not_found")?;
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| LOCAL)?;
        if saved.storage != origin || identifier(&saved.worker).is_none() {
            return Err(BAD_BINDING);
        }
        Ok(saved)
    }
    fn run(&self, journal: &Journal, id: Id) -> Result<u64> {
        let bytes = journal
            .read(&format!("{id}.private-run"))
            .map_err(|_| LOCAL)?
            .ok_or(UNCONFIRMED)?;
        serde_json::from_slice::<u64>(&bytes)
            .ok()
            .filter(|n| *n > 0)
            .ok_or(LOCAL)
    }
    fn verify(&self, status: &Value, run: u64) -> Result<()> {
        let bound = &status["bound"];
        if bound["run_id"].as_str() != Some(run.to_string().as_str())
            || bound["run_attempt"] != "1"
            || serde_json::from_value::<Identity>(bound.clone())
                .ok()
                .as_ref()
                != Some(&self.identity)
        {
            return Err(BAD_BINDING);
        }
        Ok(())
    }
    fn bind(&self, remote: &impl Remote, run: u64) -> Result<()> {
        let binding = remote.post(
            &format!("{}/bind", self.worker),
            &json!({"run_id":run.to_string(),"run_attempt":"1"}),
        )?;
        self.verify(&binding, run)
    }
}

fn submit(
    journal: &Journal,
    id: Id,
    remote: &impl Remote,
    task: &Task,
    approval: &str,
    record: &mut Value,
) -> Result<&'static str> {
    let key = format!("{id}.private-claim");
    if let Some(value) = journal.read(&key).map_err(|_| LOCAL)? {
        return Err(if value == approval.as_bytes() {
            "private_request_already_claimed"
        } else {
            BAD_BINDING
        });
    }
    let identity = remote.preflight(task)?;
    if journal
        .publish(&key, approval.as_bytes())
        .map_err(|_| LOCAL)?
        != ClaimStatus::Acquired
    {
        return Err("private_request_already_claimed");
    }
    let mut body = serde_json::to_value(&identity).map_err(|_| INVALID)?;
    body["input"] = serde_json::to_value(task).map_err(|_| INVALID)?;
    let created = remote.post("", &body)?;
    let worker = created["request_id"]
        .as_str()
        .and_then(identifier)
        .ok_or(BAD_BINDING)?
        .to_string();
    let saved = Saved {
        identity,
        storage: remote.origin().to_owned(),
        selected: super::fetch::protected::selection(&task.outputs),
        worker,
    };
    let bytes = serde_json::to_vec(&saved).map_err(|_| LOCAL)?;
    if journal
        .publish(&format!("{id}.private"), &bytes)
        .map_err(|_| LOCAL)?
        != ClaimStatus::Acquired
    {
        return Err(LOCAL);
    }
    let run = remote.dispatch(task, &saved)?;
    if journal
        .publish(&format!("{id}.private-run"), run.to_string().as_bytes())
        .map_err(|_| LOCAL)?
        != ClaimStatus::Acquired
    {
        return Err(LOCAL);
    }
    record["remote"] = json!({"run_id":run.to_string(),"attempt":1});
    saved.bind(remote, run)?;
    Ok("bound")
}

#[cfg(test)]
mod tests;
