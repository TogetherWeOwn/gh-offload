use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::*;
use crate::github::transport::fixture::{self, Endpoint, TOKEN};

const APPROVAL: &str = "v1-0000000000000000000000000000000000000000000000000000000000000000";
const REDIRECT: &str = "https://example.invalid/synthetic-wrong-origin";

fn loopback(token: Option<&'static str>, test: impl FnOnce(&Mutex<GitHub>, &Path)) {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint {
        address: listener.local_addr().unwrap(),
        journal: home.path().join("journal-v1"),
        setup_home: home.path().to_owned(),
        token,
    };
    let tls = Arc::new(fixture::server_tls());
    let github = Mutex::new(GitHub::new());
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let (stop, github) = (&stop, &github);
        scope.spawn(move || {
            for socket in listener.incoming() {
                let socket = socket.unwrap();
                if stop.load(Ordering::Acquire) {
                    break;
                }
                serve(socket, &tls, github, token);
            }
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            endpoint.scope(|| test(github, home.path()));
        }));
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
    github: &Mutex<GitHub>,
    token: Option<&str>,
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
        token.map(|token| format!("Bearer {token}"))
    );
    assert!(!headers.contains_key("proxy-authorization"));
    let media = headers["accept"].as_str();
    let mut extra = "";
    let (status, body) = match method {
        "GET" => {
            assert_eq!(headers["cache-control"], "no-cache");
            let mut github = github.lock().unwrap();
            github.gets.push(path.to_owned());
            match github.get(path, media) {
                Ok(body) => (200, body),
                Err(ReadIssue::MissingOrInaccessible) => (404, vec![]),
                Err(ReadIssue::Forbidden) => (403, vec![]),
                Err(issue) => panic!("unexpected GET failure {issue:?}"),
            }
        }
        "POST" => {
            assert_eq!(media, "application/vnd.github+json");
            assert_eq!(headers["content-type"], "application/json");
            let mut bytes = vec![0; headers["content-length"].parse().unwrap()];
            stream.read_exact(&mut bytes).unwrap();
            let post = github
                .lock()
                .unwrap()
                .post(path, serde_json::from_slice(&bytes).unwrap());
            match post {
                Ok(response) => match response.status {
                    307 => {
                        extra = "Location: https://example.invalid/synthetic-wrong-origin\r\n";
                        (307, TOKEN.as_bytes().to_vec())
                    }
                    403 => {
                        extra = "Retry-After: 60\r\n";
                        (403, TOKEN.as_bytes().to_vec())
                    }
                    429 => (429, TOKEN.as_bytes().to_vec()),
                    201 if response.body == b"{" => (201, format!("{{{TOKEN}").into_bytes()),
                    status => (status, response.body),
                },
                Err(ReadIssue::TransportFailure) => return,
                Err(issue) => panic!("unexpected POST failure {issue:?}"),
            }
        }
        _ => panic!("unexpected method {method}"),
    };
    let socket = stream.get_mut();
    write!(
        socket,
        "HTTP/1.1 {status} Fixture\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n",
        body.len()
    )
    .unwrap();
    socket.write_all(&body).unwrap();
    socket.flush().unwrap();
}

fn cli(args: &[&str], code: u8) -> String {
    let mut output = Vec::new();
    let mut progress = Vec::new();
    let actual =
        crate::run_with_progress(args.iter().map(Into::into), &mut output, &mut progress).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert_eq!(actual, code, "{output}");
    let progress = String::from_utf8(progress).unwrap();
    for withheld in [TOKEN, MARKER, REDIRECT, PROGRAM] {
        assert!(!output.contains(withheld));
        assert!(!progress.contains(withheld));
    }
    output
}

fn json_cli(args: &[&str], code: u8) -> Value {
    let args: Vec<_> = ["--json"].into_iter().chain(args.iter().copied()).collect();
    serde_json::from_str(&cli(&args, code)).unwrap()
}

fn init(flags: &[&str], code: u8) -> Value {
    let args: Vec<_> = ["init", "--repo", "example/fixture"]
        .into_iter()
        .chain(flags.iter().copied())
        .collect();
    json_cli(&args, code)["setup"].clone()
}

fn approval() -> String {
    let report = init(&[], 0);
    assert_eq!(report["base_sha"], BASE);
    let preview = &report["state"]["preview"];
    assert_eq!(preview["contents"], expected_workflow());
    assert_eq!(preview["public_effects"], DISCLOSURE);
    preview["approval"].as_str().unwrap().to_owned()
}

fn approve(approval: &str, code: u8) -> Value {
    init(&["--open-pr", "--approve", approval], code)["attempt"].clone()
}

#[test]
fn approved_cli_creates_one_draft_and_reconciles_repeat_and_status() {
    loopback(Some(TOKEN), |github, _| {
        let terminal = cli(&["init", "--repo", "example/fixture", "--dry-run"], 0);
        assert!(terminal.contains(DISCLOSURE));
        assert!(terminal.find(DISCLOSURE).unwrap() < terminal.find("Setup approval ").unwrap());
        let approved = approval();
        for found in [
            approve(&approved, 0),
            approve(&approved, 0),
            init(&["--setup-status"], 0)["attempt"].clone(),
        ] {
            assert_eq!(found["review_url"], REVIEW_URL);
            assert_eq!(found["closed"], false);
        }
        assert_eq!(init(&["--open-pr"], 0)["state"]["review_url"], REVIEW_URL);
        {
            let mut github = github.lock().unwrap();
            assert_eq!(github.posts, POSTS);
            assert_eq!(github.pull.as_ref().unwrap()["draft"], true);
            github.base = HEAD;
            github.fixture.installed = true;
        }
        let merged = init(&[], 0);
        assert_eq!(merged["base_sha"], HEAD);
        assert_eq!(merged["state"]["state"], "ready");
        assert_eq!(github.lock().unwrap().posts, POSTS);
    });
}

#[test]
fn cli_recovers_setup_then_submits_and_observes_the_same_attempt() {
    loopback(Some(TOKEN), |github, home| {
        let run = |sha, code| {
            json_cli(
                &[
                    "run",
                    "--public",
                    "--disposable",
                    "--detach",
                    "--repo",
                    "Example/Fixture",
                    "--sha",
                    sha,
                    "--request-id",
                    ID,
                    "--",
                    PROGRAM,
                ],
                code,
            )
        };
        let approved = approval();
        github.lock().unwrap().change = Some((NEW_PULL, Change::LostReply));
        let lost = approve(&approved, 3);
        assert_eq!(lost["reason"]["step"], "pull");
        assert_eq!(lost["reason"]["issue"]["issue"], "transport_failure");
        assert!(lost["review_url"].is_null());

        let reads_before = github.lock().unwrap().gets.len();
        let recovered = approve(&approved, 0);
        assert_eq!(recovered["review_url"], REVIEW_URL);
        assert_eq!(recovered["closed"], false);
        assert!(
            github.lock().unwrap().gets[reads_before..]
                .iter()
                .any(|path| path == PULL)
        );
        assert_eq!(run(BASE, 2)["error"]["reason"], "missing_or_inaccessible");
        assert!(!home.join("journal-v1").exists());
        {
            let mut github = github.lock().unwrap();
            assert_eq!(github.posts, POSTS);
            assert_eq!(github.head, Some(HEAD));
            let pull = github.pull.as_mut().unwrap();
            assert_eq!(pull["draft"], true);
            pull["state"] = json!("closed");
            github.base = MERGED;
        }
        let installed = init(&[], 0);
        assert_eq!(installed["base_sha"], MERGED);
        assert_eq!(installed["state"]["state"], "ready");

        let submitted = run(MERGED, 0);
        let remote = json!({"run_id": "63", "attempt": 1, "url": RUN_URL});
        assert_eq!(submitted["request_id"], format!("req_{ID}"));
        assert_eq!(submitted["outcome"], "bound");
        assert_eq!(submitted["remote"], remote);
        let journal = || {
            fs::read_dir(home.join("journal-v1"))
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), fs::read(entry.path()).unwrap())
                })
                .collect::<BTreeMap<_, _>>()
        };
        let saved = journal();
        let reads_before = github.lock().unwrap().gets.len();
        assert_eq!(run(MERGED, 0)["remote"], remote);
        assert_eq!(github.lock().unwrap().gets.len(), reads_before);

        let refreshed = json_cli(&["status", ID, "--refresh"], 0);
        assert_eq!(refreshed["request_id"], submitted["request_id"]);
        assert_eq!(refreshed["outcome"], "bound");
        assert_eq!(refreshed["remote"]["run_id"], remote["run_id"]);
        assert_eq!(refreshed["remote"]["attempt"], remote["attempt"]);
        assert_eq!(refreshed["remote"]["url"], format!("{RUN_URL}/attempts/1"));
        assert_eq!(refreshed["provider"]["status"], "completed");
        assert_eq!(refreshed["provider"]["conclusion"], "success");
        let job = &refreshed["provider"]["jobs"][0];
        assert_eq!(job["id"], "64");
        assert!(job["steps"][0]["name"].is_null());
        assert_eq!(job["steps"][1]["name"], "Validate and run the public check");
        assert_eq!(job["steps"][1]["conclusion"], "success");
        assert!(refreshed["exit_code"].is_null());
        assert_eq!(refreshed["outputs"], json!([]));

        let offline = json_cli(&["status", ID, "--offline"], 0);
        assert_eq!(offline["outcome"], "bound");
        assert_eq!(offline["remote"], remote);
        assert!(offline["provider"].is_null());
        assert!(offline["exit_code"].is_null());
        assert_eq!(journal(), saved);
        let github = github.lock().unwrap();
        assert_eq!(github.gets[reads_before..], [ATTEMPT, JOBS]);
        assert_eq!(github.posts, [POSTS.as_slice(), &[DISPATCH]].concat());
    });
}

#[test]
fn approved_cli_reconciles_lost_or_malformed_responses_without_retrying() {
    for (endpoint, change, step, issue, writes, status_code) in [
        (NEW_REF, Change::LostReply, "ref", "transport_failure", 3, 3),
        (
            NEW_PULL,
            Change::LostReply,
            "pull",
            "transport_failure",
            4,
            0,
        ),
        (
            NEW_PULL,
            Change::MalformedReply,
            "pull",
            "invalid_response",
            4,
            0,
        ),
    ] {
        loopback(Some(TOKEN), |github, _| {
            let approved = approval();
            github.lock().unwrap().change = Some((endpoint, change));
            let result = approve(&approved, 3);
            assert_eq!(
                result["reason"],
                json!({"code": "write", "step": step, "issue": {
                    "reason": "unverified", "issue": issue
                }})
            );
            assert!(result["review_url"].is_null());
            let status = init(&["--setup-status"], status_code);
            assert_eq!(approve(&approved, status_code), status["attempt"]);
            if status_code == 0 {
                assert_eq!(status["attempt"]["review_url"], REVIEW_URL);
            } else {
                assert_eq!(status["attempt"]["reason"]["code"], "pull_unconfirmed");
                assert_no_link(&status);
            }
            assert_eq!(github.lock().unwrap().posts, POSTS[..writes]);
        });
    }
}

#[test]
fn approved_cli_reports_redirect_throttling_and_unexpected_status_without_retrying() {
    for (change, status, issue) in [
        (Change::Redirected, 307, Some("redirected")),
        (Change::SecondaryLimit, 403, Some("rate_limited")),
        (Change::Throttled, 429, Some("rate_limited")),
        (Change::UnexpectedSuccess, 200, None),
    ] {
        loopback(Some(TOKEN), |github, _| {
            let approved = approval();
            github.lock().unwrap().change = Some((NEW_TREE, change));
            let result = approve(&approved, 3);
            assert_eq!(result["state"], "unresolved");
            assert_eq!(result["reason"]["step"], "tree");
            let failure = &result["reason"]["issue"];
            assert_eq!(failure["reason"], "response");
            assert_eq!(failure["status"], status);
            assert_eq!(failure["issue"].as_str(), issue);
            assert_eq!(approve(&approved, 3)["reason"]["code"], "head_unconfirmed");
            assert_eq!(github.lock().unwrap().posts, POSTS[..1]);
        });
    }
}

#[test]
fn preview_status_help_and_dispatch_preflight_cannot_send_setup_writes() {
    loopback(Some(TOKEN), |github, home| {
        let approved = approval();
        assert_eq!(init(&["--open-pr"], 2)["submission"], "blocked");
        assert_eq!(
            init(&["--setup-status"], 0)["attempt"]["state"],
            "no_request"
        );
        assert_eq!(init(&["--offline"], 0)["state"]["reason"], "offline");
        for mode in ["--offline", "--dry-run"] {
            let result = json_cli(
                &[
                    "init",
                    "--repo",
                    "example/fixture",
                    "--open-pr",
                    "--approve",
                    &approved,
                    mode,
                ],
                2,
            );
            assert_eq!(result["error"]["code"], "invalid_option");
        }
        assert_eq!(
            json_cli(&["status", ID], 3)["error"]["code"],
            "submission_missing"
        );
        assert!(cli(&["--help"], 0).contains("Public setup can trigger ordinary CI."));
        let dispatch = json_cli(
            &[
                "run",
                "--public",
                "--disposable",
                "--detach",
                "--repo",
                "Example/Fixture",
                "--sha",
                BASE,
                "--request-id",
                ID,
                "--",
                "synthetic-program",
            ],
            2,
        );
        assert_eq!(dispatch["error"]["reason"], "missing_or_inaccessible");
        assert!(github.lock().unwrap().posts.is_empty());
        assert_eq!(home.read_dir().unwrap().count(), 0);
    });
}

#[test]
fn ineligible_stale_and_conflicting_approvals_send_zero_writes() {
    type Case = (&'static str, fn(&mut GitHub));
    let cases: [Case; 11] = [
        ("approval_changed", |s| s.actor = 20),
        ("approval_changed", |s| s.base = COMPETING),
        ("approval_changed", |s| s.fixture.repo["id"] = json!(18)),
        ("archived", |s| s.fixture.repo["archived"] = json!(true)),
        ("fork", |s| s.fixture.repo["fork"] = json!(true)),
        ("non_public", |s| {
            s.fixture.repo["private"] = json!(true);
            s.fixture.repo["visibility"] = json!("private");
        }),
        ("actions_disabled", |s| {
            s.fixture.settings = Ok(json!({"enabled": false}))
        }),
        ("push_denied", |s| {
            s.fixture.repo["permissions"]["push"] = json!(false)
        }),
        ("remote_changed", |s| s.fixture.installed = true),
        ("existing_branch", |s| s.head = Some(COMPETING)),
        ("existing_pull", |s| s.pull = Some(pull())),
    ];
    for (reason, change) in cases {
        loopback(Some(TOKEN), |github, home| {
            let approved = approval();
            change(&mut github.lock().unwrap());
            let result = init(&["--open-pr", "--approve", &approved], 2);
            let actual = result["attempt"]["reason"]["code"]
                .as_str()
                .or_else(|| result["state"]["reason"].as_str());
            assert_eq!(actual, Some(reason));
            assert_no_link(&result);
            assert!(github.lock().unwrap().posts.is_empty());
            assert_eq!(home.read_dir().unwrap().count(), 0);
        });
    }
    loopback(None, |github, home| {
        let result = approve(APPROVAL, 2);
        assert_eq!(result["reason"]["issue"], "authentication_required");
        assert!(github.lock().unwrap().posts.is_empty());
        assert_eq!(home.read_dir().unwrap().count(), 0);
    });
}
