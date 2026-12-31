use ureq::http::HeaderMap;

use super::{API, Credential, Http, JSON, ReadIssue, read_body};
use crate::actions::{PAGE_BYTES, PAGE_SIZE, Response, RunPage, RunQuery};

pub(crate) struct RunReader {
    http: Option<Http>,
}

impl RunReader {
    pub(crate) fn new(http: Option<Http>) -> Self {
        Self { http }
    }

    pub(crate) fn list(&mut self, query: &RunQuery, page: u32) -> Result<RunPage, ReadIssue> {
        if self.http.is_none() {
            #[cfg(test)]
            {
                self.http = super::fixture::http();
            }
            if self.http.is_none() {
                let credential =
                    Credential::from_environment().map_err(|_| ReadIssue::InvalidCredential)?;
                self.http = Some(Http::new(credential));
            }
        }
        let http = self.http.as_ref().expect("HTTP client was initialized");
        let mut response = http.get_response_with_budget(&query.path(page), JSON, None)?;
        let next_page = next_page(response.headers(), page, |target| link_page(target, query))?;
        Ok(RunPage {
            response: Response {
                status: response.status().as_u16(),
                body: read_body(&mut response, PAGE_BYTES)?,
            },
            next_page,
        })
    }
}

pub(super) fn next_page(
    headers: &HeaderMap,
    current: u32,
    link_page: impl Fn(&str) -> Option<u32>,
) -> Result<Option<u32>, ReadIssue> {
    Ok(super::page_links(headers, current, link_page)?.next)
}

fn link_page(target: &str, query: &RunQuery) -> Option<u32> {
    let (route, parameters) = target.strip_prefix(API)?.split_once('?')?;
    if !(route.eq_ignore_ascii_case(&query.route) || route == query.repository_id_route)
        || target.contains('#')
        || parameters.split('&').any(str::is_empty)
    {
        return None;
    }
    let mut created = false;
    let mut per_page = false;
    let mut page = None;
    for (key, value) in form_urlencoded::parse(parameters.as_bytes()) {
        match key.as_ref() {
            "created" if !created && value == query.created => created = true,
            "per_page" if !per_page && value == PAGE_SIZE.to_string() => per_page = true,
            "page" if page.is_none() && value.bytes().all(|byte| byte.is_ascii_digit()) => {
                page = Some(value.parse::<u32>().ok().filter(|page| *page > 0)?);
            }
            _ => return None,
        }
    }
    if created && per_page { page } else { None }
}

#[cfg(test)]
mod tests;
