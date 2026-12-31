use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn config(origin: &str, token: &str) -> Option<feed::Config> {
    feed::Config::parse(
        &serde_json::to_vec(&json!({
            "origin":origin, "repository_ids":[11], "read_token":token
        }))
        .unwrap(),
    )
}

fn fixture(dir: &std::path::Path) -> Shared {
    Shared {
        dir: dir.to_owned(),
        feed: config("https://monitor.invalid", &"a".repeat(64)).unwrap(),
    }
}

#[test]
fn config_requires_dedicated_https_origin_and_token() {
    for invalid in [
        "http://monitor.invalid",
        "https://monitor.invalid/path",
        "https://user@monitor.invalid",
        "https://monitor.invalid?x",
        "https://monitor.invalid:443",
    ] {
        assert!(config(invalid, &"f".repeat(64)).is_none());
    }
    for invalid in ["", "ghs_example", &"g".repeat(64), &"F".repeat(64)] {
        assert!(config("https://monitor.invalid", invalid).is_none());
    }
}

#[test]
fn quota_never_moves_backwards_or_leaks_header_text() {
    let later = Quota {
        remaining: Some(21),
        reset_at: Some(200),
        ..Default::default()
    };
    let older = Quota {
        remaining: Some(65),
        reset_at: Some(200),
        ..Default::default()
    };
    assert_eq!(older.merge(Some(later), 100).remaining, Some(21));
    assert!(later.preserve_dispatches(199));
    assert!(!later.preserve_dispatches(200));
    assert!(!older.preserve_dispatches(100));
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-remaining", "0".parse().unwrap());
    headers.insert("x-ratelimit-reset", "170".parse().unwrap());
    headers.insert("retry-after", "120".parse().unwrap());
    headers.insert("x-ratelimit-resource", "untrusted".parse().unwrap());
    let q = Quota::sample(StatusCode::FORBIDDEN, &headers, 100).unwrap();
    assert_eq!(q.delay(100, false), 121);
    assert_eq!(later.merge(Some(q), 100).delay(150, false), 71);
    assert!(!serde_json::to_string(&q).unwrap().contains("untrusted"));
    assert_eq!(later.merge(Some(q), 221).delay(221, true), 0);
    let next = Quota {
        reset_at: Some(300),
        remaining: Some(5000),
        ..Default::default()
    };
    assert_eq!(next.merge(Some(later), 201).remaining, Some(5000));
}

struct Timer {
    instant: Cell<Instant>,
    interrupt_after: Option<Instant>,
}
impl Clock for Timer {
    fn now(&self) -> Instant {
        self.instant.get()
    }
    fn interrupted(&self) -> bool {
        self.interrupt_after.is_some_and(|t| self.now() >= t)
    }
    fn sleep(&self, duration: Duration) {
        self.instant.set(self.now() + duration)
    }
}

#[test]
fn interrupted_cooldown_and_wait_deadline_stop_recovery() {
    let monitor = Monitor::default();
    monitor.quota.set(Some(Quota {
        retry_at: Some(now() + 180),
        ..Default::default()
    }));
    let start = Instant::now();
    let clock = Timer {
        instant: Cell::new(start),
        interrupt_after: Some(start + Duration::from_secs(5)),
    };
    assert_eq!(
        monitor.retry(&Timing::new(&clock, Duration::from_secs(120)), false),
        Ok(false)
    );
    assert_eq!(clock.now(), start);
    assert_eq!(
        monitor.retry(&Timing::new(&clock, Duration::from_secs(300)), false),
        Err(ReadIssue::WaitInterrupted)
    );
}

#[test]
fn one_hundred_waiters_share_a_single_refresh_then_recover_from_a_dropped_reader() {
    let dir = tempfile::tempdir().unwrap();
    let shared = fixture(dir.path());
    let calls = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..100 {
            s.spawn(|| {
                shared
                    .refresh(100, |after| {
                        assert_eq!(after, 0);
                        calls.fetch_add(1, Ordering::Relaxed);
                        serde_json::from_str(r#"{"events":[{"id":10,"repo":11,"run":421}]}"#).ok()
                    })
                    .unwrap();
            });
        }
    });
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    let stalled = shared.lock("feed.lock").unwrap();
    stalled.lock().unwrap();
    shared
        .refresh(106, |_| panic!("reader already running"))
        .unwrap();
    drop(stalled);
    shared
        .refresh(106, |after| {
            assert_eq!(after, 10);
            None
        })
        .unwrap();
    shared
        .refresh(135, |_| panic!("back off after failed refresh"))
        .unwrap();
    shared
        .refresh(136, |after| {
            assert_eq!(after, 10);
            serde_json::from_str(r#"{"events":[{"id":9,"repo":11,"run":420}]}"#).ok()
        })
        .unwrap();
    shared
        .refresh(167, |after| {
            assert_eq!(after, 10);
            serde_json::from_str(r#"{"events":[{"id":12,"repo":11,"run":422}]}"#).ok()
        })
        .unwrap();
    shared
        .refresh(173, |after| {
            assert_eq!(after, 12);
            None
        })
        .unwrap();
}

#[test]
fn missing_and_unmatched_events_fall_back_unless_dispatch_budget_is_low() {
    use std::num::NonZeroU64;
    let dir = tempfile::tempdir().unwrap();
    let shared = fixture(dir.path());
    let monitor = Monitor {
        active: true,
        shared: Some(shared),
        ..Monitor::default()
    };
    let shared = monitor.shared.as_ref().unwrap();
    monitor.last_hint.set(1);
    for (down, reserve, elapsed) in [(true, false, 120), (false, false, 240), (false, true, 330)] {
        shared
            .save(
                "feed.json",
                &json!({
                    "events":[{"id":1,"repo":11,"run":421},{"id":2,"repo":22,"run":421},{"id":3,"repo":11,"run":422}],
                    "refresh_at":now()+60,"unavailable":down
                }),
            )
            .unwrap();
        if reserve {
            shared
                .record(Quota {
                    remaining: Some(64),
                    reset_at: Some(now() + 600),
                    ..Default::default()
                })
                .unwrap();
        }
        let start = Instant::now();
        let clock = Timer {
            instant: Cell::new(start),
            interrupt_after: None,
        };
        let outcome = monitor.wait_for_hint(
            NonZeroU64::new(11).unwrap(),
            NonZeroU64::new(421).unwrap(),
            &Timing::new(&clock, Duration::from_secs(330)),
        );
        assert_eq!(
            outcome,
            if reserve {
                Err(ReadIssue::WaitTimedOut)
            } else {
                Ok(())
            }
        );
        assert_eq!(clock.now() - start, Duration::from_secs(elapsed));
    }
}

#[test]
fn suspended_writer_cannot_block_a_local_cooldown_or_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let shared = fixture(dir.path());
    let held = shared.lock("quota.lock").unwrap();
    held.lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let monitor = Monitor {
            active: true,
            shared: Some(shared),
            ..Monitor::default()
        };
        monitor.observe(StatusCode::TOO_MANY_REQUESTS, &HeaderMap::new(), false);
        tx.send(monitor.check(1)).ok();
    });
    let outcome = rx.recv_timeout(Duration::from_secs(2));
    drop(held);
    writer.join().unwrap();
    assert_eq!(outcome, Ok(Err(ReadIssue::RateLimited)));
}

#[test]
fn secondary_limits_escalate_then_stop_and_never_shorten_a_server_delay() {
    let monitor = Monitor {
        active: true,
        ..Monitor::default()
    };
    for delay in [60, 120, 240, 480] {
        let before = now();
        monitor.observe(StatusCode::FORBIDDEN, &HeaderMap::new(), true);
        assert!(monitor.quota().unwrap().retry_at.unwrap() >= before + delay);
    }
    let clock = Timer {
        instant: Cell::new(Instant::now()),
        interrupt_after: None,
    };
    assert_eq!(
        monitor.retry(&Timing::new(&clock, Duration::from_secs(3600)), false),
        Ok(false)
    );
    let mut headers = HeaderMap::new();
    headers.insert("retry-after", "800".parse().unwrap());
    monitor.observe(StatusCode::TOO_MANY_REQUESTS, &headers, false);
    assert!(monitor.delay(false).unwrap() >= 800);
}

#[test]
fn periodic_server_throttles_stop_after_three_retries_even_at_the_reserve() {
    for left in ["64", "65"] {
        let monitor = Monitor {
            active: true,
            periodic: Cell::new(true),
            ..Monitor::default()
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-remaining", left.parse().unwrap());
        headers.insert(
            "x-ratelimit-reset",
            (now() + 1200).to_string().parse().unwrap(),
        );
        let clock = Timer {
            instant: Cell::new(Instant::now()),
            interrupt_after: None,
        };
        let timing = Timing::new(&clock, Duration::from_secs(3600));
        for expected in [true, true, true, false] {
            let before = clock.now();
            monitor.observe(StatusCode::TOO_MANY_REQUESTS, &headers, false);
            assert_eq!(monitor.periodic_reserved(), left == "64");
            assert_eq!(monitor.retry(&timing, false), Ok(expected));
            assert_eq!(clock.now() > before, expected);
        }
    }
}

#[test]
fn eventually_consistent_completion_gets_one_extra_read_at_low_budget() {
    use std::num::NonZeroU64;
    let dir = tempfile::tempdir().unwrap();
    let shared = fixture(dir.path());
    shared
        .save(
            "feed.json",
            &json!({
                "events":[{"id":42,"repo":11,"run":421}], "refresh_at":now()+60,"unavailable":false
            }),
        )
        .unwrap();
    shared
        .record(Quota {
            remaining: Some(64),
            reset_at: Some(now() + 600),
            ..Default::default()
        })
        .unwrap();
    let monitor = Monitor {
        active: true,
        shared: Some(shared),
        ..Monitor::default()
    };
    let start = Instant::now();
    let clock = Timer {
        instant: Cell::new(start),
        interrupt_after: None,
    };
    let timing = Timing::new(&clock, Duration::from_secs(300));
    let wait = || {
        monitor.wait_for_hint(
            NonZeroU64::new(11).unwrap(),
            NonZeroU64::new(421).unwrap(),
            &timing,
        )
    };
    assert_eq!(wait(), Ok(()));
    assert_eq!(clock.now() - start, Duration::from_secs(5));
    assert_eq!(wait(), Ok(()));
    assert_eq!(clock.now() - start, Duration::from_secs(15));
    assert_eq!(wait(), Err(ReadIssue::WaitTimedOut));
}

#[test]
fn unpublished_quota_still_protects_the_reserve() {
    use std::num::NonZeroU64;
    let dir = tempfile::tempdir().unwrap();
    let shared = fixture(dir.path());
    let held = shared.lock("quota.lock").unwrap();
    held.lock().unwrap();
    shared
        .save(
            "feed.json",
            &json!({
                "events":[], "refresh_at":now()+60,"unavailable":false
            }),
        )
        .unwrap();
    let monitor = Monitor {
        active: true,
        shared: Some(shared),
        ..Monitor::default()
    };
    let mut headers = HeaderMap::new();
    let reset = now() + 600;
    monitor
        .shared
        .as_ref()
        .unwrap()
        .save(
            "quota.json",
            &json!({
                "remaining":null, "reset_at":reset, "retry_at":now()-1
            }),
        )
        .unwrap();
    monitor.check(1).unwrap();
    headers.insert("x-ratelimit-remaining", "64".parse().unwrap());
    headers.insert("x-ratelimit-reset", reset.to_string().parse().unwrap());
    monitor.observe(StatusCode::OK, &headers, false);
    assert_eq!(monitor.quota().unwrap().remaining, Some(64));
    assert!(
        monitor
            .shared
            .as_ref()
            .unwrap()
            .load::<Quota>("quota.json")
            .unwrap()
            .remaining
            .is_none()
    );
    let clock = Timer {
        instant: Cell::new(Instant::now()),
        interrupt_after: None,
    };
    let timing = Timing::new(&clock, Duration::from_secs(330));
    assert_eq!(
        monitor.wait_for_hint(
            NonZeroU64::new(11).unwrap(),
            NonZeroU64::new(421).unwrap(),
            &timing
        ),
        Err(ReadIssue::WaitTimedOut)
    );
}

#[test]
fn incomplete_quota_observations_keep_the_lowest_live_count_in_both_orders() {
    for old in [None, Some(0), Some(2), Some(64), Some(100)] {
        for new in [None, Some(0), Some(2), Some(64), Some(100)] {
            for reset in [None, Some(200)] {
                let cached = Quota {
                    remaining: old,
                    reset_at: Some(200),
                    limit: Some(5000),
                    retry_at: Some(90),
                    ..Default::default()
                };
                let response = Quota {
                    remaining: new,
                    reset_at: reset,
                    ..Default::default()
                };
                let expected = old.into_iter().chain(new).min();
                for merged in [
                    cached.merge(Some(response), 100),
                    response.merge(Some(cached), 100),
                ] {
                    assert_eq!(merged.remaining, expected);
                    assert_eq!(merged.reset_at, Some(200));
                    assert_eq!(merged.limit, Some(5000));
                    assert_eq!(merged.retry_at, None);
                    assert_eq!(merged.delay(100, false) > 0, expected == Some(0));
                }
                let next = Quota {
                    remaining: new,
                    reset_at: Some(300),
                    ..Default::default()
                };
                for merged in [next.merge(Some(cached), 200), cached.merge(Some(next), 200)] {
                    assert_eq!(merged.remaining, new);
                    assert_eq!(merged.reset_at, Some(300));
                }
            }
        }
    }
}

#[test]
fn resetless_exhaustion_expires_without_inheriting_a_later_reset() {
    let exhausted = Quota {
        remaining: Some(0),
        retry_at: Some(101),
        ..Default::default()
    };
    let healthy = Quota {
        remaining: Some(4999),
        reset_at: Some(3700),
        ..Default::default()
    };
    let low = Quota {
        remaining: Some(2),
        ..Default::default()
    };
    for active in [
        exhausted,
        exhausted.merge(Some(healthy), 100),
        healthy.merge(Some(exhausted), 100),
    ] {
        assert_eq!(active.delay(100, true), 1);
        for fresh in [healthy, low] {
            for combined in [
                active.merge(Some(fresh), 101),
                fresh.merge(Some(active), 101),
            ] {
                assert_eq!(combined.remaining, fresh.remaining);
                // An existing live primary window remains valid across the stop.
                assert_eq!(combined.reset_at, fresh.reset_at.or(active.reset_at));
                assert_eq!(combined.retry_at, None);
            }
        }
        assert_eq!(
            active
                .merge(Some(active), 101)
                .merge(Some(healthy), 102)
                .remaining,
            Some(4999)
        );
    }
}

#[test]
fn ordinary_polls_respect_local_and_shared_reserves_without_a_matching_feed() {
    use std::num::NonZeroU64;
    let repo = NonZeroU64::new(22).unwrap();
    let run = NonZeroU64::new(421).unwrap();
    for shared in [false, true] {
        for (left, live, blocked) in [
            (1, true, true),
            (64, true, true),
            (65, true, false),
            (1, false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let monitor = Monitor {
                active: true,
                shared: shared.then(|| fixture(dir.path())),
                ..Monitor::default()
            };
            let clock = Timer {
                instant: Cell::new(Instant::now()),
                interrupt_after: None,
            };
            let timing = Timing::new(&clock, Duration::from_secs(60));
            let quota = Quota {
                remaining: Some(left),
                reset_at: Some(if live { now() + 600 } else { now() - 1 }),
                ..Default::default()
            };
            if let Some(s) = &monitor.shared {
                s.save("quota.json", &quota).unwrap();
            } else {
                monitor.quota.set(Some(quota));
            }
            // Explicit verification remains available before polling begins.
            monitor.before_run_read(repo, Some(run), &timing).unwrap();
            monitor.wait_for_hint(repo, run, &timing).unwrap();
            assert_eq!(
                monitor.before_run_read(repo, Some(run), &timing),
                if blocked {
                    Err(ReadIssue::WaitTimedOut)
                } else {
                    Ok(())
                }
            );
            assert!(!dir.path().join("feed.lock").exists());
        }
    }
}

#[test]
fn final_get_rechecks_a_sibling_update_with_the_full_operation_cost() {
    use std::num::NonZeroU64;
    for (periodic, left, allowed) in [
        (true, 0, false),
        (true, 1, false),
        (true, 64, false),
        (true, 65, true),
        (false, 1, false),
        (false, 3, false),
        (false, 4, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let monitor = Monitor {
            active: true,
            shared: Some(fixture(dir.path())),
            ..Monitor::default()
        };
        let sibling = fixture(dir.path());
        let publish = |remaining| {
            sibling
                .record(Quota {
                    remaining: Some(remaining),
                    reset_at: Some(now() + 600),
                    ..Default::default()
                })
                .unwrap();
        };
        let repo = NonZeroU64::new(22).unwrap();
        let run = NonZeroU64::new(421).unwrap();
        let start = Instant::now();
        let clock = Timer {
            instant: Cell::new(start),
            interrupt_after: Some(start + Duration::from_secs(17)),
        };
        let timing = Timing::new(&clock, Duration::from_secs(90));
        if periodic {
            publish(65);
            monitor.wait_for_hint(repo, run, &timing).unwrap();
            monitor.before_run_read(repo, Some(run), &timing).unwrap();
        } else {
            publish(100);
            monitor.check(4).unwrap();
            monitor.begin_preflight();
        }
        publish(left);
        assert_eq!(
            monitor.admit_get(),
            if allowed {
                Ok(())
            } else {
                Err(ReadIssue::RateLimited)
            }
        );
        assert_eq!(monitor.quota().unwrap().remaining, Some(left));
        if periodic && !allowed {
            assert!(monitor.periodic_reserved());
            if left > 0 {
                let before = clock.now();
                assert_eq!(monitor.retry(&timing, false), Ok(true));
                assert_eq!(clock.now(), before);
            }
            assert_eq!(
                monitor.before_run_read(repo, Some(run), &timing),
                Err(ReadIssue::WaitInterrupted)
            );
            monitor.run_observed();
            assert_eq!(monitor.admit_get().is_ok(), left > 0);
        }
    }
}

#[test]
fn restarting_preflight_restores_the_entire_budget() {
    let monitor = Monitor {
        active: true,
        ..Default::default()
    };
    monitor.begin_preflight();
    for left in [4, 3, 2] {
        monitor.quota.set(Some(Quota {
            remaining: Some(left),
            reset_at: Some(now() + 600),
            ..Default::default()
        }));
        monitor.admit_get().unwrap();
    }
    monitor.begin_preflight();
    assert_eq!(monitor.admit_get(), Err(ReadIssue::RateLimited));
    assert_eq!(monitor.admit_get(), Err(ReadIssue::RateLimited));
}

#[test]
fn periodic_retry_rechecks_the_reserve_but_verification_can_continue() {
    use std::num::NonZeroU64;
    let repo = NonZeroU64::new(11).unwrap();
    let run = NonZeroU64::new(421).unwrap();
    for (left, confirmed) in [(64, false), (65, false), (64, true)] {
        let dir = tempfile::tempdir().unwrap();
        let shared = fixture(dir.path());
        shared
            .save(
                "feed.json",
                &json!({
                    "events":[],"refresh_at":now()+60,"unavailable":false
                }),
            )
            .unwrap();
        let monitor = Monitor {
            active: true,
            shared: Some(shared),
            ..Monitor::default()
        };
        let start = Instant::now();
        let clock = Timer {
            instant: Cell::new(start),
            interrupt_after: None,
        };
        let timing = Timing::new(&clock, Duration::from_secs(330));
        monitor.wait_for_hint(repo, run, &timing).unwrap();
        assert_eq!(clock.now() - start, Duration::from_secs(240));
        if confirmed {
            monitor.run_observed();
        }
        monitor.quota.set(Some(Quota {
            remaining: Some(left),
            reset_at: Some(now() + 600),
            retry_at: Some(now() - 1),
            ..Default::default()
        }));
        let result = monitor.before_run_read(repo, Some(run), &timing);
        if left == 64 && !confirmed {
            assert_eq!(result, Err(ReadIssue::WaitTimedOut));
        } else {
            assert_eq!(result, Ok(()));
        }
    }
}

#[test]
fn resetless_preflight_rechecks_after_a_secondary_cooldown() {
    let monitor = Monitor::default();
    for left in [0, 2] {
        monitor.quota.set(Some(Quota {
            remaining: Some(left),
            retry_at: Some(now() - 1),
            ..Default::default()
        }));
        assert_eq!(monitor.check(4), Ok(()));
    }
}

#[test]
fn secondary_cooldown_does_not_discard_a_partial_primary_budget() {
    for locked in [false, true] {
        for left in [0, 2, 64, 65] {
            let dir = tempfile::tempdir().unwrap();
            let shared = fixture(dir.path());
            let start = now();
            let primary = Quota {
                remaining: Some(100),
                reset_at: Some(start + 600),
                ..Default::default()
            };
            shared.record(primary).unwrap();
            let lock = shared.lock("quota.lock").unwrap();
            if locked {
                lock.lock().unwrap();
            }
            let monitor = Monitor {
                active: true,
                shared: Some(shared),
                ..Monitor::default()
            };
            let mut headers = HeaderMap::new();
            headers.insert("retry-after", "1".parse().unwrap());
            headers.insert("x-ratelimit-remaining", left.to_string().parse().unwrap());
            monitor.observe(StatusCode::TOO_MANY_REQUESTS, &headers, false);
            let local = monitor.quota().unwrap();
            let after = local.retry_at.unwrap() + 1;
            assert_eq!(local.delay(after, false), 0);
            let published: Quota = monitor.shared.as_ref().unwrap().load("quota.json").unwrap();
            assert_eq!(
                published.remaining,
                Some(if locked || left == 0 { 100 } else { left })
            );
            for sample in [
                local.merge(Some(published), after),
                published.merge(Some(local), after),
            ] {
                assert_eq!(sample.remaining, Some(if left == 0 { 100 } else { left }));
                assert_eq!(sample.preserve_dispatches(after), left == 2 || left == 64);
                assert_eq!(sample.delay(after, true) > 0, left == 2);
                assert!(!sample.preserve_dispatches(start + 600));
            }
        }
    }
}

#[test]
fn periodic_decision_combines_split_window_headers_before_reading() {
    use std::num::NonZeroU64;
    for left in [64, 65] {
        for case in [
            "sibling-reset",
            "same-reader-reset",
            "sibling-count",
            "lost-write-and-throttle",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let shared = fixture(dir.path());
            let lock = shared.lock("quota.lock").unwrap();
            shared
                .save(
                    "feed.json",
                    &json!({
                        "events":[],"refresh_at":now()+60,"unavailable":false
                    }),
                )
                .unwrap();
            let monitor = Monitor {
                active: true,
                shared: Some(shared),
                ..Monitor::default()
            };
            let shared = monitor.shared.as_ref().unwrap();
            let mut count = HeaderMap::new();
            count.insert("x-ratelimit-remaining", left.to_string().parse().unwrap());
            let mut reset = HeaderMap::new();
            reset.insert(
                "x-ratelimit-reset",
                (now() + 600).to_string().parse().unwrap(),
            );
            let cached = Quota {
                remaining: Some(100),
                reset_at: Some(now() + 600),
                ..Default::default()
            };
            match case {
                "sibling-reset" => {
                    lock.lock().unwrap();
                    monitor.observe(StatusCode::OK, &count, false);
                    lock.unlock().unwrap();
                    shared.record(cached).unwrap();
                }
                "same-reader-reset" => {
                    monitor.observe(StatusCode::OK, &count, false);
                    monitor.observe(StatusCode::OK, &reset, false);
                }
                "sibling-count" => {
                    shared
                        .record(Quota::sample(StatusCode::OK, &count, now()).unwrap())
                        .unwrap();
                    monitor.observe(StatusCode::OK, &reset, false);
                }
                _ => {
                    shared.record(cached).unwrap();
                    lock.lock().unwrap();
                    monitor.observe(StatusCode::OK, &count, false);
                    let mut exhausted = HeaderMap::new();
                    exhausted.insert("x-ratelimit-remaining", "0".parse().unwrap());
                    exhausted.insert("retry-after", "1".parse().unwrap());
                    monitor.observe(StatusCode::TOO_MANY_REQUESTS, &exhausted, false);
                    let mut expired = monitor.quota().unwrap();
                    expired.retry_at = Some(now() - 1);
                    monitor.quota.set(Some(expired));
                    monitor.observe(StatusCode::OK, &HeaderMap::new(), false);
                }
            }
            let clock = Timer {
                instant: Cell::new(Instant::now()),
                interrupt_after: None,
            };
            let timing = Timing::new(&clock, Duration::from_secs(330));
            let result = monitor.wait_for_hint(
                NonZeroU64::new(11).unwrap(),
                NonZeroU64::new(421).unwrap(),
                &timing,
            );
            assert_eq!(
                result,
                if left == 64 {
                    Err(ReadIssue::WaitTimedOut)
                } else {
                    Ok(())
                },
                "{case}"
            );
            assert_eq!(monitor.quota().unwrap().remaining, Some(left));
        }
    }
}

#[test]
fn unpaired_headers_expire_without_permanently_blocking_new_requests() {
    let mut count = HeaderMap::new();
    count.insert("x-ratelimit-remaining", "2".parse().unwrap());
    let partial = Quota::sample(StatusCode::OK, &count, 1).unwrap();
    assert_eq!(partial.delay(299, true), 2);
    assert_eq!(partial.delay(299, false), 0);
    assert_eq!(partial.delay(301, true), 0);
    let reset = Quota {
        reset_at: Some(500),
        remaining: Some(100),
        ..Default::default()
    };
    assert_eq!(reset.merge(Some(partial), 300).remaining, Some(2));
    assert_eq!(reset.merge(Some(partial), 301).remaining, Some(100));
    assert_eq!(partial.merge(None, 301).remaining, None);
}
