use std::io;
use std::process::{Command, exit};
use std::sync::Mutex;

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use super::*;
use crate::actions::public_run::tests::{Reply as ApiReply, ack, loopback_with_auth, metadata};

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

fn cli(endpoint: &Endpoint, storage: Option<SocketAddr>, args: &[&str], code: i32) -> String {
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
    let output = child.output().unwrap();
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
