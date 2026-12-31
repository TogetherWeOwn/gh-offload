use std::io::{self, Read, Write};
use std::num::{NonZeroU32, NonZeroU64};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::artifacts::{ArtifactError, PublicResultBinding, sha256_hex};
use super::fetch::{Failure, codex};
use super::observe::{State, Timeline};
use super::public_run::open_journal;
use super::reconcile::{PAGE_SIZE, RunQuery, SEARCH_CAP};
use crate::github::ReadIssue;
use crate::github::setup::Client;
use crate::github::transport::{Http, artifacts::ArtifactTransport};
use crate::journal::{self, ClaimError, ClaimStatus, Id, Journal};
use crate::output::{Error, Format, Record, RemoteRun, WaitEnd};
use crate::request::{CommitSha, Repository, Visibility};
use crate::status;
use crate::wait::{self, Clock, Interrupt, Timing};

const WORKFLOW: &str = "actions/workflows/codex-agent.yml";
const LOOKUP_ATTEMPTS: usize = 15;
const MAX_INPUT_BYTES: usize = 65_535;

pub(crate) struct Request {
    pub(crate) repo: Repository,
    pub(crate) reference: String,
    pub(crate) model: String,
    pub(crate) fast: bool,
    pub(crate) effort: String,
    pub(crate) minutes: u64,
    pub(crate) prompt: Option<String>,
    pub(crate) detach: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    provider: String,
    repo: String,
    #[serde(rename = "ref")]
    reference: String,
    via: String,
    via_id: NonZeroU64,
    job_id: String,
    prompt_sha256: String,
}

pub(crate) struct Saved {
    id: Id,
    journal: Journal,
    claim: Claim,
}

pub(crate) enum Action<'a> {
    Status,
    Wait(Duration),
    Fetch(Option<&'a Path>),
    Attached(Duration),
    Recover,
}

pub(crate) fn submit(
    request: Request,
    input: impl Read,
    format: Format,
    stdout: &mut impl Write,
    progress: &mut impl Write,
) -> io::Result<u8> {
    let mut finish = |record: Record| {
        crate::output::write(stdout, format, &record)?;
        Ok(record.code())
    };
    let Ok(id) = Id::generate() else {
        return finish(Record::error(Error::RequestIdUnavailable).into_dispatch());
    };
    let detach = request.detach;
    let timeout = Duration::from_secs((request.minutes + 5) * 60);
    let http = match Http::for_codex() {
        Ok(http) => http,
        Err(reason) => {
            return finish(Record::dispatch_refusal(
                id,
                Error::AgentPreflight,
                Some(reason),
            ));
        }
    };
    let (saved, body) = match prepare(id, request, input, &http) {
        Ok(prepared) => prepared,
        Err((error, reason)) => {
            return finish(Record::dispatch_refusal(id, error, reason).with_quota(&http.monitor));
        }
    };
    writeln!(progress, "Submission request req_{id}")?;
    progress.flush()?;
    let via = &saved.claim.via;
    let path = format!("/repos/{via}/{WORKFLOW}/dispatches");
    if let Ok(reply) = http.post_json(&path, &body) {
        if (400..500).contains(&reply.status) {
            return finish(
                Record::dispatch_refusal(id, Error::AgentPreflight, reply.issue)
                    .with_quota(&http.monitor),
            );
        }
        let binding = super::dispatch::parse_acknowledgement(via, reply.status, &reply.body);
        if let Some(binding) = binding
            && let Err(error) = saved.bind(binding.run_id)
        {
            return finish(
                saved
                    .error(status::journal_error(error), None)
                    .into_dispatch(),
            );
        }
        if detach && matches!(reply.status, 200 | 204) {
            return finish(
                saved
                    .submitted(binding.map(|b| b.run_id))
                    .with_quota(&http.monitor),
            );
        }
    }
    let action = if detach {
        Action::Recover
    } else {
        Action::Attached(timeout)
    };
    saved.run_with_http(action, format, stdout, progress, Ok(http))
}

fn prepare(
    id: Id,
    request: Request,
    input: impl Read,
    http: &Http,
) -> Result<(Saved, serde_json::Value), (Error, Option<ReadIssue>)> {
    let preflight = |reason| (Error::AgentPreflight, Some(reason));
    // Only read-only preflight can restart. Never retry a dispatch POST, even if
    // GitHub returns a throttle or the acknowledgement is lost.
    let target = {
        let signal = (!request.detach).then(Interrupt::install).flatten();
        let timing = signal
            .as_ref()
            .map(|s| Timing::new(s, Duration::from_secs(300)));
        loop {
            // Charge the project, enrollment and workflow reads plus one POST.
            // Re-evaluate the remaining cost after each fresh response.
            let cost = std::cell::Cell::new(4_u64);
            let checked = Client::read_with_budget(
                http,
                || {
                    let budget = timing.as_ref().map(Timing::remaining).transpose()?;
                    http.monitor.check(cost.get())?;
                    cost.set(cost.get().saturating_sub(1));
                    Ok(budget)
                },
                |mut client| {
                    let project = client.project(&request.repo)?;
                    if project.metadata.visibility != Visibility::Public {
                        return Err(ReadIssue::AgentTargetNotPublic);
                    }
                    client.verify_codex_workflow(&project, request.fast)?;
                    Ok(project.metadata)
                },
            );
            if let Some(timing) = &timing {
                timing.remaining().map_err(preflight)?;
                if matches!(checked, Err(ReadIssue::RateLimited))
                    && http.resume_after_limit(timing, true).map_err(preflight)?
                {
                    continue;
                }
            }
            break checked.map_err(preflight)?;
        }
    };

    let invalid = (Error::AgentPromptRequired, None);
    let too_large = (Error::AgentInputsTooLarge, None);
    let prompt = match request.prompt {
        Some(text) => text,
        None => {
            let mut bytes = Vec::new();
            input
                .take(MAX_INPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| invalid)?;
            if bytes.len() > MAX_INPUT_BYTES {
                return Err(too_large);
            }
            String::from_utf8(bytes).map_err(|_| invalid)?
        }
    };
    if prompt.trim().is_empty() || prompt.contains('\0') {
        return Err(invalid);
    }
    let claim = Claim {
        provider: "codex".into(),
        repo: request.repo.as_str().to_owned(),
        reference: request.reference,
        via: target.name,
        via_id: target.id.nonzero(),
        job_id: format!("req_{id}"),
        prompt_sha256: sha256_hex(&Sha256::digest(prompt.as_bytes())),
    };
    let mut body = json!({
        "ref": target.default_branch,
        "inputs": {
            "job_id": claim.job_id, "prompt": prompt, "repo": claim.repo,
            "ref": claim.reference, "model": request.model, "effort": request.effort,
            "timeout_minutes": request.minutes.to_string(),
        }
    });
    if request.fast {
        body["inputs"]["fast"] = json!("true");
    }
    if body["inputs"].to_string().len() > MAX_INPUT_BYTES {
        return Err(too_large);
    }
    http.monitor.check(1).map_err(preflight)?;
    let local = |error| (status::journal_error(error), None);
    let journal = open_journal(&journal::request_path().map_err(local)?).map_err(local)?;
    let bytes = serde_json::to_vec(&claim).expect("serializable Codex claim");
    if journal.read(&format!("{id}.run")).map_err(local)?.is_some()
        || journal
            .read(&format!("{id}.conflict"))
            .map_err(local)?
            .is_some()
        || journal
            .publish(&journal::claim_name(id), &bytes)
            .map_err(local)?
            == ClaimStatus::Existing
    {
        return Err((Error::SubmissionConflict, None));
    }
    Ok((Saved { id, journal, claim }, body))
}

pub(crate) fn load(id: Id) -> Option<Saved> {
    let journal = Journal::open_existing(&journal::request_path().ok()?).ok()??;
    let bytes = journal.read(&journal::claim_name(id)).ok()??;
    let claim: Claim = serde_json::from_slice(&bytes).ok()?;
    (claim.provider == "codex"
        && claim.job_id == format!("req_{id}")
        && Repository::parse(&claim.via).is_ok()
        && Repository::parse(&claim.repo).is_ok()
        && claim.prompt_sha256.len() == 64
        && claim.prompt_sha256.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(Saved { id, journal, claim })
}

#[derive(Deserialize)]
struct Run {
    id: NonZeroU64,
    display_title: String,
    head_sha: String,
    run_attempt: u32,
    repository: RunRepo,
    #[serde(flatten)]
    state: State,
}

#[derive(Deserialize)]
struct RunRepo {
    id: NonZeroU64,
}

impl Saved {
    fn error(&self, error: Error, reason: Option<ReadIssue>) -> Record {
        Record::status_error(self.id, Some(self.claim.via_id.to_string()), error, reason)
    }

    fn remote(&self, run: NonZeroU64) -> RemoteRun {
        RemoteRun {
            run_id: run.to_string(),
            attempt: 1,
            url: format!("https://github.com/{}/actions/runs/{run}", self.claim.via),
        }
    }

    fn submitted(&self, run: Option<NonZeroU64>) -> Record {
        Record::submitted(
            self.id,
            self.claim.via_id.to_string(),
            run.map(|id| self.remote(id)),
        )
    }

    fn bound(&self, run: NonZeroU64) -> Record {
        Record::bound(self.id, self.claim.via_id.to_string(), self.remote(run))
    }

    fn bind(&self, run: NonZeroU64) -> Result<(), ClaimError> {
        let name = format!("{}.run", self.id);
        self.journal.publish(&name, run.to_string().as_bytes())?;
        if self.binding()? != Some(run) {
            self.mark_conflict()?;
            return Err(ClaimError::Conflict);
        }
        Ok(())
    }

    fn mark_conflict(&self) -> Result<(), ClaimError> {
        self.journal.publish(
            &format!("{}.conflict", self.id),
            b"conflicting Codex runs\n",
        )?;
        Ok(())
    }

    fn binding(&self) -> Result<Option<NonZeroU64>, ClaimError> {
        if self
            .journal
            .read(&format!("{}.conflict", self.id))?
            .is_some()
        {
            return Err(ClaimError::Conflict);
        }
        self.journal
            .read(&format!("{}.run", self.id))?
            .map(|bytes| serde_json::from_slice(&bytes).map_err(|_| ClaimError::UnreadableClaim))
            .transpose()
    }

    pub(crate) fn offline(&self) -> Record {
        match self.binding() {
            Ok(Some(run)) => self.bound(run),
            Ok(None) => self.error(Error::SubmissionUncertain, Some(ReadIssue::Offline)),
            Err(error) => self.error(status::journal_error(error), None),
        }
    }

    pub(crate) fn run(
        self,
        action: Action<'_>,
        format: Format,
        stdout: &mut impl Write,
        progress: &mut impl Write,
    ) -> io::Result<u8> {
        self.run_with_http(action, format, stdout, progress, Http::for_codex())
    }

    fn run_with_http(
        self,
        action: Action<'_>,
        format: Format,
        stdout: &mut impl Write,
        progress: &mut impl Write,
        http: Result<Http, ReadIssue>,
    ) -> io::Result<u8> {
        let timeout = match action {
            Action::Wait(timeout) | Action::Attached(timeout) => timeout,
            _ => Duration::from_secs(90),
        };
        wait::report(format, stdout, progress, |update| {
            let Some(signal) = Interrupt::install() else {
                return Ok(self.error(Error::WaitSignalUnavailable, None));
            };
            let timing = Timing::new(&signal, timeout);
            let record = self
                .follow(&action, &timing, update, http)?
                .codex_reconnect();
            Ok(match action {
                Action::Wait(_) => record.into_wait(),
                Action::Attached(_) | Action::Fetch(_) => record.into_fetch(),
                Action::Recover => record.into_dispatch(),
                Action::Status => record,
            })
        })
    }

    fn follow(
        &self,
        action: &Action<'_>,
        timing: &Timing<'_, impl Clock>,
        update: &mut dyn FnMut(&Record) -> io::Result<()>,
        http: Result<Http, ReadIssue>,
    ) -> io::Result<Record> {
        let binding = match self.binding() {
            Ok(binding) => binding,
            Err(error) => return Ok(self.error(status::journal_error(error), None)),
        };
        let record = binding.map(|id| self.bound(id));
        let http = match http {
            Ok(http) => http,
            Err(reason) => {
                return Ok(match record {
                    Some(bound) => bound.with_refresh(Err(reason)),
                    None => self.error(Error::SubmissionUncertain, Some(reason)),
                });
            }
        };
        let result = self.observe(action, timing, update, binding, record, &http)?;
        Ok(result.with_quota(&http.monitor))
    }

    fn observe(
        &self,
        action: &Action<'_>,
        timing: &Timing<'_, impl Clock>,
        update: &mut dyn FnMut(&Record) -> io::Result<()>,
        mut binding: Option<NonZeroU64>,
        mut record: Option<Record>,
        http: &Http,
    ) -> io::Result<Record> {
        let waiting = matches!(action, Action::Wait(_) | Action::Attached(_));
        let mut lookups = 1;
        let mut first_read = true;
        loop {
            let observed = http
                .monitor
                .before_run_read(self.claim.via_id, binding, timing)
                .and_then(|_| self.read(http, binding, timing));
            let observed = match observed {
                Err(ReadIssue::RateLimited) if waiting => {
                    match http.resume_after_limit(timing, false) {
                        Ok(true) => continue,
                        Ok(false) => Err(ReadIssue::RateLimited),
                        Err(reason) => Err(reason),
                    }
                }
                result => result,
            };
            let (run, timeline) = match timing.remaining().and(observed) {
                Ok(observed) => observed,
                Err(reason)
                    if waiting
                        && first_read
                        && lookups < LOOKUP_ATTEMPTS
                        && (reason == ReadIssue::NoMatchingRun
                            || (binding.is_some()
                                && reason == ReadIssue::MissingOrInaccessible)) =>
                {
                    let pause = if lookups <= 2 {
                        timing.pause_for(Duration::from_secs(lookups as u64))
                    } else {
                        timing.pause()
                    };
                    lookups += 1;
                    if let Err(reason) = pause {
                        return Ok(record
                            .unwrap_or_else(|| self.error(Error::SubmissionUncertain, None))
                            .finish_wait(WaitEnd::Read(reason)));
                    }
                    continue;
                }
                Err(reason @ ReadIssue::MultipleMatchingRuns) => {
                    let error = self
                        .mark_conflict()
                        .err()
                        .map(status::journal_error)
                        .unwrap_or(Error::SubmissionConflict);
                    return Ok(self.error(error, Some(reason)));
                }
                Err(reason) => {
                    return Ok(match record {
                        Some(record) if !waiting => record.with_refresh(Err(reason)),
                        Some(record) => Record::finish_wait(record, WaitEnd::Read(reason)),
                        None if matches!(
                            reason,
                            ReadIssue::WaitTimedOut | ReadIssue::WaitInterrupted
                        ) =>
                        {
                            self.error(Error::SubmissionUncertain, None)
                                .finish_wait(WaitEnd::Read(reason))
                        }
                        None => self.error(Error::SubmissionUncertain, Some(reason)),
                    });
                }
            };
            http.monitor.run_observed();
            if binding.is_none() {
                if let Err(error) = self.bind(run) {
                    return Ok(self.error(status::journal_error(error), None));
                }
                binding = Some(run);
            }
            if matches!(action, Action::Recover) {
                return Ok(self.submitted(Some(run)));
            }
            first_read = false;
            let mut current = record.take().unwrap_or_else(|| self.bound(run));
            if waiting {
                current = current.into_wait();
            }
            let terminal = timeline.terminal();
            let sha = timeline.workflow_sha.as_str().to_owned();
            if current.update_timeline(timeline) && waiting {
                update(&current)?;
            }
            if let Ok(Some(terminal)) = terminal {
                let result = self.collect(http, run, &sha, action, timing);
                if matches!(result, Err(Failure::OutputRateLimited))
                    && waiting
                    && http.monitor.storage_delay().is_none()
                {
                    match http.resume_after_limit(timing, false) {
                        Ok(true) => {
                            record = Some(current);
                            continue;
                        }
                        Ok(false) => {}
                        Err(reason) => return Ok(current.finish_wait(WaitEnd::Read(reason))),
                    }
                }
                return Ok(match result {
                    Ok(Some(report)) => current.codex_finished(report),
                    Ok(None) => current.codex_available(),
                    Err(failure) => current.codex_fetch_error(terminal, failure),
                });
            }
            if !waiting {
                return Ok(if matches!(action, Action::Fetch(_)) {
                    current.fetch_error(Error::AgentRunPending, None, None)
                } else {
                    current
                });
            }
            if let Err(reason) = http.monitor.wait_for_hint(self.claim.via_id, run, timing) {
                return Ok(current.finish_wait(WaitEnd::Read(reason)));
            }
            record = Some(current);
        }
    }

    fn read(
        &self,
        http: &Http,
        binding: Option<NonZeroU64>,
        timing: &Timing<'_, impl Clock>,
    ) -> Result<(NonZeroU64, Timeline), ReadIssue> {
        let via = &self.claim.via;
        let title = format!("codex {}", self.claim.job_id);
        let run = if let Some(id) = binding {
            let path = format!("/repos/{via}/actions/runs/{id}");
            serde_json::from_slice(&http.run_metadata(&path, timing.remaining()?)?)
                .map_err(|_| ReadIssue::InvalidResponse)?
        } else {
            self.lookup(http, &title, timing)?
        };
        if binding.is_some_and(|id| id != run.id)
            || run.repository.id != self.claim.via_id
            || run.run_attempt != 1
        {
            return Err(ReadIssue::IdentityMismatch);
        }
        if run.display_title != title {
            return Err(
                if matches!(
                    run.state.status.as_deref(),
                    Some("queued" | "requested" | "waiting" | "pending" | "in_progress")
                ) {
                    ReadIssue::NoMatchingRun
                } else {
                    ReadIssue::IdentityMismatch
                },
            );
        }
        Ok((run.id, Timeline::workflow(run.state, &run.head_sha)?))
    }

    fn lookup(
        &self,
        http: &Http,
        title: &str,
        timing: &Timing<'_, impl Clock>,
    ) -> Result<Run, ReadIssue> {
        #[derive(Deserialize)]
        struct Listing {
            total_count: usize,
            workflow_runs: Vec<Run>,
        }
        let query = RunQuery {
            route: format!("/repos/{}/{WORKFLOW}/runs", self.claim.via),
            repository_id_route: format!("/repositories/{}/{WORKFLOW}/runs", self.claim.via_id),
            filter: ("event", "workflow_dispatch".into()),
        };
        let mut candidate = None;
        let mut total = None;
        let mut seen = std::collections::HashSet::new();
        for page in 1..=SEARCH_CAP.div_ceil(PAGE_SIZE) as u32 {
            let (response, links) = http.run_page(&query, page, Some(timing.remaining()?))?;
            let listing: Listing =
                serde_json::from_slice(&response.body).map_err(|_| ReadIssue::InvalidResponse)?;
            let count = listing.total_count;
            if count >= SEARCH_CAP {
                return Err(ReadIssue::SearchLimit);
            }
            let remaining = count
                .checked_sub(seen.len())
                .ok_or(ReadIssue::IncompleteListing)?;
            if *total.get_or_insert(count) != count
                || listing.workflow_runs.len() != remaining.min(PAGE_SIZE)
                || links.next != (remaining > PAGE_SIZE).then_some(page + 1)
                || links
                    .last
                    .is_some_and(|last| last as usize != count.div_ceil(PAGE_SIZE))
            {
                return Err(ReadIssue::IncompleteListing);
            }
            for run in listing.workflow_runs {
                if !seen.insert(run.id) {
                    return Err(ReadIssue::IncompleteListing);
                }
                if run.display_title == title && candidate.replace(run).is_some() {
                    return Err(ReadIssue::MultipleMatchingRuns);
                }
            }
            if seen.len() == count {
                return candidate.ok_or(ReadIssue::NoMatchingRun);
            }
        }
        Err(ReadIssue::SearchLimit)
    }

    fn collect(
        &self,
        http: &Http,
        run: NonZeroU64,
        sha: &str,
        action: &Action<'_>,
        timing: &Timing<'_, impl Clock>,
    ) -> Result<Option<codex::Report>, Failure> {
        let budget = || {
            timing.remaining().map_err(|reason| match reason {
                ReadIssue::WaitInterrupted => Failure::FetchInterrupted,
                _ => Failure::FetchTimedOut,
            })
        };
        let remaining = || {
            budget()
                .map(Some)
                .map_err(|_| ArtifactError::TransportFailure)
        };
        let transport =
            ArtifactTransport::new(http, &remaining).map_err(|_| Failure::OutputDownloadFailed)?;
        let binding = PublicResultBinding::new(
            &self.claim.via,
            self.claim.via_id,
            sha,
            run,
            NonZeroU32::MIN,
        )
        .map_err(|_| Failure::InvalidOutputArtifact)?;
        let selected = codex::select(&binding, &transport, &self.claim.job_id);
        budget()?;
        let selected = selected?;
        let default;
        let output = match action {
            Action::Fetch(Some(path)) => *path,
            Action::Attached(_) | Action::Fetch(None) => {
                let parent = Path::new("gh-offload-results");
                std::fs::create_dir_all(parent)
                    .map_err(|_| Failure::OutputDestinationUnavailable)?;
                if !parent.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                    return Err(Failure::OutputDestinationUnavailable);
                }
                default = parent.join(&self.claim.job_id);
                &default
            }
            _ => return Ok(None),
        };
        let report = codex::retrieve(
            &selected,
            &transport,
            codex::Expected {
                job_id: &self.claim.job_id,
                repo: &self.claim.repo,
                run_id: run,
                source: CommitSha::parse(&self.claim.reference),
            },
            output,
            &budget,
        );
        budget()?;
        report.map(Some)
    }
}
