use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::super::dispatch::{Intent, Record, Response, RunBinding, Submission};
use super::super::{PublicOutputs, PublicRequest, WORKFLOW_PATH, WorkflowPolicy};
use super::{MAX_JOBS, MAX_STEPS_PER_JOB};
use crate::github::transport::fixture::{self, Endpoint, TOKEN};
use crate::github::transport::observe::JOBS_PER_PAGE;
use crate::journal::{Id, Journal};

mod batch;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod codex;
mod combined_controls;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(in crate::actions) mod fetch;
mod public_logs;
mod verified_wait;
mod wait;

const ID: &str = "0123456789abcdef0123456789abcdef";
const REPO: &str = "example/checks";
const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const RUN: &str = "/repos/example/checks/actions/runs/421/attempts/1";
const ID_JOBS: &str = "/repositories/11/actions/runs/421/attempts/1/jobs";
const REDACT: &str = "synthetic-arbitrary-metadata";
const SOURCE_SHA: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const CLAIMED: u64 = 1735689610;

struct Reply {
    path: String,
    status: u16,
    headers: String,
    body: Vec<u8>,
    close: bool,
    stall: bool,
    content_type: &'static str,
    declared_length: Option<usize>,
}

impl Reply {
    fn new(path: impl Into<String>, status: u16, headers: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            status,
            headers: headers.into(),
            body: body.into(),
            close: false,
            stall: false,
            content_type: "application/json",
            declared_length: None,
        }
    }

    fn json(path: impl Into<String>, value: Value) -> Self {
        Self::new(path, 200, "", value.to_string())
    }
}

fn loopback(bound: bool, replies: Vec<Reply>, test: impl FnOnce(&Endpoint)) {
    let token = if replies.is_empty() {
        "invalid read credential"
    } else {
        TOKEN
    };
    with_api(bound, replies, Some(token), |endpoint| {
        let initial = journal_files(endpoint);
        test(endpoint);
        assert_eq!(journal_files(endpoint), initial);
    });
}

fn with_api(
    bound: bool,
    replies: Vec<Reply>,
    token: Option<&'static str>,
    test: impl FnOnce(&Endpoint),
) {
    with_api_claim(bound, replies, token, None, test);
}

fn with_api_claim(
    bound: bool,
    replies: Vec<Reply>,
    token: Option<&'static str>,
    outputs: Option<&PublicOutputs>,
    test: impl FnOnce(&Endpoint),
) {
    let dir = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint {
        journal: dir.path().join("journal-v1"),
        address: listener.local_addr().unwrap(),
        setup_home: dir.path().to_owned(),
        token,
    };
    seed(&endpoint, bound, outputs);
    serve_api(&endpoint, listener, replies, test);
}

fn serve_api(
    endpoint: &Endpoint,
    listener: TcpListener,
    replies: Vec<Reply>,
    test: impl FnOnce(&Endpoint),
) {
    let token = endpoint.token;
    let tls = Arc::new(fixture::server_tls());
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        let done = &done;
        scope.spawn(move || {
            let mut replies = replies.into_iter();
            for socket in listener.incoming() {
                let socket = socket.unwrap();
                if done.load(Ordering::Acquire) {
                    break;
                }
                let reply = replies.next().expect("unexpected HTTP request");
                serve(socket, tls.clone(), reply, "api.github.com", token);
            }
            assert!(replies.next().is_none(), "expected more HTTP requests");
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            endpoint.scope(|| test(endpoint));
        }));
        done.store(true, Ordering::Release);
        let _ = TcpStream::connect(endpoint.address);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
}

fn with_storage(reply: Reply, test: impl FnOnce()) {
    with_storage_endpoint(reply, |address| fixture::storage_scope(address, test));
}

fn with_storage_endpoint(reply: Reply, test: impl FnOnce(SocketAddr)) {
    serve_download(|| reply, test);
}

fn serve_download(reply: impl FnOnce() -> Reply + Send, test: impl FnOnce(SocketAddr)) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let done = AtomicBool::new(false);
    thread::scope(|server| {
        let done = &done;
        server.spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            assert!(!done.load(Ordering::Acquire), "expected a storage GET");
            serve(
                socket,
                Arc::new(fixture::storage_tls()),
                reply(),
                fixture::STORAGE_HOST,
                None,
            );
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            test(address);
        }));
        done.store(true, Ordering::Release);
        let _ = TcpStream::connect(address);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
}

fn serve(
    socket: TcpStream,
    tls: Arc<rustls::ServerConfig>,
    reply: Reply,
    host: &str,
    token: Option<&str>,
) {
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let server = rustls::ServerConnection::new(tls).unwrap();
    let mut stream = BufReader::new(rustls::StreamOwned::new(server, socket));
    let mut request = String::new();
    stream.read_line(&mut request).unwrap();
    assert_eq!(request, format!("GET {} HTTP/1.1\r\n", reply.path));
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
    }
    assert_eq!(stream.get_ref().conn.server_name(), Some(host));
    assert_eq!(headers["host"], host);
    assert_eq!(
        headers.get("authorization").cloned(),
        token.map(|token| format!("Bearer {token}"))
    );
    if host == "api.github.com" {
        assert_eq!(headers["accept"], "application/vnd.github+json");
        assert_eq!(headers["x-github-api-version"], "2026-03-10");
        assert_eq!(headers["cache-control"], "no-cache");
    } else {
        for header in [
            "x-github-api-version",
            "cookie",
            "proxy-authorization",
            "referer",
        ] {
            assert!(!headers.contains_key(header));
        }
    }
    assert!(!headers.contains_key("content-length"));
    if reply.close {
        return;
    }
    if reply.stall {
        // Hold the response open until the client closes the bounded read.
        assert!(matches!(stream.read(&mut [0]), Ok(0) | Err(_)));
        return;
    }
    write!(
        stream.get_mut(),
        "HTTP/1.1 {} Fixture\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n",
        reply.status,
        reply.content_type,
        reply.declared_length.unwrap_or(reply.body.len()),
        reply.headers
    )
    .unwrap();
    stream.get_mut().write_all(&reply.body).unwrap();
    stream.get_mut().flush().unwrap();
}

fn seed(endpoint: &Endpoint, bound: bool, outputs: Option<&PublicOutputs>) {
    let journal = Journal::open(&endpoint.journal).unwrap();
    let number = |id| std::num::NonZeroU64::new(id).unwrap();
    let id: Id = ID.parse().unwrap();
    let policy = WorkflowPolicy::new(REPO, number(11), number(22), "main", None).unwrap();
    let request = PublicRequest {
        id,
        workflow_sha: SHA,
        source_sha: SOURCE_SHA,
        issued_at: CLAIMED,
        expires_at: CLAIMED + 50,
        argv: &[],
        public_outputs: outputs,
    };
    let intent = Intent::new(&policy, number(33), id, &request).unwrap();
    let claim = Record::new(id, CLAIMED, intent).unwrap();
    assert!(claim.claim(&journal, id).unwrap().is_none());
    if bound {
        let ack = json!({
            "workflow_run_id": 421,
            "run_url": format!("https://api.github.com/repos/{REPO}/actions/runs/421"),
            "html_url": format!("https://github.com/{REPO}/actions/runs/421"),
        });
        let reply = Response {
            status: 200,
            body: ack.to_string().into_bytes(),
        };
        assert_eq!(
            claim.acknowledge(&journal, Some(reply)).unwrap(),
            Submission::Bound(RunBinding::first(number(421))),
        );
    }
}

fn journal_files(endpoint: &Endpoint) -> BTreeMap<std::ffi::OsString, Vec<u8>> {
    fs::read_dir(&endpoint.journal)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name(), fs::read(entry.path()).unwrap())
        })
        .collect()
}

fn run(status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": 421, "display_title": format!("gh-offload {ID}"),
        "workflow_id": 33, "event": "workflow_dispatch", "run_attempt": 1,
        "path": format!("{WORKFLOW_PATH}@refs/heads/main"), "head_branch": "main",
        "head_sha": SHA, "created_at": "2025-01-01T00:00:10Z",
        "repository": { "id": 11, "full_name": REPO },
        "head_repository": { "id": 11, "full_name": REPO },
        "actor": { "id": 22 }, "triggering_actor": { "id": 22 },
        "status": status, "conclusion": conclusion, "html_url": REDACT, "exit_code": 0
    })
}

fn job(id: u64, status: &str, conclusion: Option<&str>) -> Value {
    json!({
        "id": id, "run_id": 421, "run_attempt": 1,
        "run_url": format!("https://api.github.com/repos/{REPO}/actions/runs/421"),
        "head_sha": SHA, "status": status, "conclusion": conclusion,
        "name": REDACT, "started_at": "2025-01-01T00:00:15Z", "completed_at": null,
        "steps": [
            {
                "number": 2, "status": status, "conclusion": conclusion,
                "name": "Validate and run the public check",
                "started_at": "2024-12-31T16:00:18.000-08:00", "completed_at": null
            },
            { "number": 1, "status": "completed", "conclusion": "success", "name": REDACT }
        ]
    })
}

fn jobs_path(page: u32) -> String {
    format!("{RUN}/jobs?per_page={JOBS_PER_PAGE}&page={page}")
}

fn invoke(args: &[&str], code: u8) -> String {
    let mut stdout = Vec::new();
    let result = crate::run(args.iter().map(Into::into), &mut stdout).unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    assert_eq!(result, code, "{stdout}");
    assert!(!stdout.contains(REDACT));
    assert!(!stdout.contains(TOKEN));
    stdout
}

fn status(args: &[&str], code: u8) -> String {
    invoke(&[&["status", ID], args].concat(), code)
}

fn record(output: &str) -> Value {
    assert_eq!(output.lines().count(), 1);
    let value: Value = serde_json::from_str(output).unwrap();
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["request_id"], format!("req_{ID}"));
    assert_eq!(value["backend"], "actions");
    assert_eq!(value["phase"], "status");
    assert!(value["exit_code"].is_null());
    assert_eq!(value["outputs"], json!([]));
    value
}

#[test]
fn refresh_reports_provider_progress_without_task_success() {
    for (state, conclusion) in [
        ("queued", None),
        ("in_progress", None),
        ("completed", Some("success")),
        ("completed", Some("failure")),
        ("completed", Some("cancelled")),
    ] {
        let list = if state == "queued" {
            vec![]
        } else {
            vec![job(601, state, conclusion)]
        };
        let mock = || {
            [
                Reply::json(RUN, run(state, conclusion)),
                Reply::json(
                    jobs_path(1),
                    json!({ "total_count": list.len(), "jobs": list }),
                ),
            ]
        };
        loopback(
            true,
            mock().into_iter().chain(mock()).chain(mock()).collect(),
            |_| {
                let json = record(&status(&["--refresh", "--json"], 0));
                let jsonl = record(&status(&["--refresh", "--jsonl"], 0));
                assert_eq!(jsonl["sequence"], 1);
                assert_eq!(jsonl["event"], "result");
                for value in [json, jsonl] {
                    assert_eq!(value["outcome"], "bound");
                    assert_eq!(value["remote"]["run_id"], "421");
                    assert_eq!(value["remote"]["attempt"], 1);
                    assert!(
                        value["remote"]["url"]
                            .as_str()
                            .unwrap()
                            .ends_with("/421/attempts/1")
                    );
                    assert_eq!(value["provider"]["status"], state);
                    assert_eq!(value["provider"]["conclusion"], json!(conclusion));
                    let jobs = value["provider"]["jobs"].as_array().unwrap();
                    assert_eq!(jobs.len(), list.len());
                    if let Some(job) = jobs.first() {
                        assert_eq!(job["id"], "601");
                        assert_eq!(job["conclusion"], json!(conclusion));
                        assert_eq!(job["steps"][0]["number"], 1);
                        assert!(job["steps"][0]["name"].is_null());
                        assert_eq!(job["steps"][1]["number"], 2);
                        assert_eq!(job["steps"][1]["status"], state);
                        assert_eq!(
                            job["steps"][1]["started_at"],
                            "2024-12-31T16:00:18.000-08:00"
                        );
                    }
                }
                let terminal = status(&["--refresh"], 0);
                assert!(terminal.contains(&format!("GitHub Actions workflow status {state}")));
                if let Some(conclusion) = conclusion {
                    assert!(terminal.contains(&format!("conclusion {conclusion}")));
                }
                assert!(terminal.contains("Task execution result is unknown."));
            },
        );
    }
}

#[test]
fn refresh_reads_multiple_checked_pages_and_accepts_documented_optional_job_fields() {
    let next = format!(
        "Link: <https://api.github.com{ID_JOBS}?page=2&per_page={JOBS_PER_PAGE}>; rel=\"next\"\r\n"
    );
    let previous = format!(
        "Link: <https://api.github.com{}>; rel=\"prev\"\r\n",
        jobs_path(1)
    );
    let first: Vec<_> = (1..=JOBS_PER_PAGE as u64)
        .map(|id| job(id, "queued", None))
        .collect();
    let mut last = job(999, "queued", None);
    last.as_object_mut().unwrap().remove("run_attempt");
    last.as_object_mut().unwrap().remove("steps");
    let count = JOBS_PER_PAGE + 1;
    loopback(
        true,
        vec![
            Reply::json(RUN, run("in_progress", None)),
            Reply::new(
                jobs_path(1),
                200,
                &next,
                json!({ "total_count": count, "jobs": first }).to_string(),
            ),
            Reply::new(
                jobs_path(2),
                200,
                &previous,
                json!({ "total_count": count, "jobs": [last] }).to_string(),
            ),
        ],
        |_| {
            let value = record(&status(&["--refresh", "--json"], 0));
            let jobs = value["provider"]["jobs"].as_array().unwrap();
            assert_eq!(jobs.len(), count);
            assert_eq!(jobs[JOBS_PER_PAGE]["id"], "999");
            assert_eq!(jobs[JOBS_PER_PAGE]["steps"], json!([]));
        },
    );
}

fn assert_failed(reason: &str) {
    let value = record(&status(&["--refresh", "--json"], 3));
    assert_eq!(value["outcome"], "unknown");
    assert_eq!(value["error"]["code"], "refresh_unavailable");
    assert_eq!(value["error"]["reason"], reason);
    assert_eq!(value["remote"]["attempt"], 1);
    assert_eq!(value["remote"]["run_id"], "421");
    assert!(value.get("provider").is_none());
    assert!(
        value["next_action"]
            .as_str()
            .unwrap()
            .contains("status --refresh")
    );
    assert_eq!(
        record(&status(&["--offline", "--json"], 0))["outcome"],
        "bound"
    );
}

#[test]
fn refresh_never_reads_jobs_for_an_unverified_run_or_rerun() {
    for (field, invalid) in [
        ("id", json!(422)),
        ("workflow_id", json!(34)),
        ("run_attempt", json!(2)),
        ("display_title", json!(REDACT)),
        ("head_sha", json!("b".repeat(40))),
        ("event", json!("push")),
        ("path", json!(".github/workflows/other.yml")),
        ("head_branch", json!("other")),
        ("created_at", json!("2025-01-01T00:01:00Z")),
        ("repository", json!({"id": 12, "full_name": REPO})),
        (
            "head_repository",
            json!({"id": 11, "full_name": "example/fork"}),
        ),
        ("actor", json!({"id": 23})),
        ("triggering_actor", json!({"id": 23})),
    ] {
        let mut data = run("in_progress", None);
        data[field] = invalid;
        loopback(true, vec![Reply::json(RUN, data)], |_| {
            assert_failed("identity_mismatch")
        });
    }
    for field in ["status", "conclusion", "run_attempt"] {
        let mut malformed = run("in_progress", None);
        malformed.as_object_mut().unwrap().remove(field);
        loopback(true, vec![Reply::json(RUN, malformed)], |_| {
            assert_failed("invalid_response")
        });
    }
}

#[test]
fn refresh_preserves_binding_after_read_failures_or_throttling() {
    for (code, headers, reason) in [
        (404, "", "missing_or_inaccessible"),
        (410, "", "unexpected_status"),
        (401, "", "authentication_required"),
        (403, "", "forbidden"),
        (403, "Retry-After: 30\r\n", "rate_limited"),
        (429, "", "rate_limited"),
        (
            302,
            "Location: https://example.invalid/redacted\r\n",
            "redirected",
        ),
        (200, "", "invalid_response"),
    ] {
        loopback(true, vec![Reply::new(RUN, code, headers, REDACT)], |_| {
            assert_failed(reason)
        });
    }
    loopback(
        true,
        vec![Reply::new(
            RUN,
            200,
            "X-RateLimit-Remaining: 0\r\n",
            run("in_progress", None).to_string(),
        )],
        |_| assert_failed("rate_limited"),
    );
    loopback(
        true,
        vec![
            Reply::json(RUN, run("in_progress", None)),
            Reply::new(
                jobs_path(1),
                200,
                &format!(
                    "X-RateLimit-Remaining: 0\r\nLink: <https://api.github.com{}>; rel=\"next\"\r\n",
                    jobs_path(2)
                ),
                json!({ "total_count": JOBS_PER_PAGE + 1, "jobs": [] }).to_string(),
            ),
        ],
        |_| assert_failed("rate_limited"),
    );
}

#[test]
fn refresh_rejects_unrelated_or_incomplete_timeline_data() {
    let attempt = || Reply::json(RUN, run("in_progress", None));
    for (field, invalid, reason) in [
        ("run_id", json!(422), "identity_mismatch"),
        ("run_attempt", json!(2), "identity_mismatch"),
        ("run_url", json!(REDACT), "identity_mismatch"),
        ("head_sha", json!("b".repeat(40)), "identity_mismatch"),
        ("started_at", json!(REDACT), "invalid_response"),
        ("status", json!(REDACT), "invalid_response"),
        ("conclusion", json!(REDACT), "invalid_response"),
        (
            "steps",
            json!(vec![
                job(999, "queued", None)["steps"][0].clone();
                MAX_STEPS_PER_JOB + 1
            ]),
            "timeline_limit",
        ),
    ] {
        let mut entry = job(601, "in_progress", None);
        entry[field] = invalid;
        let jobs = json!({ "total_count": 1, "jobs": [entry] });
        loopback(
            true,
            vec![attempt(), Reply::json(jobs_path(1), jobs)],
            |_| assert_failed(reason),
        );
    }
    let entry = job(601, "queued", None);
    for (jobs, reason) in [
        (
            json!({ "total_count": MAX_JOBS + 1, "jobs": [] }),
            "timeline_limit",
        ),
        (
            json!({ "total_count": JOBS_PER_PAGE + 1, "jobs": [] }),
            "incomplete_timeline",
        ),
        (
            json!({ "total_count": 2, "jobs": [entry, entry] }),
            "incomplete_timeline",
        ),
    ] {
        loopback(
            true,
            vec![attempt(), Reply::json(jobs_path(1), jobs)],
            |_| assert_failed(reason),
        );
    }
    for target in [
        format!("https://example.invalid{}", jobs_path(2)),
        format!(
            "https://api.github.com{}",
            jobs_path(2).replace("/attempts/1", "/attempts/2")
        ),
        format!("https://api.github.com{}&filter=latest", jobs_path(2)),
        format!("https://api.github.com{}", jobs_path(3)),
    ] {
        let headers = format!("Link: <{target}>; rel=\"next\"\r\n");
        loopback(
            true,
            vec![
                attempt(),
                Reply::new(
                    jobs_path(1),
                    200,
                    &headers,
                    r#"{"total_count":0,"jobs":[]}"#,
                ),
            ],
            |_| assert_failed("invalid_pagination"),
        );
    }
    loopback(
        true,
        vec![
            attempt(),
            Reply::new(jobs_path(1), 200, "", " ".repeat(1024 * 1024 + 1)),
        ],
        |_| assert_failed("invalid_response"),
    );
}

#[test]
fn refresh_requires_a_binding_and_plain_offline_and_invalid_options_skip_http() {
    loopback(false, vec![], |_| {
        let value = record(&status(&["--refresh", "--json"], 3));
        assert_eq!(value["error"]["code"], "refresh_needs_binding");
        assert_eq!(
            record(&status(&["--offline", "--json"], 3))["error"]["reason"],
            "offline"
        );
    });
    loopback(true, vec![], |_| {
        for args in [&["--json"][..], &["--offline", "--json"][..]] {
            let value = record(&status(args, 0));
            assert_eq!(value["outcome"], "bound");
            assert!(value.get("provider").is_none());
            assert!(value["remote"]["url"].as_str().unwrap().ends_with("/421"));
        }
        for args in [
            &["--refresh", "--offline"][..],
            &["--refresh", "--refresh"][..],
            &["--refresh=true"][..],
        ] {
            status(args, 2);
        }
        invoke(&["doctor", "--refresh"], 2);
        invoke(&["run", "--refresh"], 2);
        invoke(&["init", "--refresh"], 2);
    });
}
