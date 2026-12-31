//! Read a bounded result artifact for an already-approved public Actions run.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use zip::{CompressionMethod, ZipArchive};

use crate::github::transport::{Credential, Http, artifacts::ArtifactTransport};
use crate::request::{CommitSha, Repository};

pub(crate) const ZIP_LIMIT: usize = 256 * 1024;
const RESULT_LIMIT: usize = 16 * 1024;
pub(crate) const PAGE_SIZE: u32 = 20;
const MAX_PAGES: u32 = 5;

pub struct PublicResultBinding {
    repository: Repository,
    repository_id: NonZeroU64,
    workflow_head_sha: CommitSha,
    run_id: NonZeroU64,
    attempt: NonZeroU32,
}

impl PublicResultBinding {
    /// Use the canonical GitHub repository and the workflow run's HEAD SHA.
    /// The caller must establish that the binding belongs to the approved public workflow.
    /// The run and its HEAD repository must both belong to `repository_id`.
    pub fn new(
        repository: &str,
        repository_id: NonZeroU64,
        workflow_head_sha: &str,
        run_id: NonZeroU64,
        attempt: NonZeroU32,
    ) -> Result<Self, ArtifactError> {
        Ok(Self {
            repository: Repository::parse(repository).map_err(|_| ArtifactError::InvalidBinding)?,
            repository_id,
            workflow_head_sha: CommitSha::parse(workflow_head_sha)
                .ok_or(ArtifactError::InvalidBinding)?,
            run_id,
            attempt,
        })
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactIdentity {
    pub id: NonZeroU64,
    pub name: String,
    /// Lowercase GitHub SHA-256 digest, including the `sha256:` prefix.
    pub digest: String,
    pub archive_size: usize,
}

#[cfg(unix)]
impl ArtifactIdentity {
    pub(crate) fn is_valid(&self) -> bool {
        (1..=ZIP_LIMIT).contains(&self.archive_size)
            && self.digest.strip_prefix("sha256:").is_some_and(|hex| {
                hex.len() == 64
                    && hex
                        .bytes()
                        .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            })
    }
}

pub struct VerifiedArtifact {
    pub identity: ArtifactIdentity,
    /// Raw receipt bytes for the caller's result protocol validator.
    pub result_json: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactError {
    InvalidBinding,
    InvalidCredential,
    AuthenticationRequired,
    Forbidden,
    RateLimited { retry_after: Duration },
    TransportFailure,
    UnexpectedStatus(u16),
    InvalidResponse,
    IncompleteListing,
    ListingLimit,
    Ambiguous,
    IdentityMismatch,
    Missing,
    Expired,
    MissingDigest,
    InvalidDigest,
    UnsafeRedirect,
    SizeLimit,
    SizeMismatch,
    DigestMismatch,
    InvalidArchive,
}

/// Read the exact result for the trusted binding with an Actions read credential.
/// The token is sent only to GitHub's pinned REST API. The receipt is returned in memory.
/// A successful transfer still requires result protocol validation by the caller.
pub fn read_public_result(
    binding: &PublicResultBinding,
    token: &str,
) -> Result<VerifiedArtifact, ArtifactError> {
    let credential = Credential::parse(token).map_err(|_| ArtifactError::InvalidCredential)?;
    let http = Http::new(Some(credential));
    read_with(binding, &ArtifactTransport::new(&http, &|| Ok(None))?)
}

pub(crate) fn read_with(
    binding: &PublicResultBinding,
    transport: &ArtifactTransport<'_>,
) -> Result<VerifiedArtifact, ArtifactError> {
    let name = format!(
        "gh-offload-result-v1-{}-{}",
        binding.run_id, binding.attempt
    );
    let (repo, repo_id, run_id) = (
        binding.repository.as_str(),
        binding.repository_id,
        binding.run_id,
    );
    let mut ids = HashSet::new();
    let mut selected = None;
    let mut total_count = None;
    for page in 1..=MAX_PAGES {
        let (body, links) = transport.list(repo, repo_id, run_id, page)?;
        let listed: Listing =
            serde_json::from_slice(&body).map_err(|_| ArtifactError::InvalidResponse)?;
        let count = listed.total_count;
        if count > MAX_PAGES * PAGE_SIZE {
            return Err(ArtifactError::ListingLimit);
        }
        let last_page = count.div_ceil(PAGE_SIZE).max(1);
        let page_count = count.saturating_sub((page - 1) * PAGE_SIZE).min(PAGE_SIZE);
        if total_count
            .replace(count)
            .is_some_and(|total| total != count)
            || listed.artifacts.len() != page_count as usize
            || links.next != (page < last_page).then_some(page + 1)
            || links.last.is_some_and(|last| last != last_page)
        {
            return Err(ArtifactError::IncompleteListing);
        }
        for item in listed.artifacts {
            if !ids.insert(item.id) {
                return Err(ArtifactError::Ambiguous);
            }
            if item.workflow_run.id != run_id
                || item.workflow_run.repository_id != repo_id
                || item.workflow_run.head_repository_id != repo_id
                || !binding
                    .workflow_head_sha
                    .matches(&item.workflow_run.head_sha)
            {
                return Err(ArtifactError::IdentityMismatch);
            }
            if item.name == name && selected.replace(item).is_some() {
                return Err(ArtifactError::Ambiguous);
            }
        }
        if links.next.is_none() {
            break;
        }
    }

    let item = selected.ok_or(ArtifactError::Missing)?;
    let expiry = OffsetDateTime::parse(&item.expires_at, &Rfc3339)
        .map_err(|_| ArtifactError::InvalidResponse)?;
    if item.expired || expiry <= OffsetDateTime::now_utc() {
        return Err(ArtifactError::Expired);
    }
    let archive_size = usize::try_from(item.size_in_bytes)
        .ok()
        .filter(|&size| size <= ZIP_LIMIT)
        .ok_or(ArtifactError::SizeLimit)?;
    if archive_size == 0 {
        return Err(ArtifactError::SizeMismatch);
    }
    let digest = item.digest.ok_or(ArtifactError::MissingDigest)?;
    let hex = digest
        .strip_prefix("sha256:")
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or(ArtifactError::InvalidDigest)?;

    let zip = transport.download(repo, item.id, archive_size)?;
    if expiry <= OffsetDateTime::now_utc() {
        return Err(ArtifactError::Expired);
    }
    let mut actual_hex = String::with_capacity(64);
    for byte in Sha256::digest(&zip).iter() {
        write!(actual_hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    if !hex.eq_ignore_ascii_case(&actual_hex) {
        return Err(ArtifactError::DigestMismatch);
    }
    let result_json = read_zip(&zip)?;
    Ok(VerifiedArtifact {
        identity: ArtifactIdentity {
            id: item.id,
            name,
            digest: digest.to_ascii_lowercase(),
            archive_size,
        },
        result_json,
    })
}

#[derive(Deserialize)]
struct Listing {
    total_count: u32,
    artifacts: Vec<ListedArtifact>,
}

#[derive(Deserialize)]
struct ListedArtifact {
    id: NonZeroU64,
    name: String,
    size_in_bytes: u64,
    expired: bool,
    expires_at: String,
    digest: Option<String>,
    workflow_run: ListedRun,
}

#[derive(Deserialize)]
struct ListedRun {
    id: NonZeroU64,
    repository_id: NonZeroU64,
    head_repository_id: NonZeroU64,
    head_sha: String,
}

fn read_zip(bytes: &[u8]) -> Result<Vec<u8>, ArtifactError> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|_| ArtifactError::InvalidArchive)?;
    if archive.len() != 1 || archive.offset() != 0 {
        return Err(ArtifactError::InvalidArchive);
    }
    archive
        .validate_header_consistency()
        .map_err(|_| ArtifactError::InvalidArchive)?;
    let file = archive
        .by_index(0)
        .map_err(|_| ArtifactError::InvalidArchive)?;
    let attributes = file.external_attributes();
    let unix_file_type = (attributes >> 16) & 0o170000;
    if file.name_raw() != b"result.json"
        || !file.is_file()
        || !matches!(unix_file_type, 0 | 0o100000)
        || attributes & 0x18 != 0
        || file.encrypted()
        || !matches!(
            file.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        )
    {
        return Err(ArtifactError::InvalidArchive);
    }
    if file.size() > RESULT_LIMIT as u64 {
        return Err(ArtifactError::SizeLimit);
    }

    let expected = file.size() as usize;
    let mut result = Vec::with_capacity(expected);
    file.take((RESULT_LIMIT + 1) as u64)
        .read_to_end(&mut result)
        .map_err(|_| ArtifactError::InvalidArchive)?;
    if result.len() > RESULT_LIMIT {
        return Err(ArtifactError::SizeLimit);
    }
    if result.len() != expected {
        return Err(ArtifactError::SizeMismatch);
    }
    Ok(result)
}
