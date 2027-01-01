use std::io::{BufRead, BufReader, Read};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::actions::WORKFLOW_PATH;
use crate::github::transport::fixture::{self, Endpoint, TOKEN};

#[cfg(target_os = "linux")]
mod outputs;
mod snapshots;

pub(in crate::actions) const REPO: &str = "example/checks";
pub(in crate::actions) const ID: &str = "5a000000000000000000000000000001";
pub(in crate::actions) const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(in crate::actions) const PIN: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TREE: &str = "cccccccccccccccccccccccccccccccccccccccc";
const GITHUB: &str = "dddddddddddddddddddddddddddddddddddddddd";
const WORKFLOWS: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
const BLOB: &str = "ffffffffffffffffffffffffffffffffffffffff";
const COMMAND: &str = "synthetic-program-do-not-log";
const ARGUMENT: &str = "synthetic 'quoted' ; $(literal) 雪";
const POST: &str = "/repos/example/checks/actions/workflows/33/dispatches";
const RUNS: &str = "/repos/example/checks/actions/workflows/33/runs?";

type Handler<'a> = dyn Fn(&Endpoint, &str, usize, Value) -> Reply + Send + Sync + 'a;
const CANCEL: &str = "/repos/example/checks/actions/runs/421/cancel";

pub(in crate::actions) enum Reply {
    Http(u16, String, Vec<u8>),
    Drop,
    Timeout,
}

impl Reply {
    pub(in crate::actions) fn json(value: Value) -> Self {
        Self::Http(200, String::new(), value.to_string().into_bytes())
    }
}

pub(in crate::actions) fn loopback(
    handler: impl Fn(&Endpoint, &str, usize, Value) -> Reply + Send + Sync,
    test: impl FnOnce(&Endpoint),
) {
    loopback_with_auth(|| true, handler, test);
}

pub(in crate::actions) fn loopback_with_auth(
    authenticated: impl Fn() -> bool + Sync,
    handler: impl Fn(&Endpoint, &str, usize, Value) -> Reply + Send + Sync,
    test: impl FnOnce(&Endpoint),
) {
    loopback_with_post(POST, authenticated, handler, test);
}

pub(in crate::actions) fn loopback_with_post(
    post: &str,
    authenticated: impl Fn() -> bool + Sync,
    handler: impl Fn(&Endpoint, &str, usize, Value) -> Reply + Send + Sync,
    test: impl FnOnce(&Endpoint),
) {
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint {
        address: listener.local_addr().unwrap(),
        journal: dir.path().join("journal-v1"),
        setup_home: dir.path().to_owned(),
        token: Some(TOKEN),
    };
    let tls = Arc::new(fixture::server_tls());
    let paths = Mutex::new(Vec::new());
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let endpoint = &endpoint;
        let (stop, paths, handler, tls) = (&stop, &paths, &handler as &Handler<'_>, &tls);
        let authenticated = &authenticated;
        scope.spawn(move || {
            for socket in listener.incoming() {
                let socket = socket.unwrap();
                if stop.load(Ordering::Acquire) {
                    break;
                }
                scope.spawn(move || {
                    serve(socket, tls, endpoint, paths, handler, authenticated, post)
                });
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(endpoint)));
        stop.store(true, Ordering::Release);
        TcpStream::connect(endpoint.address).unwrap();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
}

fn serve(
    socket: TcpStream,
    tls: &Arc<rustls::ServerConfig>,
    endpoint: &Endpoint,
    paths: &Mutex<Vec<String>>,
    handler: &Handler<'_>,
    authenticated: &dyn Fn() -> bool,
    post: &str,
) {
    socket
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    socket
        .set_write_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let conn = rustls::ServerConnection::new(tls.clone()).unwrap();
    let mut stream = BufReader::new(rustls::StreamOwned::new(conn, socket));
    let mut line = String::new();
    stream.read_line(&mut line).unwrap();
    let (method, rest) = line.split_once(' ').unwrap();
    let (path, _) = rest.split_once(' ').unwrap();
    let mut headers = ureq::http::HeaderMap::<String>::default();
    loop {
        let mut line = String::new();
        assert_ne!(stream.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (key, value) = line.split_once(':').unwrap();
        let key = ureq::http::HeaderName::from_bytes(key.as_bytes()).unwrap();
        headers.insert(key, value.trim().to_owned());
    }
    assert_eq!(stream.get_ref().conn.server_name(), Some("api.github.com"));
    assert_eq!(headers["host"], "api.github.com");
    assert_eq!(headers["x-github-api-version"], "2026-03-10");
    assert_eq!(
        headers.get("authorization").cloned(),
        authenticated().then(|| format!("Bearer {TOKEN}"))
    );
    assert!(!headers.contains_key("proxy-authorization"));
    let data = match method {
        "GET" => {
            assert!(path != post && path != CANCEL);
            assert_eq!(headers["cache-control"], "no-cache");
            let accept = if path.contains("/git/blobs/")
                || path.ends_with("/contents/.github/workflows/codex-agent.yml")
            {
                "application/vnd.github.raw+json"
            } else if path.contains("/commits/") && !path.contains("/git/") {
                "application/vnd.github.sha"
            } else {
                "application/vnd.github+json"
            };
            assert_eq!(headers["accept"], accept);
            Value::Null
        }
        "POST" => {
            if path == CANCEL {
                assert_eq!(headers["accept"], "application/vnd.github+json");
                assert_eq!(headers["content-length"], "0");
                assert!(!headers.contains_key("transfer-encoding"));
                Value::Null
            } else {
                assert_eq!(path, post);
                assert_eq!(headers["accept"], "application/vnd.github+json");
                assert_eq!(headers["content-type"], "application/json");
                let mut body = vec![0; headers["content-length"].parse().unwrap()];
                stream.read_exact(&mut body).unwrap();
                serde_json::from_slice(&body).unwrap()
            }
        }
        _ => panic!("unexpected method"),
    };
    respond(
        stream.get_mut(),
        handler(endpoint, path, number(paths, path), data),
    );
}

fn number(paths: &Mutex<Vec<String>>, path: &str) -> usize {
    let mut paths = paths.lock().unwrap();
    let count = paths.iter().filter(|seen| seen.as_str() == path).count() + 1;
    paths.push(path.to_owned());
    count
}

fn respond(socket: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>, reply: Reply) {
    match reply {
        Reply::Http(status, headers, body) => {
            let mut response = format!(
                "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
                body.len()
            ).into_bytes();
            response.extend_from_slice(&body);
            socket.write_all(&response).unwrap();
            socket.flush().unwrap();
        }
        Reply::Drop => {}
        Reply::Timeout => {
            // Wait for the client's deadline to close the connection.
            let _ = socket.read(&mut [0]);
        }
    }
}

pub(in crate::actions) fn repo() -> Value {
    json!({
        "id": 11, "full_name": REPO, "visibility": "public", "private": false,
        "default_branch": "main", "fork": false, "archived": false, "permissions": {"push": true}
    })
}

pub(in crate::actions) fn workflow() -> Value {
    json!({"id": 33, "path": WORKFLOW_PATH, "state": "active"})
}

fn reference(sha: &str) -> Value {
    json!({"ref": "refs/heads/main", "object": {"type": "commit", "sha": sha}})
}

pub(in crate::actions) fn metadata(path: &str, pinned: bool) -> Reply {
    let tree = |parent, name, sha, mode, kind| {
        Reply::json(json!({
            "sha": parent, "truncated": false,
            "tree": [{"path": name, "sha": sha, "mode": mode, "type": kind}]
        }))
    };
    match path.strip_prefix("/repos/example/checks").unwrap_or(path) {
        "/user" => Reply::json(json!({"id": 22})),
        "" => Reply::json(repo()),
        "/actions/permissions" => Reply::json(json!({"enabled": true})),
        "/actions/workflows/gh-offload.yml" => Reply::json(workflow()),
        "/git/ref/heads/main" => Reply::json(reference(SHA)),
        suffix if suffix == format!("/commits/{SHA}") => {
            Reply::Http(200, String::new(), SHA.as_bytes().to_vec())
        }
        suffix if suffix == format!("/commits/{PIN}") => {
            Reply::Http(200, String::new(), PIN.as_bytes().to_vec())
        }
        suffix if suffix == format!("/git/commits/{SHA}") => {
            Reply::json(json!({"sha": SHA, "tree": {"sha": TREE}}))
        }
        suffix if suffix == format!("/git/trees/{TREE}") => {
            tree(TREE, ".github", GITHUB, "040000", "tree")
        }
        suffix if suffix == format!("/git/trees/{GITHUB}") => {
            tree(GITHUB, "workflows", WORKFLOWS, "040000", "tree")
        }
        suffix if suffix == format!("/git/trees/{WORKFLOWS}") => {
            tree(WORKFLOWS, "gh-offload.yml", BLOB, "100644", "blob")
        }
        suffix if suffix == format!("/git/blobs/{BLOB}") => {
            let contents = WorkflowPolicy::new(
                REPO,
                NonZeroU64::new(11).unwrap(),
                NonZeroU64::new(22).unwrap(),
                "main",
                pinned.then_some(PIN),
            )
            .unwrap()
            .render();
            Reply::Http(200, String::new(), contents.into_bytes())
        }
        _ => panic!("unexpected request {path}"),
    }
}

pub(in crate::actions) fn ack(run: u64) -> Reply {
    Reply::json(json!({
        "workflow_run_id": run,
        "run_url": format!("https://api.github.com/repos/{REPO}/actions/runs/{run}"),
        "html_url": format!("https://github.com/{REPO}/actions/runs/{run}"),
        "extra": TOKEN
    }))
}

fn args(sha: &str, extras: &[&str]) -> Vec<String> {
    [
        "run",
        "--public",
        "--disposable",
        "--detach",
        "--repo",
        REPO,
        "--sha",
        sha,
        "--request-id",
        ID,
        "--json",
    ]
    .into_iter()
    .chain(extras.iter().copied())
    .chain(["--", COMMAND, ARGUMENT, ""])
    .map(str::to_owned)
    .collect()
}

fn run_cli(
    endpoint: &Endpoint,
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
) -> (u8, Value) {
    let mut progress = Vec::new();
    let result = run_with_progress(endpoint, args, &mut progress);
    if !progress.is_empty() {
        let id = result.1["request_id"].as_str().unwrap();
        assert_eq!(progress, format!("Submission request {id}\n").as_bytes());
    }
    result
}

fn run_with_progress(
    endpoint: &Endpoint,
    args: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
    progress: &mut impl Write,
) -> (u8, Value) {
    let mut stdout = Vec::new();
    let code = endpoint
        .scope(|| crate::run_with_progress(args.into_iter().map(Into::into), &mut stdout, progress))
        .unwrap();
    let output = String::from_utf8(stdout).unwrap();
    for withheld in [TOKEN, COMMAND, ARGUMENT] {
        assert!(!output.contains(withheld));
    }
    assert_eq!(output.lines().count(), 1);
    let result: Value = serde_json::from_str(&output).unwrap();
    assert!(result["exit_code"].is_null());
    assert_eq!(result["outputs"], json!([]));
    (code, result)
}

fn listing(request: &Value, id: u64) -> Reply {
    let timestamp =
        time::OffsetDateTime::from_unix_timestamp(request["issued_at"].as_i64().unwrap())
            .unwrap()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
    Reply::json(json!({"total_count": 1, "workflow_runs": [{
        "id": id, "display_title": format!("gh-offload {ID}"), "workflow_id": 33,
        "event": "workflow_dispatch", "path": WORKFLOW_PATH, "head_branch": "main",
        "head_sha": SHA, "created_at": timestamp, "run_attempt": 1,
        "repository": {"id": 11, "full_name": REPO},
        "head_repository": {"id": 11, "full_name": REPO},
        "actor": {"id": 22}, "triggering_actor": {"id": 22}
    }]}))
}

fn assert_bound(result: (u8, Value), run: &str) {
    let (code, result) = result;
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["outcome"], "bound");
    assert_eq!(result["remote"]["run_id"], run);
    assert_eq!(result["remote"]["attempt"], 1);
}

#[test]
fn cli_posts_literal_argv_once_and_recovers_exact_intent_offline() {
    struct Progress<'a> {
        buf: Vec<u8>,
        flushed: &'a AtomicBool,
    }
    impl Write for Progress<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.buf.write(data)
        }
        fn flush(&mut self) -> io::Result<()> {
            assert_eq!(
                self.buf,
                format!("Submission request req_{ID}\n").as_bytes()
            );
            self.flushed.store(true, Ordering::Release);
            Ok(())
        }
    }
    let flushed = AtomicBool::new(false);
    let posted = AtomicBool::new(false);
    loopback(
        |endpoint, path, count, body| {
            if path != POST {
                return metadata(path, true);
            }
            assert!(flushed.load(Ordering::Acquire));
            assert_eq!(count, 1);
            assert!(endpoint.journal.join(format!("{ID}.claim")).is_file());
            assert_eq!(body["ref"], "main");
            assert_eq!(body["inputs"]["marker"], ID);
            let wire: Value =
                serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
            assert_eq!(wire["argv"], json!([COMMAND, ARGUMENT, ""]));
            assert_eq!(wire["repository_id"], "11");
            assert_eq!(wire["actor_id"], "22");
            assert_eq!(wire["workflow_sha"], SHA);
            assert_eq!(wire["source_sha"], PIN);
            posted.store(true, Ordering::Release);
            ack(421)
        },
        |endpoint| {
            let mut progress = Progress {
                buf: Vec::new(),
                flushed: &flushed,
            };
            assert_bound(
                run_with_progress(endpoint, args(PIN, &[]), &mut progress),
                "421",
            );
            assert!(posted.load(Ordering::Acquire));
            assert_bound(run_cli(endpoint, args(PIN, &["--offline"])), "421");
            assert_bound(
                run_cli(endpoint, ["status", ID, "--offline", "--json"]),
                "421",
            );
            for (index, changed) in [
                (5, "example/elsewhere"),
                (7, SHA),
                (12, "a different argument"),
            ] {
                let mut changed_args = args(PIN, &[]);
                changed_args[index] = changed.to_owned();
                let (code, result) = run_cli(endpoint, changed_args);
                assert_eq!(code, 3, "{result}");
                assert_eq!(result["error"]["code"], "submission_conflict");
                assert!(result["remote"].is_null());
            }
            let files = std::fs::read_dir(&endpoint.journal).unwrap();
            for file in files {
                let content = std::fs::read_to_string(file.unwrap().path()).unwrap();
                assert!(
                    !content.contains(COMMAND)
                        && !content.contains(ARGUMENT)
                        && !content.contains(TOKEN)
                );
            }
        },
    );
}

#[test]
fn lost_reply_uses_the_same_id_and_runs_only_read_recovery() {
    let posted = Mutex::new(None);
    loopback(
        |_, path, count, body| {
            if path == POST {
                assert_eq!(count, 1);
                let wire =
                    serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                *posted.lock().unwrap() = Some(wire);
                Reply::Drop
            } else if path.starts_with(RUNS) {
                listing(posted.lock().unwrap().as_ref().unwrap(), 421)
            } else {
                metadata(path, false)
            }
        },
        |endpoint| {
            let (code, initial) = run_cli(endpoint, args(SHA, &[]));
            assert_eq!(code, 3, "{initial}");
            assert_eq!(initial["request_id"], format!("req_{ID}"));
            let (code, offline) = run_cli(endpoint, args(SHA, &["--offline"]));
            assert_eq!(code, 3);
            assert_eq!(offline["error"]["reason"], "offline");
            assert_bound(run_cli(endpoint, args(SHA, &[])), "421");
            assert_bound(
                run_cli(endpoint, ["status", ID, "--offline", "--json"]),
                "421",
            );
        },
    );
}

#[test]
fn concurrent_lookup_and_post_with_conflicting_responses_hold_the_request() {
    let posted = Mutex::new(None);
    loopback(
        |endpoint, path, count, body| {
            if path == POST {
                assert_eq!(count, 1);
                let wire =
                    serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                *posted.lock().unwrap() = Some(wire);
                let (code, existing) = run_cli(endpoint, args(SHA, &["--offline"]));
                assert_eq!(code, 3, "{existing}");
                assert_eq!(existing["error"]["reason"], "offline");
                assert_bound(run_cli(endpoint, ["status", ID, "--json"]), "422");
                ack(421)
            } else if path.starts_with(RUNS) {
                listing(posted.lock().unwrap().as_ref().unwrap(), 422)
            } else {
                metadata(path, false)
            }
        },
        |endpoint| {
            for (code, result) in [
                run_cli(endpoint, args(SHA, &[])),
                run_cli(endpoint, ["status", ID, "--offline", "--json"]),
                run_cli(endpoint, args(SHA, &[])),
            ] {
                assert_eq!(code, 3, "{result}");
                assert_eq!(result["error"]["code"], "submission_conflict");
                assert!(result["remote"].is_null());
            }
        },
    );
}

#[test]
fn redirects_rate_limits_and_deadlines_never_send_a_second_post() {
    for case in [307, 429, 0, 204, 500] {
        let posted = AtomicBool::new(false);
        loopback(
            |_, path, count, _| {
                if path == POST {
                    assert_eq!(count, 1);
                    posted.store(true, Ordering::Release);
                    match case {
                        307 => Reply::Http(
                            307,
                            format!("Location: https://api.github.com{POST}\r\n"),
                            TOKEN.as_bytes().into(),
                        ),
                        429 => {
                            Reply::Http(429, "Retry-After: 0\r\n".into(), TOKEN.as_bytes().into())
                        }
                        0 => Reply::Timeout,
                        _ => Reply::Http(case, String::new(), Vec::new()),
                    }
                } else {
                    metadata(path, false)
                }
            },
            |endpoint| {
                let (code, result) = run_cli(endpoint, args(SHA, &[]));
                assert!(posted.load(Ordering::Acquire));
                assert_eq!(code, 3, "{result}");
                assert_eq!(result["error"]["code"], "submission_uncertain");
                assert!(result["remote"].is_null());
            },
        );
    }
}

#[test]
fn cli_refuses_ineligible_unverified_or_changed_targets_without_a_post() {
    let get_repo = "/repos/example/checks";
    let get_workflow = "/repos/example/checks/actions/workflows/gh-offload.yml";
    let get_settings = "/repos/example/checks/actions/permissions";
    let get_head = "/repos/example/checks/git/ref/heads/main";
    let get_blob = format!("{get_repo}/git/blobs/{BLOB}");
    let get_sha = format!("{get_repo}/commits/{SHA}");
    let final_tree = format!("{get_repo}/git/trees/{WORKFLOWS}");
    let changed = |value: &mut Value, key: &str, data: Value| {
        value[key] = data;
        Reply::json(value.clone())
    };
    for (path, count, reply, reason) in [
        (
            get_repo,
            1,
            {
                let mut repo = repo();
                repo["private"] = json!(true);
                changed(&mut repo, "visibility", json!("private"))
            },
            "repository_ineligible",
        ),
        (
            get_repo,
            1,
            changed(&mut repo(), "fork", json!(true)),
            "repository_ineligible",
        ),
        (
            get_repo,
            1,
            changed(&mut repo(), "archived", json!(true)),
            "repository_ineligible",
        ),
        (
            get_repo,
            1,
            changed(&mut repo(), "default_branch", json!("HEAD")),
            "repository_ineligible",
        ),
        (
            get_repo,
            1,
            changed(&mut repo(), "permissions", json!({})),
            "push_permission_unverified",
        ),
        (
            get_repo,
            2,
            changed(&mut repo(), "permissions", json!({"push": false})),
            "push_permission_unverified",
        ),
        (
            get_repo,
            2,
            changed(&mut repo(), "id", json!(57)),
            "changed",
        ),
        (
            "/user",
            1,
            Reply::json(json!({"id": 0})),
            "invalid_response",
        ),
        ("/user", 2, Reply::json(json!({"id": 23})), "changed"),
        (
            get_settings,
            2,
            Reply::json(json!({"enabled": false})),
            "actions_disabled",
        ),
        (
            get_settings,
            1,
            Reply::Http(403, String::new(), TOKEN.as_bytes().into()),
            "forbidden",
        ),
        (
            get_workflow,
            1,
            changed(&mut workflow(), "state", json!("disabled_manually")),
            "workflow_inactive",
        ),
        (
            get_workflow,
            2,
            changed(&mut workflow(), "id", json!(56)),
            "changed",
        ),
        (get_head, 2, Reply::json(reference(PIN)), "changed"),
        (
            &get_sha,
            2,
            Reply::Http(200, String::new(), PIN.as_bytes().into()),
            "identity_mismatch",
        ),
        (
            &get_blob,
            1,
            Reply::Http(200, String::new(), b"runs-on: self-hosted\n".to_vec()),
            "workflow_drift",
        ),
        (
            &final_tree,
            1,
            Reply::json(json!({"sha": WORKFLOWS, "truncated": false, "tree": []})),
            "missing_or_inaccessible",
        ),
    ] {
        let reply = Mutex::new(Some(reply));
        loopback(
            |_, actual, call, _| {
                assert_ne!(actual, POST);
                if actual == path && call == count {
                    return reply.lock().unwrap().take().unwrap();
                }
                metadata(actual, false)
            },
            |endpoint| {
                let (code, result) = run_cli(endpoint, args(SHA, &[]));
                assert_eq!(code, 2, "{path} {result}");
                assert_eq!(result["error"]["reason"], reason);
                assert!(!endpoint.journal.join(format!("{ID}.claim")).exists());
            },
        );
    }
}

#[test]
fn cli_rejects_missing_opt_ins_offline_new_work_and_bad_local_journals() {
    loopback(
        |_, _, _, _| panic!("refusal contacted GitHub"),
        |endpoint| {
            for option in ["--public", "--detach", "--disposable"] {
                let mut argv = args(SHA, &[]);
                argv.retain(|arg| arg != option);
                assert_eq!(
                    run_cli(endpoint, argv).1["error"]["code"],
                    "public_dispatch_opt_in_required"
                );
            }
            for options in [
                vec!["--snapshot", "rust-build"],
                vec!["--from-checkpoint", "example"],
                vec!["--prompt-stdin"],
                vec!["--provider", "codex"],
            ] {
                assert_eq!(run_cli(endpoint, args(SHA, &options)).0, 2);
            }
            let (code, record) = run_cli(endpoint, args(SHA, &["--offline"]));
            assert_eq!(code, 2);
            assert_eq!(record["error"]["reason"], "offline");
            let anonymous = Endpoint {
                token: None,
                ..endpoint.clone()
            };
            let (code, record) = run_cli(&anonymous, args(SHA, &[]));
            assert_eq!(code, 2);
            assert_eq!(record["error"]["reason"], "authentication_required");
            assert!(!endpoint.journal.exists());

            std::fs::write(&endpoint.journal, b"not a journal directory").unwrap();
            let (code, record) = run_cli(endpoint, args(SHA, &[]));
            assert_eq!(code, 4);
            assert_eq!(record["error"]["code"], "journal_unavailable");
        },
    );
}

#[test]
fn independent_commands_receive_fresh_markers_and_jsonl_is_one_event() {
    let posted = Mutex::new(Vec::new());
    loopback(
        |_, path, count, body| {
            if path == POST {
                posted
                    .lock()
                    .unwrap()
                    .push(body["inputs"]["marker"].as_str().unwrap().to_owned());
                ack(421 + count as u64)
            } else {
                metadata(path, false)
            }
        },
        |endpoint| {
            let mut args = args(SHA, &[]);
            args.splice(8..11, ["--jsonl".to_owned()]);
            let mut results = Vec::new();
            for run in ["422", "423"] {
                let result = run_cli(endpoint, args.clone());
                assert_eq!(result.1["event"], "result");
                assert_eq!(result.1["sequence"], 1);
                results.push(
                    result.1["request_id"]
                        .as_str()
                        .unwrap()
                        .strip_prefix("req_")
                        .unwrap()
                        .to_owned(),
                );
                assert_bound(result, run);
            }
            assert_eq!(*posted.lock().unwrap(), results);
            assert_ne!(results[0], results[1]);
        },
    );
}
