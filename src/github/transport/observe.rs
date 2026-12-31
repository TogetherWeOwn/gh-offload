use std::cell::Cell;
use std::num::NonZeroU64;
use std::time::Duration;

use super::{API, Credential, Http, JSON, ReadIssue, actions::next_page, read_body};
use crate::actions::RunBinding;
use ureq::http::Response;

pub(crate) const JOBS_PER_PAGE: usize = 20;
const PAGE_BYTES: usize = 1024 * 1024;

pub(crate) struct AttemptReader {
    http: Http,
    run_route: String,
    jobs_route: String,
    repository_id_jobs_route: String,
    exhausted: Cell<bool>,
}

impl AttemptReader {
    pub(crate) fn new(
        (repository, repo_id): (&str, NonZeroU64),
        binding: RunBinding,
    ) -> Result<Self, ReadIssue> {
        #[cfg(test)]
        let fixture = super::fixture::http();
        #[cfg(not(test))]
        let fixture = None;
        let http = match fixture {
            Some(http) => http,
            None => {
                Http::new(Credential::from_environment().map_err(|_| ReadIssue::InvalidCredential)?)
            }
        };
        Ok(Self::with_http(repository, repo_id, binding, http))
    }

    pub(crate) fn public((repository, repo_id): (&str, NonZeroU64), binding: RunBinding) -> Self {
        #[cfg(test)]
        if let Some(mut http) = super::fixture::http() {
            http.credential = None;
            return Self::with_http(repository, repo_id, binding, http);
        }
        Self::with_http(repository, repo_id, binding, Http::new(None))
    }

    fn with_http(repository: &str, repo_id: NonZeroU64, binding: RunBinding, http: Http) -> Self {
        let suffix = format!(
            "/actions/runs/{}/attempts/{}",
            binding.run_id, binding.attempt
        );
        let run_route = format!("/repos/{repository}{suffix}");
        Self {
            http,
            jobs_route: format!("{run_route}/jobs"),
            repository_id_jobs_route: format!("/repositories/{repo_id}{suffix}/jobs"),
            run_route,
            exhausted: Cell::new(false),
        }
    }

    pub(crate) fn http(&self) -> &Http {
        &self.http
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.exhausted.get()
    }

    fn get(
        &self,
        route: &str,
        budget: Option<Duration>,
    ) -> Result<Response<ureq::Body>, ReadIssue> {
        if self.exhausted() {
            return Err(ReadIssue::RateLimited);
        }
        let response = self.http.get_response_with_budget(route, JSON, budget)?;
        self.exhausted.set(
            response
                .headers()
                .get("x-ratelimit-remaining")
                .is_some_and(|v| v == "0"),
        );
        Ok(response)
    }

    pub(crate) fn attempt(&self, budget: Option<Duration>) -> Result<Vec<u8>, ReadIssue> {
        let mut response = self.get(&self.run_route, budget)?;
        if self.exhausted() {
            return Err(ReadIssue::RateLimited);
        }
        read_body(&mut response, PAGE_BYTES)
    }

    pub(crate) fn jobs(
        &self,
        page: u32,
        budget: Option<Duration>,
    ) -> Result<(Vec<u8>, Option<u32>), ReadIssue> {
        let mut response = self.get(
            &format!("{}?per_page={JOBS_PER_PAGE}&page={page}", self.jobs_route),
            budget,
        )?;
        let next = next_page(response.headers(), page, |target| self.link_page(target))?;
        if next.is_some() && self.exhausted() {
            return Err(ReadIssue::RateLimited);
        }
        Ok((read_body(&mut response, PAGE_BYTES)?, next))
    }

    fn link_page(&self, target: &str) -> Option<u32> {
        let (route, query) = target.strip_prefix(API)?.split_once('?')?;
        if !(route.eq_ignore_ascii_case(&self.jobs_route) || route == self.repository_id_jobs_route)
            || target.contains('#')
            || query.split('&').any(str::is_empty)
        {
            return None;
        }
        let mut per_page = false;
        let mut page = None;
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "per_page" if !per_page && value == JOBS_PER_PAGE.to_string() => per_page = true,
                "page" if page.is_none() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                    page = Some(value.parse::<u32>().ok().filter(|page| *page > 0)?);
                }
                _ => return None,
            }
        }
        if per_page { page } else { None }
    }
}
