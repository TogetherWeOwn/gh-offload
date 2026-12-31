use std::io;
use std::process::{Command, Stdio, exit};
use std::sync::Mutex;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::*;
use crate::actions::public_run::tests::{Reply as ApiReply, ack, loopback_with_auth, metadata};

mod app_dispatch;

const DISPATCH: &str = "/repos/example/checks/actions/workflows/33/dispatches";
const LATEST: &str = "/repos/example/checks/actions/runs/421";
const CANCEL: &str = "/repos/example/checks/actions/runs/421/cancel";
const COMMAND: &str = "synthetic-detached-command";
const LOG_TEXT: &str = "synthetic delayed public log";
const FETCH_SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));
const FIXTURE: &str = "actions::observe::tests::combined_controls::cli_process_fixture";

#[test]
fn cli_process_fixture() {
    let Ok(args) = std::env::var("GH_OFFLOAD_TEST_ARGS") else {
        return;
    };
    let args: Vec<std::ffi::OsString> = serde_json::from_str::<Vec<String>>(&args)
        .unwrap()
        .into_iter()
        .map(Into::into)
        .collect();
    let endpoint = Endpoint {
        address: std::env::var("GH_OFFLOAD_TEST_API")
            .unwrap()
            .parse()
            .unwrap(),
        journal: std::env::var_os("GH_OFFLOAD_TEST_JOURNAL").unwrap().into(),
        setup_home: std::env::current_dir().unwrap(),
        token: std::env::var("GH_OFFLOAD_GITHUB_TOKEN").ok().map(|token| {
            assert_eq!(token, TOKEN);
            TOKEN
        }),
    };
    let storage = std::env::var("GH_OFFLOAD_TEST_STORAGE")
        .unwrap()
        .parse()
        .unwrap();
    let code = endpoint
        .scope(|| fixture::storage_scope(storage, || crate::run(args, &mut io::stdout()).unwrap()));
    exit(code.into());
}

fn json_record(output: &str) -> Value {
    assert_eq!(output.lines().count(), 1);
    serde_json::from_str(output).unwrap()
}

pub(super) fn cli(
    endpoint: &Endpoint,
    storage: Option<SocketAddr>,
    args: &[&str],
    code: i32,
) -> String {
    let output = cli_process(endpoint, storage, args).output().unwrap();
    check_output(output, args, code)
}

fn cli_process(endpoint: &Endpoint, storage: Option<SocketAddr>, args: &[&str]) -> Command {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args(["--exact", FIXTURE, "--quiet", "--nocapture"])
        .env_clear()
        .env("GH_OFFLOAD_TEST_ARGS", serde_json::to_string(args).unwrap())
        .env("GH_OFFLOAD_TEST_API", endpoint.address.to_string())
        .env("GH_OFFLOAD_TEST_JOURNAL", &endpoint.journal)
        .env(
            "GH_OFFLOAD_TEST_STORAGE",
            storage.unwrap_or(endpoint.address).to_string(),
        )
        .current_dir(&endpoint.setup_home);
    if let Some(token) = endpoint.token {
        child.env("GH_OFFLOAD_GITHUB_TOKEN", token);
    }
    child
}

fn check_output(output: std::process::Output, args: &[&str], code: i32) -> String {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(code), "{stdout}\n{stderr}");
    for text in [&stdout, &stderr] {
        for marker in [
            TOKEN,
            REDACT,
            COMMAND,
            "synthetic-location",
            "synthetic-output-location",
            "public synthetic report contents",
            fixture::STORAGE_HOST,
        ] {
            assert!(!text.contains(marker));
        }
    }
    assert!(!stderr.contains(LOG_TEXT));
    if args[0] != "logs" {
        assert!(!stdout.contains(LOG_TEXT));
        assert!(!stdout.contains("\"logs\":"));
    }
    stdout
        .strip_prefix("\nrunning 1 test\n")
        .unwrap()
        .to_owned()
}

#[test]
fn detached_command_reattaches_to_exit_logs_and_selected_outputs() {
    let authenticated = AtomicBool::new(true);
    let completed = AtomicBool::new(false);
    let created_at = Mutex::new(None);
    let jobs = jobs_path(1);
    let log_redirect = public_logs::redirect();
    let command = json!({"state": "exited", "exit_code": 17});
    let ([artifacts, archive], receipt_storage) =
        verified_wait::transfer(&verified_wait::receipt(command.clone()));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (output_artifact, output_redirect, output_storage) = super::fetch::output_fixture();
    let mut dispatch = vec![
        "run",
        "--public",
        "--disposable",
        "--detach",
        "--repo",
        REPO,
        "--sha",
        SOURCE_SHA,
        "--request-id",
        ID,
        "--json",
    ];
    if FETCH_SUPPORTED {
        dispatch.extend([
            "--public-output",
            "report.xml",
            "--public-output",
            "build/tool",
        ]);
    }
    dispatch.extend(["--", COMMAND, "17"]);
    loopback_with_auth(
        || authenticated.load(Ordering::Acquire),
        |endpoint, path, count, body| {
            let finished = completed.load(Ordering::Acquire);
            let conclusion = finished.then_some("failure");
            match path {
                DISPATCH => {
                    assert_eq!(count, 1);
                    assert!(endpoint.journal.join(format!("{ID}.claim")).is_file());
                    let request: Value =
                        serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                    assert_eq!(body["inputs"]["marker"], ID);
                    assert_eq!(request["argv"], json!([COMMAND, "17"]));
                    if FETCH_SUPPORTED {
                        assert_eq!(
                            request["public_outputs"],
                            json!(["build/tool", "report.xml"])
                        );
                    } else {
                        assert!(request.get("public_outputs").is_none());
                    }
                    *created_at.lock().unwrap() =
                        Some(OffsetDateTime::now_utc().format(&Rfc3339).unwrap());
                    ack(421)
                }
                LATEST | RUN => {
                    let mut run = run(
                        if finished { "completed" } else { "in_progress" },
                        conclusion,
                    );
                    run["created_at"] = json!(*created_at.lock().unwrap());
                    ApiReply::json(run)
                }
                path if path == jobs => {
                    let job = if finished {
                        verified_wait::completed_job(
                            "failure",
                            "failure",
                            FETCH_SUPPORTED.then_some(("success", "success", "skipped")),
                        )
                    } else {
                        let mut job = job(601, "in_progress", None);
                        job["name"] = json!("public-check");
                        job
                    };
                    ApiReply::json(json!({"total_count": 1, "jobs": [job]}))
                }
                CANCEL => {
                    assert_eq!(count, 1);
                    assert!(endpoint.journal.join("11-421.cancel").is_file());
                    completed.store(true, Ordering::Release);
                    ApiReply::Http(409, String::new(), vec![])
                }
                path if path == log_redirect.path => {
                    assert!(finished);
                    if count == 1 {
                        assert!(!authenticated.load(Ordering::Acquire));
                        return ApiReply::Http(403, String::new(), vec![]);
                    }
                    assert!(authenticated.load(Ordering::Acquire));
                    if count == 2 {
                        return ApiReply::Http(404, String::new(), vec![]);
                    }
                    ApiReply::Http(log_redirect.status, log_redirect.headers.clone(), vec![])
                }
                path if path == artifacts.path => {
                    if count == 1 {
                        return ApiReply::Http(
                            artifacts.status,
                            String::new(),
                            artifacts.body.clone(),
                        );
                    }
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    {
                        assert!(count <= 3, "only the two online fetches list artifacts");
                        let receipt = serde_json::from_slice::<Value>(&artifacts.body).unwrap();
                        ApiReply::json(json!({
                            "total_count": 2,
                            "artifacts": [receipt["artifacts"][0], output_artifact]
                        }))
                    }
                    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                    panic!("wait must reuse the verified receipt");
                }
                path if path == archive.path => {
                    assert_eq!(count, 1, "wait must reuse the verified receipt");
                    ApiReply::Http(
                        archive.status,
                        archive.headers.clone(),
                        archive.body.clone(),
                    )
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                path if path == output_redirect.path => {
                    assert!(count <= 2, "repeat fetch must verify the local files");
                    ApiReply::Http(
                        output_redirect.status,
                        output_redirect.headers.clone(),
                        vec![],
                    )
                }
                _ => metadata(path, true),
            }
        },
        |endpoint| {
            assert!(!endpoint.journal.exists());
            let submitted = json_record(&cli(endpoint, None, &dispatch, 0));
            assert_eq!(submitted["outcome"], "bound");
            assert_eq!(submitted["remote"]["run_id"], "421");
            assert_eq!(submitted["remote"]["attempt"], 1);
            let claimed = journal_files(endpoint);

            let preview = json_record(&cli(endpoint, None, &["cancel", ID, "--json"], 0));
            assert_eq!(preview["outcome"], "cancellation_ready");
            assert_eq!(preview["cancellation"]["scope"], "workflow_run");
            assert_eq!(preview["cancellation"]["request"], "not_sent");
            assert!(!completed.load(Ordering::Acquire));
            assert_eq!(journal_files(endpoint), claimed);

            let cancel = ["cancel", ID, "--ack-run-scope", "--json"];
            let raced = json_record(&cli(endpoint, None, &cancel, 0));
            assert_eq!(raced["outcome"], "finished");
            assert_eq!(raced["cancellation"]["request"], "conflict");
            assert_eq!(raced["cancellation"]["http_status"], 409);
            assert_eq!(raced["cancellation"]["observed"]["conclusion"], "failure");
            let cancelled = journal_files(endpoint);

            authenticated.store(false, Ordering::Release);
            let logs = ["logs", ID, "--json"];
            let anonymous = Endpoint {
                token: None,
                ..endpoint.clone()
            };
            let denied = json_record(&cli(&anonymous, None, &logs, 3));
            assert_eq!(denied["error"]["reason"], "forbidden");
            assert!(denied.get("logs").is_none());
            authenticated.store(true, Ordering::Release);
            let delayed = json_record(&cli(endpoint, None, &logs, 3));
            assert_eq!(delayed["error"]["reason"], "public_log_unavailable");
            assert!(delayed.get("logs").is_none());
            with_storage_endpoint(public_logs::storage(200, "", LOG_TEXT), |address| {
                let read = json_record(&cli(endpoint, Some(address), &logs, 0));
                assert_eq!(read["outcome"], "logs_read");
                assert_eq!(read["logs"]["job_id"], "601");
                assert_eq!(read["logs"]["text"], LOG_TEXT);
            });
            let status = json_record(&cli(
                endpoint,
                None,
                &["status", ID, "--refresh", "--json"],
                0,
            ));
            assert_eq!(status["provider"]["conclusion"], "failure");
            assert_eq!(journal_files(endpoint), cancelled);

            let wait = ["wait", ID, "--timeout=15", "--json"];
            let verify_wait = |storage| {
                let verified = json_record(&cli(endpoint, storage, &wait, 17));
                assert_eq!(verified["outcome"], "command_exited");
                assert_eq!(verified["exit_code"], 17);
                assert_eq!(verified["command"], command);
                assert_eq!(verified["collection"]["state"], "verified");
                if FETCH_SUPPORTED {
                    assert_eq!(verified["public_output_collection"]["state"], "uploaded");
                }
            };
            with_storage_endpoint(receipt_storage, |address| verify_wait(Some(address)));
            let verified = journal_files(endpoint);
            assert!(verified.contains_key(std::ffi::OsStr::new(&format!("{ID}.result"))));

            let repeated = json_record(&cli(endpoint, None, &cancel, 0));
            assert_eq!(repeated["cancellation"], raced["cancellation"]);
            assert_eq!(repeated["outcome"], "finished");
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                let fetch = ["fetch", ID, "--output", "results", "--json"];
                let destination = endpoint.setup_home.join("results");
                let failure = Reply::new(&output_storage.path, 503, "", REDACT);
                with_storage_endpoint(failure, |address| {
                    let result = json_record(&cli(endpoint, Some(address), &fetch, 3));
                    assert_eq!(result["error"]["code"], "output_download_failed");
                    assert!(result["exit_code"].is_null());
                    assert!(result.get("retrieval").is_none());
                });
                assert!(!destination.exists());
                assert_eq!(journal_files(endpoint), verified);

                with_storage_endpoint(output_storage, |address| {
                    let result = json_record(&cli(endpoint, Some(address), &fetch, 0));
                    assert_eq!(result["outcome"], "fetched");
                    assert_eq!(result["remote"]["run_id"], submitted["remote"]["run_id"]);
                    assert_eq!(result["remote"]["attempt"], submitted["remote"]["attempt"]);
                    assert_eq!(
                        result["remote"]["url"],
                        "https://github.com/example/checks/actions/runs/421/attempts/1"
                    );
                    assert_eq!(result["retrieval"]["state"], "published");
                    assert_eq!(
                        result["retrieval"]["artifact"]["digest"],
                        output_artifact["digest"]
                    );
                    assert!(result["exit_code"].is_null());
                });
                assert_eq!(
                    fs::read(destination.join("build/tool")).unwrap(),
                    super::fetch::BINARY
                );
                assert_eq!(
                    fs::read(destination.join("report.xml")).unwrap(),
                    super::fetch::REPORT
                );

                let after = journal_files(endpoint);
                let offline = Endpoint {
                    address: "127.0.0.1:0".parse().unwrap(),
                    ..anonymous
                };
                let result = json_record(&cli(&offline, None, &fetch, 0));
                assert_eq!(result["retrieval"]["state"], "already_verified");
                assert_eq!(result["remote"]["run_id"], submitted["remote"]["run_id"]);
                assert_eq!(result["remote"]["attempt"], submitted["remote"]["attempt"]);
                assert_eq!(journal_files(endpoint), after);
            }
            verify_wait(None);
            let mut final_files = journal_files(endpoint);
            if FETCH_SUPPORTED {
                assert!(
                    final_files
                        .remove(std::ffi::OsStr::new(&format!("{ID}.outputs")))
                        .is_some()
                );
            }
            assert_eq!(final_files, verified);
            for bytes in journal_files(endpoint).values() {
                let data = String::from_utf8_lossy(bytes);
                for marker in [
                    LOG_TEXT,
                    TOKEN,
                    COMMAND,
                    "synthetic-location",
                    "synthetic-output-location",
                    "public synthetic report contents",
                ] {
                    assert!(!data.contains(marker));
                }
            }
        },
    );
}

const APPROVED_ARG: &str = "public fixture ; $(literal) '雪'";
const APP_START: &str =
    r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"start","arguments":{}}}"#;
const APP_STATUS: &str =
    r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"status"}}"#;
const APP_WAIT: &str = r#"{"jsonrpc":"2.0","id":"receipt","method":"tools/call","params":{"name":"wait","arguments":{}}}"#;
const INITIALIZE: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"synthetic","version":"1"}}}"#;
const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

fn mcp(
    endpoint: &Endpoint,
    storage: Option<SocketAddr>,
    task_arg: &str,
    lines: &[&str],
) -> Vec<Value> {
    mcp_with_grant(endpoint, storage, task_arg, lines, None)
}

fn mcp_with_grant(
    endpoint: &Endpoint,
    storage: Option<SocketAddr>,
    task_arg: &str,
    lines: &[&str],
    grant: Option<&Value>,
) -> Vec<Value> {
    let mut args = vec![
        "agent",
        "--provider",
        "codex",
        "--stdio",
        "--repo",
        REPO,
        "--sha",
        SOURCE_SHA,
        "--public",
        "--disposable",
        "--request-id",
        ID,
    ];
    if grant.is_some() {
        args.push("--github-app-installation");
    }
    args.extend(["--", COMMAND, task_arg]);
    let mut child = cli_process(endpoint, storage, &args);
    if let Some(grant) = grant {
        child.env("GH_OFFLOAD_TRUSTED_APP_GRANT", grant.to_string());
    }
    let mut child = child
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for line in lines {
            writeln!(input, "{line}").unwrap();
        }
    }
    let output = check_output(child.wait_with_output().unwrap(), &args, 0);
    for marker in [
        APPROVED_ARG,
        "public fixture",
        "approved-command-replacement",
        "synthetic-prompt-marker",
        endpoint.setup_home.to_str().unwrap(),
    ] {
        assert!(!output.contains(marker));
    }
    output
        .lines()
        .map(|line| {
            let frame: Value = serde_json::from_str(line).unwrap();
            assert_eq!(frame["jsonrpc"], "2.0");
            frame
        })
        .collect()
}

fn tool_result(reply: &Value, id: Value, is_error: bool) -> Value {
    assert_eq!(reply["id"], id);
    assert_eq!(reply["result"]["isError"], is_error);
    assert_eq!(reply["result"]["content"].as_array().unwrap().len(), 1);
    let content = &reply["result"]["content"][0];
    assert_eq!(content["type"], "text");
    let payload: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        payload["task"],
        json!({
            "request_id": format!("req_{ID}"), "repository": REPO, "sha": SOURCE_SHA,
            "publication": "public", "disposable": true
        })
    );
    assert_eq!(
        payload["result"]["request_id"],
        payload["task"]["request_id"]
    );
    payload["result"].clone()
}

#[test]
fn codex_mcp_recovers_through_cli_and_verifies_the_same_public_command() {
    let network_allowed = AtomicBool::new(false);
    let visible = AtomicBool::new(false);
    let private = AtomicBool::new(false);
    let created_at = Mutex::new(None);
    let jobs = jobs_path(1);
    let command = json!({"state": "exited", "exit_code": 17});
    let ([artifacts, archive], receipt_storage) =
        verified_wait::transfer(&verified_wait::receipt(command.clone()));

    loopback_with_auth(
        || true,
        |endpoint, path, count, body| {
            assert!(
                network_allowed.load(Ordering::Acquire),
                "unexpected request"
            );
            match path {
                DISPATCH => {
                    assert_eq!(count, 1, "repeated start sent another POST");
                    assert!(!private.load(Ordering::Acquire));
                    assert!(endpoint.journal.join(format!("{ID}.claim")).is_file());
                    assert_eq!(body["inputs"]["marker"], ID);
                    let request: Value =
                        serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                    assert_eq!(request["argv"], json!([COMMAND, APPROVED_ARG]));
                    assert_eq!(request["source_sha"], SOURCE_SHA);
                    assert_eq!(request["publication"], "public");
                    assert_eq!(request.as_object().unwrap().len(), 11);
                    assert!(!body.to_string().contains(TOKEN));
                    *created_at.lock().unwrap() =
                        Some(OffsetDateTime::now_utc().format(&Rfc3339).unwrap());
                    ApiReply::Drop
                }
                path if path.starts_with("/repos/example/checks/actions/workflows/33/runs?") => {
                    if visible.load(Ordering::Acquire) {
                        let mut observed = run("completed", Some("failure"));
                        observed["created_at"] = json!(*created_at.lock().unwrap());
                        ApiReply::json(json!({"total_count": 1, "workflow_runs": [observed]}))
                    } else {
                        ApiReply::json(json!({"total_count": 0, "workflow_runs": []}))
                    }
                }
                RUN => {
                    assert!(!private.load(Ordering::Acquire));
                    let mut observed = run("completed", Some("failure"));
                    observed["created_at"] = json!(*created_at.lock().unwrap());
                    ApiReply::json(observed)
                }
                "/repos/example/checks" if private.load(Ordering::Acquire) => {
                    let mut repository = crate::actions::public_run::tests::repo();
                    repository["visibility"] = json!("private");
                    repository["private"] = json!(true);
                    ApiReply::json(repository)
                }
                path if path == jobs => {
                    assert!(!private.load(Ordering::Acquire));
                    ApiReply::json(
                        json!({"total_count": 1, "jobs": [verified_wait::completed_job("failure", "failure", None)]}),
                    )
                }
                path if path == artifacts.path || path == archive.path => {
                    assert_eq!(count, 1, "the CLI must reuse the MCP wait receipt");
                    let reply = if path == artifacts.path {
                        &artifacts
                    } else {
                        &archive
                    };
                    ApiReply::Http(reply.status, reply.headers.clone(), reply.body.clone())
                }
                _ => metadata(path, true),
            }
        },
        |endpoint| {
            let handshake = mcp(
                endpoint,
                None,
                APPROVED_ARG,
                &[
                    APP_START,
                    INITIALIZE,
                    r#"{"jsonrpc":"2.0","id":null,"method":"notifications/initialized"}"#,
                    APP_START,
                    INITIALIZED,
                    r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
                    "malformed synthetic-prompt-marker",
                    r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"start"}}"#,
                    r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"start","arguments":{"argv":["synthetic-prompt-marker"]}}}"#,
                    r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"wait","name":"start"}}"#,
                    r#"{"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"start","arguments":[]}}"#,
                    r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":["start",{}]}"#,
                    APP_STATUS,
                    APP_WAIT,
                ],
            );
            assert_eq!(handshake.len(), 12);
            assert_eq!(handshake[0]["error"]["code"], -32002);
            assert_eq!(handshake[1]["result"]["protocolVersion"], "2025-11-25");
            assert_eq!(handshake[2]["error"]["code"], -32600);
            assert_eq!(handshake[3]["error"]["code"], -32002);
            let tools = handshake[4]["result"]["tools"].as_array().unwrap();
            assert_eq!(
                tools.iter().map(|tool| &tool["name"]).collect::<Vec<_>>(),
                [&json!("start"), &json!("status"), &json!("wait")]
            );
            assert!(
                tools
                    .iter()
                    .all(|tool| tool["inputSchema"]["additionalProperties"] == false)
            );
            assert_eq!(handshake[5]["error"]["code"], -32700);
            for rejected in &handshake[6..10] {
                assert_eq!(rejected["error"]["code"], -32602);
            }
            assert_eq!(
                tool_result(&handshake[10], json!(4), true)["error"]["code"],
                "submission_missing"
            );
            assert_eq!(
                tool_result(&handshake[11], json!("receipt"), true)["error"]["code"],
                "submission_missing"
            );
            assert!(!endpoint.journal.exists());

            network_allowed.store(true, Ordering::Release);
            private.store(true, Ordering::Release);
            let rejected = mcp(
                endpoint,
                None,
                APPROVED_ARG,
                &[INITIALIZE, INITIALIZED, APP_START],
            );
            assert_eq!(
                tool_result(&rejected[1], json!(3), true)["error"]["reason"],
                "repository_ineligible"
            );
            assert!(!endpoint.journal.exists());

            private.store(false, Ordering::Release);
            let started = mcp(
                endpoint,
                None,
                APPROVED_ARG,
                &[INITIALIZE, INITIALIZED, APP_START, APP_STATUS],
            );
            assert_eq!(
                tool_result(&started[1], json!(3), true)["error"]["code"],
                "submission_uncertain"
            );
            assert_eq!(
                tool_result(&started[2], json!(4), true)["error"]["reason"],
                "no_matching_run"
            );
            assert!(endpoint.journal.join(format!("{ID}.claim")).is_file());

            visible.store(true, Ordering::Release);
            let bound = json_record(&cli(endpoint, None, &["status", ID, "--json"], 0));
            assert_eq!(bound["outcome"], "bound");
            assert_eq!(bound["remote"]["run_id"], "421");
            let restarted = mcp(
                endpoint,
                None,
                APPROVED_ARG,
                &[INITIALIZE, INITIALIZED, APP_START, APP_STATUS],
            );
            assert_eq!(
                tool_result(&restarted[1], json!(3), false)["remote"],
                bound["remote"]
            );
            let status = tool_result(&restarted[2], json!(4), false);
            assert_eq!(status["provider"]["conclusion"], "failure");
            assert!(status["exit_code"].is_null());

            network_allowed.store(false, Ordering::Release);
            let changed = mcp(
                endpoint,
                None,
                "approved-command-replacement",
                &[INITIALIZE, INITIALIZED, APP_START, APP_STATUS, APP_WAIT],
            );
            for (reply, id) in changed[1..]
                .iter()
                .zip([json!(3), json!(4), json!("receipt")])
            {
                let conflict = tool_result(reply, id, true);
                assert_eq!(conflict["error"]["code"], "submission_conflict");
                assert!(conflict["remote"].is_null());
            }

            network_allowed.store(true, Ordering::Release);
            private.store(true, Ordering::Release);
            let denied = mcp(
                endpoint,
                None,
                APPROVED_ARG,
                &[INITIALIZE, INITIALIZED, APP_START, APP_STATUS, APP_WAIT],
            );
            for (reply, id) in denied[1..]
                .iter()
                .zip([json!(3), json!(4), json!("receipt")])
            {
                let refusal = tool_result(reply, id, true);
                assert_eq!(refusal["error"]["reason"], "repository_ineligible");
                assert!(refusal["remote"].is_null());
            }

            private.store(false, Ordering::Release);
            with_storage_endpoint(receipt_storage, |address| {
                let waited = mcp(
                    endpoint,
                    Some(address),
                    APPROVED_ARG,
                    &[INITIALIZE, INITIALIZED, APP_WAIT],
                );
                let verified = tool_result(&waited[1], json!("receipt"), true);
                assert_eq!(verified["collection"]["state"], "verified");
                assert_eq!(verified["command"], command);
                assert_eq!(verified["exit_code"], 17);
                assert_eq!(verified["remote"]["attempt"], 1);
            });
            let receipt = json_record(&cli(endpoint, None, &["wait", ID, "--json"], 17));
            assert_eq!(receipt["collection"]["state"], "verified");
            assert_eq!(receipt["command"], command);
        },
    );
}
