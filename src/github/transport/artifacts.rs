use std::io::Read;
use std::num::NonZeroU64;
use std::time::Duration;

use time::OffsetDateTime;
use ureq::http::{HeaderMap, Response, StatusCode, Uri, header};
use ureq::{Agent, Body, tls::TlsConfig};

use super::{API, Credential, HTTP_TIMEOUT, Http, JSON, PageLinks, page_links, read_body};
use crate::actions::artifacts::{ArtifactError, PAGE_SIZE, ZIP_LIMIT};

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
        id: NonZeroU64,
        expected_size: usize,
    ) -> Result<Vec<u8>, ArtifactError> {
        let redirect = self.api_get(&format!("/repos/{repo}/actions/artifacts/{id}/zip"))?;
        check_status(&redirect, StatusCode::FOUND)?;
        let raw = single_header(redirect.headers(), header::LOCATION)
            .ok()
            .flatten()
            .ok_or(ArtifactError::UnsafeRedirect)?;
        let uri = storage_uri(raw).ok_or(ArtifactError::UnsafeRedirect)?;
        let mut request = self.storage.get(uri);
        if let Some(budget) = (self.budget)()? {
            request = request
                .config()
                .timeout_global(Some(budget.min(HTTP_TIMEOUT)))
                .build();
        }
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
            if length > ZIP_LIMIT as u64 {
                return Err(ArtifactError::SizeLimit);
            }
            if length != expected_size as u64 {
                return Err(ArtifactError::SizeMismatch);
            }
        }

        let mut zip = Vec::with_capacity(expected_size.min(ZIP_LIMIT));
        response
            .body_mut()
            .as_reader()
            .take((ZIP_LIMIT + 1) as u64)
            .read_to_end(&mut zip)
            .map_err(|_| ArtifactError::InvalidResponse)?;
        if zip.len() > ZIP_LIMIT {
            return Err(ArtifactError::SizeLimit);
        }
        if zip.len() != expected_size {
            return Err(ArtifactError::SizeMismatch);
        }
        Ok(zip)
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
