use std::io;
use std::sync::Mutex;

use sha2::{Digest, Sha256};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::combined_controls::cli;
use super::*;
use crate::actions::codex;
use crate::actions::public_run::tests::{Reply as ApiReply, loopback_with_post, repo};
use crate::cli::{Invocation, parse};

const POST: &str = "/repos/example/checks/actions/workflows/codex-agent.yml/dispatches";
const LIST: &str = "/repos/example/checks/actions/workflows/codex-agent.yml/runs?event=workflow_dispatch&per_page=100&page=1";
const ENROLLMENT: &str = "/repos/example/checks/actions/variables/GH_OFFLOAD_CODEX_REPO_ID";
const FILE: &str = "/repos/example/checks/contents/.github/workflows/codex-agent.yml";
const WORKFLOW: &[u8] = include_bytes!("../../../../.github/workflows/codex-agent.yml");
const RUN_URL: &str = "/repos/example/checks/actions/runs/421";
const ARTIFACTS: &str = "/repos/example/checks/actions/runs/421/artifacts?per_page=20&page=1";
const STORAGE: &str = "/fixture/codex.zip?sig=synthetic-location";
const BASE: &[&str] = &["agent", "--provider", "codex", "--public", "--repo", REPO];
const PROMPT: &str = "test 雪\nsecond line\n";

fn enrollment(id: &str) -> ApiReply {
    ApiReply::json(json!({"name":"GH_OFFLOAD_CODEX_REPO_ID", "value":id}))
}

fn ready(path: &str) -> ApiReply {
    match path {
        "/repos/example/checks" => ApiReply::json(repo()),
        ENROLLMENT => enrollment("11"),
        FILE => ApiReply::Http(200, String::new(), WORKFLOW.to_vec()),
        _ => panic!("unexpected request {path}"),
    }
}

fn stdin_dispatch(endpoint: &Endpoint, input: impl Read) -> (u8, Value) {
    let args = [
        BASE,
        &["--json", "--prompt-stdin", "--detach", "--sha", SOURCE_SHA],
    ]
    .concat();
    let (format, Ok(Invocation::Codex(request))) =
        parse(args.into_iter().map(Into::into).collect())
    else {
        panic!("expected Codex request");
    };
    let mut stdout = Vec::new();
    let mut progress = Vec::new();
    let code = endpoint
        .scope(|| codex::submit(request, input, format, &mut stdout, &mut progress))
        .unwrap();
    for stream in [&stdout, &progress] {
        assert!(!String::from_utf8_lossy(stream).contains("second line"));
    }
    (code, serde_json::from_slice(&stdout).unwrap())
}

#[test]
fn rejects_private_internal_and_unknown_targets_before_stdin_or_post() {
    struct Unreadable;
    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("read a refused prompt")
        }
    }
    for case in [
        "private", "internal", "unknown", "missing", "other_id", "drift",
    ] {
        loopback_with_post(
            POST,
            || true,
            |_, path, count, _| {
                assert_eq!(count, 1);
                match (case, path) {
                    ("private" | "internal" | "unknown", "/repos/example/checks") => {
                        let mut project = repo();
                        project["visibility"] = json!(case);
                        project["private"] = json!(true);
                        ApiReply::json(project)
                    }
                    ("missing", ENROLLMENT) => ApiReply::Http(404, String::new(), vec![]),
                    ("other_id", ENROLLMENT) => enrollment("12"),
                    ("drift", FILE) => {
                        ApiReply::Http(200, String::new(), b"other workflow".to_vec())
                    }
                    (_, "/repos/example/checks") | ("drift", ENROLLMENT) => ready(path),
                    _ => panic!("unexpected request {path}"),
                }
            },
            |endpoint| {
                let (code, result) = stdin_dispatch(endpoint, Unreadable);
                assert_eq!(code, 2);
                assert_eq!(result["error"]["code"], "agent_preflight");
                assert!(!endpoint.journal.exists());
            },
        );
    }
}

fn workflow_run(job: &str, id: u64, status: &str) -> Value {
    json!({
        "id": id, "display_title": format!("codex {job}"), "run_attempt": 1,
        "repository": {"id": 11}, "head_sha": SHA, "status": status,
        "conclusion": (status == "completed").then_some("failure")
    })
}

fn listing(runs: Vec<Value>) -> ApiReply {
    ApiReply::json(json!({"total_count": runs.len(), "workflow_runs": runs}))
}

#[test]
fn one_post_after_durable_claim_then_only_reads_for_zero_one_or_two_matches() {
    for matches in [0, 1, 2] {
        let job = Mutex::new(String::new());
        loopback_with_post(
            POST,
            || true,
            |endpoint, path, count, body| match path {
                "/repos/example/checks" => {
                    let mut via = repo();
                    via["default_branch"] = json!("trunk");
                    ApiReply::json(via)
                }
                POST => {
                    assert_eq!(count, 1);
                    let id = body["inputs"]["job_id"].as_str().unwrap();
                    let raw: Id = id.strip_prefix("req_").unwrap().parse().unwrap();
                    let claim =
                        fs::read_to_string(endpoint.journal.join(format!("{raw}.claim"))).unwrap();
                    assert!(!claim.contains("second line"));
                    assert_eq!(
                        serde_json::from_str::<Value>(&claim).unwrap(),
                        json!({
                            "provider":"codex","repo":REPO,"ref":SOURCE_SHA,"via":REPO,
                            "via_id":11,"job_id":id,"prompt_sha256":"9d36af122150d0f1fdd103534792829a3a15c736ae3d01d33b5dce5ec36bd592"
                        })
                    );
                    assert_eq!(
                        body,
                        json!({"ref":"trunk","inputs":{
                            "job_id":id,"repo":REPO,"ref":SOURCE_SHA,"prompt":PROMPT,
                            "model":"","effort":"","timeout_minutes":"60"
                        }})
                    );
                    *job.lock().unwrap() = id.to_owned();
                    ApiReply::Drop
                }
                LIST => {
                    let job = job.lock().unwrap();
                    let mut runs = vec![workflow_run(&format!("{job}-suffix"), 419, "queued")];
                    if count > 1 {
                        runs.extend((0..matches).map(|i| workflow_run(&job, 421 + i, "queued")));
                    }
                    listing(runs)
                }
                RUN_URL if matches == 1 => {
                    ApiReply::json(workflow_run(&job.lock().unwrap(), 421, "in_progress"))
                }
                _ => ready(path),
            },
            |endpoint| {
                let (code, result) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                assert_eq!(code, 3);
                assert_eq!(result["error"]["reason"], "no_matching_run");
                let id = result["request_id"].as_str().unwrap();
                assert_eq!(id, *job.lock().unwrap());
                let status = |code| {
                    serde_json::from_str::<Value>(&cli(
                        endpoint,
                        None,
                        &["status", id, "--json"],
                        code,
                    ))
                    .unwrap()
                };
                match matches {
                    0 => assert_eq!(status(3)["outcome"], "unknown"),
                    1 => {
                        let result = status(0);
                        assert_eq!(result["remote"]["run_id"], "421");
                        assert_eq!(result["provider"]["status"], "queued");
                        assert_eq!(status(0)["provider"]["status"], "in_progress");
                    }
                    _ => {
                        assert_eq!(status(3)["error"]["reason"], "multiple_matching_runs");
                        assert_eq!(status(3)["error"]["code"], "submission_conflict");
                    }
                }
            },
        );
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Archive {
    Valid,
    EscapingPath,
    Partial,
}

fn archive(job: &str, kind: Archive) -> Vec<u8> {
    let result =
        json!({"job_id":job, "repo":REPO, "run_id":"421", "base_sha":SOURCE_SHA, "codex_exit":17})
            .to_string();
    let mut writer = ZipWriter::new_stream(Vec::new());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, value) in [
        ("result.json", result.as_str()),
        ("reply.md", "Fixed ✓\n"),
        ("changes.patch", "diff"),
        ("transcript.txt", "transcript"),
        (
            if kind == Archive::EscapingPath {
                "../escaped"
            } else {
                "stderr.txt"
            },
            "ERROR: rate limit exceeded: try again in 25s. synthetic-private-detail",
        ),
    ] {
        if kind == Archive::Partial && matches!(name, "result.json" | "changes.patch") {
            continue;
        }
        writer.start_file(name, options).unwrap();
        writer.write_all(value.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn assert_unverified(result: &Value, conclusion: &str, code: &str) {
    assert_eq!(result["error"]["code"], code);
    assert_eq!(result["outcome"], "unknown");
    assert_eq!(result["provider"]["conclusion"], conclusion);
    assert!(result["exit_code"].is_null());
    assert_eq!(result["outputs"], json!([]));
    let message = result["error"]["message"].as_str().unwrap();
    let expected = match conclusion {
        "cancelled" => "cancelled",
        "timed_out" => "timed out",
        _ if code == "invalid_output_artifact" => "failed validation",
        _ => "did not return",
    };
    assert!(message.contains(expected), "{message}");
    if matches!(conclusion, "cancelled" | "timed_out") {
        assert!(
            result["next_action"]
                .as_str()
                .unwrap()
                .contains("incomplete")
        );
    }
}

fn artifact_listing(job: &str, kind: Archive) -> ApiReply {
    let zip = archive(job, kind);
    ApiReply::json(json!({"total_count":1,"artifacts":[{
        "id":732,"name":format!("codex-result-{job}"),"expired":false,
        "expires_at":"2099-01-01T00:00:00Z","size_in_bytes":zip.len(),
        "digest":format!("sha256:{}", crate::actions::artifacts::sha256_hex(&Sha256::digest(&zip))),
        "workflow_run":{"id":421,"repository_id":11,"head_repository_id":11,"head_sha":SHA}
    }]}))
}

#[test]
fn storage_limit_stops_collection_and_reports_the_longer_cooldown() {
    for (remaining, seconds) in [(100, 2), (0, 2), (0, 600)] {
        let job = Mutex::new(String::new());
        loopback_with_post(
            POST,
            || true,
            |_, path, count, body| match path {
                POST => {
                    assert_eq!(count, 1);
                    *job.lock().unwrap() = body["inputs"]["job_id"].as_str().unwrap().to_owned();
                    crate::actions::public_run::tests::ack(421)
                }
                RUN_URL => ApiReply::json(workflow_run(&job.lock().unwrap(), 421, "completed")),
                ARTIFACTS => artifact_listing(&job.lock().unwrap(), Archive::Valid),
                "/repos/example/checks/actions/artifacts/732/zip" => {
                    let reset = time::OffsetDateTime::now_utc().unix_timestamp() + seconds;
                    ApiReply::Http(
                        302,
                        format!(
                            "Location: https://{}{STORAGE}\r\nX-RateLimit-Remaining: {remaining}\r\nX-RateLimit-Reset: {reset}\r\n",
                            fixture::STORAGE_HOST
                        ),
                        vec![],
                    )
                }
                _ => ready(path),
            },
            |endpoint| {
                serve_download(
                    || Reply::new(STORAGE, 429, "Retry-After: 120\r\n", vec![]),
                    |storage| {
                        let args = [BASE, &["--json", "--", "test"]].concat();
                        let result: Value =
                            serde_json::from_str(&cli(endpoint, Some(storage), &args, 3)).unwrap();
                        assert_eq!(result["outcome"], "unknown");
                        assert_eq!(result["request_id"], *job.lock().unwrap());
                        let delay = result["error"]["retry_after_seconds"].as_u64().unwrap();
                        if seconds > 120 {
                            assert!(delay > 590 && delay <= 601);
                        } else {
                            assert_eq!(delay, 120);
                        }
                        assert!(result["next_action"].as_str().unwrap().contains("fetch"));
                    },
                )
            },
        );
    }
}

#[test]
fn attached_and_detached_runs_verify_the_archive_before_returning_codex_exit() {
    for (attached, kind, conclusion) in [
        (true, Archive::Valid, "failure"),
        (false, Archive::Valid, "failure"),
        (false, Archive::EscapingPath, "failure"),
        (false, Archive::Partial, "success"),
        (false, Archive::Valid, "cancelled"),
        (false, Archive::Partial, "cancelled"),
        (true, Archive::Partial, "timed_out"),
    ] {
        let job = Mutex::new(String::new());
        let completed = || {
            let mut run = workflow_run(&job.lock().unwrap(), 421, "completed");
            run["conclusion"] = json!(conclusion);
            run
        };
        loopback_with_post(
            POST,
            || true,
            |_, path, count, body| match path {
                POST => {
                    assert_eq!(count, 1);
                    let id = body["inputs"]["job_id"].as_str().unwrap();
                    assert_eq!(
                        body,
                        json!({"ref":"main","inputs":{
                            "job_id":id, "prompt":"fix the --test", "repo":REPO,
                            "ref":"topic/one", "model":"custom:1", "effort":"max", "timeout_minutes":"5"
                        }})
                    );
                    *job.lock().unwrap() = id.to_owned();
                    ApiReply::Http(204, String::new(), vec![])
                }
                LIST => listing(vec![completed()]),
                RUN_URL => ApiReply::json(completed()),
                ARTIFACTS => artifact_listing(&job.lock().unwrap(), kind),
                "/repos/example/checks/actions/artifacts/732/zip" => ApiReply::Http(
                    302,
                    format!("Location: https://{}{STORAGE}\r\n", fixture::STORAGE_HOST),
                    vec![],
                ),
                _ => ready(path),
            },
            |endpoint| {
                let mut args = BASE.to_vec();
                if !attached {
                    args.push("--detach");
                } else {
                    args.push("--jsonl");
                }
                args.extend([
                    "--ref",
                    "topic/one",
                    "--model=custom:1",
                    "--effort",
                    "max",
                    "--timeout",
                    "5",
                    "--",
                    "fix",
                    "the",
                    "--test",
                ]);
                let id;
                if !attached {
                    id = cli(endpoint, None, &args, 0).trim().to_owned();
                    assert_eq!(id, *job.lock().unwrap());
                    let result = cli(endpoint, None, &["wait", &id, "--json"], 0);
                    assert_eq!(
                        serde_json::from_str::<Value>(&result).unwrap()["provider"]["conclusion"],
                        conclusion
                    );
                    args = vec!["fetch", &id, "--output", "retrieved"];
                    if kind != Archive::Valid {
                        args.push("--json");
                    }
                }
                serve_download(
                    || Reply::new(STORAGE, 200, "", archive(&job.lock().unwrap(), kind)),
                    |storage| {
                        let code = if kind == Archive::Valid { 17 } else { 3 };
                        let output = cli(endpoint, Some(storage), &args, code);
                        if kind != Archive::Valid {
                            let result: Value =
                                serde_json::from_str(output.lines().last().unwrap()).unwrap();
                            assert_unverified(&result, conclusion, "invalid_output_artifact");
                            assert!(!output.contains("synthetic-private-detail"));
                            assert!(
                                !endpoint
                                    .setup_home
                                    .join("gh-offload-results")
                                    .join(&*job.lock().unwrap())
                                    .exists()
                            );
                            assert!(!endpoint.setup_home.join("retrieved").exists());
                            assert!(!endpoint.setup_home.join("escaped").exists());
                        } else if attached {
                            let events: Vec<Value> = output
                                .lines()
                                .map(|line| serde_json::from_str(line).unwrap())
                                .collect();
                            assert_eq!(events[0]["event"], "progress");
                            let result = &events[1];
                            assert_eq!(result["event"], "result");
                            assert_eq!(result["sequence"], 2);
                            assert_eq!(result["exit_code"], 17);
                            assert_eq!(
                                result["codex_failure"],
                                json!({
                                    "reason":"rate_limited","retry_after_seconds":25,"patch_available":true
                                })
                            );
                            assert!(
                                result["next_action"]
                                    .as_str()
                                    .unwrap()
                                    .contains("25 seconds")
                            );
                            assert!(!output.contains("synthetic-private-detail"));
                            assert_eq!(result["outputs"].as_array().unwrap().len(), 5);
                            let dir = endpoint
                                .setup_home
                                .join("gh-offload-results")
                                .join(&*job.lock().unwrap());
                            assert_eq!(fs::read(dir.join("changes.patch")).unwrap(), b"diff");
                        } else {
                            assert!(output.contains("Fixed ✓"));
                            assert!(output.contains("25 seconds"));
                            assert!(!output.contains("synthetic-private-detail"));
                            assert!(output.contains("retrieved/changes.patch"));
                        }
                    },
                );
            },
        );
    }
}

#[test]
fn completed_workflow_without_a_result_never_claims_success() {
    for conclusion in ["success", "cancelled", "timed_out"] {
        check_missing_result(conclusion);
    }
}

fn check_missing_result(conclusion: &str) {
    let job = Mutex::new(String::new());
    loopback_with_post(
        POST,
        || true,
        |_, path, count, body| match path {
            POST => {
                assert_eq!(count, 1);
                let inputs = &body["inputs"];
                assert_eq!(inputs["ref"], "");
                assert_eq!(inputs["timeout_minutes"], "60");
                *job.lock().unwrap() = inputs["job_id"].as_str().unwrap().to_owned();
                crate::actions::public_run::tests::ack(421)
            }
            RUN_URL => {
                let mut run = workflow_run(&job.lock().unwrap(), 421, "completed");
                run["conclusion"] = json!(conclusion);
                ApiReply::json(run)
            }
            ARTIFACTS => ApiReply::json(json!({"total_count":0,"artifacts":[]})),
            _ => ready(path),
        },
        |endpoint| {
            let args = [BASE, &["--json", "--detach", "--", "test"]].concat();
            let result: Value = serde_json::from_str(&cli(endpoint, None, &args, 0)).unwrap();
            assert_eq!(result["outcome"], "submitted");
            let id = result["request_id"].as_str().unwrap();
            assert_eq!(result["remote"]["run_id"], "421");
            let offline: Value = serde_json::from_str(&cli(
                endpoint,
                None,
                &["status", id, "--offline", "--json"],
                0,
            ))
            .unwrap();
            assert_eq!(offline["remote"]["run_id"], "421");
            for cmd in ["status", "wait", "fetch"] {
                let result: Value =
                    serde_json::from_str(&cli(endpoint, None, &[cmd, id, "--json"], 3)).unwrap();
                assert_eq!(result["phase"], cmd);
                assert_unverified(&result, conclusion, "output_artifact_missing");
            }
        },
    );
}

#[test]
fn default_dispatch_and_timed_out_wait_leave_a_recoverable_request() {
    let job = Mutex::new(String::new());
    loopback_with_post(
        POST,
        || true,
        |_, path, count, body| match path {
            POST => {
                assert_eq!(count, 1);
                *job.lock().unwrap() = body["inputs"]["job_id"].as_str().unwrap().to_owned();
                ApiReply::Http(204, String::new(), vec![])
            }
            LIST => {
                assert_eq!(count, 1);
                listing(vec![workflow_run(&job.lock().unwrap(), 421, "queued")])
            }
            _ => ready(path),
        },
        |endpoint| {
            let args = [
                "agent",
                "--provider",
                "codex",
                "--repo",
                REPO,
                "--public",
                "--detach",
                "--",
                "test",
            ];
            let output = cli(endpoint, None, &args, 0);
            let id = output.trim();
            let output = cli(
                endpoint,
                None,
                &["wait", id, "--timeout", "1", "--jsonl"],
                3,
            );
            let events: Vec<Value> = output
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(events[0]["phase"], "wait");
            assert_eq!(events[0]["provider"]["status"], "queued");
            assert_eq!(events[1]["error"]["reason"], "wait_timed_out");
            assert_eq!(events[1]["request_id"], id);
            assert!(events[1]["next_action"].as_str().unwrap().contains(id));
            assert!(events[1]["exit_code"].is_null());
        },
    );
}

#[test]
fn recovery_requires_consistent_counts_and_pagination_before_binding() {
    for (count, next, expected) in [
        (100, Some(2), "incomplete_listing"),
        (101, None, "incomplete_listing"),
        (101, Some(3), "invalid_pagination"),
        (101, Some(2), "bound"),
        (1000, Some(2), "search_limit"),
    ] {
        let job = Mutex::new(String::new());
        loopback_with_post(
            POST,
            || true,
            |_, path, calls, body| match path {
                POST => {
                    assert_eq!(calls, 1);
                    *job.lock().unwrap() = body["inputs"]["job_id"].as_str().unwrap().to_owned();
                    ApiReply::Drop
                }
                LIST => {
                    let mut runs: Vec<_> = (1..=99)
                        .map(|id| workflow_run("other", id, "completed"))
                        .collect();
                    runs.push(workflow_run(&job.lock().unwrap(), 421, "queued"));
                    let route = "https://api.github.com/repositories/11/actions/workflows/codex-agent.yml/runs";
                    let headers = next
                        .map(|n| format!(
                            "Link: <{route}?event=workflow_dispatch&per_page=100&page={n}>; rel=\"next\"\r\n"
                        ))
                        .unwrap_or_default();
                    ApiReply::Http(
                        200,
                        headers,
                        json!({"total_count":count,"workflow_runs":runs})
                            .to_string()
                            .into_bytes(),
                    )
                }
                "/repos/example/checks/actions/workflows/codex-agent.yml/runs?event=workflow_dispatch&per_page=100&page=2"
                    if expected == "bound" =>
                {
                    ApiReply::json(
                        json!({"total_count":101,"workflow_runs":[workflow_run("other", 100, "queued")]}),
                    )
                }
                _ => ready(path),
            },
            |endpoint| {
                let (code, result) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                let id = result["request_id"].as_str().unwrap();
                if expected == "bound" {
                    assert_eq!(code, 0);
                    assert_eq!(result["remote"]["run_id"], "421");
                } else {
                    assert_eq!(code, 3);
                    assert_eq!(result["error"]["reason"], expected);
                    let offline = cli(endpoint, None, &["status", id, "--offline", "--json"], 3);
                    assert!(serde_json::from_str::<Value>(&offline).unwrap()["remote"].is_null());
                }
            },
        );
    }
}

#[test]
fn acknowledged_run_survives_initial_visibility_delays_without_resubmission() {
    let job = Mutex::new(String::new());
    loopback_with_post(
        POST,
        || true,
        |_, path, count, body| match path {
            POST => {
                assert_eq!(count, 1);
                *job.lock().unwrap() = body["inputs"]["job_id"].as_str().unwrap().to_owned();
                crate::actions::public_run::tests::ack(421)
            }
            RUN_URL => match count {
                1 | 2 => ApiReply::Http(404, String::new(), vec![]),
                3 => ApiReply::json(workflow_run("pending title", 421, "queued")),
                4 => ApiReply::json(workflow_run(&job.lock().unwrap(), 421, "completed")),
                5 => ApiReply::json(workflow_run("other", 421, "completed")),
                6 => {
                    let mut run = workflow_run(&job.lock().unwrap(), 421, "queued");
                    run["run_attempt"] = json!(2);
                    ApiReply::json(run)
                }
                _ => panic!("unexpected retry"),
            },
            ARTIFACTS => {
                assert_eq!(count, 1);
                ApiReply::json(json!({"total_count":0,"artifacts":[]}))
            }
            _ => ready(path),
        },
        |endpoint| {
            let (code, result) = stdin_dispatch(endpoint, PROMPT.as_bytes());
            assert_eq!(code, 0);
            let id = result["request_id"].as_str().unwrap();
            for (command, reason) in [
                ("status", "missing_or_inaccessible"),
                ("wait", "output_artifact_missing"),
                ("wait", "identity_mismatch"),
                ("wait", "identity_mismatch"),
            ] {
                let output = cli(endpoint, None, &[command, id, "--json"], 3);
                let record: Value = serde_json::from_str(&output).unwrap();
                assert_eq!(record["remote"]["run_id"], "421");
                assert_eq!(record["outcome"], "unknown");
                if reason == "output_artifact_missing" {
                    assert_eq!(record["error"]["code"], reason);
                } else {
                    assert_eq!(record["error"]["reason"], reason);
                }
            }
        },
    );
}

#[test]
fn previous_workflow_only_accepts_ordinary_jobs() {
    #[path = "../../../../tests/support/pre_fast.rs"]
    mod pre_fast;
    let legacy = pre_fast::workflow(std::str::from_utf8(WORKFLOW).unwrap());
    for fast in [true, false] {
        loopback_with_post(
            POST,
            || true,
            |_, path, count, body| match path {
                FILE => ApiReply::Http(200, String::new(), legacy.as_bytes().to_vec()),
                POST => {
                    assert!(!fast);
                    assert_eq!(count, 1);
                    assert!(body["inputs"].get("fast").is_none());
                    crate::actions::public_run::tests::ack(421)
                }
                _ => ready(path),
            },
            |endpoint| {
                let mut args = BASE.to_vec();
                args.extend(["--detach", "--json", "--model=gpt-6.3-astra"]);
                if fast {
                    args.push("--fast");
                }
                args.extend(["--", "synthetic"]);
                let result: Value =
                    serde_json::from_str(&cli(endpoint, None, &args, if fast { 2 } else { 0 }))
                        .unwrap();
                if fast {
                    assert_eq!(result["error"]["reason"], "fast_workflow_required");
                    assert!(!endpoint.journal.exists());
                } else {
                    assert_eq!(result["remote"]["run_id"], "421");
                }
            },
        );
    }
}

#[test]
fn astra_dispatch_only_sends_fast_when_explicitly_requested() {
    for fast in [true, false] {
        loopback_with_post(
            POST,
            || true,
            |_, path, count, body| match path {
                POST => {
                    assert_eq!(count, 1);
                    let inputs = &body["inputs"];
                    assert_eq!(inputs["model"], "gpt-6.3-astra");
                    assert_eq!(inputs["effort"], "high");
                    assert_eq!(inputs["prompt"], "--fast");
                    if fast {
                        assert_eq!(inputs["fast"], "true");
                    } else {
                        assert!(inputs.get("fast").is_none());
                    }
                    crate::actions::public_run::tests::ack(421)
                }
                _ => ready(path),
            },
            |endpoint| {
                let mut args = BASE.to_vec();
                args.extend([
                    "--detach",
                    "--json",
                    "--model=gpt-6.3-astra",
                    "--effort=high",
                ]);
                if fast {
                    args.push("--fast");
                }
                args.extend(["--", "--fast"]);
                let result: Value = serde_json::from_str(&cli(endpoint, None, &args, 0)).unwrap();
                assert_eq!(result["remote"]["run_id"], "421");
            },
        );
    }
}

#[test]
fn codex_checks_the_encoded_inputs_before_creating_a_request() {
    let empty = json!({
        "job_id":format!("req_{}", "0".repeat(32)), "repo":REPO,
        "ref":SOURCE_SHA,"prompt":"","model":"","effort":"","timeout_minutes":"60"
    });
    let available = 65_535 - empty.to_string().len();
    loopback_with_post(
        POST,
        || true,
        |_, path, count, body| match path {
            POST => {
                assert_eq!(count, 1);
                assert_eq!(body["inputs"].to_string().len(), 65_535);
                crate::actions::public_run::tests::ack(421)
            }
            _ => ready(path),
        },
        |endpoint| {
            for prompt in [
                "a".repeat(available + 1),
                "\u{1b}".repeat(45_000),
                "雪".repeat(22_000),
            ] {
                let (code, result) = stdin_dispatch(endpoint, prompt.as_bytes());
                assert_eq!(code, 2);
                assert_eq!(result["error"]["code"], "agent_inputs_too_large");
                assert!(!endpoint.journal.exists());
            }
            let (code, result) = stdin_dispatch(endpoint, "a".repeat(available).as_bytes());
            assert_eq!(code, 0);
            assert_eq!(result["remote"]["run_id"], "421");
        },
    );
}

#[test]
fn codex_reconnect_requires_a_read_token_and_preserves_known_run_ids() {
    loopback_with_post(
        POST,
        || true,
        |_, path, count, _| match path {
            POST => {
                assert_eq!(count, 1);
                crate::actions::public_run::tests::ack(421)
            }
            RUN_URL => ApiReply::Http(401, String::new(), vec![]),
            _ => ready(path),
        },
        |endpoint| {
            let (code, result) = stdin_dispatch(endpoint, PROMPT.as_bytes());
            assert_eq!(code, 0);
            let id = result["request_id"].as_str().unwrap();
            for cmd in ["status", "wait", "fetch"] {
                let value: Value =
                    serde_json::from_str(&cli(endpoint, None, &[cmd, id, "--json"], 3)).unwrap();
                assert_eq!(value["error"]["reason"], "authentication_required");
                assert_eq!(value["remote"]["run_id"], "421");
                let action = value["next_action"].as_str().unwrap();
                assert!(action.contains("GH_OFFLOAD_GITHUB_TOKEN") && !action.contains("unset"));
            }
        },
    );
}

#[test]
fn historical_claim_still_reconnects_on_the_original_host_without_enrollment() {
    let request = format!("req_{ID}");
    loopback_with_post(
        POST,
        || true,
        |_, path, _, _| match path {
            RUN_URL => ApiReply::json(workflow_run(&request, 421, "in_progress")),
            _ => panic!("unexpected request {path}"),
        },
        |endpoint| {
            fs::create_dir(&endpoint.journal).unwrap();
            fs::set_permissions(&endpoint.journal, fs::Permissions::from_mode(0o700)).unwrap();
            for (suffix, value) in [
                (
                    "claim",
                    json!({
                        "provider":"codex","repo":"other/project","ref":SOURCE_SHA,"via":REPO,
                        "via_id":11,"job_id":request,"prompt_sha256":"a".repeat(64)
                    }),
                ),
                ("run", json!(421)),
            ] {
                let path = endpoint.journal.join(format!("{ID}.{suffix}"));
                fs::write(&path, value.to_string()).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            for _ in 0..2 {
                let response = cli(endpoint, None, &["status", &request, "--json"], 0);
                let result: Value = serde_json::from_str(&response).unwrap();
                assert_eq!(
                    result["remote"]["url"],
                    "https://github.com/example/checks/actions/runs/421"
                );
            }
        },
    );
}

fn enable_monitor(endpoint: &Endpoint) -> crate::journal::Journal {
    let dir = endpoint.journal.with_file_name("codex-monitor");
    let journal = crate::journal::Journal::open(&dir).unwrap();
    journal
        .publish(
            "config.json",
            &serde_json::to_vec(&json!({
                "origin":"https://monitor.invalid",
                "read_token":"a".repeat(64),
                "repository_ids":[11]
            }))
            .unwrap(),
        )
        .unwrap();
    journal
}

#[test]
fn shared_codex_quota_prevents_a_second_submission_without_an_api_call() {
    for (status, remaining) in [(200, 3), (403, 0), (429, 200)] {
        loopback_with_post(
            POST,
            || true,
            |_, path, count, _| {
                assert_eq!(count, 1, "second dispatch should not contact GitHub");
                if path == POST || status != 200 {
                    assert_eq!(
                        path,
                        if status == 200 {
                            POST
                        } else {
                            "/repos/example/checks"
                        }
                    );
                    let retry = if status == 429 {
                        "Retry-After: 120\r\n"
                    } else {
                        ""
                    };
                    ApiReply::Http(
                        status,
                        format!(
                            "{retry}X-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: {remaining}\r\nX-RateLimit-Reset: 4102444800\r\nX-RateLimit-Resource: core\r\n"
                        ),
                        vec![],
                    )
                } else {
                    ready(path)
                }
            },
            |endpoint| {
                enable_monitor(endpoint);
                let (_, first) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                assert_eq!(first["github_quota"]["remaining"], remaining);
                let (code, second) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                assert_eq!(code, 2);
                assert_eq!(second["github_quota"]["resource"], "core");
                assert_eq!(second["error"]["reason"], "rate_limited");
                assert!(second["error"]["retry_after_seconds"].as_u64().unwrap() > 0);
                assert!(!second.to_string().contains(&"a".repeat(64)));
            },
        );
    }
}

#[test]
fn codex_wait_recovers_a_throttled_read_but_verifies_each_completion_hint() {
    let job = Mutex::new(String::new());
    loopback_with_post(
        POST,
        || true,
        |_, path, count, body| match path {
            POST => {
                assert_eq!(count, 1);
                *job.lock().unwrap() = body["inputs"]["job_id"].as_str().unwrap().to_owned();
                crate::actions::public_run::tests::ack(421)
            }
            RUN_URL => match count {
                1 => ApiReply::Http(429, "Retry-After: 0\r\n".into(), vec![]),
                2 => ApiReply::json(workflow_run(&job.lock().unwrap(), 421, "in_progress")),
                3 => ApiReply::json(workflow_run("wrong job", 421, "completed")),
                _ => panic!("unexpected retry"),
            },
            _ => ready(path),
        },
        |endpoint| {
            let journal = enable_monitor(endpoint);
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            journal.publish("feed.json",&serde_json::to_vec(&json!({
                "events":[{"id":1,"repo":11,"run":421}], "refresh_at":time+50,"unavailable":false
            })).unwrap()).unwrap();
            let (code, result) = stdin_dispatch(endpoint, PROMPT.as_bytes());
            assert_eq!(code, 0);
            let id = result["request_id"].as_str().unwrap();
            let output = cli(
                endpoint,
                None,
                &["wait", id, "--timeout", "11", "--json"],
                3,
            );
            let record: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(record["remote"]["run_id"], "421");
            assert_eq!(record["error"]["reason"], "identity_mismatch");
        },
    );
}

#[test]
fn attached_codex_rechecks_preflight_but_never_retries_a_throttled_post() {
    loopback_with_post(
        POST,
        || true,
        |_, path, count, _| match (path, count) {
            ("/repos/example/checks", 1) => {
                ApiReply::Http(429, "Retry-After: 0\r\n".into(), vec![])
            }
            (POST, 1) => ApiReply::Http(429, "Retry-After: 120\r\n".into(), vec![]),
            (POST, _) => panic!("a throttled submission must not be repeated"),
            _ => ready(path),
        },
        |endpoint| {
            let args = [BASE, &["--json", "--", "test"]].concat();
            let output = cli(endpoint, None, &args, 2);
            let record: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(record["phase"], "dispatch");
            assert_eq!(record["error"]["reason"], "rate_limited");
            assert!(record["error"]["retry_after_seconds"].as_u64().unwrap() >= 119);
            assert!(endpoint.journal.exists());
        },
    );
}

#[test]
fn codex_distinguishes_permission_failures_from_headerless_secondary_throttling() {
    for (message, expected) in [
        (
            "You have exceeded a secondary rate limit. Please wait a few minutes before you try again.",
            "rate_limited",
        ),
        ("Resource not accessible by integration", "forbidden"),
        (
            &format!(
                "You have exceeded a secondary rate limit. {}",
                "x".repeat(8192)
            ),
            "forbidden",
        ),
    ] {
        for on_submit in [false, true] {
            loopback_with_post(
                POST,
                || true,
                |_, path, count, _| {
                    assert_eq!(count, 1);
                    if on_submit && path != POST {
                        return ready(path);
                    }
                    ApiReply::Http(
                        403,
                        "X-RateLimit-Remaining: 150\r\n".into(),
                        serde_json::to_vec(&json!({"message":message})).unwrap(),
                    )
                },
                |endpoint| {
                    let (code, record) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                    assert_eq!(code, 2);
                    assert_eq!(record["error"]["reason"], expected);
                    assert_eq!(record["github_quota"]["remaining"], 150);
                    assert_eq!(
                        record["error"]["retry_after_seconds"].is_number(),
                        expected == "rate_limited"
                    );
                    assert!(!record.to_string().contains(message));
                },
            );
        }
    }
}

#[test]
fn codex_checks_the_remaining_cost_after_each_preflight_response() {
    for budget in [2, 3] {
        loopback_with_post(
            POST,
            || true,
            |_, path, count, _| {
                assert_eq!(count, 1);
                let remaining = match path {
                    "/repos/example/checks" => budget,
                    ENROLLMENT if budget == 3 => 2,
                    FILE if budget == 3 => 1,
                    POST if budget == 3 => return crate::actions::public_run::tests::ack(421),
                    _ => panic!("cannot afford {path}"),
                };
                let ApiReply::Http(status, _, body) = ready(path) else {
                    panic!()
                };
                ApiReply::Http(
                    status,
                    format!(
                        "X-RateLimit-Remaining: {remaining}\r\nX-RateLimit-Reset: 4102444800\r\n"
                    ),
                    body,
                )
            },
            |endpoint| {
                enable_monitor(endpoint);
                let (code, record) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                if budget == 2 {
                    assert_eq!(code, 2);
                    assert_eq!(record["error"]["reason"], "rate_limited");
                    assert!(!endpoint.journal.exists());
                } else {
                    assert_eq!(code, 0);
                    assert_eq!(record["remote"]["run_id"], "421");
                }
            },
        );
    }
}

#[test]
fn codex_incomplete_quota_headers_cannot_hide_a_low_preflight_budget() {
    for cached in [Some(100), None] {
        for reset in ["", "X-RateLimit-Reset: 4102444800\r\n"] {
            loopback_with_post(
                POST,
                || true,
                |_, path, count, _| {
                    assert_eq!(count, 1);
                    assert_eq!(path, "/repos/example/checks");
                    ApiReply::Http(
                        200,
                        format!("X-RateLimit-Remaining: 2\r\n{reset}"),
                        repo().to_string().into_bytes(),
                    )
                },
                |endpoint| {
                    enable_monitor(endpoint)
                        .publish(
                            "quota.json",
                            &serde_json::to_vec(&json!({
                                "remaining":cached,"reset_at":4102444800_u64,"retry_at":42
                            }))
                            .unwrap(),
                        )
                        .unwrap();
                    let (code, record) = stdin_dispatch(endpoint, PROMPT.as_bytes());
                    assert_eq!(code, 2);
                    assert_eq!(record["github_quota"]["remaining"], 2);
                    assert_eq!(record["error"]["reason"], "rate_limited");
                    assert!(!endpoint.journal.exists());
                },
            );
        }
    }
}
