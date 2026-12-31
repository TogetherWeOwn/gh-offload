use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::num::NonZeroU64;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::*;
use crate::actions::dispatch::{Intent, Response};
use crate::actions::public_run::tests::{
    ID, PIN, REPO, Reply, SHA, loopback, metadata, repo, workflow,
};
use crate::actions::{PublicRequest, WORKFLOW_PATH, WorkflowPolicy};
use crate::github::transport::fixture::{Endpoint, TOKEN};

const LATEST: &str = "/repos/example/checks/actions/runs/421";
const ATTEMPT: &str = "/repos/example/checks/actions/runs/421/attempts/1";
const JOBS: &str = "/repos/example/checks/actions/runs/421/attempts/1/jobs?per_page=20&page=1";
const POST: &str = "/repos/example/checks/actions/runs/421/cancel";
const PRIVATE: &str = "synthetic-withheld-response";
const NOW: u64 = 1735689610;

fn seed(endpoint: &Endpoint, detached: bool, bound: bool) {
    let journal = Journal::open(&endpoint.journal).unwrap();
    let policy = WorkflowPolicy::new(
        REPO,
        NonZeroU64::new(11).unwrap(),
        NonZeroU64::new(22).unwrap(),
        "main",
        Some(PIN),
    )
    .unwrap();
    let id = ID.parse().unwrap();
    let intent = Intent::new(
        &policy,
        NonZeroU64::new(33).unwrap(),
        Id::generate().unwrap(),
        &PublicRequest {
            id,
            workflow_sha: SHA,
            source_sha: PIN,
            issued_at: NOW,
            expires_at: NOW + 900,
            argv: &["synthetic-command".into()],
            public_outputs: None,
        },
    )
    .unwrap();
    let intent = if detached {
        intent.with_command(&["synthetic-command".into()], None)
    } else {
        intent
    };
    let claim = Claim::new(id, NOW, intent).unwrap();
    assert!(claim.claim(&journal, id).unwrap().is_none());
    if bound {
        claim
            .acknowledge(
                &journal,
                Some(Response {
                    status: 200,
                    body: json!({
                        "workflow_run_id": 421,
                        "run_url": format!("https://api.github.com{LATEST}"),
                        "html_url": format!("https://github.com/{REPO}/actions/runs/421"),
                    })
                    .to_string()
                    .into_bytes(),
                }),
            )
            .unwrap();
    }
}

fn run_body(conclusion: Option<&str>) -> Value {
    json!({
        "id": 421, "display_title": format!("gh-offload {ID}"), "workflow_id": 33,
        "event": "workflow_dispatch", "path": WORKFLOW_PATH, "head_branch": "main",
        "head_sha": SHA, "created_at": "2025-01-01T00:00:10Z", "run_attempt": 1,
        "repository": {"id": 11, "full_name": REPO},
        "head_repository": {"id": 11, "full_name": REPO},
        "actor": {"id": 22}, "triggering_actor": {"id": 22},
        "status": if conclusion.is_some() { "completed" } else { "in_progress" },
        "conclusion": conclusion, "extra": PRIVATE
    })
}

fn job(conclusion: Option<&str>) -> Value {
    json!({
        "id": 601, "run_id": 421, "run_attempt": 1, "name": "public-check",
        "head_sha": SHA, "run_url": format!("https://api.github.com{LATEST}"),
        "status": if conclusion.is_some() { "completed" } else { "in_progress" },
        "conclusion": conclusion
    })
}

fn reads(path: &str, conclusion: Option<&str>) -> Reply {
    match path {
        LATEST | ATTEMPT => Reply::json(run_body(conclusion)),
        JOBS => Reply::json(json!({"total_count": 1, "jobs": [job(conclusion)]})),
        _ => metadata(path, true),
    }
}

fn invoke(endpoint: &Endpoint, args: &[&str], code: u8) -> Value {
    let (stdout, _) = invoke_with_progress(endpoint, args, code, &mut Vec::new());
    serde_json::from_str(&stdout).unwrap()
}

fn invoke_with_progress(
    endpoint: &Endpoint,
    args: &[&str],
    code: u8,
    progress: &mut Vec<u8>,
) -> (String, String) {
    let mut stdout = Vec::new();
    let actual = endpoint
        .scope(|| crate::run_with_progress(args.iter().map(Into::into), &mut stdout, progress))
        .unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    let stderr = String::from_utf8(progress.clone()).unwrap();
    assert_eq!(actual, code, "{stdout}");
    for data in [&stdout, &stderr] {
        for marker in [TOKEN, PRIVATE, "synthetic-command"] {
            assert!(!data.contains(marker));
        }
    }
    (stdout, stderr)
}

fn files(endpoint: &Endpoint) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(&endpoint.journal)
        .unwrap()
        .map(|file| {
            let file = file.unwrap();
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o077, 0);
            (
                file.file_name().into_string().unwrap(),
                fs::read(file.path()).unwrap(),
            )
        })
        .collect()
}

fn http(status: u16) -> Reply {
    Reply::Http(status, String::new(), PRIVATE.as_bytes().to_vec())
}

#[test]
fn cli_previews_requests_and_reconnects_to_observed_cancellation() {
    let accepted = AtomicBool::new(false);
    let stopped = AtomicBool::new(false);
    loopback(
        |_, path, count, _| {
            if path == POST {
                assert_eq!(count, 1);
                accepted.store(true, Ordering::Release);
                return http(202);
            }
            reads(path, stopped.load(Ordering::Acquire).then_some("cancelled"))
        },
        |endpoint| {
            seed(endpoint, true, true);
            Journal::open_existing(&endpoint.journal)
                .unwrap()
                .unwrap()
                .publish(&format!("{ID}.result"), b"synthetic prior result evidence")
                .unwrap();
            let original = files(endpoint);

            let (preview, stderr) =
                invoke_with_progress(endpoint, &["cancel", ID], 0, &mut Vec::new());
            assert!(stderr.is_empty());
            assert!(preview.contains("entire workflow run"));
            assert!(preview.contains("--ack-run-scope"));
            assert!(!accepted.load(Ordering::Acquire));
            assert_eq!(files(endpoint), original);

            let (stdout, stderr) = invoke_with_progress(
                endpoint,
                &["cancel", ID, "--ack-run-scope", "--jsonl"],
                3,
                &mut Vec::new(),
            );
            let sent: Value = serde_json::from_str(&stdout).unwrap();
            assert!(stderr.contains("entire workflow run"));
            assert_eq!(sent["event"], "result");
            assert_eq!(sent["sequence"], 1);
            assert_eq!(sent["phase"], "cancel");
            assert_eq!(sent["remote"]["attempt"], 1);
            assert_eq!(
                sent["cancellation"],
                json!({
                    "scope": "workflow_run", "request": "accepted", "http_status": 202,
                    "observed": {"status": "in_progress", "conclusion": null}
                })
            );
            assert_eq!(sent["outcome"], "unknown");
            assert!(sent["exit_code"].is_null());
            assert!(accepted.load(Ordering::Acquire));

            stopped.store(true, Ordering::Release);
            let observed = invoke(endpoint, &["cancel", ID, "--ack-run-scope", "--json"], 130);
            assert_eq!(observed["outcome"], "cancelled");
            assert_eq!(observed["cancellation"]["request"], "accepted");
            assert_eq!(
                observed["cancellation"]["observed"]["conclusion"],
                "cancelled"
            );
            let waited = invoke(endpoint, &["wait", ID, "--timeout=15", "--json"], 130);
            assert_eq!(waited["outcome"], "cancelled");
            assert!(waited["exit_code"].is_null());
            let after = files(endpoint);
            assert_eq!(after.len(), original.len() + 2);
            for (file, bytes) in original {
                assert_eq!(after[&file], bytes);
            }
        },
    );
}

#[test]
fn cli_refuses_to_write_for_unverified_targets() {
    for case in [
        "unbound",
        "unsupported",
        "actor",
        "repository",
        "workflow",
        "policy",
        "push",
        "rerun",
        "last_read_rerun",
        "unrelated",
        "empty_jobs",
        "grouped",
        "finished",
        "last_read_finished",
    ] {
        loopback(
            |_, path, count, _| {
                assert_ne!(path, POST, "unexpected POST for {case}");
                match (case, path) {
                    ("actor", "/user") => Reply::json(json!({"id": 23})),
                    ("repository", "/repos/example/checks") => {
                        let mut repo = repo();
                        repo["id"] = json!(12);
                        Reply::json(repo)
                    }
                    ("workflow", "/repos/example/checks/actions/workflows/gh-offload.yml") => {
                        let mut workflow = workflow();
                        workflow["id"] = json!(99);
                        Reply::json(workflow)
                    }
                    ("policy", path) if path.contains("/git/blobs/") => http(200),
                    ("push", "/repos/example/checks") => {
                        let mut repo = repo();
                        repo["permissions"]["push"] = json!(false);
                        Reply::json(repo)
                    }
                    ("rerun", LATEST) | ("last_read_rerun", LATEST)
                        if case == "rerun" || count > 1 =>
                    {
                        let mut run = run_body(None);
                        run["run_attempt"] = json!(2);
                        Reply::json(run)
                    }
                    ("unrelated", ATTEMPT) => {
                        let mut run = run_body(None);
                        run["display_title"] = json!(PRIVATE);
                        Reply::json(run)
                    }
                    ("empty_jobs", JOBS) => Reply::json(json!({"total_count": 0, "jobs": []})),
                    ("grouped", JOBS) => {
                        let mut other = job(None);
                        other["id"] = json!(602);
                        other["name"] = json!(PRIVATE);
                        Reply::json(json!({"total_count": 2, "jobs": [job(None), other]}))
                    }
                    ("finished", _) | ("last_read_finished", LATEST)
                        if case == "finished" || count > 1 =>
                    {
                        reads(path, Some("success"))
                    }
                    ("last_read_finished", ATTEMPT) if count > 1 => reads(path, Some("success")),
                    _ => reads(path, None),
                }
            },
            |endpoint| {
                seed(endpoint, case != "unsupported", case != "unbound");
                let before = files(endpoint);
                let finished = matches!(case, "finished" | "last_read_finished");
                let result = invoke(
                    endpoint,
                    &["cancel", ID, "--ack-run-scope", "--json"],
                    if finished { 0 } else { 2 },
                );
                assert_eq!(result["cancellation"]["request"], "not_sent");
                if finished {
                    assert_eq!(result["outcome"], "finished");
                    assert_eq!(result["cancellation"]["observed"]["conclusion"], "success");
                } else {
                    assert_eq!(result["outcome"], "refused");
                    let reason = match case {
                        "unbound" | "unsupported" => Value::Null,
                        "policy" => json!("workflow_drift"),
                        "push" => json!("push_permission_unverified"),
                        "rerun" | "last_read_rerun" => json!("cancellation_rerun"),
                        "empty_jobs" | "grouped" => json!("cancellation_jobs_unverified"),
                        _ => json!("identity_mismatch"),
                    };
                    assert_eq!(result["error"]["reason"], reason);
                }
                assert_eq!(files(endpoint), before);
            },
        );
    }
}

#[test]
fn cli_reconciles_conflict_lost_reply_and_permission_change_without_reposting() {
    for status in [None, Some(409), Some(403), Some(503)] {
        let posted = AtomicBool::new(false);
        let finished = AtomicBool::new(false);
        loopback(
            |_, path, count, _| {
                if path == POST {
                    assert_eq!(count, 1);
                    posted.store(true, Ordering::Release);
                    if status == Some(409) {
                        finished.store(true, Ordering::Release);
                    }
                    return status.map_or(Reply::Drop, http);
                }
                reads(path, finished.load(Ordering::Acquire).then_some("success"))
            },
            |endpoint| {
                seed(endpoint, true, true);
                let (code, state) = match status {
                    Some(409) => (0, "conflict"),
                    Some(403) => (3, "rejected"),
                    _ => (3, "unconfirmed"),
                };
                let send = ["cancel", ID, "--ack-run-scope", "--json"];
                let sent = invoke(endpoint, &send, code);
                assert!(posted.load(Ordering::Acquire));
                assert_eq!(sent["cancellation"]["request"], state);
                assert_eq!(sent["cancellation"]["http_status"], json!(status));
                if status == Some(409) {
                    assert_eq!(sent["outcome"], "finished");
                } else {
                    assert_eq!(sent["outcome"], "unknown");
                    let active = invoke(endpoint, &send, 3);
                    assert_eq!(active["cancellation"]["request"], state);
                    assert_eq!(active["cancellation"]["observed"]["status"], "in_progress");
                }
                finished.store(true, Ordering::Release);
                let terminal = invoke(endpoint, &["cancel", ID, "--json"], 0);
                assert_eq!(terminal["outcome"], "finished");
                assert_eq!(terminal["cancellation"]["request"], state);
                assert_eq!(
                    terminal["cancellation"]["observed"]["conclusion"],
                    "success"
                );
            },
        );
    }
}

#[test]
fn concurrent_cli_calls_send_at_most_one_post() {
    struct Progress<'a>(&'a Barrier);
    impl Write for Progress<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.wait();
            Ok(())
        }
    }
    let posted = AtomicBool::new(false);
    loopback(
        |_, path, count, _| {
            if path == POST {
                assert_eq!(count, 1);
                posted.store(true, Ordering::Release);
                return http(202);
            }
            reads(path, None)
        },
        |endpoint| {
            seed(endpoint, true, true);
            let start = Barrier::new(2);
            thread::scope(|scope| {
                for _ in 0..2 {
                    let start = &start;
                    scope.spawn(move || {
                        let mut out = Vec::new();
                        let args = ["cancel", ID, "--ack-run-scope", "--json"].map(Into::into);
                        assert_eq!(
                            endpoint
                                .scope(|| crate::run_with_progress(
                                    args,
                                    &mut out,
                                    &mut Progress(start)
                                ))
                                .unwrap(),
                            3
                        );
                        let result: Value = serde_json::from_slice(&out).unwrap();
                        assert!(matches!(
                            result["cancellation"]["request"].as_str(),
                            Some("accepted" | "unconfirmed")
                        ));
                    });
                }
            });
            assert!(posted.load(Ordering::Acquire));
        },
    );
}

#[test]
fn cancellation_process_fixture() {
    let Some(address) = std::env::var_os("GH_OFFLOAD_TEST_CANCEL_ADDRESS") else {
        return;
    };
    let endpoint = Endpoint {
        address: address.to_str().unwrap().parse().unwrap(),
        journal: std::env::var_os("GH_OFFLOAD_TEST_CANCEL_JOURNAL")
            .unwrap()
            .into(),
        setup_home: std::env::temp_dir(),
        token: Some(TOKEN),
    };
    endpoint.scope(|| {
        let _ = crate::run(
            ["cancel", ID, "--ack-run-scope", "--json"].map(Into::into),
            &mut io::stdout(),
        )
        .unwrap();
    });
}

#[test]
fn killed_cli_resumes_read_only_from_the_private_journal() {
    let (post, posted) = mpsc::sync_channel(1);
    let stopped = AtomicBool::new(false);
    loopback(
        |_, path, count, _| {
            if path == POST {
                assert_eq!(count, 1);
                post.send(()).unwrap();
                return Reply::Timeout;
            }
            reads(path, stopped.load(Ordering::Acquire).then_some("cancelled"))
        },
        |endpoint| {
            seed(endpoint, true, true);
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "actions::cancel::tests::cancellation_process_fixture",
                    "--nocapture",
                ])
                .env_clear()
                .env(
                    "GH_OFFLOAD_TEST_CANCEL_ADDRESS",
                    endpoint.address.to_string(),
                )
                .env("GH_OFFLOAD_TEST_CANCEL_JOURNAL", &endpoint.journal)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let received = posted.recv_timeout(Duration::from_secs(8));
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            let mut stdout = String::new();
            child
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut stdout)
                .unwrap();
            received.unwrap_or_else(|error| {
                panic!("the fixture child did not reach POST: {error}\n{stdout}")
            });

            let active = invoke(endpoint, &["cancel", ID, "--ack-run-scope", "--json"], 3);
            assert_eq!(active["cancellation"]["request"], "unconfirmed");
            assert_eq!(active["cancellation"]["observed"]["status"], "in_progress");
            stopped.store(true, Ordering::Release);
            let cancelled = invoke(endpoint, &["cancel", ID, "--json"], 130);
            assert_eq!(cancelled["cancellation"]["request"], "unconfirmed");
            assert_eq!(
                cancelled["cancellation"]["observed"]["conclusion"],
                "cancelled"
            );
        },
    );
}
