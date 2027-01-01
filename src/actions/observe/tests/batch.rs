use std::cell::Cell;
use std::time::Instant;

use super::*;
use crate::actions::batch::{Request, run_with_clock};
use crate::actions::public_run::tests::{Reply as ApiReply, ack, loopback as server, metadata};
use crate::output::Format;
use crate::wait::Clock;

const DISPATCH: &str = "/repos/example/checks/actions/workflows/33/dispatches";
const SECOND: &str = "22222222222222222222222222222222";
const THIRD: &str = "ffffffffffffffffffffffffffffffff";

struct Timer {
    start: Instant,
    elapsed: Cell<Duration>,
    interrupt_on_sleep: bool,
}

impl Clock for Timer {
    fn now(&self) -> Instant {
        self.start + self.elapsed.get()
    }

    fn sleep(&self, delay: Duration) {
        self.elapsed.set(self.elapsed.get() + delay);
    }

    fn interrupted(&self) -> bool {
        self.interrupt_on_sleep && !self.elapsed.get().is_zero()
    }
}

fn spec(id: &str) -> Value {
    json!({
        "request_id": id, "repo": REPO, "sha": SOURCE_SHA,
        "argv": [REDACT, "", "'雪' $(false)"]
    })
}

fn batch(endpoint: &Endpoint, tasks: &[Value], capacity: usize, code: u8) -> Value {
    let manifest = endpoint.setup_home.join("batch.json");
    fs::write(
        &manifest,
        json!({"schema_version":1, "tasks":tasks}).to_string(),
    )
    .unwrap();
    let request = Request {
        manifest,
        ceiling: capacity + 1,
        headroom: 1,
        timeout: Duration::from_secs(60),
        dry_run: false,
    };
    let clock = Timer {
        start: Instant::now(),
        elapsed: Cell::new(Duration::ZERO),
        interrupt_on_sleep: code == 130,
    };
    let mut out = Vec::new();
    let mut progress = Vec::new();
    let exit = endpoint
        .scope(|| run_with_clock(request, Format::Json, &mut out, &mut progress, &clock))
        .unwrap();
    let stdout = String::from_utf8(out).unwrap();
    assert_eq!(exit, code, "{stdout}");
    for text in [&stdout, &String::from_utf8(progress).unwrap()] {
        assert!(!text.contains(REDACT));
        assert!(!text.contains(TOKEN));
    }
    serde_json::from_str(&stdout).unwrap()
}

fn attempt(id: &str, number: u64, status: &str, conclusion: Option<&str>) -> ApiReply {
    ApiReply::json(run_at_dispatch(id, number, status, conclusion))
}

fn run_at_dispatch(id: &str, number: u64, status: &str, conclusion: Option<&str>) -> Value {
    let mut value = run(status, conclusion);
    value["id"] = json!(number);
    value["display_title"] = json!(format!("gh-offload {id}"));
    value["created_at"] = json!(
        time::OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap()
    );
    value
}

#[test]
fn fills_capacity_and_reuses_only_the_slot_with_terminal_evidence() {
    let second_done = AtomicBool::new(false);
    let posts = std::sync::atomic::AtomicUsize::new(0);
    server(
        |_, path, count, body| {
            let ids = [ID, SECOND, THIRD];
            match path {
                DISPATCH => {
                    assert_eq!(body["inputs"]["marker"], ids[count - 1]);
                    if count == 3 {
                        assert!(second_done.load(Ordering::Acquire));
                    }
                    posts.store(count, Ordering::Release);
                    ack(420 + count as u64)
                }
                RUN => {
                    assert!(posts.load(Ordering::Acquire) >= 2);
                    if count == 1 {
                        ApiReply::Http(404, String::new(), vec![])
                    } else if count <= 3 {
                        attempt(ID, 421, "queued", None)
                    } else {
                        assert_eq!(posts.load(Ordering::Acquire), 3);
                        attempt(ID, 421, "completed", Some("cancelled"))
                    }
                }
                p if p == RUN.replace("421", "422") => {
                    if count == 1 {
                        attempt(SECOND, 422, "in_progress", None)
                    } else {
                        second_done.store(true, Ordering::Release);
                        attempt(SECOND, 422, "completed", Some("cancelled"))
                    }
                }
                p if p == RUN.replace("421", "423") => {
                    attempt(THIRD, 423, "completed", Some("cancelled"))
                }
                p if p.contains("/jobs?") => ApiReply::json(json!({"total_count":0,"jobs":[]})),
                _ => metadata(path, true),
            }
        },
        |endpoint| {
            let report = batch(endpoint, &[spec(ID), spec(SECOND), spec(THIRD)], 2, 3);
            assert_eq!(report["counts"]["completed"], 3);
            assert!(report["tasks"][0]["exit_code"].is_null());
        },
    );
}

#[test]
fn interrupt_holds_queue_and_restart_counts_a_later_saved_request_first() {
    let terminal = AtomicBool::new(false);
    server(
        |_, path, count, body| match path {
            DISPATCH => {
                if count == 1 {
                    assert_eq!(body["inputs"]["marker"], ID);
                } else {
                    assert_eq!(count, 2);
                    assert!(terminal.load(Ordering::Acquire));
                    assert_eq!(body["inputs"]["marker"], SECOND);
                }
                ack(420 + count as u64)
            }
            RUN if count == 1 => attempt(ID, 421, "queued", None),
            RUN => {
                terminal.store(true, Ordering::Release);
                attempt(ID, 421, "completed", Some("cancelled"))
            }
            p if p == RUN.replace("421", "422") => {
                attempt(SECOND, 422, "completed", Some("success"))
            }
            p if p.contains("/jobs?") => ApiReply::json(json!({"total_count":0,"jobs":[]})),
            _ => metadata(path, true),
        },
        |endpoint| {
            let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 130);
            assert_eq!(report["counts"]["queued"], 1);
            assert_eq!(report["counts"]["pending"], 1);
            assert!(!endpoint.journal.join(format!("{SECOND}.claim")).exists());
            let mut changed = spec(ID);
            changed["argv"] = json!(["different"]);
            let conflict = batch(endpoint, &[spec(SECOND), changed], 1, 3);
            assert_eq!(conflict["tasks"][1]["error"]["code"], "submission_conflict");
            let resumed = batch(endpoint, &[spec(SECOND), spec(ID)], 1, 3);
            assert_eq!(resumed["counts"]["completed"], 2);
            assert!(resumed["tasks"][0]["exit_code"].is_null());
            assert_eq!(resumed["tasks"][0]["collection"]["state"], "failed");
        },
    );
}

#[test]
fn lost_reply_and_empty_recovery_never_send_a_second_request() {
    server(
        |_, path, count, _| match path {
            DISPATCH => {
                assert_eq!(count, 1);
                ApiReply::Drop
            }
            p if p.contains("/runs?") && count == 1 => {
                ApiReply::json(json!({"total_count":0,"workflow_runs":[]}))
            }
            p if p.contains("/runs?") => ApiReply::json(json!({
                "total_count": 1,
                "workflow_runs": [run_at_dispatch(ID, 421, "queued", None)]
            })),
            RUN => attempt(ID, 421, "completed", Some("cancelled")),
            p if p == jobs_path(1) => ApiReply::json(json!({"total_count":0,"jobs":[]})),
            _ => metadata(path, true),
        },
        |endpoint| {
            let mut bad = spec(SECOND);
            bad["argv"] = json!(["-bad"]);
            batch(endpoint, &[spec(ID), bad], 2, 2);
            assert!(!endpoint.journal.exists());
            let first = batch(endpoint, &[spec(ID), spec(SECOND)], 2, 3);
            assert_eq!(first["tasks"][0]["error"]["code"], "submission_uncertain");
            let again = batch(endpoint, &[spec(SECOND), spec(ID)], 2, 3);
            assert_eq!(again["tasks"][0]["state"], "pending");
            assert_eq!(again["tasks"][1]["error"]["reason"], "no_matching_run");
            let recovered = batch(endpoint, &[spec(ID)], 1, 3);
            assert_eq!(recovered["tasks"][0]["remote"]["run_id"], "421");
            assert_eq!(recovered["tasks"][0]["outcome"], "cancelled");
            assert!(!endpoint.journal.join(format!("{SECOND}.claim")).exists());
        },
    );
}

#[test]
fn repeated_batches_reuse_verified_receipts_including_nonzero_exits() {
    for code in [0, 17, 130] {
        let conclusion = if code == 0 { "success" } else { "failure" };
        let ([listing, download], storage) = verified_wait::transfer(&verified_wait::receipt(
            json!({"state":"exited","exit_code":code}),
        ));
        server(
            |_, path, count, body| match path {
                DISPATCH => {
                    assert_eq!(count, 1);
                    let wire: Value =
                        serde_json::from_str(body["inputs"]["request"].as_str().unwrap()).unwrap();
                    assert_eq!(wire["argv"], spec(ID)["argv"]);
                    ack(421)
                }
                RUN => attempt(ID, 421, "completed", Some(conclusion)),
                p if p == jobs_path(1) => ApiReply::json(json!({
                    "total_count":1,"jobs":[verified_wait::completed_job(conclusion,conclusion,None)]
                })),
                p if p == listing.path || p == download.path => {
                    assert_eq!(count, 1);
                    let reply = if p == listing.path {
                        &listing
                    } else {
                        &download
                    };
                    ApiReply::Http(reply.status, reply.headers.clone(), reply.body.clone())
                }
                _ => metadata(path, true),
            },
            |endpoint| {
                let check = || {
                    let report = batch(endpoint, &[spec(ID)], 1, u8::from(code != 0));
                    assert_eq!(report["tasks"][0]["exit_code"], code);
                    assert_eq!(report["tasks"][0]["collection"]["state"], "verified");
                };
                with_storage(storage, check);
                check();
            },
        );
    }
}

#[test]
fn throttled_read_stops_the_queue_without_retrying_or_releasing_the_slot() {
    server(
        |_, path, count, _| match path {
            DISPATCH => {
                assert_eq!(count, 1);
                ack(421)
            }
            RUN => {
                assert_eq!(count, 1);
                ApiReply::Http(429, "Retry-After: 30\r\n".into(), vec![])
            }
            _ => metadata(path, true),
        },
        |endpoint| {
            let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 3);
            assert_eq!(report["tasks"][0]["error"]["reason"], "rate_limited");
            assert_eq!(report["tasks"][1]["state"], "pending");
        },
    );
}

#[test]
fn exhausted_responses_stop_every_request_and_keep_verified_state() {
    let jobs = jobs_path(1);
    for (last, expected) in [
        ("/user", "refused"),
        (DISPATCH, "bound"),
        (RUN, "unresolved"),
        (jobs.as_str(), "completed"),
    ] {
        let exhausted = AtomicBool::new(false);
        server(
            |_, path, count, _| {
                assert!(
                    !exhausted.load(Ordering::Acquire),
                    "extra request to {path}"
                );
                let mut reply = match path {
                    DISPATCH => {
                        assert_eq!(count, 1);
                        ack(421)
                    }
                    RUN if last == RUN => ApiReply::Http(404, String::new(), vec![]),
                    RUN => attempt(ID, 421, "completed", Some("cancelled")),
                    p if p == jobs => ApiReply::json(json!({"total_count":0,"jobs":[]})),
                    _ => metadata(path, true),
                };
                if path == last {
                    let ApiReply::Http(_, headers, _) = &mut reply else {
                        unreachable!()
                    };
                    headers
                        .push_str("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1988150000\r\n");
                    exhausted.store(true, Ordering::Release);
                }
                reply
            },
            |endpoint| {
                let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 3);
                assert_eq!(report["stop_reason"], "rate_limited");
                assert_eq!(report["tasks"][0]["state"], expected, "{last}");
                assert_eq!(report["tasks"][1]["state"], "pending");
            },
        );
    }
}

#[test]
fn visibility_grace_ends_after_the_first_batch_timeline() {
    server(
        |_, path, count, _| match path {
            DISPATCH => {
                assert_eq!(count, 1);
                ack(421)
            }
            RUN if count == 1 => attempt(ID, 421, "queued", None),
            RUN => {
                assert_eq!(count, 2);
                ApiReply::Http(404, String::new(), vec![])
            }
            p if p == jobs_path(1) => ApiReply::json(json!({"total_count":0,"jobs":[]})),
            _ => metadata(path, true),
        },
        |endpoint| {
            let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 3);
            assert_eq!(
                report["tasks"][0]["error"]["reason"],
                "missing_or_inaccessible"
            );
            assert_eq!(report["tasks"][1]["state"], "pending");
        },
    );
}

#[test]
fn quota_exhaustion_takes_precedence_over_a_preflight_http_error() {
    for (status, suffix) in [
        (301, "/repos/example/checks"),
        (401, "/user"),
        (403, "/user"),
        (404, "/user"),
        (409, "/git/ref/heads/main"),
        (422, "/commits/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
        (500, "/user"),
    ] {
        let exhausted = AtomicBool::new(false);
        server(
            |_, path, _, _| {
                assert!(
                    !exhausted.load(Ordering::Acquire),
                    "unexpected request: {path}"
                );
                if path.ends_with(suffix) {
                    exhausted.store(true, Ordering::Release);
                    ApiReply::Http(status, "X-RateLimit-Remaining: 0\r\n".into(), vec![])
                } else {
                    metadata(path, true)
                }
            },
            |endpoint| {
                let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 3);
                assert!(exhausted.load(Ordering::Acquire));
                assert_eq!(report["stop_reason"], "rate_limited");
                assert_eq!(report["tasks"][1]["state"], "pending");
            },
        );
    }
}

#[test]
fn retry_after_on_a_receipt_request_holds_new_jobs() {
    for (fail_listing, status) in [(true, 503), (false, 503), (false, 302)] {
        let ([listing, download], _) = verified_wait::transfer(&verified_wait::receipt(
            json!({"state":"exited","exit_code":0}),
        ));
        let stopped = AtomicBool::new(false);
        server(
            |_, path, count, _| {
                assert!(
                    !stopped.load(Ordering::Acquire),
                    "unexpected request: {path}"
                );
                match path {
                    DISPATCH => {
                        assert_eq!(count, 1);
                        ack(421)
                    }
                    RUN => attempt(ID, 421, "completed", Some("success")),
                    p if p == jobs_path(1) => ApiReply::json(json!({
                        "total_count":1,"jobs":[verified_wait::completed_job("success","success",None)]
                    })),
                    p if p == listing.path && !fail_listing => ApiReply::Http(
                        listing.status,
                        listing.headers.clone(),
                        listing.body.clone(),
                    ),
                    p if p == listing.path || p == download.path => {
                        stopped.store(true, Ordering::Release);
                        let mut headers = "Retry-After: 60\r\n".to_string();
                        if status == 302 {
                            headers.push_str(&download.headers);
                        }
                        ApiReply::Http(status, headers, vec![])
                    }
                    _ => metadata(path, true),
                }
            },
            |endpoint| {
                let report = batch(endpoint, &[spec(ID), spec(SECOND)], 1, 3);
                assert!(stopped.load(Ordering::Acquire));
                assert_eq!(report["stop_reason"], "rate_limited");
                assert_eq!(report["tasks"][1]["state"], "pending");
                let reason = &report["tasks"][0]["collection"]["reason"];
                assert_eq!(reason["code"], "rate_limited");
                assert_eq!(reason["retry_after_seconds"], 60);
            },
        );
    }
}
