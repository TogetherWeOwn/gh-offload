use std::io::{Read, Write};
use std::num::NonZeroU64;
use std::time::Duration;

use sha2::{Digest, Sha256, digest::Output};
use time::OffsetDateTime;
use ureq::http::{HeaderMap, Response, StatusCode, Uri, header};
use ureq::{Agent, Body, tls::TlsConfig};

use super::{API, Credential, HTTP_TIMEOUT, Http, JSON, PageLinks, page_links, read_body};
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
        let default_storage = || Http::config(TlsConfig::default()).into();
        #[cfg(all(test, unix))]
        let storage = super::fixture::storage().unwrap_or_else(default_storage);
        #[cfg(not(all(test, unix)))]
        let storage = default_storage();
        Ok(Self {
            api,
            storage,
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
        check_status(&response, StatusCode::OK)?;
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
            .map_err(|_| ArtifactError::TransportFailure)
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
    if raw.len() > 8192 || raw.contains('#') {
        return None;
    }
    let uri: Uri = raw.parse().ok()?;
    let authority = uri.authority()?;
    let host = authority.host();
    let valid_authority =
        authority.as_str() == host || authority.as_str().strip_suffix(":443") == Some(host);
    if uri.scheme_str() != Some("https")
        || !valid_authority
        || uri.path() == "/"
        || uri.query().is_none_or(str::is_empty)
    {
        return None;
    }

    let blob_account = host
        .strip_prefix("productionresultssa")
        .and_then(|host| host.strip_suffix(".blob.core.windows.net"))
        .and_then(canonical_number);
    if host != "results-receiver.actions.githubusercontent.com"
        && !matches!(blob_account, Some(0..=19 | 30..=49 | 100..=199))
    {
        return None;
    }
    Some(uri)
}

fn single_header(
    headers: &HeaderMap,
    name: header::HeaderName,
) -> Result<Option<&str>, ArtifactError> {
    let mut values = headers.get_all(name).iter();
    let first = values
        .next()
        .map(|value| value.to_str())
        .transpose()
        .map_err(|_| ArtifactError::InvalidResponse)?;
    if values.next().is_some() {
        return Err(ArtifactError::InvalidResponse);
    }
    Ok(first)
}

fn check_status(response: &Response<Body>, expected: StatusCode) -> Result<(), ArtifactError> {
    let status = response.status();
    let headers = response.headers();
    if status == expected {
        return Ok(());
    }
    Err(match status.as_u16() {
        401 => ArtifactError::AuthenticationRequired,
        403 if exhausted(headers) || headers.contains_key("retry-after") => limit_error(headers),
        403 => ArtifactError::Forbidden,
        404 => ArtifactError::Missing,
        410 => ArtifactError::Expired,
        429 => limit_error(headers),
        other => ArtifactError::UnexpectedStatus(other),
    })
}

fn exhausted(headers: &HeaderMap) -> bool {
    headers
        .get_all("x-ratelimit-remaining")
        .iter()
        .any(|value| value == "0")
}

fn limit_error(headers: &HeaderMap) -> ArtifactError {
    let seconds = |name| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok()?.parse::<u64>().ok())
            .max()
    };
    let reset = if exhausted(headers) {
        seconds("x-ratelimit-reset").map(|reset| {
            let now = OffsetDateTime::now_utc().unix_timestamp().max(0) as u64;
            reset.saturating_sub(now)
        })
    } else {
        None
    };
    ArtifactError::RateLimited {
        retry_after: Duration::from_secs(
            seconds("retry-after")
                .into_iter()
                .chain(reset)
                .max()
                .unwrap_or(60),
        ),
    }
}

#[cfg(test)]
mod tests;
