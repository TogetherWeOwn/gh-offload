use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipArchive, read::ZipFile, unstable::read::ZipIterable};

use super::WORKFLOW_PATH;
use super::artifacts::{
    self, ArtifactError, ArtifactIdentity, DownloadLimits, PublicResultBinding,
};
use super::dispatch::{Record, RunBinding};
use super::observe::Observer;
use super::public_outputs::{MAX_FILES, valid_path};
use crate::github::ReadIssue;
use crate::journal::{ClaimStatus, Id, Journal};
use crate::output::{self, Error};
use crate::result::deserialize_object;
use crate::wait::{Clock, Interrupt};

pub(crate) mod codex;
mod destination;
pub(crate) mod protected;

const FILE_LIMIT: u64 = 64 * 1024 * 1024;
const MANIFEST_LIMIT: u64 = 16 * 1024;
const OUTPUT_DOWNLOAD: DownloadLimits = DownloadLimits {
    size: FILE_LIMIT as usize + 32 * 1024,
    timeout: Some(Duration::from_secs(30)),
    body_error: ArtifactError::TransportFailure,
};
const FETCH_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Failure {
    NoPublicOutputs,
    UnverifiedOutputUpload,
    FetchReadFailed,
    FetchInterrupted,
    FetchTimedOut,
    OutputDestinationOccupied,
    OutputDestinationUnavailable,
    OutputEvidenceConflict,
    OutputArtifactMissing,
    OutputArtifactExpired,
    OutputRateLimited,
    OutputDownloadFailed,
    InvalidOutputArtifact,
}

impl Failure {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NoPublicOutputs => "The saved request has no selected public outputs.",
            Self::UnverifiedOutputUpload => "The saved public job has no verified output upload.",
            Self::FetchReadFailed => "Could not verify the saved GitHub Actions attempt.",
            Self::FetchInterrupted => "Ctrl-C interrupted output retrieval.",
            Self::FetchTimedOut => "Output retrieval reached its local time limit.",
            Self::OutputDestinationOccupied => {
                "The output destination already exists and could not be verified against saved evidence."
            }
            Self::OutputDestinationUnavailable => {
                "Could not stage, publish, or sync files at the output destination."
            }
            Self::OutputEvidenceConflict => {
                "Saved public output evidence conflicts with this fetch."
            }
            Self::OutputArtifactMissing => "GitHub did not return the selected output artifact.",
            Self::OutputArtifactExpired => "The selected output artifact expired.",
            Self::OutputRateLimited => "GitHub limited artifact reads.",
            Self::OutputDownloadFailed => "Could not download the selected public outputs.",
            Self::InvalidOutputArtifact => "The selected output artifact failed validation.",
        }
    }

    pub(crate) fn next_action(self) -> &'static str {
        match self {
            Self::NoPublicOutputs => {
                "Use a saved request that selected files with --public-output."
            }
            Self::UnverifiedOutputUpload => {
                "Check status --refresh for the original attempt and retry after a successful upload."
            }
            Self::OutputDestinationOccupied => {
                "Keep the existing directory and retry with a fresh --output directory."
            }
            Self::OutputDestinationUnavailable => {
                "Check the output parent and retry with the same request and destination to verify or publish the files."
            }
            Self::OutputEvidenceConflict => {
                "Preserve the journal and review the saved claim, binding, and output evidence."
            }
            Self::OutputArtifactExpired => "Use a previously fetched directory if available.",
            Self::OutputRateLimited => "Wait for GitHub's rate limit to reset, then repeat fetch.",
            Self::InvalidOutputArtifact => "Check the original attempt and artifact in GitHub.",
            _ => {
                "Repeat fetch with the same request ID and output directory. If access was refused, check the Actions read credential."
            }
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Retrieval {
    state: Retrieved,
    artifact: ArtifactIdentity,
    files: Vec<FileSpec>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Retrieved {
    Published,
    AlreadyVerified,
}

impl Retrieval {
    pub(crate) fn summary(&self, out: &mut impl Write) -> io::Result<()> {
        let count = self.files.len();
        match self.state {
            Retrieved::Published => {
                writeln!(out, "Published {count} verified public output file(s).")
            }
            Retrieved::AlreadyVerified => writeln!(
                out,
                "Verified {count} public output file(s) already at the destination."
            ),
        }
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Evidence {
    version: u8,
    claim: [u8; 32],
    binding: RunBinding,
    job_id: String,
    artifact: ArtifactIdentity,
    files: Vec<FileSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u8,
    request_id: String,
    repository_id: String,
    actor_id: String,
    run_id: String,
    attempt: u32,
    job: String,
    workflow_ref: String,
    workflow_sha: String,
    source_sha: String,
    #[serde(deserialize_with = "file_objects")]
    files: Vec<FileSpec>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct FileSpec {
    path: String,
    entry: String,
    size_bytes: u64,
    sha256: String,
}

fn file_objects<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<FileSpec>, D::Error> {
    #[derive(Deserialize)]
    struct Object(#[serde(deserialize_with = "deserialize_object")] FileSpec);
    Ok(Vec::<Object>::deserialize(deserializer)?
        .into_iter()
        .map(|object| object.0)
        .collect())
}

pub(crate) fn inspect(id: Id, output: &Path) -> output::Record {
    let (journal, claim) = match crate::status::load(id) {
        Ok(saved) => saved,
        Err(error) => return output::Record::status_error(id, None, error, None).into_fetch(),
    };
    let binding = match crate::status::saved_binding(&journal, &claim) {
        Ok(binding) => binding,
        Err(error) => {
            return output::Record::status_error(
                id,
                Some(claim.repository().1.to_string()),
                error,
                None,
            )
            .into_fetch();
        }
    };
    let record = crate::status::bound(id, &claim, binding).into_fetch();
    let Some(interrupt) = Interrupt::install() else {
        return record.fetch_error(Error::WaitSignalUnavailable, None, None);
    };
    let deadline = Instant::now() + FETCH_TIMEOUT;
    let budget = || {
        if interrupt.interrupted() {
            Err(Failure::FetchInterrupted)
        } else {
            let time = deadline.saturating_duration_since(Instant::now());
            if time.is_zero() {
                Err(Failure::FetchTimedOut)
            } else {
                Ok(time)
            }
        }
    };
    match retrieve(&journal, &claim, binding, output, &budget) {
        Ok(retrieval) => record.with_retrieval(retrieval),
        Err(problem) => {
            let (error, reason, retry) = match (budget(), problem) {
                (Err(stop), _) => (Error::Fetch(stop), None, None),
                (_, Problem::Read(reason)) => {
                    (Error::Fetch(Failure::FetchReadFailed), Some(reason), None)
                }
                (_, Problem::Local(error)) => (error, None, None),
                (_, Problem::Artifact(error)) => {
                    let (failure, reason, retry) = artifact_diagnostic(error);
                    (Error::Fetch(failure), reason, retry)
                }
            };
            record.fetch_error(error, reason, retry)
        }
    }
}

enum Problem {
    Read(ReadIssue),
    Local(Error),
    Artifact(ArtifactError),
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Local(Error::Fetch(failure))
    }
}

impl From<ArtifactError> for Problem {
    fn from(error: ArtifactError) -> Self {
        Self::Artifact(error)
    }
}

impl From<crate::journal::ClaimError> for Problem {
    fn from(error: crate::journal::ClaimError) -> Self {
        Self::Local(crate::status::journal_error(error))
    }
}

fn artifact_diagnostic(error: ArtifactError) -> (Failure, Option<ReadIssue>, Option<u64>) {
    match error {
        ArtifactError::AuthenticationRequired | ArtifactError::InvalidCredential => (
            Failure::OutputDownloadFailed,
            Some(ReadIssue::AuthenticationRequired),
            None,
        ),
        ArtifactError::Forbidden => (
            Failure::OutputDownloadFailed,
            Some(ReadIssue::Forbidden),
            None,
        ),
        ArtifactError::RateLimited { retry_after } => (
            Failure::OutputRateLimited,
            None,
            Some(retry_after.as_secs()),
        ),
        ArtifactError::Missing => (Failure::OutputArtifactMissing, None, None),
        ArtifactError::Expired => (Failure::OutputArtifactExpired, None, None),
        ArtifactError::TransportFailure | ArtifactError::UnexpectedStatus(_) => {
            (Failure::OutputDownloadFailed, None, None)
        }
        ArtifactError::StagingFailure => (Failure::OutputDestinationUnavailable, None, None),
        _ => (Failure::InvalidOutputArtifact, None, None),
    }
}

fn retrieve(
    journal: &Journal,
    claim: &Record,
    binding: RunBinding,
    output: &Path,
    budget: &dyn Fn() -> Result<Duration, Failure>,
) -> Result<Retrieval, Problem> {
    if !claim.expects_public_outputs() {
        return Err(Failure::NoPublicOutputs.into());
    }
    let artifact_name = format!(
        "gh-offload-outputs-v1-{}-{}.zip",
        binding.run_id, binding.attempt
    );
    let evidence_name = format!("{}.outputs", claim.request_id);
    let fingerprint = claim.fingerprint();
    let read_evidence = || -> Result<Option<Evidence>, Problem> {
        journal
            .read(&evidence_name)?
            .map(|bytes| {
                let evidence: Evidence =
                    serde_json::from_slice(&bytes).map_err(|_| Failure::OutputEvidenceConflict)?;
                if evidence.version != 1
                    || evidence.claim != fingerprint
                    || evidence.binding != binding
                    || evidence
                        .job_id
                        .parse::<std::num::NonZeroU64>()
                        .ok()
                        .is_none_or(|id| id.to_string() != evidence.job_id)
                    || evidence.artifact.name != artifact_name
                    || !evidence.artifact.is_valid_bounded(OUTPUT_DOWNLOAD.size)
                    || !valid_files(&evidence.files, claim)
                {
                    return Err(Failure::OutputEvidenceConflict.into());
                }
                Ok(evidence)
            })
            .transpose()
    };
    let check_binding = || {
        if claim.binding(journal)? != Some(binding) {
            return Err(Problem::from(Failure::OutputEvidenceConflict));
        }
        Ok(())
    };
    let destination = destination::Destination::open(output)?;
    if destination.exists()? {
        let evidence = read_evidence()?.ok_or(Failure::OutputDestinationOccupied)?;
        destination.verify(&evidence.files, budget)?;
        check_binding()?;
        budget()?;
        return Ok(evidence.retrieval(Retrieved::AlreadyVerified));
    }

    let observer = Observer::new(claim, binding).map_err(Problem::Read)?;
    let timeline = observer
        .read(|| budget().map(Some).map_err(|_| ReadIssue::TransportFailure))
        .map_err(Problem::Read)?;
    let producer = timeline
        .output_producer()
        .ok_or(Failure::UnverifiedOutputUpload)?;
    if observer.exhausted() {
        return Err(Failure::OutputRateLimited.into());
    }
    let artifact_binding = PublicResultBinding::new(
        claim.repository().0,
        claim.repository().1,
        producer.workflow_sha,
        binding.run_id,
        NonZeroU32::new(binding.attempt).ok_or(Failure::OutputEvidenceConflict)?,
    )?;
    let transport_budget = || {
        budget()
            .map(Some)
            .map_err(|_| ArtifactError::TransportFailure)
    };
    let transport = observer.artifact_transport(&transport_budget)?;
    let selected = artifacts::select(
        &artifact_binding,
        &transport,
        &artifact_name,
        OUTPUT_DOWNLOAD,
    )?;
    if let Some(prior) = read_evidence()?
        && (prior.artifact != selected.identity || prior.job_id != producer.job_id)
    {
        return Err(Failure::OutputEvidenceConflict.into());
    }
    let stage = destination.stage()?;
    let mut raw = stage.archive()?;
    selected.download(&transport, &mut raw)?;
    raw.rewind().map_err(destination::local_error)?;
    let files = extract(raw, stage.files(), claim, binding, budget)?;
    stage.verify_layout(&files, budget)?;
    let evidence = Evidence {
        version: 1,
        claim: fingerprint,
        binding,
        job_id: producer.job_id.to_owned(),
        artifact: selected.identity,
        files,
    };
    budget()?;
    check_binding()?;
    let evidence_bytes = serde_json::to_vec(&evidence)
        .map_err(|_| Error::JournalUnavailable)
        .map_err(Problem::Local)?;
    if journal.publish(&evidence_name, &evidence_bytes)? == ClaimStatus::Existing
        && read_evidence()?.as_ref() != Some(&evidence)
    {
        return Err(Failure::OutputEvidenceConflict.into());
    }
    check_binding()?;
    budget()?;
    let state = if destination.publish(&stage)? {
        Retrieved::Published
    } else {
        destination.verify(&evidence.files, budget)?;
        Retrieved::AlreadyVerified
    };
    Ok(evidence.retrieval(state))
}

impl Evidence {
    fn retrieval(self, state: Retrieved) -> Retrieval {
        Retrieval {
            state,
            artifact: self.artifact,
            files: self.files,
        }
    }
}

fn valid_files(files: &[FileSpec], claim: &Record) -> bool {
    if !(1..=MAX_FILES).contains(&files.len()) {
        return false;
    }
    let mut remaining = FILE_LIMIT;
    for (index, file) in files.iter().enumerate() {
        if !valid_path(&file.path)
            || file.entry != format!("file-{:02}", index + 1)
            || file.size_bytes > remaining
            || file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            || files.iter().any(|other| {
                other
                    .path
                    .strip_prefix(&file.path)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            })
        {
            return false;
        }
        remaining -= file.size_bytes;
    }
    files.windows(2).all(|pair| pair[0].path < pair[1].path)
        && claim.matches_public_outputs(
            &files
                .iter()
                .map(|file| file.path.clone())
                .collect::<Vec<_>>(),
        )
}

fn invalid_archive(_: impl std::error::Error) -> Failure {
    Failure::InvalidOutputArtifact
}

fn checked_archive(
    raw: File,
    entries: std::ops::RangeInclusive<usize>,
) -> Result<ZipArchive<File>, Failure> {
    let count = ZipIterable::try_new(&raw, Default::default())
        .map_err(invalid_archive)?
        .len();
    if !entries.contains(&count) {
        return Err(Failure::InvalidOutputArtifact);
    }
    let mut zip = ZipArchive::new(raw).map_err(invalid_archive)?;
    if zip.len() != count || zip.offset() != 0 || !zip.comment().is_empty() {
        return Err(Failure::InvalidOutputArtifact);
    }
    zip.validate_header_consistency().map_err(invalid_archive)?;
    Ok(zip)
}

fn extract(
    raw: File,
    directory: &Path,
    claim: &Record,
    binding: RunBinding,
    budget: &dyn Fn() -> Result<Duration, Failure>,
) -> Result<Vec<FileSpec>, Failure> {
    let mut zip = checked_archive(raw, 2..=MAX_FILES + 1)?;
    let manifest = {
        let file = stored_member(&mut zip, "manifest.json")?;
        if file.size() > MANIFEST_LIMIT {
            return Err(Failure::InvalidOutputArtifact);
        }
        let size = file.size() as usize;
        let mut bytes = Vec::with_capacity(size);
        file.take(MANIFEST_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(invalid_archive)?;
        if bytes.len() != size {
            return Err(Failure::InvalidOutputArtifact);
        }
        let mut decoder = serde_json::Deserializer::from_slice(&bytes);
        let manifest: Manifest = deserialize_object(&mut decoder).map_err(invalid_archive)?;
        decoder.end().map_err(invalid_archive)?;
        manifest
    };

    let intent = &claim.intent;
    if manifest.schema_version != 1
        || manifest.request_id != format!("req_{}", claim.request_id)
        || manifest.repository_id != intent.repository_id.to_string()
        || manifest.actor_id != intent.actor_id.to_string()
        || manifest.run_id != binding.run_id.to_string()
        || manifest.attempt != binding.attempt
        || manifest.job != "public-check"
        || manifest.workflow_ref
            != format!(
                "{}/{WORKFLOW_PATH}@refs/heads/{}",
                intent.repository, intent.branch
            )
        || manifest.workflow_sha != intent.workflow_sha
        || manifest.source_sha != intent.source_sha
        || manifest.files.len() + 1 != zip.len()
        || !valid_files(&manifest.files, claim)
    {
        return Err(Failure::InvalidOutputArtifact);
    }
    for file in &manifest.files {
        let entry = stored_member(&mut zip, &file.entry)?;
        if entry.size() != file.size_bytes {
            return Err(Failure::InvalidOutputArtifact);
        }
        destination::stage_file(directory, file, entry, budget)?;
    }
    Ok(manifest.files)
}

fn stored_member<'a>(
    zip: &'a mut ZipArchive<File>,
    name: &str,
) -> Result<ZipFile<'a, File>, Failure> {
    let file = regular_member(zip, name)?;
    if file.compression() != CompressionMethod::Stored {
        return Err(Failure::InvalidOutputArtifact);
    }
    Ok(file)
}

fn regular_member<'a>(
    zip: &'a mut ZipArchive<File>,
    name: &str,
) -> Result<ZipFile<'a, File>, Failure> {
    let file = zip.by_name(name).map_err(invalid_archive)?;
    let attributes = file.external_attributes();
    let supported = match file.compression() {
        CompressionMethod::Stored => file.compressed_size() == file.size(),
        CompressionMethod::Deflated => true,
        _ => false,
    };
    if file.name_raw() != name.as_bytes()
        || !file.is_file()
        || !file.comment_raw().is_empty()
        || file.extra_data_fields().next().is_some()
        || file.data_start() != file.header_start().checked_add(30 + name.len() as u64)
        || !matches!((attributes >> 16) & 0o170000, 0 | 0o100000)
        || attributes & 0x18 != 0
        || file.encrypted()
        || !supported
    {
        return Err(Failure::InvalidOutputArtifact);
    }
    Ok(file)
}

fn copy_checked(
    mut source: impl Read,
    mut output: impl Write,
    file: &FileSpec,
    budget: &dyn Fn() -> Result<Duration, Failure>,
    source_error: Failure,
) -> Result<(), Failure> {
    let mut remaining = file.size_bytes;
    let mut digest = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        budget()?;
        let limit = (remaining + 1).min(buffer.len() as u64) as usize;
        let read = source
            .read(&mut buffer[..limit])
            .map_err(|_| source_error)?;
        if read == 0 {
            break;
        }
        if read as u64 > remaining {
            return Err(source_error);
        }
        remaining -= read as u64;
        digest.update(&buffer[..read]);
        output
            .write_all(&buffer[..read])
            .map_err(destination::local_error)?;
    }
    if remaining != 0 || artifacts::sha256_hex(&digest.finalize()) != file.sha256 {
        return Err(source_error);
    }
    Ok(())
}
