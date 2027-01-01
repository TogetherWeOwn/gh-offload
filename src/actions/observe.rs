use std::collections::HashSet;
use std::fmt;
use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::dispatch::{Record, RunBinding};
use super::reconcile::Run;
use crate::github::ReadIssue;
use crate::github::transport::artifacts::ArtifactTransport;
use crate::request::CommitSha;

use super::artifacts::ArtifactError;
use crate::github::transport::observe::{AttemptReader, JOBS_PER_PAGE};

const PUBLIC_CHECK: &str = "public-check";
const SETUP_STEP: &str = "Set up job";
const CHECK_STEP: &str = "Validate and run the public check";
const UPLOAD_STEP: &str = "Upload the public result receipt";
const OUTPUT_UPLOAD_STEP: &str = "Upload the selected public outputs";
const OUTPUT_FAILURE_STEP: &str = "Report public output collection failure";
const COMPLETE_STEP: &str = "Complete job";

const MAX_JOBS: usize = 100;
const MAX_STEPS_PER_JOB: usize = 100;

#[derive(PartialEq, Eq, Serialize)]
pub(crate) struct Timeline {
    #[serde(flatten)]
    pub(crate) run: Progress,
    pub(crate) jobs: Vec<Job>,
    #[serde(skip)]
    pub(super) workflow_sha: CommitSha,
    #[serde(skip)]
    pub(crate) jobs_loaded: bool,
    #[serde(skip)]
    expects_public_outputs: bool,
}

#[derive(PartialEq, Eq, Serialize)]
pub(crate) struct Job {
    pub(crate) id: String,
    #[serde(flatten)]
    pub(crate) progress: Progress,
    pub(crate) steps: Vec<Step>,
    #[serde(skip)]
    public_check: bool,
}

#[derive(PartialEq, Eq, Serialize)]
pub(crate) struct Step {
    pub(crate) number: NonZeroU32,
    pub(crate) name: Option<&'static str>,
    #[serde(flatten)]
    pub(crate) progress: Progress,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
pub(crate) struct Progress {
    #[serde(flatten)]
    state: State,
    #[serde(default, deserialize_with = "read_timestamp")]
    started_at: Option<String>,
    #[serde(default, deserialize_with = "read_timestamp")]
    completed_at: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
pub(super) struct State {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(super) status: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(super) conclusion: Option<String>,
}

pub(crate) enum Terminal {
    Completed,
    Cancelled,
    TimedOut,
}

pub(crate) struct ReceiptProducer<'a> {
    pub(crate) job_id: &'a str,
    pub(crate) workflow_sha: &'a str,
    pub(crate) check_succeeded: bool,
}

#[derive(Clone, Copy, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum PublicOutputCollection {
    Skipped,
    Uploaded,
    Failed { reason: PublicOutputFailure },
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublicOutputFailure {
    StagingFailed,
    UploadFailed,
    UploadSkipped,
}

impl PublicOutputCollection {
    fn from_steps(steps: &[Step]) -> Option<Self> {
        let [upload, report] = steps else {
            return None;
        };
        if report.completed(5, OUTPUT_FAILURE_STEP, "skipped") {
            if upload.completed(4, OUTPUT_UPLOAD_STEP, "skipped") {
                return Some(Self::Skipped);
            }
            if upload.completed(4, OUTPUT_UPLOAD_STEP, "success") {
                return Some(Self::Uploaded);
            }
            if upload.completed(4, OUTPUT_UPLOAD_STEP, "failure") {
                return Some(Self::Failed {
                    reason: PublicOutputFailure::UploadFailed,
                });
            }
        }
        if report.completed(5, OUTPUT_FAILURE_STEP, "failure")
            && upload.completed(4, OUTPUT_UPLOAD_STEP, "skipped")
        {
            return Some(Self::Failed {
                reason: PublicOutputFailure::StagingFailed,
            });
        }
        None
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Skipped => "GitHub skipped public output collection.",
            Self::Uploaded => "GitHub uploaded the selected public outputs.",
            Self::Failed {
                reason: PublicOutputFailure::StagingFailed,
            } => "Public output collection failed while staging the selected files.",
            Self::Failed {
                reason: PublicOutputFailure::UploadFailed,
            } => "Public output collection failed while uploading the archive.",
            Self::Failed {
                reason: PublicOutputFailure::UploadSkipped,
            } => "GitHub skipped the upload of the selected public outputs.",
        }
    }
}

impl Timeline {
    pub(crate) fn into_status(self) -> Option<String> {
        self.run.state.status
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn workflow(state: State, sha: &str) -> Result<Self, ReadIssue> {
        let workflow_sha = CommitSha::parse(sha).ok_or(ReadIssue::InvalidResponse)?;
        state.validate()?;
        if state.status.is_none() {
            return Err(ReadIssue::InvalidResponse);
        }
        Ok(Self {
            run: Progress {
                state,
                started_at: None,
                completed_at: None,
            },
            jobs: Vec::new(),
            jobs_loaded: false,
            workflow_sha,
            expects_public_outputs: false,
        })
    }

    fn public_job(&self) -> Option<&Job> {
        match self.jobs.as_slice() {
            [job] if job.public_check => Some(job),
            _ => None,
        }
    }

    pub(crate) fn public_log_job(&self) -> Result<NonZeroU64, ReadIssue> {
        self.public_job()
            .filter(|job| job.progress.state.status.as_deref() == Some("completed"))
            .and_then(|job| job.id.parse().ok())
            .ok_or(ReadIssue::PublicLogJobUnverified)
    }

    pub(crate) fn public_output_collection(&self) -> Option<PublicOutputCollection> {
        if !self.expects_public_outputs {
            return None;
        }
        let job = self.public_job()?;
        match PublicOutputCollection::from_steps(job.action_steps().get(3..)?)? {
            PublicOutputCollection::Skipped
                if matches!(
                    self.run.state.conclusion.as_deref(),
                    Some("success" | "failure")
                ) =>
            {
                Some(PublicOutputCollection::Failed {
                    reason: PublicOutputFailure::UploadSkipped,
                })
            }
            PublicOutputCollection::Skipped => None,
            collection => Some(collection),
        }
    }

    pub(crate) fn receipt_producer(&self) -> Option<ReceiptProducer<'_>> {
        let (producer, conclusion, upload, outputs) = self.checked_job()?;
        let output_failed = match (self.expects_public_outputs, outputs) {
            (false, []) => false,
            (false, outputs)
                if matches!(
                    PublicOutputCollection::from_steps(outputs)?,
                    PublicOutputCollection::Skipped
                ) =>
            {
                false
            }
            (true, outputs) => matches!(
                PublicOutputCollection::from_steps(outputs)?,
                PublicOutputCollection::Failed { .. }
            ),
            _ => return None,
        };
        let passed = producer.check_succeeded && !output_failed;
        (conclusion == if passed { "success" } else { "failure" }
            && upload.completed(3, UPLOAD_STEP, "success"))
        .then_some(producer)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn output_producer(&self) -> Option<ReceiptProducer<'_>> {
        let (producer, conclusion, receipt, outputs) = self.checked_job()?;
        let receipt_uploaded = receipt.completed(3, UPLOAD_STEP, "success");
        if !self.expects_public_outputs
            || !(receipt_uploaded
                || receipt.completed(3, UPLOAD_STEP, "failure")
                || receipt.completed(3, UPLOAD_STEP, "skipped"))
            || !matches!(
                PublicOutputCollection::from_steps(outputs)?,
                PublicOutputCollection::Uploaded
            )
        {
            return None;
        }
        let passed = producer.check_succeeded && receipt_uploaded;
        (conclusion == if passed { "success" } else { "failure" }).then_some(producer)
    }

    fn checked_job(&self) -> Option<(ReceiptProducer<'_>, &str, &Step, &[Step])> {
        let job = self.public_job()?;
        let conclusion = self.run.state.conclusion.as_deref()?;
        let [setup, check, upload, outputs @ ..] = job.action_steps() else {
            return None;
        };
        let check_succeeded = check.completed(2, CHECK_STEP, "success");
        if !matches!(conclusion, "success" | "failure")
            || !self.run.completed_with(conclusion)
            || !job.progress.completed_with(conclusion)
            || job.steps.last().is_some_and(|step| {
                step.name == Some(COMPLETE_STEP) && !step.progress.completed_with("success")
            })
            || !setup.completed(1, SETUP_STEP, "success")
            || !(check_succeeded || check.completed(2, CHECK_STEP, "failure"))
        {
            return None;
        }
        Some((
            ReceiptProducer {
                job_id: &job.id,
                workflow_sha: self.workflow_sha.as_str(),
                check_succeeded,
            },
            conclusion,
            upload,
            outputs,
        ))
    }

    pub(crate) fn terminal(&self) -> Result<Option<Terminal>, ReadIssue> {
        match self.run.state.status.as_deref() {
            Some("completed") => Ok(Some(match self.run.state.conclusion.as_deref() {
                Some("cancelled") => Terminal::Cancelled,
                Some("timed_out") => Terminal::TimedOut,
                _ => Terminal::Completed,
            })),
            Some(_) => Ok(None),
            None => Err(ReadIssue::InvalidResponse),
        }
    }
}

impl Job {
    fn action_steps(&self) -> &[Step] {
        match self.steps.split_last() {
            Some((step, steps)) if step.name == Some(COMPLETE_STEP) => steps,
            _ => &self.steps,
        }
    }
}

impl Step {
    fn completed(&self, number: u32, name: &str, conclusion: &str) -> bool {
        self.number.get() == number
            && self.name == Some(name)
            && self.progress.completed_with(conclusion)
    }
}

impl Progress {
    fn completed_with(&self, conclusion: &str) -> bool {
        self.state.status.as_deref() == Some("completed")
            && self.state.conclusion.as_deref() == Some(conclusion)
    }
}

impl State {
    pub(super) fn validate(&self) -> Result<(), ReadIssue> {
        if self.status.as_deref().is_none_or(|status| {
            matches!(
                status,
                "queued" | "in_progress" | "completed" | "waiting" | "requested" | "pending"
            )
        }) && self.conclusion.as_deref().is_none_or(|conclusion| {
            matches!(
                conclusion,
                "success"
                    | "failure"
                    | "neutral"
                    | "cancelled"
                    | "skipped"
                    | "timed_out"
                    | "action_required"
                    | "stale"
                    | "startup_failure"
            )
        }) {
            return Ok(());
        }
        Err(ReadIssue::InvalidResponse)
    }
}

impl fmt::Display for Progress {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "status {}",
            self.state.status.as_deref().unwrap_or("unknown")
        )?;
        if let Some(conclusion) = &self.state.conclusion {
            write!(out, ", conclusion {conclusion}")?;
        }
        if let Some(started) = &self.started_at {
            write!(out, ", started {started}")?;
        }
        if let Some(completed) = &self.completed_at {
            write!(out, ", completed {completed}")?;
        }
        Ok(())
    }
}

fn read_timestamp<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    let value = Option::<String>::deserialize(value)?;
    if value
        .as_ref()
        .is_some_and(|text| text.len() > 40 || OffsetDateTime::parse(text, &Rfc3339).is_err())
    {
        return Err(serde::de::Error::custom("invalid timestamp"));
    }
    Ok(value)
}

#[derive(Deserialize)]
pub(super) struct AttemptResponse {
    #[serde(flatten)]
    pub(super) run: Run,
    #[serde(flatten)]
    pub(super) state: State,
    #[serde(default, deserialize_with = "read_timestamp")]
    run_started_at: Option<String>,
}

#[derive(Deserialize)]
struct JobsResponse {
    total_count: usize,
    jobs: Vec<JobResponse>,
}

#[derive(Deserialize)]
struct JobResponse {
    id: NonZeroU64,
    #[serde(default, rename = "name", deserialize_with = "public_check_name")]
    public_check: bool,
    run_id: NonZeroU64,
    #[serde(default, deserialize_with = "present_attempt")]
    run_attempt: Option<u32>,
    run_url: String,
    head_sha: String,
    #[serde(flatten)]
    progress: Progress,
    #[serde(default)]
    steps: Vec<StepResponse>,
}

#[derive(Deserialize)]
struct StepResponse {
    number: NonZeroU32,
    name: String,
    #[serde(flatten)]
    progress: Progress,
}

fn public_check_name<'de, D: Deserializer<'de>>(value: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(value)?.as_str() == Some(PUBLIC_CHECK))
}

fn present_attempt<'de, D: Deserializer<'de>>(value: D) -> Result<Option<u32>, D::Error> {
    u32::deserialize(value).map(Some)
}

pub(crate) fn refresh(record: &Record, binding: RunBinding) -> Result<Timeline, ReadIssue> {
    Observer::new(record, binding)?.read(|| Ok(None))
}

pub(crate) struct Observer<'a> {
    record: &'a Record,
    binding: RunBinding,
    reader: AttemptReader,
}

impl<'a> Observer<'a> {
    pub(crate) fn new(record: &'a Record, binding: RunBinding) -> Result<Self, ReadIssue> {
        Self::with_budget(record, binding, || Ok(None))
    }

    pub(crate) fn with_budget(
        record: &'a Record,
        binding: RunBinding,
        budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
    ) -> Result<Self, ReadIssue> {
        let repository = record.repository();
        let reader = match record.installation_http(budget)? {
            Some(http) => AttemptReader::with_http(repository, binding, http),
            None => AttemptReader::new(repository, binding)?,
        };
        Ok(Self {
            record,
            binding,
            reader,
        })
    }

    pub(crate) fn artifact_transport<'b>(
        &'b self,
        budget: &'b dyn Fn() -> Result<Option<Duration>, ArtifactError>,
    ) -> Result<ArtifactTransport<'b>, ArtifactError> {
        ArtifactTransport::new(self.reader.http(), budget)
    }

    pub(crate) fn for_public_logs(
        record: &'a Record,
        binding: RunBinding,
    ) -> Result<Self, ReadIssue> {
        let observer = Self::new(record, binding)?;
        crate::github::transport::logs::verify_public_repository(
            observer.reader.http(),
            record.repository(),
        )?;
        Ok(observer)
    }

    pub(crate) fn log_bytes(&self, job: NonZeroU64) -> Result<Vec<u8>, ReadIssue> {
        if self.exhausted() {
            return Err(ReadIssue::RateLimited);
        }
        crate::github::transport::logs::download(self.reader.http(), self.record.repository(), job)
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.reader.exhausted()
    }

    pub(crate) fn read(
        &self,
        budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
    ) -> Result<Timeline, ReadIssue> {
        read_timeline(self.record, self.binding, &self.reader, budget)
    }
}

fn read_timeline(
    record: &Record,
    binding: RunBinding,
    reader: &AttemptReader,
    budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
) -> Result<Timeline, ReadIssue> {
    let attempt: AttemptResponse = serde_json::from_slice(&reader.attempt(budget()?)?)
        .map_err(|_| ReadIssue::InvalidResponse)?;
    if !attempt.run.matches_binding(record, binding) {
        return Err(ReadIssue::IdentityMismatch);
    }
    attempt.state.validate()?;
    let workflow_sha = CommitSha::parse(&attempt.run.head_sha).ok_or(ReadIssue::InvalidResponse)?;
    let jobs = read_jobs(record, binding, reader, budget)?;
    Ok(Timeline {
        run: Progress {
            state: attempt.state,
            started_at: attempt.run_started_at,
            completed_at: None,
        },
        jobs,
        jobs_loaded: true,
        workflow_sha,
        expects_public_outputs: record.expects_public_outputs(),
    })
}

pub(super) fn read_jobs(
    record: &Record,
    binding: RunBinding,
    reader: &AttemptReader,
    budget: impl Fn() -> Result<Option<Duration>, ReadIssue>,
) -> Result<Vec<Job>, ReadIssue> {
    let (repo, repo_id) = record.repository();
    let run_url = format!(
        "https://api.github.com/repos/{repo}/actions/runs/{}",
        binding.run_id
    );
    let id_url = format!(
        "https://api.github.com/repositories/{repo_id}/actions/runs/{}",
        binding.run_id
    );
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    let mut total = None;
    for page in 1..=MAX_JOBS.div_ceil(JOBS_PER_PAGE) as u32 {
        let (body, next) = reader.jobs(page, budget()?)?;
        let reply: JobsResponse =
            serde_json::from_slice(&body).map_err(|_| ReadIssue::InvalidResponse)?;
        if reply.total_count > MAX_JOBS {
            return Err(ReadIssue::TimelineLimit);
        }
        if *total.get_or_insert(reply.total_count) != reply.total_count {
            return Err(ReadIssue::IncompleteTimeline);
        }
        let remaining = reply.total_count - jobs.len();
        if reply.jobs.len() != remaining.min(JOBS_PER_PAGE)
            || next != (remaining > JOBS_PER_PAGE).then_some(page + 1)
        {
            return Err(ReadIssue::IncompleteTimeline);
        }
        for job in reply.jobs {
            if job.run_id != binding.run_id
                || job
                    .run_attempt
                    .is_some_and(|attempt| attempt != binding.attempt)
                || !(job.run_url.eq_ignore_ascii_case(&run_url) || job.run_url == id_url)
                || !job
                    .head_sha
                    .eq_ignore_ascii_case(&record.intent.workflow_sha)
            {
                return Err(ReadIssue::IdentityMismatch);
            }
            if !seen.insert(job.id) {
                return Err(ReadIssue::IncompleteTimeline);
            }
            jobs.push(job.into_job()?);
        }
        if next.is_none() {
            return Ok(jobs);
        }
    }
    Err(ReadIssue::TimelineLimit)
}

impl Job {
    pub(super) fn is_active_public_check(&self) -> bool {
        self.public_check
            && self.progress.state.status.as_deref() != Some("completed")
            && self.progress.state.conclusion.is_none()
    }
}

impl JobResponse {
    fn into_job(self) -> Result<Job, ReadIssue> {
        if self.steps.len() > MAX_STEPS_PER_JOB {
            return Err(ReadIssue::TimelineLimit);
        }
        if self.progress.state.status.is_none() {
            return Err(ReadIssue::InvalidResponse);
        }
        self.progress.state.validate()?;
        let mut steps = Vec::new();
        for step in self.steps {
            if step.progress.state.status.is_none() {
                return Err(ReadIssue::InvalidResponse);
            }
            step.progress.state.validate()?;
            let name = match step.name.as_str() {
                SETUP_STEP => Some(SETUP_STEP),
                CHECK_STEP => Some(CHECK_STEP),
                UPLOAD_STEP => Some(UPLOAD_STEP),
                OUTPUT_UPLOAD_STEP => Some(OUTPUT_UPLOAD_STEP),
                OUTPUT_FAILURE_STEP => Some(OUTPUT_FAILURE_STEP),
                COMPLETE_STEP => Some(COMPLETE_STEP),
                _ => None,
            };
            steps.push(Step {
                number: step.number,
                name,
                progress: step.progress,
            });
        }
        steps.sort_unstable_by_key(|step| step.number);
        if steps
            .windows(2)
            .any(|pair| pair[0].number == pair[1].number)
        {
            return Err(ReadIssue::IncompleteTimeline);
        }
        Ok(Job {
            id: self.id.to_string(),
            progress: self.progress,
            steps,
            public_check: self.public_check,
        })
    }
}

#[cfg(test)]
pub(super) mod tests;
