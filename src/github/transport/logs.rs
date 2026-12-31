use std::io::Read;
use std::num::NonZeroU64;

use ureq::http::{StatusCode, header};

use super::{Endpoint, Http, JSON, ReadIssue, check_status, storage};
use crate::github::parse_repository;
use crate::request::{Repository, Visibility};

pub(crate) const LOG_LIMIT: usize = 1024 * 1024;

pub(crate) fn verify_public_repository(
    http: &Http,
    (repo, repo_id): (&str, NonZeroU64),
) -> Result<(), ReadIssue> {
    if !http.has_credential() {
        return Ok(());
    }
    let repo = Repository::parse(repo).map_err(|_| ReadIssue::InvalidResponse)?;
    let metadata = parse_repository(&repo, &http.get(Endpoint::Repository(&repo))?)?;
    if metadata.id.nonzero() != repo_id {
        return Err(ReadIssue::IdentityMismatch);
    }
    if metadata.visibility != Visibility::Public {
        return Err(ReadIssue::PublicLogRepositoryNotPublic);
    }
    Ok(())
}

pub(crate) fn download(
    http: &Http,
    repository: (&str, NonZeroU64),
    job: NonZeroU64,
) -> Result<Vec<u8>, ReadIssue> {
    let (repo, _) = repository;
    let response = http.request_get(
        &format!("/repos/{repo}/actions/jobs/{job}/logs"),
        JSON,
        None,
    )?;
    match response.status() {
        StatusCode::FOUND => {}
        StatusCode::NOT_FOUND => return Err(ReadIssue::PublicLogUnavailable),
        StatusCode::GONE => return Err(ReadIssue::PublicLogExpired),
        status => {
            check_status(status, response.headers())?;
            return Err(ReadIssue::InvalidLogResponse);
        }
    }

    let uri = storage::single_header(response.headers(), header::LOCATION)
        .ok()
        .flatten()
        .and_then(|location| {
            storage::signed_uri(location, |host| {
                storage::result_host(host) || host == "pipelines.actions.githubusercontent.com"
            })
        })
        .ok_or(ReadIssue::UnsafeLogRedirect)?;
    verify_public_repository(http, repository)?;
    let mut response = storage::agent()
        .get(uri)
        .call()
        .map_err(|_| ReadIssue::TransportFailure)?;
    let status = response.status();
    let headers = response.headers();
    match status {
        StatusCode::OK => {}
        StatusCode::GONE => return Err(ReadIssue::PublicLogExpired),
        StatusCode::FORBIDDEN if headers.contains_key("retry-after") => {
            return Err(ReadIssue::RateLimited);
        }
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => {
            return Err(ReadIssue::PublicLogUnavailable);
        }
        status if status.is_redirection() => return Err(ReadIssue::UnsafeLogRedirect),
        _ => check_status(status, headers)?,
    }
    let header =
        |name| storage::single_header(headers, name).map_err(|_| ReadIssue::InvalidLogResponse);
    if header(header::CONTENT_ENCODING)?
        .is_some_and(|encoding| !encoding.eq_ignore_ascii_case("identity"))
        || header(header::CONTENT_TYPE)?.is_some_and(|value| {
            let media_type = value.split(';').next().unwrap_or_default().trim();
            !media_type.eq_ignore_ascii_case("text/plain")
                && !media_type.eq_ignore_ascii_case("application/octet-stream")
        })
    {
        return Err(ReadIssue::InvalidLogResponse);
    }

    let length = header(header::CONTENT_LENGTH)?
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| ReadIssue::InvalidLogResponse)?;
    if length.is_some() && headers.contains_key(header::TRANSFER_ENCODING) {
        return Err(ReadIssue::InvalidLogResponse);
    }
    let limit = (LOG_LIMIT + 1) as u64;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| ReadIssue::InvalidLogResponse)?;
    if length.is_some_and(|length| bytes.len() as u64 != length.min(limit)) {
        return Err(ReadIssue::InvalidLogResponse);
    }
    if bytes.is_empty() {
        return Err(ReadIssue::PublicLogUnavailable);
    }
    Ok(bytes)
}
