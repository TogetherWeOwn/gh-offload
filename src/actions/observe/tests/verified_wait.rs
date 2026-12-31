use std::io::Cursor;

use sha2::{Digest, Sha256};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use super::*;

const LIST: &str = "/repos/example/checks/actions/runs/421/artifacts?per_page=20&page=1";
const ZIP: &str = "/repos/example/checks/actions/artifacts/731/zip";
const STORAGE_PATH: &str = "/fixture/archive.zip?sig=synthetic-location";
const NAME: &str = "gh-offload-result-v1-421-1";

fn completed(conclusion: &str) -> Vec<Reply> {
    completed_with_outputs(conclusion, conclusion, None)
}

pub(super) fn completed_with_outputs(
    conclusion: &str,
    command: &str,
    outputs: Option<(&str, &str, &str)>,
) -> Vec<Reply> {
    let mut job = job(601, "completed", Some(conclusion));
    job["name"] = json!("public-check");
    job["steps"][1]["name"] = json!("Set up job");
    job["steps"].as_array_mut().unwrap().extend([
        json!({
            "number": 3, "status": "completed", "conclusion": "success",
            "name": "Upload the public result receipt"
        }),
        json!({
            "number": 7, "status": "completed", "conclusion": "success", "name": "Complete job"
        }),
    ]);
    job["steps"][0]["conclusion"] = json!(command);
    if let Some((receipt, upload, report)) = outputs {
        let steps = job["steps"].as_array_mut().unwrap();
        steps[2]["conclusion"] = json!(receipt);
        steps.extend([
            json!({
                "number": 4, "status": "completed", "conclusion": upload,
                "name": "Upload the selected public outputs"
            }),
            json!({
                "number": 5, "status": "completed", "conclusion": report,
                "name": "Report public output collection failure"
            }),
        ]);
    }
    vec![
        Reply::json(RUN, run("completed", Some(conclusion))),
        Reply::json(jobs_path(1), json!({"total_count": 1, "jobs": [job]})),
    ]
}

#[test]
fn verified_wait_keeps_command_exit_when_public_output_collection_fails() {
    let outputs = PublicOutputs::new(vec!["report.xml".into()]).unwrap();
    for (selected, code, job, upload, report, outcome) in [
        (false, 0, "success", "skipped", "skipped", Value::Null),
        (
            true,
            17,
            "failure",
            "success",
            "skipped",
            json!({"state": "uploaded"}),
        ),
        (
            true,
            0,
            "failure",
            "skipped",
            "failure",
            json!({"state": "failed", "reason": "staging_failed"}),
        ),
        (
            true,
            0,
            "failure",
            "failure",
            "skipped",
            json!({"state": "failed", "reason": "upload_failed"}),
        ),
        (
            true,
            0,
            "success",
            "skipped",
            "skipped",
            json!({"state": "failed", "reason": "upload_skipped"}),
        ),
    ] {
        let command = if code == 0 { "success" } else { "failure" };
        let timeline = || completed_with_outputs(job, command, Some(("success", upload, report)));
        let (api, storage) = transfer(&receipt(json!({"state": "exited", "exit_code": code})));
        let mut replies = timeline();
        replies.extend(api);
        replies.extend(timeline());
        with_api_claim(
            true,
            replies,
            Some(TOKEN),
            selected.then_some(&outputs),
            |_| {
                with_storage(storage, || {
                    let result = invoke_wait("--json", code);
                    assert_eq!(result["provider"]["conclusion"], job);
                    assert_eq!(result["exit_code"], code);
                    assert_eq!(result["collection"]["state"], "verified");
                    assert_eq!(result["public_output_collection"], outcome);
                    if !selected {
                        assert!(result.get("public_output_collection").is_none());
                    }
                });
                let result = invoke_wait("--json", code);
                assert_eq!(result["collection"]["state"], "verified");
                assert_eq!(result["public_output_collection"], outcome);
            },
        );
    }
}

#[test]
fn public_output_upload_does_not_replace_a_missing_receipt() {
    let outputs = PublicOutputs::new(vec!["report.xml".into()]).unwrap();
    for receipt_upload in ["skipped", "failure"] {
        let replies = completed_with_outputs(
            "failure",
            "failure",
            Some((receipt_upload, "success", "skipped")),
        );
        with_api_claim(true, replies, Some(TOKEN), Some(&outputs), |_| {
            let result = invoke_wait("--json", 3);
            assert!(result["exit_code"].is_null());
            assert_eq!(result["collection"]["reason"]["code"], "ineligible_job");
            assert_eq!(result["public_output_collection"]["state"], "uploaded");
        });
    }
}

fn receipt(outcome: Value) -> Value {
    json!({
        "schema_version": 1,
        "request_id": format!("req_{ID}"),
        "repository_id": "11",
        "actor_id": "22",
        "run_id": "421",
        "attempt": 1,
        "job": "public-check",
        "workflow_sha": SHA,
        "source_sha": SOURCE_SHA,
        "outcome": outcome
    })
}

pub(super) fn transfer(receipt: &Value) -> ([Reply; 2], Reply) {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file("result.json", SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(&mut zip, receipt).unwrap();
    let zip = zip.finish().unwrap().into_inner();
    let digest: String = Sha256::digest(&zip)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let listing = Reply::json(
        LIST,
        json!({
            "total_count": 1,
            "artifacts": [{
                "id": 731,
                "name": NAME,
                "expired": false,
                "expires_at": "2049-01-01T00:00:00Z",
                "size_in_bytes": zip.len(),
                "digest": format!("sha256:{digest}"),
                "workflow_run": {
                    "id": 421, "repository_id": 11, "head_repository_id": 11, "head_sha": SHA
                }
            }]
        }),
    );
    let redirect = Reply::new(
        ZIP,
        302,
        &format!(
            "Location: https://{}{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        REDACT,
    );
    ([listing, redirect], Reply::new(STORAGE_PATH, 200, "", zip))
}

fn with_storage(reply: Reply, test: impl FnOnce()) {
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
                reply,
                fixture::STORAGE_HOST,
                None,
            );
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            fixture::storage_scope(address, test);
        }));
        done.store(true, Ordering::Release);
        let _ = TcpStream::connect(address);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    });
}

fn invoke_wait(format: &str, code: u8) -> Value {
    let stdout = invoke(&["wait", ID, "--timeout=15", format], code);
    assert!(!stdout.contains("synthetic-location"));
    assert!(!stdout.contains(fixture::STORAGE_HOST));
    let mut events = stdout.lines();
    let first: Value = serde_json::from_str(events.next().unwrap()).unwrap();
    if format == "--jsonl" {
        assert_eq!(first["event"], "progress");
        assert_eq!(first["sequence"], 1);
        assert!(first["exit_code"].is_null());
        assert!(first.get("command").is_none());
        let final_event: Value = serde_json::from_str(events.next().unwrap()).unwrap();
        assert_eq!(final_event["event"], "result");
        assert_eq!(final_event["sequence"], 2);
        assert!(events.next().is_none());
        final_event
    } else {
        assert!(events.next().is_none());
        first
    }
}

#[test]
fn verified_wait_returns_numeric_child_exits_and_reuses_the_receipt() {
    for code in [0, 17, 2, 3, 4, 78, 124, 130, 255] {
        let conclusion = if code == 0 { "success" } else { "failure" };
        let command = json!({"state": "exited", "exit_code": code});
        let (api, storage) = transfer(&receipt(command.clone()));
        let mut replies = completed(conclusion);
        replies.extend(api);
        replies.extend(completed(conclusion));
        replies.extend(completed(conclusion));
        replies.extend(completed(conclusion));
        with_api(true, replies, Some(TOKEN), |endpoint| {
            let before = journal_files(endpoint);
            with_storage(storage, || {
                let result = invoke_wait("--jsonl", code);
                assert_eq!(result["provider"]["conclusion"], conclusion);
                assert_eq!(result["provider"]["jobs"][0]["id"], "601");
                assert_eq!(result["outcome"], "command_exited");
                assert_eq!(result["exit_code"], code);
                assert_eq!(result["command"], command);
                assert_eq!(result["collection"], json!({"state": "verified"}));
            });
            let result = invoke_wait("--json", code);
            assert_eq!(result["command"], command);

            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let args = ["wait", ID, "--timeout=15"].map(Into::into);
            assert_eq!(
                crate::run_with_progress(args, &mut stdout, &mut stderr).unwrap(),
                code
            );
            let stdout = String::from_utf8(stdout).unwrap();
            assert!(stdout.contains(&format!("conclusion {conclusion}")));
            assert!(stdout.contains(&format!("Command exited with code {code}.")));
            assert!(stdout.contains("Verified the public result receipt."));
            for text in [stdout, String::from_utf8(stderr).unwrap()] {
                for marker in [REDACT, TOKEN, STORAGE_PATH] {
                    assert!(!text.contains(marker));
                }
            }

            for mode in ["--offline", "--refresh"] {
                let report = record(&status(&[mode, "--json"], 0));
                assert_eq!(report["outcome"], "bound");
                assert!(report.get("collection").is_none());
                assert!(report.get("command").is_none());
            }

            let result_path = endpoint.journal.join(format!("{ID}.result"));
            let metadata = fs::symlink_metadata(&result_path).unwrap();
            assert!(metadata.len() < 4096);
            assert_eq!(metadata.permissions().mode() & 0o077, 0);
            let mut after = journal_files(endpoint);
            let result_bytes = after.remove(result_path.file_name().unwrap()).unwrap();
            assert_eq!(after, before);
            let data = String::from_utf8(result_bytes).unwrap();
            for marker in [REDACT, TOKEN, STORAGE_PATH] {
                assert!(!data.contains(marker));
            }
        });
    }
}

#[test]
fn verified_wait_distinguishes_start_failure_and_signal_from_numeric_exits() {
    for (state, outcome, code) in [
        ("start_failed", "infrastructure_failure", 4),
        ("signaled", "command_signaled", 3),
    ] {
        let command = json!({"state": state});
        let (api, storage) = transfer(&receipt(command.clone()));
        let mut replies = completed("failure");
        replies.extend(api);
        with_api(true, replies, Some(TOKEN), |_| {
            with_storage(storage, || {
                let result = invoke_wait("--json", code);
                assert_eq!(result["provider"]["conclusion"], "failure");
                assert_eq!(result["outcome"], outcome);
                assert!(result["exit_code"].is_null());
                assert_eq!(result["command"], command);
                assert_eq!(result["collection"]["state"], "verified");
            });
        });
    }
}

#[test]
fn verified_wait_refuses_receipt_identity_even_when_archive_digest_matches() {
    for (field, wrong_value) in [
        ("request_id", json!("req_00000000000000000000000000000000")),
        ("repository_id", json!("12")),
        ("actor_id", json!("23")),
        ("run_id", json!("422")),
        ("attempt", json!(2)),
        ("job", json!(REDACT)),
        ("workflow_sha", json!(SOURCE_SHA)),
        ("source_sha", json!(SHA)),
    ] {
        let mut raw = receipt(json!({"state": "exited", "exit_code": 17}));
        raw[field] = wrong_value;
        let (api, storage) = transfer(&raw);
        let mut replies = completed("failure");
        replies.extend(api);
        loopback(true, replies, |_| {
            with_storage(storage, || {
                assert_unknown(&invoke_wait("--json", 3), "invalid_receipt");
            });
        });
    }
    let raw = receipt(json!({"state": "exited", "exit_code": 17}));
    let (api, storage) = transfer(&raw);
    let mut replies = completed("success");
    replies.extend(api);
    loopback(true, replies, |_| {
        with_storage(storage, || {
            assert_unknown(&invoke_wait("--json", 3), "contradictory_receipt");
        });
    });
}

fn assert_unknown(value: &Value, reason: &str) {
    assert_eq!(value["outcome"], "unknown");
    assert!(value["exit_code"].is_null());
    assert!(value.get("command").is_none());
    assert_eq!(value["collection"]["state"], "failed");
    assert_eq!(value["collection"]["reason"]["code"], reason);
}

#[test]
fn verified_wait_requires_a_successful_upload_and_one_expected_job() {
    for (path, value) in [
        ("/name", json!(REDACT)),
        ("/steps/2/conclusion", json!("failure")),
        ("/steps/2/status", json!("in_progress")),
        ("/steps/2/name", json!(REDACT)),
        ("/steps/3/conclusion", json!("failure")),
        ("/conclusion", json!("failure")),
    ] {
        let mut replies = completed("success");
        let mut raw: Value = serde_json::from_slice(&replies[1].body).unwrap();
        *raw["jobs"][0].pointer_mut(path).unwrap() = value;
        replies[1] = Reply::json(jobs_path(1), raw);
        loopback(true, replies, |_| {
            assert_unknown(&invoke_wait("--json", 3), "ineligible_job");
        });
    }
    let mut replies = completed("success");
    let mut raw: Value = serde_json::from_slice(&replies[1].body).unwrap();
    let mut duplicate = raw["jobs"][0].clone();
    duplicate["id"] = json!(602);
    raw["jobs"].as_array_mut().unwrap().push(duplicate);
    raw["total_count"] = json!(2);
    replies[1] = Reply::json(jobs_path(1), raw);
    loopback(true, replies, |_| {
        assert_unknown(&invoke_wait("--json", 3), "ineligible_job");
    });
}

#[test]
fn verified_wait_separates_provider_termination_and_failed_collection() {
    for (conclusion, code) in [("cancelled", 130), ("timed_out", 124)] {
        loopback(true, completed(conclusion), |_| {
            let result = invoke_wait("--json", code);
            assert_eq!(result["outcome"], conclusion);
            assert!(result["exit_code"].is_null());
            assert!(result.get("collection").is_none());
        });
    }
    for (status, headers, reason) in [
        (429, "Retry-After: 31\r\n", "rate_limited"),
        (404, "", "missing_artifact"),
    ] {
        let mut replies = completed("success");
        replies.push(Reply::new(LIST, status, headers, REDACT));
        loopback(true, replies, |_| {
            let result = invoke_wait("--json", 3);
            assert_unknown(&result, reason);
            if status == 429 {
                assert_eq!(result["collection"]["reason"]["retry_after_seconds"], 31);
            }
        });
    }
    with_api(true, completed("success"), None, |_| {
        assert_unknown(&invoke_wait("--json", 3), "authentication_required");
    });
}

#[test]
fn verified_wait_applies_deadline_to_storage_download() {
    let (api, mut storage) = transfer(&receipt(json!({"state": "exited", "exit_code": 0})));
    storage.stall = true;
    let mut replies = completed("success");
    replies.extend(api);
    loopback(true, replies, |_| {
        with_storage(storage, || {
            let stdout = invoke(&["wait", ID, "--timeout=1", "--json"], 3);
            let result: Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(result["error"]["reason"], "wait_timed_out");
            assert!(result["exit_code"].is_null());
            assert!(result.get("collection").is_none());
        });
    });
}

#[test]
fn verified_wait_revalidates_saved_result_even_with_a_matching_terminal_workflow() {
    let (api, storage) = transfer(&receipt(json!({"state": "exited", "exit_code": 0})));
    let mut replies = completed("success");
    replies.extend(api);
    replies.extend(completed("success"));
    with_api(true, replies, Some(TOKEN), |endpoint| {
        with_storage(storage, || {
            assert_eq!(invoke_wait("--json", 0)["collection"]["state"], "verified");
        });
        let file = endpoint.journal.join(format!("{ID}.result"));
        let mut stored: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        stored["key"]["job_id"] = json!("602");
        let changed = serde_json::to_vec(&stored).unwrap();
        fs::write(&file, &changed).unwrap();
        assert_unknown(&invoke_wait("--json", 3), "evidence_conflict");
        assert_eq!(fs::read(&file).unwrap(), changed);
    });
}
