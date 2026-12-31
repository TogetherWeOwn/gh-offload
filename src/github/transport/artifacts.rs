use std::io::{Read, Write};
use std::num::NonZeroU64;
use std::time::{Duration, UNIX_EPOCH};

use sha2::{Digest, Sha256, digest::Output};
use time::OffsetDateTime;
use ureq::http::{HeaderMap, Response, StatusCode, Uri, header};
use ureq::{Agent, Body};

use super::storage;
use super::{
    API, Credential, HTTP_TIMEOUT, Http, JSON, PageLinks, exhausted, page_links, read_body,
};
use crate::actions::artifacts::{ArtifactError, ArtifactIdentity, DownloadLimits, PAGE_SIZE};

const PAGE_LIMIT: usize = 128 * 1024;

pub(crate) fn authenticated_api(token: &str) -> Result<Http, ArtifactError> {
    let credential = Credential::parse(token).map_err(|_| ArtifactError::InvalidCredential)?;
    Ok(Http::new(Some(credential)))
}

pub(crate) struct ArtifactTransport<'a> {
    api: &'a Http,
    storage: Agent,
    budget: &'a dyn Fn() -> Result<Option<Duration>, ArtifactError>,
}

impl<'a> ArtifactTransport<'a> {
    pub(crate) fn new(
        api: &'a Http,
        budget: &'a dyn Fn() -> Result<Option<Duration>, ArtifactError>,
    ) -> Result<Self, ArtifactError> {
        if !api.has_credential() {
            return Err(ArtifactError::AuthenticationRequired);
        }
        Ok(Self {
            api,
            storage: storage::agent(),
            budget,
        })
    }

    pub(crate) fn list(
        &self,
        repo: &str,
        repo_id: NonZeroU64,
        run_id: NonZeroU64,
        page: u32,
    ) -> Result<(Vec<u8>, PageLinks), ArtifactError> {
        let suffix = format!("/actions/runs/{run_id}/artifacts");
        let route = format!("/repos/{repo}{suffix}");
        let id_route = format!("/repositories/{repo_id}{suffix}");
        let mut response = self.api_get(&format!("{route}?per_page={PAGE_SIZE}&page={page}"))?;
        check_status(&response, StatusCode::OK)?;
        if exhausted(response.headers()) {
            return Err(limit_error(response.headers()));
        }
        let links = page_links(response.headers(), page, |target| {
            let (path, query) = target.strip_prefix(API)?.split_once('?')?;
            if !path.eq_ignore_ascii_case(&route) && path != id_route {
                return None;
            }
            link_page(query)
        })
        .map_err(|_| ArtifactError::IncompleteListing)?;
        let body =
            read_body(&mut response, PAGE_LIMIT).map_err(|_| ArtifactError::InvalidResponse)?;
        Ok((body, links))
    }

    pub(crate) fn download(
        &self,
        repo: &str,
        identity: &ArtifactIdentity,
        limits: DownloadLimits,
        output: &mut impl Write,
    ) -> Result<Output<Sha256>, ArtifactError> {
        let id = identity.id;
        let expected_size = identity.archive_size;
        let redirect = self.api_get(&format!("/repos/{repo}/actions/artifacts/{id}/zip"))?;
        check_status(&redirect, StatusCode::FOUND)?;
        let raw = single_header(redirect.headers(), header::LOCATION)
            .ok()
            .flatten()
            .ok_or(ArtifactError::UnsafeRedirect)?;
        let uri = storage_uri(raw).ok_or(ArtifactError::UnsafeRedirect)?;
        let mut request = self.storage.get(uri);
        let timeout = limits.timeout.unwrap_or(HTTP_TIMEOUT);
        request = request
            .config()
            .timeout_global(Some(
                (self.budget)()?.map_or(timeout, |left| left.min(timeout)),
            ))
            .build();
        let mut response = request
            .call()
            .map_err(|_| ArtifactError::TransportFailure)?;
        let status = check_status(&response, StatusCode::OK);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Err(ArtifactError::RateLimited { retry_after }) = &status {
            self.api.monitor.note_storage_limit(*retry_after);
        }
        status?;
        if single_header(response.headers(), header::CONTENT_ENCODING)?
            .is_some_and(|encoding| !encoding.eq_ignore_ascii_case("identity"))
        {
            return Err(ArtifactError::InvalidResponse);
        }
        if let Some(length) = single_header(response.headers(), header::CONTENT_LENGTH)? {
            let length = length
                .parse::<u64>()
                .map_err(|_| ArtifactError::InvalidResponse)?;
            if length > limits.size as u64 {
                return Err(ArtifactError::SizeLimit);
            }
            if length != expected_size as u64 {
                return Err(ArtifactError::SizeMismatch);
            }
        }

        let mut digest = Sha256::new();
        let mut body = response.body_mut().as_reader();
        let mut buffer = [0; 32 * 1024];
        let mut size = 0;
        loop {
            (self.budget)()?;
            let next = buffer.len().min(expected_size - size + 1);
            let count = body
                .read(&mut buffer[..next])
                .map_err(|_| limits.body_error)?;
            if count == 0 {
                break;
            }
            size += count;
            if size > limits.size {
                return Err(ArtifactError::SizeLimit);
            }
            if size > expected_size {
                return Err(ArtifactError::SizeMismatch);
            }
            output
                .write_all(&buffer[..count])
                .map_err(|_| ArtifactError::StagingFailure)?;
            digest.update(&buffer[..count]);
        }
        if size != expected_size {
            return Err(ArtifactError::SizeMismatch);
        }
        Ok(digest.finalize())
    }

    fn api_get(&self, path: &str) -> Result<Response<Body>, ArtifactError> {
        self.api
            .request_get(path, JSON, (self.budget)()?)
            .map_err(|issue| match issue {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                super::ReadIssue::RateLimited => ArtifactError::RateLimited {
                    retry_after: Duration::from_secs(self.api.monitor.delay(false).unwrap_or(1)),
                },
                _ => ArtifactError::TransportFailure,
            })
    }
}

fn link_page(query: &str) -> Option<u32> {
    let (left, right) = query.split_once('&')?;
    let (size, page) = if left.starts_with("per_page=") {
        (left, right)
    } else {
        (right, left)
    };
    if size.strip_prefix("per_page=")? != PAGE_SIZE.to_string() {
        return None;
    }
    canonical_number(page.strip_prefix("page=")?).filter(|page| *page > 0)
}

fn canonical_number(s: &str) -> Option<u32> {
    let number: u32 = s.parse().ok()?;
    (number.to_string() == s).then_some(number)
}

fn storage_uri(raw: &str) -> Option<Uri> {
    storage::signed_uri(raw, storage::result_host)
}

fn single_header(
    headers: &HeaderMap,
    name: header::HeaderName,
) -> Result<Option<&str>, ArtifactError> {
    storage::single_header(headers, name).map_err(|_| ArtifactError::InvalidResponse)
}

fn check_status(response: &Response<Body>, expected: StatusCode) -> Result<(), ArtifactError> {
    let status = response.status();
    let headers = response.headers();
    // Retry-After on a valid redirect applies before following Location.
    // A final unit of API quota alone still permits the separate storage read.
    if status == expected && !(status.is_redirection() && headers.contains_key(header::RETRY_AFTER))
    {
        return Ok(());
    }
    if super::backoff_requested(status, headers) {
        return Err(limit_error(headers));
    }
    Err(match status.as_u16() {
        401 => ArtifactError::AuthenticationRequired,
        403 => ArtifactError::Forbidden,
        404 => ArtifactError::Missing,
        410 => ArtifactError::Expired,
        other => ArtifactError::UnexpectedStatus(other),
    })
}

fn limit_error(headers: &HeaderMap) -> ArtifactError {
    let now = OffsetDateTime::now_utc().unix_timestamp().max(0) as u64;
    limit_error_at(headers, now)
}

fn limit_error_at(headers: &HeaderMap, now: u64) -> ArtifactError {
    ArtifactError::RateLimited {
        retry_after: Duration::from_secs(retry_seconds_at(headers, now)),
    }
}

pub(super) fn retry_seconds_at(headers: &HeaderMap, now: u64) -> u64 {
    let date = |text| {
        httpdate::parse_http_date(text)
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|value| value.as_secs())
    };
    // Round down the reference time so callers never reconnect a fraction
    // of a second early. A fast local clock must not shorten a server delay.
    let now = headers
        .get(header::DATE)
        .and_then(|value| date(value.to_str().ok()?))
        .map_or(now, |server| server.min(now));
    let delays = headers
        .get_all(header::RETRY_AFTER)
        .iter()
        .filter_map(|value| {
            let value = value.to_str().ok()?.trim();
            value
                .parse::<u64>()
                .ok()
                .or_else(|| date(value).map(|due| due.saturating_sub(now)))
        });
    let reset = if exhausted(headers) {
        headers
            .get_all("x-ratelimit-reset")
            .iter()
            .filter_map(|value| value.to_str().ok()?.parse::<u64>().ok())
            .max()
            .map(|reset| reset.saturating_sub(now))
    } else {
        None
    };
    delays.chain(reset).max().unwrap_or(60)
}

#[cfg(test)]
mod tests;
