use std::collections::VecDeque;
use std::io::{Cursor, Read};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use ureq::Agent;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport,
};

use super::*;
use crate::actions::{
    ActionsTransport, Dispatch, PublicRequest, Record, Resolution, Submission, WORKFLOW_PATH,
    WorkflowPolicy, submit,
};
use crate::journal::{Id, Journal};

const ID: &str = "0123456789abcdef0123456789abcdef";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const WINDOW: &str = "2025-01-01T00:00:10Z..2025-01-01T00:01:00Z";
const ROUTE: &str = "/repos/example/checks/actions/workflows/33/runs";
const ID_ROUTE: &str = "/repositories/11/actions/workflows/33/runs";
const TOKEN: &str = "ghs_synthetic_fixture";

#[derive(Debug, Default)]
struct Exchange {
    replies: VecDeque<Vec<u8>>,
    requests: Vec<String>,
}

#[derive(Clone, Debug)]
struct Fixture(Arc<Mutex<Exchange>>);

impl Resolver for Fixture {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        assert_eq!(uri.scheme_str(), Some("https"));
        assert_eq!(uri.authority().unwrap().as_str(), "api.github.com");
        let mut addresses = self.empty();
        addresses.push("127.0.0.1:443".parse().unwrap());
        Ok(addresses)
    }
}

impl Connector for Fixture {
    type Out = Connection;

    fn connect(
        &self,
        details: &ConnectionDetails<'_>,
        _chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        assert_eq!(details.uri.path(), ROUTE);
        let reply = self
            .0
            .lock()
            .unwrap()
            .replies
            .pop_front()
            .expect("unexpected HTTP call");
        Ok(Some(Connection {
            fixture: self.clone(),
            buffers: LazyBuffers::new(16 * 1024, 16 * 1024),
            reply: Cursor::new(reply),
        }))
    }
}

#[derive(Debug)]
struct Connection {
    fixture: Fixture,
    buffers: LazyBuffers,
    reply: Cursor<Vec<u8>>,
}

impl Transport for Connection {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, _timeout: NextTimeout) -> Result<(), ureq::Error> {
        let bytes = &self.buffers.output()[..amount];
        self.fixture
            .0
            .lock()
            .unwrap()
            .requests
            .push(String::from_utf8(bytes.to_vec()).unwrap());
        Ok(())
    }

    fn await_input(&mut self, _timeout: NextTimeout) -> Result<bool, ureq::Error> {
        let read = self.reply.read(self.buffers.input_append_buf())?;
        self.buffers.input_appended(read);
        Ok(read > 0)
    }

    fn is_open(&mut self) -> bool {
        false
    }

    fn is_tls(&self) -> bool {
        true
    }
}

fn reader(replies: impl Into<VecDeque<Vec<u8>>>) -> (RunReader, Fixture) {
    let fixture = Fixture(Arc::new(Mutex::new(Exchange {
        replies: replies.into(),
        ..Exchange::default()
    })));
    let mut http = Http::new(Some(Credential::parse(TOKEN).ok().unwrap()));
    http.agent = Agent::with_parts(
        http.agent.config().clone(),
        fixture.clone(),
        fixture.clone(),
    );
    (RunReader { http: Some(http) }, fixture)
}

fn response(status: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut data = format!(
        "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    data.extend_from_slice(body);
    data
}

fn run(id: u64, title: &str) -> Value {
    json!({
        "id": id, "display_title": title, "workflow_id": 33, "event": "workflow_dispatch",
        "path": format!("{WORKFLOW_PATH}@main"), "head_branch": "main", "head_sha": SHA,
        "created_at": "2025-01-01T00:00:10Z", "run_attempt": 1,
        "repository": { "id": 11, "full_name": "example/checks" },
        "head_repository": { "id": 11, "full_name": "example/checks" },
        "actor": { "id": 22 }, "triggering_actor": { "id": 22 },
        "html_url": "https://example.invalid/fixture"
    })
}

fn listing(total: usize, runs: Vec<Value>, headers: &str) -> Vec<u8> {
    let body = json!({ "total_count": total, "workflow_runs": runs });
    response(200, headers, &serde_json::to_vec(&body).unwrap())
}

fn claim() -> (tempfile::TempDir, Journal, Id) {
    struct LostAcknowledgement;
    impl ActionsTransport for LostAcknowledgement {
        fn post_dispatch(&mut self, _: &str, _: &str, _: &Dispatch<'_>) -> Option<Response> {
            None
        }

        fn list_runs(&mut self, _: &str, _: &str) -> Option<RunPage> {
            panic!("submit must not list runs");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let journal = Journal::open(&dir.path().join("journal-v1")).unwrap();
    let id = ID.parse().unwrap();
    let number = |id| NonZeroU64::new(id).unwrap();
    let policy =
        WorkflowPolicy::new("example/checks", number(11), number(22), "main", None).unwrap();
    let result = submit(
        &journal,
        &policy,
        number(33),
        "fedcba9876543210fedcba9876543210".parse().unwrap(),
        PublicRequest {
            id,
            workflow_sha: SHA,
            source_sha: SHA,
            issued_at: 1735689600,
            expires_at: 1735689660,
            argv: &["echo".to_owned(), "synthetic".to_owned()],
            public_outputs: None,
        },
        1735689610,
        &mut LostAcknowledgement,
    )
    .unwrap();
    assert_eq!(result, Submission::Uncertain);
    (dir, journal, id)
}

fn assert_gets(fixture: &Fixture, pages: &[u32]) {
    let exchange = fixture.0.lock().unwrap();
    assert!(exchange.replies.is_empty());
    assert_eq!(exchange.requests.len(), pages.len());
    for (request, page) in exchange.requests.iter().zip(pages) {
        let request = request.to_ascii_lowercase();
        let path =
            format!("{ROUTE}?created={WINDOW}&per_page=100&page={page}").to_ascii_lowercase();
        assert!(request.starts_with(&format!("get {path} http/1.1\r\n")));
        assert!(request.contains("\r\nx-github-api-version: 2026-03-10\r\n"));
        assert!(request.contains("\r\naccept: application/vnd.github+json\r\n"));
        assert!(request.contains(&format!("\r\nauthorization: bearer {TOKEN}\r\n")));
        assert!(request.ends_with("\r\n\r\n"));
    }
}

#[test]
fn recovers_after_dropped_reads_by_scanning_all_pages_once() {
    let (dir, journal, id) = claim();
    let marker = format!("gh-offload {id}");
    let first = (100..200).map(|id| run(id, "unrelated fixture")).collect();
    let encoded_window = WINDOW.replace(':', "%3A");
    let link = format!(
        "Link: <{API}{ID_ROUTE}?page=2&per_page=100&created={encoded_window}>; rel=\"next\"\r\n"
    );
    let prev =
        format!("Link: <{API}{ROUTE}?created={WINDOW}&per_page=100&page=1>; rel=\"prev\"\r\n");
    let (mut reader, fixture) = reader([
        Vec::new(),
        listing(0, vec![], ""),
        listing(101, first, &link),
        listing(101, vec![run(421, &marker)], &prev),
    ]);
    let claim = Record::read(&journal, id).unwrap().unwrap();
    for expected in ["transport_failure", "no_matching_run"] {
        let result = claim
            .resolve(&journal, None, |query, page| reader.list(query, page))
            .unwrap();
        assert!(
            matches!(result, Resolution::Uncertain(reason) if serde_json::to_value(reason).unwrap() == expected)
        );
    }
    let result = claim
        .resolve(&journal, None, |query, page| reader.list(query, page))
        .unwrap();
    assert!(
        matches!(result, Resolution::Bound(binding) if binding.attempt == 1 && binding.run_id.get() == 421)
    );
    let reopened = Journal::open_existing(&dir.path().join("journal-v1"))
        .unwrap()
        .unwrap();
    let claim = Record::read(&reopened, id).unwrap().unwrap();
    let result = claim
        .resolve(&reopened, None, |_, _| {
            panic!("stored binding must skip HTTP")
        })
        .unwrap();
    assert!(matches!(result, Resolution::Bound(binding) if binding.run_id.get() == 421));
    assert_gets(&fixture, &[1, 1, 1, 2]);
}

#[test]
fn refuses_to_bind_ambiguous_limited_or_invalid_http_listings() {
    let marker = format!("gh-offload {ID}");
    let query = format!("?created={WINDOW}&per_page=100&page=2");
    let oversized = vec![b' '; PAGE_BYTES + 1];
    let mut cases = vec![
        (
            response(302, "Location: https://example.invalid/fixture\r\n", b""),
            Some("redirected"),
        ),
        (
            response(403, "Retry-After: 30\r\n", b"fixture"),
            Some("rate_limited"),
        ),
        (
            response(404, "", b"fixture"),
            Some("missing_or_inaccessible"),
        ),
        (response(200, "", &oversized), Some("invalid_response")),
        (listing(1000, vec![], ""), Some("search_limit")),
        (
            listing(101, vec![run(421, &marker)], ""),
            Some("incomplete_listing"),
        ),
        (
            listing(2, vec![run(421, &marker), run(422, &marker)], ""),
            None,
        ),
    ];
    for target in [
        format!("https://example.invalid{ROUTE}{query}"),
        format!("https://api.github.com@outside.invalid{ROUTE}{query}"),
        format!("http://api.github.com{ROUTE}{query}"),
        format!("{API}/repositories/12/actions/workflows/33/runs{query}"),
        format!("{API}{ROUTE}{query}&page=2"),
        format!("{API}{ROUTE}{query}&head_sha={SHA}"),
        format!("{API}{ROUTE}{query}#fragment"),
        format!("{API}{ROUTE}?created={WINDOW}&per_page=100&page=3"),
        format!("{API}{ROUTE}?created=2025-01-01&per_page=100&page=2"),
    ] {
        let link = format!("Link: <{target}>; rel=\"next\"\r\n");
        cases.push((
            listing(1, vec![run(421, &marker)], &link),
            Some("invalid_pagination"),
        ));
    }
    for (reply, expected) in cases {
        let (_dir, journal, id) = claim();
        let claim = Record::read(&journal, id).unwrap().unwrap();
        let (mut reader, fixture) = reader([reply]);
        let result = claim
            .resolve(&journal, None, |query, page| reader.list(query, page))
            .unwrap();
        match result {
            Resolution::Conflict => assert_eq!(expected, None),
            Resolution::Uncertain(reason) => {
                assert_eq!(serde_json::to_value(reason).unwrap().as_str(), expected)
            }
            Resolution::Bound(_) => panic!("unresolved reply produced a binding"),
        }
        assert_gets(&fixture, &[1]);
    }
}
