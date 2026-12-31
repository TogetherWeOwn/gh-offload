use std::env;
use std::time::Duration;

use ureq::Agent;
use ureq::http::{HeaderMap, HeaderValue, Response, StatusCode};

use super::{Endpoint, InvalidCredential, ReadIssue};

const API: &str = "https://api.github.com";
pub(crate) const API_VERSION: &str = "2026-03-10";
const TOKEN_VAR: &str = "GH_OFFLOAD_GITHUB_TOKEN";
pub(super) const JSON: &str = "application/vnd.github+json";

#[cfg(unix)]
mod actions;
#[cfg(unix)]
pub(crate) use actions::RunReader;

pub(super) struct Credential(HeaderValue);

impl Credential {
    pub(super) fn from_environment() -> Result<Option<Self>, InvalidCredential> {
        env::var_os(TOKEN_VAR)
            .map(|value| {
                let text = value.to_str().ok_or(InvalidCredential)?;
                Self::parse(text)
            })
            .transpose()
    }

    fn parse(token: &str) -> Result<Self, InvalidCredential> {
        if token.is_empty()
            || token.len() > 1024
            || !token.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
            })
        {
            return Err(InvalidCredential);
        }
        let mut header =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| InvalidCredential)?;
        header.set_sensitive(true);
        Ok(Self(header))
    }
}

pub(super) struct Http {
    agent: Agent,
    credential: Option<Credential>,
}

impl Http {
    pub(super) fn new(credential: Option<Credential>) -> Self {
        let config = Agent::config_builder()
            .https_only(true)
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(5)))
            .user_agent(concat!("gh-offload/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: config.into(),
            credential,
        }
    }

    pub(super) fn has_credential(&self) -> bool {
        self.credential.is_some()
    }

    pub(super) fn get(&self, endpoint: Endpoint<'_>) -> Result<Vec<u8>, ReadIssue> {
        self.get_path(&endpoint.path(), endpoint.media_type())
    }

    pub(super) fn get_path(&self, path: &str, media_type: &str) -> Result<Vec<u8>, ReadIssue> {
        let mut response = self.get_response(path, media_type)?;
        read_body(&mut response, 256 * 1024)
    }

    fn get_response(
        &self,
        path: &str,
        media_type: &str,
    ) -> Result<Response<ureq::Body>, ReadIssue> {
        let url = format!("{API}{path}");
        let mut request = self
            .agent
            .get(&url)
            .header("Accept", media_type)
            .header("X-GitHub-Api-Version", API_VERSION)
            .header("Cache-Control", "no-cache");
        if let Some(credential) = &self.credential {
            request = request.header("Authorization", credential.0.clone());
        }
        let response = request.call().map_err(|_| ReadIssue::TransportFailure)?;
        check_status(response.status(), response.headers())?;
        Ok(response)
    }
}

fn read_body(response: &mut Response<ureq::Body>, limit: usize) -> Result<Vec<u8>, ReadIssue> {
    response
        .body_mut()
        .with_config()
        .limit(limit as u64)
        .read_to_vec()
        .map_err(|_| ReadIssue::InvalidResponse)
}

fn check_status(status: StatusCode, headers: &HeaderMap) -> Result<(), ReadIssue> {
    match status.as_u16() {
        200 => Ok(()),
        300..=399 => Err(ReadIssue::Redirected),
        401 => Err(ReadIssue::AuthenticationRequired),
        403 if headers
            .get("x-ratelimit-remaining")
            .is_some_and(|value| value == "0")
            || headers.contains_key("retry-after") =>
        {
            Err(ReadIssue::RateLimited)
        }
        403 => Err(ReadIssue::Forbidden),
        404 => Err(ReadIssue::MissingOrInaccessible),
        429 => Err(ReadIssue::RateLimited),
        _ => Err(ReadIssue::UnexpectedStatus),
    }
}

#[cfg(test)]
mod tests;
