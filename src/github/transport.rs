use std::collections::HashSet;
use std::env;
use std::time::Duration;

use ureq::http::{HeaderMap, HeaderValue, Response, StatusCode};
use ureq::{Agent, config::Config, tls::TlsConfig};

use super::{Endpoint, InvalidCredential, ReadIssue};

const API: &str = "https://api.github.com";
pub(crate) const API_VERSION: &str = "2026-03-10";
const TOKEN_VAR: &str = "GH_OFFLOAD_GITHUB_TOKEN";
pub(super) const JSON: &str = "application/vnd.github+json";
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(unix)]
mod actions;
pub(crate) mod artifacts;
#[cfg(unix)]
pub(crate) mod logs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod monitor;
#[cfg(unix)]
pub(crate) mod observe;
mod storage;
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

pub(crate) struct Http {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) monitor: monitor::Monitor,
    exhausted: std::cell::Cell<bool>,
    agent: Agent,
    credential: Option<Credential>,
}

impl Http {
    pub(super) fn new(credential: Option<Credential>) -> Self {
        Self {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            monitor: monitor::Monitor::default(),
            exhausted: std::cell::Cell::new(false),
            agent: Self::config(TlsConfig::default()).into(),
            credential,
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.exhausted.get()
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn for_codex() -> Result<Self, ReadIssue> {
        let mut http = Self::authenticated()?;
        http.monitor = monitor::Monitor::open();
        Ok(http)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn resume_after_limit(
        &self,
        timing: &crate::wait::Timing<'_, impl crate::wait::Clock>,
        dispatch: bool,
    ) -> Result<bool, ReadIssue> {
        let resume = self.monitor.retry(timing, dispatch)?;
        if resume {
            self.exhausted.set(false);
        }
        Ok(resume)
    }

    fn note_quota(&self, status: StatusCode, headers: &HeaderMap, secondary: bool) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.monitor.observe(status, headers, secondary);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = (status, secondary);
        if exhausted(headers) {
            self.exhausted.set(true);
        }
    }

    fn config(tls: TlsConfig) -> Config {
        Agent::config_builder()
            .https_only(true)
            .tls_config(tls)
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_global(Some(HTTP_TIMEOUT))
            .user_agent(concat!("gh-offload/", env!("CARGO_PKG_VERSION")))
            .build()
    }

    pub(super) fn has_credential(&self) -> bool {
        self.credential.is_some()
    }

    #[cfg(unix)]
    pub(super) fn matches_installation_token(&self, expected_sha256: &str) -> bool {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;

        self.credential.as_ref().is_some_and(|credential| {
            let token = &credential.0.as_bytes()[b"Bearer ".len()..];
            let mut hex = String::with_capacity(64);
            for byte in Sha256::digest(token) {
                write!(hex, "{byte:02x}").expect("write to string");
            }
            token.starts_with(b"ghs_") && hex == expected_sha256
        })
    }

    #[cfg(unix)]
    pub(crate) fn authenticated() -> Result<Self, ReadIssue> {
        #[cfg(test)]
        if let Some(http) = fixture::http() {
            return Ok(http);
        }
        let credential = Credential::from_environment()
            .map_err(|_| ReadIssue::InvalidCredential)?
            .ok_or(ReadIssue::AuthenticationRequired)?;
        Ok(Self::new(Some(credential)))
    }

    #[cfg(unix)]
    fn post_empty(&self, path: &str) -> Result<u16, ReadIssue> {
        let credential = self
            .credential
            .as_ref()
            .ok_or(ReadIssue::AuthenticationRequired)?;
        let response = self
            .agent
            .post(format!("{API}{path}"))
            .header("Accept", JSON)
            .header("X-GitHub-Api-Version", API_VERSION)
            .header("Authorization", credential.0.clone())
            .send_empty()
            .map_err(|_| ReadIssue::TransportFailure)?;
        Ok(response.status().as_u16())
    }

    /// Send one authenticated JSON POST to a path on the pinned API origin.
    /// Return the bounded response, including its status, without interpreting it.
    #[cfg(unix)]
    pub(crate) fn post_json(
        &self,
        path: &str,
        body: &impl serde::Serialize,
    ) -> Result<super::PostResponse, ReadIssue> {
        const MAX_JSON: usize = 256 * 1024;
        if !path.starts_with('/') || path.starts_with("//") {
            return Err(ReadIssue::InvalidResponse);
        }
        let credential = self
            .credential
            .as_ref()
            .ok_or(ReadIssue::AuthenticationRequired)?;
        let body = serde_json::to_vec(body).map_err(|_| ReadIssue::InvalidResponse)?;
        if body.len() > MAX_JSON {
            return Err(ReadIssue::InvalidResponse);
        }
        let mut response = self
            .agent
            .post(format!("{API}{path}"))
            .header("Accept", JSON)
            .header("Content-Type", "application/json")
            .header("X-GitHub-Api-Version", API_VERSION)
            .header("Authorization", credential.0.clone())
            .send(body.as_slice())
            .map_err(|_| ReadIssue::TransportFailure)?;
        let body = read_body(&mut response, MAX_JSON);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let secondary = false;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let secondary = self.monitor.active
            && response.status() == StatusCode::FORBIDDEN
            && body.as_ref().is_ok_and(|bytes| secondary_limit(bytes));
        self.note_quota(response.status(), response.headers(), secondary);
        Ok(super::PostResponse {
            issue: if secondary {
                Some(ReadIssue::RateLimited)
            } else {
                check_status(response.status(), response.headers()).err()
            },
            status: response.status().as_u16(),
            body: body?,
        })
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn run_metadata(&self, path: &str, budget: Duration) -> Result<Vec<u8>, ReadIssue> {
        let mut response = self.get_response_with_budget(path, JSON, Some(budget))?;
        read_body(&mut response, crate::actions::PAGE_BYTES)
    }

    pub(super) fn get(&self, endpoint: Endpoint<'_>) -> Result<Vec<u8>, ReadIssue> {
        self.get_path(&endpoint.path(), endpoint.media_type())
    }

    pub(super) fn get_path(&self, path: &str, media_type: &str) -> Result<Vec<u8>, ReadIssue> {
        self.get_path_with_budget(path, media_type, None)
    }

    pub(crate) fn get_path_with_budget(
        &self,
        path: &str,
        media_type: &str,
        budget: Option<Duration>,
    ) -> Result<Vec<u8>, ReadIssue> {
        let mut response = self.get_response_with_budget(path, media_type, budget)?;
        if self.exhausted() {
            return Err(ReadIssue::RateLimited);
        }
        read_body(&mut response, 256 * 1024)
    }

    fn get_response_with_budget(
        &self,
        path: &str,
        media_type: &str,
        budget: Option<Duration>,
    ) -> Result<Response<ureq::Body>, ReadIssue> {
        let response = self.request_get(path, media_type, budget)?;
        check_status(response.status(), response.headers())?;
        Ok(response)
    }

    fn request_get(
        &self,
        path: &str,
        media_type: &str,
        budget: Option<Duration>,
    ) -> Result<Response<ureq::Body>, ReadIssue> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.monitor.quota().is_some() {
            self.monitor.check(false)?;
        }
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
        if let Some(budget) = budget {
            request = request
                .config()
                .timeout_global(Some(budget.min(HTTP_TIMEOUT)))
                .build();
        }
        let response = request.call().map_err(|_| ReadIssue::TransportFailure)?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let mut response = response;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.monitor.active
            && response.status() == StatusCode::FORBIDDEN
            && !backoff_requested(response.status(), response.headers())
            && read_body(&mut response, 8192).is_ok_and(|body| secondary_limit(&body))
        {
            self.note_quota(response.status(), response.headers(), true);
            return Err(ReadIssue::RateLimited);
        }
        self.note_quota(response.status(), response.headers(), false);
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

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn secondary_limit(bytes: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Message {
        message: String,
    }
    bytes.len() <= 8192
        && serde_json::from_slice::<Message>(bytes).is_ok_and(|m| {
            m.message
                .to_ascii_lowercase()
                .starts_with("you have exceeded a secondary rate limit")
        })
}

fn exhausted(headers: &HeaderMap) -> bool {
    headers
        .get_all("x-ratelimit-remaining")
        .iter()
        .any(|value| value == "0")
}

fn backoff_requested(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || exhausted(headers)
        || headers.contains_key("retry-after")
}

fn check_status(status: StatusCode, headers: &HeaderMap) -> Result<(), ReadIssue> {
    match status.as_u16() {
        200 => Ok(()),
        _ if backoff_requested(status, headers) => Err(ReadIssue::RateLimited),
        300..=399 => Err(ReadIssue::Redirected),
        401 => Err(ReadIssue::AuthenticationRequired),
        403 => Err(ReadIssue::Forbidden),
        404 => Err(ReadIssue::MissingOrInaccessible),
        _ => Err(ReadIssue::UnexpectedStatus),
    }
}

#[derive(Default)]
pub(crate) struct PageLinks {
    pub(crate) next: Option<u32>,
    pub(crate) last: Option<u32>,
}

fn page_links(
    headers: &HeaderMap,
    current: u32,
    link_page: impl Fn(&str) -> Option<u32>,
) -> Result<PageLinks, ReadIssue> {
    let mut relations = HashSet::new();
    let mut links = PageLinks::default();
    for header in headers.get_all("link") {
        for link in header
            .to_str()
            .map_err(|_| ReadIssue::InvalidPagination)?
            .split(',')
        {
            let (target, relation) = link
                .trim()
                .strip_prefix('<')
                .and_then(|link| link.split_once('>'))
                .ok_or(ReadIssue::InvalidPagination)?;
            let relation = relation
                .trim()
                .strip_prefix(';')
                .and_then(|value| value.trim().strip_prefix("rel=\""))
                .and_then(|value| value.strip_suffix('"'))
                .ok_or(ReadIssue::InvalidPagination)?;
            let page = link_page(target).ok_or(ReadIssue::InvalidPagination)?;
            let valid = match relation {
                "first" => page == 1,
                "prev" => page.checked_add(1) == Some(current),
                "last" => {
                    links.last = Some(page);
                    page >= current
                }
                "next" => {
                    links.next = Some(page);
                    current.checked_add(1) == Some(page)
                }
                _ => false,
            };
            if !valid || !relations.insert(relation) {
                return Err(ReadIssue::InvalidPagination);
            }
        }
    }
    Ok(links)
}

#[cfg(test)]
mod tests;

#[cfg(all(test, unix))]
pub(crate) mod fixture;
