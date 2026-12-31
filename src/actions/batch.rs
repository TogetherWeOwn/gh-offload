//! Independent public checks. The manifest is the queue, the request journal
//! is authoritative for submissions, and only a terminal attempt frees a slot.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::collect::Collection;
use super::public_run::{self, Command};
use super::{Record as Claim, workflow};
use crate::github::ReadIssue;
use crate::journal::{Id, Journal};
use crate::output::{self, BatchResult, Error, Format, Outcome, Record};
use crate::request::{Argv, CommitSha, ReadMode, Repository};
use crate::result::deserialize_object;
use crate::wait::{self, Clock, Interrupt, Timing};
use crate::{cli, status};

pub(crate) const MAX_TASKS: usize = 500;
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
// Leave room in the 8192-byte workflow request for even the longest workflow
// ref, decimal identifiers, timestamps and other non-argv fields.
const MAX_ARGV_JSON: usize = 7 * 1024;

pub(crate) struct Request {
    pub(crate) manifest: PathBuf,
    pub(crate) ceiling: usize,
    pub(crate) headroom: usize,
    pub(crate) timeout: Duration,
    pub(crate) dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u8,
    tasks: Vec<Entry>,
}

// Serde also accepts positional arrays for structs. Require JSON objects.
#[derive(Deserialize)]
#[serde(transparent)]
struct Entry(#[serde(deserialize_with = "deserialize_object")] Spec);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    request_id: String,
    repo: String,
    sha: String,
    argv: Vec<String>,
}

fn read_manifest(path: &Path) -> Result<Vec<Task>, Error> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| Error::InvalidBatchManifest)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(Error::InvalidBatchManifest);
    }
    let mut json = serde_json::Deserializer::from_slice(&bytes);
    let manifest: Manifest =
        deserialize_object(&mut json).map_err(|_| Error::InvalidBatchManifest)?;
    json.end().map_err(|_| Error::InvalidBatchManifest)?;
    if manifest.schema_version != 1 || !(1..=MAX_TASKS).contains(&manifest.tasks.len()) {
        return Err(Error::InvalidBatchManifest);
    }
    let mut ids = HashSet::new();
    manifest
        .tasks
        .into_iter()
        .map(|Entry(spec)| {
            let id = cli::parse_id(&spec.request_id)?;
            if !ids.insert(id.to_string()) {
                return Err(Error::InvalidBatchManifest);
            }
            let repo = Repository::parse(&spec.repo).map_err(|_| Error::SourceDecisionRequired)?;
            let sha = CommitSha::parse(&spec.sha).ok_or(Error::FullCommitRequired)?;
            if !workflow::valid_argv(&spec.argv)
                || serde_json::to_vec(&spec.argv)
                    .map_err(|_| Error::InvalidPublicCommand)?
                    .len()
                    > MAX_ARGV_JSON
            {
                return Err(Error::InvalidPublicCommand);
            }
            let argv = Argv::new(spec.argv.into_iter().map(Into::into).collect())
                .ok_or(Error::CommandRequired)?;
            Ok(Task {
                id,
                command: Command::new(repo, sha, argv, None, false)?,
                state: State::Pending,
                result: BatchResult::default(),
            })
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Pending,
    Ready,
    Recovering,
    Bound,
    Queued,
    Running,
    Completed,
    Refused,
    Unresolved,
}

struct Task {
    id: Id,
    command: Command,
    state: State,
    result: BatchResult,
}

impl Task {
    fn load(&self) -> Result<(Journal, Claim), Error> {
        let (journal, claim) = status::load(self.id)?;
        self.command.verify_claim(&claim)?;
        Ok((journal, claim))
    }

    fn inspect(&mut self) -> Result<(), Error> {
        let (journal, claim) = match self.load() {
            Err(Error::SubmissionMissing) => return Ok(()),
            other => other?,
        };
        match status::saved_binding(&journal, &claim) {
            Ok(binding) => self.update(status::bound(self.id, &claim, binding)),
            Err(Error::RefreshNeedsBinding) => self.state = State::Recovering,
            Err(error) => return Err(error),
        }
        Ok(())
    }

    fn update(&mut self, record: Record) {
        self.result = record.into_batch_result();
        self.state = match self.result.outcome {
            Some(Outcome::Bound) => match self.result.provider_status.as_deref() {
                Some("in_progress") => State::Running,
                Some(_) => State::Queued,
                None => State::Bound,
            },
            Some(Outcome::Refused) => State::Refused,
            Some(Outcome::Cancelled | Outcome::TimedOut) => State::Completed,
            // wait only attempts collection after verifying terminal evidence.
            _ if self.result.collection.is_some() => State::Completed,
            _ => State::Unresolved,
        };
    }

    fn active(&self) -> bool {
        matches!(self.state, State::Bound | State::Queued | State::Running)
    }
}

pub(crate) fn run(
    request: Request,
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
) -> io::Result<u8> {
    let Some(clock) = Interrupt::install() else {
        return failure(Record::error(Error::WaitSignalUnavailable), format, stdout);
    };
    run_with_clock(request, format, stdout, progress, &clock)
}

pub(super) fn run_with_clock(
    request: Request,
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
    clock: &impl Clock,
) -> io::Result<u8> {
    let mut tasks = match read_manifest(&request.manifest) {
        Ok(tasks) => tasks,
        Err(error) => return failure(Record::error(error), format, stdout),
    };
    let timing = Timing::new(clock, request.timeout);
    // Inspect even the tail of a reordered manifest before considering any
    // writes. A previous invocation may already have filled every slot.
    for task in &mut tasks {
        if let Err(error) = task.inspect() {
            task.update(Record::status_error(task.id, None, error, None));
        }
    }
    let limit = request.ceiling - request.headroom;
    if !tasks.iter().any(|t| t.state == State::Unresolved) {
        if request.dry_run {
            if !tasks.iter().any(|t| t.state == State::Recovering) {
                let free = limit.saturating_sub(tasks.iter().filter(|t| t.active()).count());
                for task in tasks
                    .iter_mut()
                    .filter(|t| t.state == State::Pending)
                    .take(free)
                {
                    task.state = State::Ready;
                }
            }
        } else {
            schedule(&mut tasks, limit, &timing, progress)?;
        }
    }
    let stopped = timing.remaining().err().or_else(|| {
        tasks
            .iter()
            .any(|task| task.result.rate_limited())
            .then_some(ReadIssue::RateLimited)
    });
    report(&request, &tasks, stopped, format, stdout)
}

fn failure(record: Record, format: Format, stdout: &mut impl Write) -> io::Result<u8> {
    output::write(stdout, format, &record)?;
    Ok(record.code())
}

fn schedule(
    tasks: &mut [Task],
    limit: usize,
    timing: &Timing<'_, impl Clock>,
    progress: &mut impl Write,
) -> io::Result<()> {
    let mut held = false;
    for task in tasks.iter_mut().filter(|t| t.state == State::Recovering) {
        if timing.remaining().is_err() {
            return Ok(());
        }
        let record = match task.load() {
            Ok((journal, claim)) => {
                status::resolve(task.id, ReadMode::Online, &journal, &claim, None)
            }
            Err(error) => Record::status_error(task.id, None, error, None),
        };
        task.update(record);
        if task.result.rate_limited() {
            return Ok(());
        }
        held |= !task.active();
    }

    let mut pause_before_poll = false;
    loop {
        let free = limit.saturating_sub(tasks.iter().filter(|t| t.active()).count());
        let mut available = if held { 0 } else { free };
        for task in tasks.iter_mut().filter(|t| t.state == State::Pending) {
            if available == 0 {
                break;
            }
            if timing.remaining().is_err() {
                return Ok(());
            }
            writeln!(progress, "Submission request req_{}", task.id)?;
            progress.flush()?;
            let record = public_run::dispatch_with_budget(
                task.id,
                &task.command,
                ReadMode::Online,
                || timing.remaining().map(Some),
                |journal, claim| status::resolve(task.id, ReadMode::Online, journal, claim, None),
            );
            task.update(record);
            if task.result.rate_limited() {
                return Ok(());
            }
            if task.state == State::Unresolved {
                held = true;
                break;
            }
            if task.active() {
                available -= 1;
            }
        }

        // Fill released slots promptly, but don't repeatedly poll a slow
        // run just because its neighbours finish quickly.
        if pause_before_poll && timing.pause().is_err() {
            return Ok(());
        }
        for task in tasks.iter_mut().filter(|t| t.active()) {
            if timing.remaining().is_err() {
                return Ok(());
            }
            let record = wait::poll(task.id, timing, task.state == State::Bound, || task.load())?;
            task.update(record);
            if task.result.rate_limited() {
                return Ok(());
            }
            held |= task.state == State::Unresolved;
        }
        pause_before_poll = tasks.iter().any(Task::active);
        if !pause_before_poll && (held || !tasks.iter().any(|t| t.state == State::Pending)) {
            return Ok(());
        }
    }
}

fn report(
    request: &Request,
    tasks: &[Task],
    stopped: Option<ReadIssue>,
    format: Format,
    stdout: &mut impl Write,
) -> io::Result<u8> {
    let count = |state| tasks.iter().filter(|task| task.state == state).count();
    let (outcome, code) = if stopped == Some(ReadIssue::WaitInterrupted) {
        ("interrupted", 130)
    } else if stopped.is_some() {
        ("detached", 3)
    } else if count(State::Unresolved) + count(State::Recovering) > 0 {
        ("unresolved", 3)
    } else if count(State::Refused) > 0 {
        ("refused", 2)
    } else if request.dry_run {
        ("previewed", 0)
    } else if tasks
        .iter()
        .any(|t| !matches!(t.result.collection, Some(Collection::Verified)))
    {
        ("incomplete", 3)
    } else if tasks.iter().any(|t| t.result.exit_code != Some(0)) {
        ("failed", 1)
    } else {
        ("succeeded", 0)
    };
    let limit = request.ceiling - request.headroom;
    if matches!(format, Format::Terminal) {
        writeln!(
            stdout,
            "Public disposable batch {outcome}. {} tasks, {limit} slots, {} reserved.",
            tasks.len(),
            request.headroom
        )?;
        for task in tasks {
            write!(
                stdout,
                "req_{} {} {} {}",
                task.id,
                task.command.repo.as_str(),
                task.command.sha.as_str(),
                json!(task.state).as_str().unwrap_or("unknown")
            )?;
            if let Some(exit) = task.result.exit_code {
                write!(stdout, " exit {exit}")?;
            }
            if let Some(remote) = &task.result.remote {
                write!(stdout, " {}", remote.url)?;
            }
            if let Some(message) = task.result.message() {
                write!(stdout, " {message}")?;
            }
            writeln!(stdout)?;
        }
        if stopped == Some(ReadIssue::RateLimited) {
            writeln!(
                stdout,
                "Wait for GitHub's rate limit to reset before reconnecting."
            )?;
        }
        if code > 1 {
            writeln!(
                stdout,
                "Check each request with gh-offload status REQUEST_ID. Resume with the same manifest and journal."
            )?;
        }
    } else {
        #[derive(Serialize)]
        struct Row<'a> {
            request_id: String,
            repo: &'a Repository,
            sha: &'a CommitSha,
            state: State,
            #[serde(flatten)]
            result: &'a BatchResult,
        }
        let rows: Vec<_> = tasks
            .iter()
            .map(|task| Row {
                request_id: format!("req_{}", task.id),
                repo: &task.command.repo,
                sha: &task.command.sha,
                state: task.state,
                result: &task.result,
            })
            .collect();
        let mut report = json!({
            "schema_version": 1, "backend": "actions", "phase": "batch",
            "outcome": outcome, "dry_run": request.dry_run, "public": true, "disposable": true,
            "ceiling": request.ceiling, "headroom": request.headroom, "capacity": limit,
            "timeout_seconds": request.timeout.as_secs(), "stop_reason": stopped,
            "counts": {
                "total": tasks.len(), "pending": count(State::Pending), "ready": count(State::Ready),
                "admitted": tasks.iter().filter(|t| t.result.remote.is_some()).count(),
                "bound": count(State::Bound), "queued": count(State::Queued), "running": count(State::Running),
                "completed": count(State::Completed), "refused": count(State::Refused),
                "unresolved": count(State::Unresolved) + count(State::Recovering)
            },
            "tasks": rows
        });
        if matches!(format, Format::Jsonl) {
            report["sequence"] = json!(1);
            report["event"] = json!("result");
        }
        writeln!(stdout, "{report}")?;
    }
    Ok(code)
}
