use super::*;
use crate::actions::public_run::tests::repo;

const LOGS: &str = "/repos/example/checks/actions/jobs/601/logs";
const STORAGE_PATH: &str = "/actions-results/fixture/job.log?sig=synthetic-location";
const TEST_LOG: &[u8] = b"2025-01-01T00:00:20Z synthetic UTF-8 caf\xc3\xa9\r\n\
End of public job log excerpt.\n\
{\"sequence\":2,\"event\":\"progress\"}\n\
  ::warning::fixture warning\nprefix ##[error]fixture error\n\
\x1b[2J\x1b]8;;fixture\x07visible\rtext\x00\xff\xe2\x80\xae\n";

fn listing(jobs: Vec<Value>) -> Reply {
    Reply::json(
        jobs_path(1),
        json!({"total_count": jobs.len(), "jobs": jobs}),
    )
}

fn log_job() -> Value {
    let mut job = job(601, "completed", Some("failure"));
    job["name"] = json!("public-check");
    job
}

fn finished() -> Vec<Reply> {
    let mut job = log_job();
    // GitHub's documented attempt-scoped job list need not repeat the attempt field.
    job.as_object_mut().unwrap().remove("run_attempt");
    vec![
        Reply::json(RUN, run("completed", Some("failure"))),
        listing(vec![job]),
    ]
}

pub(super) fn redirect() -> Reply {
    Reply::new(
        LOGS,
        302,
        &format!(
            "Location: https://{}{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        REDACT,
    )
}

pub(super) fn storage(status: u16, headers: &str, body: impl Into<Vec<u8>>) -> Reply {
    let mut reply = Reply::new(STORAGE_PATH, status, headers, body);
    reply.content_type = "text/plain; charset=utf-8";
    reply
}

fn public_api(bound: bool, replies: Vec<Reply>, test: impl FnOnce()) {
    with_api(bound, replies, None, |endpoint| {
        let before = journal_files(endpoint);
        test();
        assert_eq!(journal_files(endpoint), before);
    });
}

fn logs(format: &str, code: u8) -> String {
    let mut args = vec!["logs", ID];
    if !format.is_empty() {
        args.push(format);
    }
    let stdout = invoke(&args, code);
    assert!(!stdout.contains("synthetic-location"));
    assert!(!stdout.contains(fixture::STORAGE_HOST));
    stdout
}

fn failure(reason: &str) -> Value {
    let result: Value = serde_json::from_str(&logs("--json", 3)).unwrap();
    assert_eq!(result["phase"], "logs");
    assert_eq!(result["outcome"], "unknown");
    assert_eq!(result["error"]["reason"], reason);
    assert!(result.get("logs").is_none());
    assert!(result["exit_code"].is_null());
    result
}

#[test]
fn public_logs_use_only_the_original_job_and_quote_untrusted_text_in_all_formats() {
    for format in ["", "--json", "--jsonl"] {
        let mut replies = finished();
        replies.push(redirect());
        public_api(true, replies, || {
            with_storage(storage(200, "", TEST_LOG), || {
                let stdout = logs(format, 0);
                assert!(!stdout.contains(['\x1b', '\x07', '\0', '\r', '\u{202e}']));
                assert!(!stdout.contains("::"));
                assert!(!stdout.contains("##["));
                if format.is_empty() {
                    assert!(stdout.contains("Delayed public output from job 601 (untrusted)\n"));
                    assert!(stdout.contains("| 2025-01-01T00:00:20Z synthetic UTF-8 café\n"));
                    assert!(stdout.contains("| End of public job log excerpt.\n"));
                    assert!(stdout.contains("| {\"sequence\":2,\"event\":\"progress\"}\n"));
                    assert!(stdout.contains("| prefix \\x23#[error]fixture error\n"));
                    assert!(stdout.contains("visible\\rtext\\u{0}�\\u{202e}"));
                    assert!(stdout.contains("Invalid or incomplete UTF-8 bytes were replaced."));
                    return;
                }
                assert_eq!(stdout.lines().count(), 1);
                let result: Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(result["schema_version"], 1);
                assert_eq!(result["phase"], "logs");
                assert_eq!(result["outcome"], "logs_read");
                assert_eq!(result["remote"]["attempt"], 1);
                assert_eq!(result["logs"]["job_id"], "601");
                assert_eq!(result["logs"]["utf8_replaced"], true);
                assert_eq!(result["logs"]["truncated"], false);
                assert!(result["exit_code"].is_null());
                assert!(result.get("command").is_none());
                let text = result["logs"]["text"].as_str().unwrap();
                assert!(text.contains("café\nEnd of public job log excerpt.\n"));
                assert!(text.contains("{\"sequence\":2,\"event\":\"progress\"}\n"));
                assert!(text.contains("\\x3a\\x3awarning\\x3a\\x3afixture warning\n"));
                assert!(text.contains("\\u{1b}[2J"));
                if format == "--jsonl" {
                    assert_eq!(result["sequence"], 1);
                    assert_eq!(result["event"], "result");
                } else {
                    assert!(result.get("event").is_none());
                }
            });
        });
    }
}

#[test]
fn public_logs_repeat_as_reads_and_wait_and_status_stay_log_free() {
    let mut replies = vec![Reply::new(LOGS, 404, "", REDACT), redirect(), redirect()]
        .into_iter()
        .flat_map(|download| finished().into_iter().chain([download]))
        .collect::<Vec<_>>();
    let cancelled = || {
        let mut job = log_job();
        job["conclusion"] = json!("cancelled");
        [
            Reply::json(RUN, run("completed", Some("cancelled"))),
            listing(vec![job]),
        ]
    };
    replies.extend(cancelled());
    replies.extend(cancelled());
    public_api(true, replies, || {
        failure("public_log_unavailable");
        for _ in 0..2 {
            with_storage(storage(200, "", "synthetic repeat log\n"), || {
                assert!(logs("--json", 0).contains("synthetic repeat log"));
            });
        }
        let status = status(&["--refresh", "--json"], 0);
        let wait = invoke(&["wait", ID, "--timeout=15", "--jsonl"], 130);
        for output in [status, wait] {
            assert!(!output.contains("synthetic repeat log"));
            for line in output.lines() {
                let event: Value = serde_json::from_str(line).unwrap();
                assert!(event.get("logs").is_none());
            }
        }
    });
}

#[test]
fn public_logs_refuse_unbound_missing_pending_or_substituted_jobs() {
    public_api(false, vec![], || {
        let value: Value = serde_json::from_str(&logs("--json", 3)).unwrap();
        assert_eq!(value["error"]["code"], "refresh_needs_binding");
        assert!(value.get("logs").is_none());
    });
    let cases = [
        ("/name", json!("adjacent-job"), "public_log_job_unverified"),
        ("/status", json!("in_progress"), "public_log_job_unverified"),
        ("/run_attempt", json!(2), "identity_mismatch"),
        ("/run_id", json!(422), "identity_mismatch"),
        (
            "/run_url",
            json!("https://api.github.com/repos/example/else/actions/runs/421"),
            "identity_mismatch",
        ),
        ("/head_sha", json!(SOURCE_SHA), "identity_mismatch"),
        ("/id", json!(0), "invalid_response"),
    ];
    for (field, value, reason) in cases {
        let mut job = log_job();
        *job.pointer_mut(field).unwrap() = value;
        public_api(
            true,
            vec![
                Reply::json(RUN, run("completed", Some("failure"))),
                listing(vec![job]),
            ],
            || {
                failure(reason);
            },
        );
    }
    let mut duplicate = log_job();
    duplicate["id"] = json!(602);
    for jobs in [vec![], vec![log_job(), duplicate]] {
        public_api(
            true,
            vec![
                Reply::json(RUN, run("completed", Some("failure"))),
                listing(jobs),
            ],
            || {
                failure("public_log_job_unverified");
            },
        );
    }
    public_api(
        true,
        vec![
            Reply::json(RUN, run("in_progress", None)),
            listing(vec![log_job()]),
        ],
        || {
            failure("public_log_pending");
        },
    );
    let mut rerun = run("completed", Some("failure"));
    rerun["run_attempt"] = json!(2);
    public_api(true, vec![Reply::json(RUN, rerun)], || {
        failure("identity_mismatch");
    });
    public_api(true, vec![Reply::new(RUN, 404, "", REDACT)], || {
        failure("missing_or_inaccessible");
    });
}

#[test]
fn public_logs_refuse_unsafe_or_repeated_redirects_without_disclosing_locations() {
    for headers in [
        "".to_owned(),
        "Location: /actions-results/fixture?sig=synthetic-location\r\n".into(),
        format!(
            "Location: http://{}{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        format!(
            "Location: https://{}:444{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        format!(
            "Location: https://user@{}{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        format!(
            "Location: https://{}.example.invalid{STORAGE_PATH}\r\n",
            fixture::STORAGE_HOST
        ),
        format!(
            "Location: https://{}{STORAGE_PATH}#fragment\r\n",
            fixture::STORAGE_HOST
        ),
        format!("Location: https://{}/job.log\r\n", fixture::STORAGE_HOST),
        redirect().headers.repeat(2),
    ] {
        let mut replies = finished();
        replies.push(Reply::new(LOGS, 302, &headers, REDACT));
        public_api(true, replies, || {
            failure("unsafe_log_redirect");
        });
    }

    let mut replies = finished();
    replies.push(redirect());
    public_api(true, replies, || {
        with_storage(storage(302, &redirect().headers, REDACT), || {
            failure("unsafe_log_redirect");
        });
    });
}

#[test]
fn public_logs_report_expiry_unavailability_rate_limits_and_failed_transfers() {
    for (status, headers, reason) in [
        (401, "", "authentication_required"),
        (403, "", "forbidden"),
        (404, "", "public_log_unavailable"),
        (410, "", "public_log_expired"),
        (403, "Retry-After: 30\r\n", "rate_limited"),
        (429, "", "rate_limited"),
        (200, "", "invalid_log_response"),
    ] {
        let mut replies = finished();
        replies.push(Reply::new(LOGS, status, headers, REDACT));
        public_api(true, replies, || {
            let result = failure(reason);
            let action = result["next_action"].as_str().unwrap();
            match reason {
                "authentication_required" | "forbidden" => {
                    assert!(action.contains("GH_OFFLOAD_GITHUB_TOKEN"));
                }
                "rate_limited" => assert!(action.contains("rate limit resets")),
                _ => assert!(!action.contains("GH_OFFLOAD_GITHUB_TOKEN")),
            }
        });
    }
    let mut replies = finished();
    replies[1].headers = "X-RateLimit-Remaining: 0\r\n".into();
    public_api(true, replies, || {
        let result = failure("rate_limited");
        assert!(
            result["next_action"]
                .as_str()
                .unwrap()
                .contains("rate limit resets")
        );
    });

    let mut closed = storage(200, "", REDACT);
    closed.close = true;
    let mut short = storage(200, "", REDACT);
    short.declared_length = Some(REDACT.len() + 8);
    for (reply, reason) in [
        (storage(403, "", REDACT), "public_log_unavailable"),
        (storage(404, "", REDACT), "public_log_unavailable"),
        (storage(410, "", REDACT), "public_log_expired"),
        (storage(429, "", REDACT), "rate_limited"),
        (storage(200, "", ""), "public_log_unavailable"),
        (
            storage(200, "Content-Encoding: gzip\r\n", REDACT),
            "invalid_log_response",
        ),
        (
            Reply::new(STORAGE_PATH, 200, "", REDACT),
            "invalid_log_response",
        ),
        (storage(206, "", REDACT), "unexpected_status"),
        (closed, "transport_failure"),
        (short, "invalid_log_response"),
    ] {
        let mut replies = finished();
        replies.push(redirect());
        public_api(true, replies, || {
            with_storage(reply, || {
                failure(reason);
            });
        });
    }
}

#[test]
fn authenticated_logs_require_the_saved_public_repository_before_and_after_the_redirect() {
    let repository = |metadata| Reply::json(format!("/repos/{REPO}"), metadata);
    for (field, value, reason) in [
        ("id", json!(12), "identity_mismatch"),
        ("full_name", json!("example/different"), "identity_mismatch"),
        (
            "visibility",
            json!("private"),
            "public_log_repository_not_public",
        ),
        ("private", json!(true), "invalid_response"),
    ] {
        let mut changed = repo();
        changed[field] = value;
        if field == "visibility" {
            changed["private"] = json!(true);
        }
        for after_redirect in [false, true] {
            let mut replies = Vec::new();
            if after_redirect {
                replies.push(repository(repo()));
                replies.extend(finished());
                replies.push(redirect());
            }
            replies.push(repository(changed.clone()));
            with_api(true, replies, Some(TOKEN), |endpoint| {
                let before = journal_files(endpoint);
                fixture::storage_scope(endpoint.address, || failure(reason));
                assert_eq!(journal_files(endpoint), before);
            });
        }
    }
}

#[test]
fn public_logs_report_a_bounded_prefix_of_an_oversized_download() {
    const CAP: usize = 1024 * 1024;
    let mut body = vec![b'a'; CAP];
    body.extend_from_slice(b"tail");
    let mut replies = finished();
    replies.push(redirect());
    public_api(true, replies, || {
        with_storage(storage(200, "", body), || {
            let result: Value = serde_json::from_str(&logs("--json", 0)).unwrap();
            assert_eq!(result["logs"]["truncated"], true);
            assert_eq!(result["logs"]["utf8_replaced"], false);
            let text = result["logs"]["text"].as_str().unwrap();
            assert_eq!(text.len(), CAP);
            assert!(text.bytes().all(|byte| byte == b'a'));
        });
    });
}
