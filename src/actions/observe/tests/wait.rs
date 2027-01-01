use std::cell::Cell;
use std::io;
use std::process::Command;
use std::sync::mpsc;
use std::time::Instant;

use super::*;
use crate::output::Format;
use crate::wait::{Clock, run_with_clock};

struct FakeClock {
    start: Instant,
    elapsed: Cell<Duration>,
    interrupt_after: Option<Duration>,
}

impl FakeClock {
    fn new(interrupt_after: Option<Duration>) -> Self {
        Self {
            start: Instant::now(),
            elapsed: Cell::new(Duration::ZERO),
            interrupt_after,
        }
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Instant {
        self.start + self.elapsed.get()
    }

    fn interrupted(&self) -> bool {
        self.interrupt_after
            .is_some_and(|after| self.elapsed.get() >= after)
    }

    fn sleep(&self, delay: Duration) {
        self.elapsed.set(self.elapsed.get() + delay);
    }
}

fn replies(state: &str, conclusion: Option<&str>, jobs: Vec<Value>) -> [Reply; 2] {
    [
        Reply::json(RUN, run(state, conclusion)),
        Reply::json(
            jobs_path(1),
            json!({ "total_count": jobs.len(), "jobs": jobs }),
        ),
    ]
}

fn queued() -> [Reply; 2] {
    replies("queued", None, vec![])
}

fn completed(conclusion: &str) -> [Reply; 2] {
    let mut job = job(601, "completed", Some(conclusion));
    job["steps"].as_array_mut().unwrap().push(json!({
        "number": 3, "status": "completed", "conclusion": "success",
        "name": "Upload the public result receipt"
    }));
    replies("completed", Some(conclusion), vec![job])
}

fn wait(format: Format, seconds: u64, clock: &FakeClock, code: u8) -> (String, String) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let result = run_with_clock(
        ID.parse().unwrap(),
        Duration::from_secs(seconds),
        format,
        &mut stdout,
        &mut stderr,
        clock,
    )
    .unwrap();
    let stdout = String::from_utf8(stdout).unwrap();
    let stderr = String::from_utf8(stderr).unwrap();
    assert_eq!(result, code, "{stdout}\n{stderr}");
    for output in [&stdout, &stderr] {
        assert!(!output.contains(REDACT));
        assert!(!output.contains(TOKEN));
    }
    (stdout, stderr)
}

fn records(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .map(|line| {
            let value: Value = serde_json::from_str(line).unwrap();
            assert_eq!(value["schema_version"], 1);
            assert_eq!(value["phase"], "wait");
            assert_eq!(value["request_id"], format!("req_{ID}"));
            assert!(value["exit_code"].is_null());
            assert_eq!(value["outputs"], json!([]));
            value
        })
        .collect()
}

#[test]
fn wait_streams_changed_progress_for_the_saved_attempt() {
    let running = job(601, "in_progress", None);
    let other = job(602, "in_progress", None);
    let mut upload = running.clone();
    upload["steps"].as_array_mut().unwrap().push(json!({
        "number": 3, "status": "in_progress", "conclusion": null,
        "name": "Upload the public result receipt"
    }));
    let replies = queued()
        .into_iter()
        .chain(queued())
        .chain(replies(
            "in_progress",
            None,
            vec![running.clone(), other.clone()],
        ))
        .chain(replies("in_progress", None, vec![other.clone(), running]))
        .chain(replies("in_progress", None, vec![upload, other]))
        .chain(completed("success"))
        .collect();
    loopback(true, replies, |_| {
        let clock = FakeClock::new(None);
        let (stdout, stderr) = wait(Format::Jsonl, 100, &clock, 3);
        assert!(stderr.is_empty());
        let records = records(&stdout);
        assert_eq!(records.len(), 5);
        for (index, record) in records.iter().enumerate() {
            assert_eq!(record["sequence"], index + 1);
            assert_eq!(record["remote"]["attempt"], 1);
            assert_eq!(
                record["remote"]["url"],
                "https://github.com/example/checks/actions/runs/421/attempts/1"
            );
        }
        assert_eq!(records[0]["provider"]["status"], "queued");
        assert_eq!(records[1]["provider"]["status"], "in_progress");
        assert_eq!(
            records[2]["provider"]["jobs"][0]["steps"][2]["name"],
            "Upload the public result receipt"
        );
        assert_eq!(records[3]["provider"]["conclusion"], "success");
        assert!(
            records[..4]
                .iter()
                .all(|record| record["event"] == "progress")
        );
        assert_eq!(records[4]["event"], "result");
        assert_eq!(records[4]["outcome"], "unknown");
        assert!(clock.elapsed.get() >= Duration::from_secs(60));
    });
}

#[test]
fn wait_returns_a_single_terminal_record_with_no_child_exit() {
    for (conclusion, outcome, code) in [
        ("success", "unknown", 3),
        ("failure", "unknown", 3),
        ("cancelled", "cancelled", 130),
        ("timed_out", "timed_out", 124),
    ] {
        loopback(true, completed(conclusion).into(), |_| {
            let clock = FakeClock::new(None);
            let (stdout, stderr) = wait(Format::Json, 1, &clock, code);
            let records = records(&stdout);
            assert!(stderr.is_empty());
            assert_eq!(records.len(), 1);
            assert_eq!(records[0]["outcome"], outcome);
            assert_eq!(records[0]["provider"]["conclusion"], conclusion);
            assert!(records[0].get("sequence").is_none());
            assert_eq!(clock.elapsed.get(), Duration::ZERO);
        });
    }
}

#[test]
fn wait_stops_on_throttling_and_keeps_the_last_verified_progress() {
    for (status, headers) in [
        (429, "Retry-After: 30\r\n"),
        (403, "Retry-After: 30\r\n"),
        (403, "X-RateLimit-Remaining: 0\r\n"),
    ] {
        let throttled = Reply::new(RUN, status, headers, REDACT);
        loopback(
            true,
            queued().into_iter().chain([throttled]).collect(),
            |_| {
                let (stdout, _) = wait(Format::Json, 300, &FakeClock::new(None), 3);
                let record = &records(&stdout)[0];
                assert_eq!(record["error"]["reason"], "rate_limited");
                assert_eq!(record["provider"]["status"], "queued");
                assert!(
                    record["next_action"]
                        .as_str()
                        .unwrap()
                        .contains("rate limit to reset")
                );
            },
        );
    }
    for (mut reply, code, reason) in [
        (queued(), 3, "rate_limited"),
        (completed("cancelled"), 130, ""),
    ] {
        reply[1].headers = "X-RateLimit-Remaining: 0\r\n".into();
        loopback(true, reply.into(), |_| {
            let clock = FakeClock::new(None);
            let (stdout, _) = wait(Format::Json, 300, &clock, code);
            let record = &records(&stdout)[0];
            assert_eq!(
                record["error"]["reason"].as_str().unwrap_or_default(),
                reason
            );
            assert_eq!(clock.elapsed.get(), Duration::ZERO);
        });
    }
}

#[test]
fn wait_refuses_missing_or_wrong_identity_and_stops_on_disconnect() {
    loopback(false, vec![], |_| {
        let (stdout, _) = wait(Format::Json, 1, &FakeClock::new(None), 3);
        let record = &records(&stdout)[0];
        assert_eq!(record["error"]["code"], "refresh_needs_binding");
        assert!(
            record["next_action"]
                .as_str()
                .unwrap()
                .contains("gh-offload status")
        );
    });
    let mut wrong = run("completed", Some("success"));
    wrong["run_attempt"] = json!(2);
    let mut missing = run("completed", Some("success"));
    missing.as_object_mut().unwrap().remove("repository");
    let mut closed = Reply::new(RUN, 200, "", "");
    closed.close = true;
    for (reply, reason) in [
        (Reply::json(RUN, wrong), "identity_mismatch"),
        (Reply::json(RUN, missing), "invalid_response"),
        (closed, "transport_failure"),
    ] {
        loopback(true, vec![reply], |_| {
            let (stdout, _) = wait(Format::Json, 300, &FakeClock::new(None), 3);
            let record = &records(&stdout)[0];
            assert_eq!(record["error"]["reason"], reason);
            assert!(record.get("provider").is_none());
            assert_eq!(record["outcome"], "unknown");
            assert_eq!(record["remote"]["attempt"], 1);
        });
    }
    let mut wrong_job = job(601, "completed", Some("success"));
    wrong_job["run_attempt"] = json!(2);
    loopback(
        true,
        replies("completed", Some("success"), vec![wrong_job]).into(),
        |_| {
            let (stdout, _) = wait(Format::Json, 300, &FakeClock::new(None), 3);
            assert_eq!(records(&stdout)[0]["error"]["reason"], "identity_mismatch");
        },
    );
}

#[test]
fn wait_detaches_and_reconnects_with_the_original_request() {
    for (interrupt_after, code, reason) in [
        (None, 3, "wait_timed_out"),
        (Some(Duration::from_millis(100)), 130, "wait_interrupted"),
    ] {
        loopback(
            true,
            queued().into_iter().chain(completed("success")).collect(),
            |_| {
                let clock = FakeClock::new(interrupt_after);
                let (stdout, stderr) = wait(Format::Terminal, 1, &clock, code);
                assert_eq!(
                    clock.elapsed.get(),
                    interrupt_after.unwrap_or(Duration::from_secs(1))
                );
                assert!(stderr.contains("GitHub Actions workflow status queued"));
                assert!(!stdout.contains("status queued"));
                assert!(stdout.contains(&format!("gh-offload wait req_{ID} to reconnect")));
                assert!(stdout.contains(if reason == "wait_timed_out" {
                    "The local wait timed out."
                } else {
                    "Ctrl-C detached the local wait."
                }));
                let bound = record(&status(&["--offline", "--json"], 0));
                assert_eq!(bound["remote"]["attempt"], 1);
                // Reenter through normal CLI parsing using the same journal.
                let resumed = invoke(&["wait", ID, "--timeout", "2", "--json"], 3);
                assert_eq!(records(&resumed)[0]["provider"]["conclusion"], "success");
            },
        );
    }
}

#[test]
fn wait_applies_the_local_deadline_to_an_in_flight_read() {
    let [attempt, mut jobs] = queued();
    jobs.stall = true;
    loopback(true, vec![attempt, jobs], |_| {
        let started = Instant::now();
        let stdout = invoke(&["wait", ID, "--timeout=1", "--json"], 3);
        assert_eq!(records(&stdout)[0]["error"]["reason"], "wait_timed_out");
        assert!(started.elapsed() < Duration::from_secs(5));
    });
}

#[test]
fn concurrent_waits_can_observe_the_same_binding() {
    struct HoldAtStart {
        entered: mpsc::Sender<()>,
        release: Option<mpsc::Receiver<()>>,
    }

    impl Write for HoldAtStart {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            if let Some(release) = self.release.take() {
                self.entered.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(8)).unwrap();
            }
            Ok(())
        }
    }

    loopback(
        true,
        completed("success")
            .into_iter()
            .chain(completed("success"))
            .collect(),
        |endpoint| {
            thread::scope(|scope| {
                let (entered, waiting) = mpsc::channel();
                let (resume, release) = mpsc::channel();
                let first = scope.spawn(move || {
                    endpoint.scope(|| {
                        let mut progress = HoldAtStart {
                            entered,
                            release: Some(release),
                        };
                        let args = ["wait", ID, "--timeout", "10"].map(Into::into);
                        crate::run_with_progress(args, &mut Vec::new(), &mut progress).unwrap()
                    })
                });
                waiting.recv_timeout(Duration::from_secs(5)).unwrap();
                let stdout = invoke(&["wait", ID, "--timeout", "2", "--json"], 3);
                assert_eq!(records(&stdout)[0]["provider"]["conclusion"], "success");
                resume.send(()).unwrap();
                assert_eq!(first.join().unwrap(), 3);
            });
        },
    );
}

#[test]
fn wait_handles_sigint_in_a_subprocess() {
    const CHILD: &str = "GH_OFFLOAD_WAIT_SIGNAL_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "actions::observe::tests::wait::wait_handles_sigint_in_a_subprocess",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(String::from_utf8_lossy(&result.stdout).contains("running 1 test"));
        return;
    }

    struct InterruptAfterProgress(Vec<u8>);
    impl Write for InterruptAfterProgress {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            if self
                .0
                .ends_with(b"GitHub Actions returned no jobs for this attempt.\n")
            {
                assert_eq!(unsafe { libc::raise(libc::SIGINT) }, 0);
            }
            Ok(())
        }
    }
    loopback(true, queued().into(), |_| {
        let mut stdout = Vec::new();
        let mut stderr = InterruptAfterProgress(Vec::new());
        let args = ["wait", ID, "--timeout", "2"].map(Into::into);
        let code = crate::run_with_progress(args, &mut stdout, &mut stderr).unwrap();
        assert_eq!(code, 130);
        let stdout = String::from_utf8(stdout).unwrap();
        assert!(stdout.contains("Ctrl-C detached the local wait."));
        assert!(stdout.contains(&format!("gh-offload wait req_{ID} to reconnect")));
    });
}

#[test]
fn wait_allows_bounded_initial_visibility_lag_only() {
    let absent = || Reply::new(RUN, 404, "", REDACT);
    let replies = [absent(), absent()]
        .into_iter()
        .chain(completed("cancelled"))
        .collect();
    loopback(true, replies, |_| {
        let clock = FakeClock::new(None);
        let (stdout, _) = wait(Format::Json, 30, &clock, 130);
        assert_eq!(records(&stdout)[0]["outcome"], "cancelled");
        assert_eq!(clock.elapsed.get(), Duration::from_secs(3));
    });
    loopback(true, (0..4).map(|_| absent()).collect(), |_| {
        let clock = FakeClock::new(None);
        let (stdout, _) = wait(Format::Json, 30, &clock, 3);
        assert_eq!(
            records(&stdout)[0]["error"]["reason"],
            "missing_or_inaccessible"
        );
        assert_eq!(clock.elapsed.get(), Duration::from_secs(7));
    });
    loopback(
        true,
        queued().into_iter().chain([absent()]).collect(),
        |_| {
            let (stdout, _) = wait(Format::Json, 30, &FakeClock::new(None), 3);
            assert_eq!(
                records(&stdout)[0]["error"]["reason"],
                "missing_or_inaccessible"
            );
        },
    );
    loopback(true, vec![absent()], |_| {
        let clock = FakeClock::new(Some(Duration::from_millis(100)));
        let (stdout, _) = wait(Format::Json, 30, &clock, 130);
        assert_eq!(records(&stdout)[0]["error"]["reason"], "wait_interrupted");
        assert_eq!(clock.elapsed.get(), Duration::from_millis(100));
    });
}
