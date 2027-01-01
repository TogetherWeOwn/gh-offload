use std::collections::{BTreeMap, HashSet};
use std::num::NonZeroU64;

use gh_offload::actions::admission::{
    ApiBudget, Capacity, Decision, Deferral, InvalidInput, Observation, ObservationIssue,
    RepositoryBudget, Request, RequestState, RunState, RunnerDemand, plan,
};
use gh_offload::journal::Id;

#[cfg(unix)]
mod batch;
#[cfg(unix)]
mod interrupted;

const NOW: u64 = 1_735_689_610;
const CAPACITY: Capacity = Capacity {
    ceiling: 29,
    reserved_for_ci: 5,
    max_observation_age: 2,
};
const API: ApiBudget = ApiBudget {
    remaining: 15,
    reserved_for_reads: 3,
    retry_at: None,
    reset_at: None,
};

fn repo(number: u64) -> NonZeroU64 {
    NonZeroU64::new(number).unwrap()
}

fn id(number: u64) -> Id {
    format!("{number:032x}").parse().unwrap()
}

fn request(number: u64, repository: u64) -> Request {
    Request {
        id: id(number),
        repository: repo(repository),
        state: RequestState::Unclaimed,
        runners: RunnerDemand::One,
    }
}

fn complete<T>(observed_at: u64, value: T) -> Observation<T> {
    Observation::Complete { observed_at, value }
}

fn available(now: u64, slots: u32) -> Observation<RepositoryBudget> {
    complete(
        now,
        RepositoryBudget::Available {
            slots,
            retry_at: None,
        },
    )
}

#[test]
fn invalid_bounds_and_duplicate_ids_reject_the_plan() {
    let requests = [request(1, 1)];
    let run = |capacity, requests: &[Request], load| {
        plan(
            capacity,
            NOW,
            complete(NOW, load),
            complete(NOW, API),
            &BTreeMap::from([(repo(1), available(NOW, u32::MAX))]),
            requests,
        )
    };
    assert_eq!(
        run(
            Capacity {
                ceiling: 4,
                ..CAPACITY
            },
            &requests,
            0,
        ),
        Err(InvalidInput::HeadroomExceedsCapacity)
    );
    assert_eq!(
        run(CAPACITY, &[request(1, 1), request(1, 2)], 0),
        Err(InvalidInput::DuplicateRequest(id(1)))
    );
    assert_eq!(
        run(CAPACITY, &requests, u32::MAX).unwrap(),
        [(id(1), Decision::Deferred(Deferral::NoRunnerSlots))]
    );
    assert_eq!(
        run(
            Capacity {
                ceiling: 0,
                reserved_for_ci: 0,
                ..CAPACITY
            },
            &requests,
            0,
        )
        .unwrap(),
        [(id(1), Decision::Deferred(Deferral::NoRunnerSlots))]
    );
}

#[test]
fn uncertain_requests_and_parents_consume_their_full_runner_footprint() {
    let mut parent = request(1, 1);
    parent.runners = RunnerDemand::ParentAndChild;
    let next = request(2, 1);
    let unresolved = Request {
        state: RequestState::Uncertain,
        ..request(3, 1)
    };
    let run = |load, requests: &[Request]| {
        plan(
            CAPACITY,
            NOW,
            complete(NOW, load),
            complete(NOW, API),
            &BTreeMap::from([(repo(1), available(NOW, 3))]),
            requests,
        )
        .unwrap()
    };
    assert_eq!(
        run(22, &[parent, next, unresolved]),
        [
            (id(1), Decision::Deferred(Deferral::ChildNeedsSlot)),
            (id(2), Decision::Candidate),
            (id(3), Decision::Deferred(Deferral::SubmissionUncertain)),
        ]
    );
    assert_eq!(
        run(22, &[parent, next]),
        [
            (id(1), Decision::Candidate),
            (id(2), Decision::Deferred(Deferral::NoRunnerSlots)),
        ]
    );
    parent.state = RequestState::PreviouslySubmitted(RunState::Running);
    assert_eq!(
        run(22, &[next, parent]),
        [
            (id(2), Decision::Deferred(Deferral::NoRunnerSlots)),
            (id(1), Decision::PreviouslySubmitted(RunState::Running)),
        ]
    );
    parent.state = RequestState::PreviouslySubmitted(RunState::Completed);
    assert_eq!(run(22, &[next, parent])[0], (id(2), Decision::Candidate));
}

#[test]
fn missing_future_and_expired_inputs_withhold_candidates() {
    let run = |now, load, api, repositories: &BTreeMap<_, _>| {
        plan(CAPACITY, now, load, api, repositories, &[request(1, 1)]).unwrap()[0].1
    };
    let ready = BTreeMap::from([(repo(1), available(NOW, 3))]);
    let load = complete(NOW, 0);
    let api = complete(NOW, API);
    assert_eq!(
        run(NOW, Observation::Unknown, api, &ready),
        Decision::Deferred(Deferral::RunnerObservation(ObservationIssue::Unknown))
    );
    assert_eq!(
        run(NOW, complete(NOW + 1, 0), api, &ready),
        Decision::Deferred(Deferral::RunnerObservation(ObservationIssue::FromFuture))
    );
    assert_eq!(
        run(NOW, load, api, &BTreeMap::new()),
        Decision::Deferred(Deferral::RepositoryObservation(ObservationIssue::Unknown))
    );
    assert_eq!(
        run(NOW, load, Observation::Unknown, &ready),
        Decision::Deferred(Deferral::ApiObservation(ObservationIssue::Unknown))
    );
    assert_eq!(
        run(NOW, load, complete(NOW - 3, API), &ready),
        Decision::Deferred(Deferral::ApiObservation(ObservationIssue::Stale))
    );

    let limited = ApiBudget {
        remaining: 1,
        retry_at: Some(NOW + 1),
        reset_at: Some(NOW + 2),
        ..API
    };
    let limited = complete(NOW, limited);
    assert_eq!(
        run(NOW, load, limited, &ready),
        Decision::Deferred(Deferral::ApiBackoff { retry_at: NOW + 1 })
    );
    assert_eq!(
        run(NOW + 1, load, limited, &ready),
        Decision::Deferred(Deferral::NoApiWrites)
    );
    assert_eq!(
        run(NOW + 2, load, limited, &ready),
        Decision::Deferred(Deferral::ApiWindowExpired)
    );
    assert_eq!(
        run(NOW + 2, load, complete(NOW + 2, API), &ready),
        Decision::Candidate
    );
}

#[test]
fn simulates_500_requests_across_mixed_repositories() {
    let mut requests: Vec<_> = (1..=500)
        .map(|number| request(number, (number - 1) % 5 + 1))
        .collect();
    use RequestState::{PreviouslySubmitted, Uncertain, Unknown};
    use RunState::{Completed, Queued, Running, Submitted};

    requests[0].state = Uncertain;
    requests[5].state = Unknown;
    requests[10].state = PreviouslySubmitted(Submitted);
    requests[15].state = PreviouslySubmitted(Queued);
    requests[20].state = PreviouslySubmitted(Running);
    requests[25].state = PreviouslySubmitted(Completed);

    let mut sent = HashSet::new();
    let mut lost_reply = None;
    for tick in 0..150 {
        let now = NOW + tick;
        let outside = match tick {
            0..=2 => 24,
            tick if tick % 2 == 0 => 3,
            _ => 7,
        };
        let load = match tick {
            0 => Observation::Incomplete,
            1 => complete(now - 3, outside),
            _ => complete(now, outside),
        };
        let budget = ApiBudget {
            remaining: if tick == 5 { 5 } else { API.remaining },
            retry_at: (tick <= 5).then_some(NOW + 5),
            ..API
        };
        let api = complete(now, budget);
        let repositories = BTreeMap::from([
            (repo(1), available(now, 24)),
            (repo(2), available(now, if tick < 12 { 1 } else { 6 })),
            (
                repo(3),
                complete(
                    now,
                    RepositoryBudget::Available {
                        slots: 24,
                        retry_at: Some(NOW + 8),
                    },
                ),
            ),
            (
                repo(4),
                match tick {
                    0..=7 => Observation::Incomplete,
                    8 => available(now - 3, 24),
                    _ => available(now, 24),
                },
            ),
            (repo(5), complete(now, RepositoryBudget::Ineligible)),
        ]);
        let decide = || plan(CAPACITY, now, load, api, &repositories, &requests).unwrap();
        let decisions = decide();
        assert_eq!(decisions, decide());
        assert_eq!(decisions.len(), requests.len());

        match tick {
            0 => assert_eq!(
                decisions[30].1,
                Decision::Deferred(Deferral::RunnerObservation(ObservationIssue::Incomplete))
            ),
            1 => assert_eq!(
                decisions[30].1,
                Decision::Deferred(Deferral::RunnerObservation(ObservationIssue::Stale))
            ),
            2 => assert_eq!(decisions[30].1, Decision::Deferred(Deferral::NoRunnerSlots)),
            3 | 4 => assert_eq!(
                decisions[30].1,
                Decision::Deferred(Deferral::ApiBackoff { retry_at: NOW + 5 })
            ),
            5 => {
                assert_eq!(decisions[1].1, Decision::Candidate);
                assert_eq!(
                    decisions[2].1,
                    Decision::Deferred(Deferral::RepositoryBackoff { retry_at: NOW + 8 })
                );
                assert_eq!(
                    decisions[3].1,
                    Decision::Deferred(Deferral::RepositoryObservation(
                        ObservationIssue::Incomplete
                    ))
                );
                assert_eq!(
                    decisions[4].1,
                    Decision::Deferred(Deferral::RepositoryIneligible)
                );
                assert_eq!(
                    decisions[6].1,
                    Decision::Deferred(Deferral::NoRepositorySlots)
                );
                assert_eq!(decisions[30].1, Decision::Candidate);
                assert_eq!(decisions[35].1, Decision::Deferred(Deferral::NoApiWrites));
            }
            8 => assert_eq!(
                decisions[3].1,
                Decision::Deferred(Deferral::RepositoryObservation(ObservationIssue::Stale))
            ),
            _ => {}
        }

        let occupied = requests
            .iter()
            .filter(|request| {
                matches!(
                    request.state,
                    Uncertain | Unknown | PreviouslySubmitted(Submitted | Queued | Running)
                )
            })
            .count() as u32;
        let mut admitted = 0;
        for (request, (id, decision)) in requests.iter_mut().zip(decisions) {
            assert_eq!(request.id, id);
            request.state = match (request.state, decision) {
                (RequestState::Unclaimed, Decision::Candidate) => {
                    assert!(
                        sent.insert(id.to_string()),
                        "duplicate simulated send for {id}"
                    );
                    admitted += 1;
                    if lost_reply.is_none() {
                        lost_reply = Some(id);
                        Uncertain
                    } else {
                        PreviouslySubmitted(Submitted)
                    }
                }
                (PreviouslySubmitted(state), Decision::PreviouslySubmitted(reported)) => {
                    assert_eq!(state, reported);
                    PreviouslySubmitted(match state {
                        Submitted => Queued,
                        Queued => Running,
                        Running if tick < 12 && request.repository == repo(2) => Running,
                        Running | Completed => Completed,
                    })
                }
                (Uncertain, Decision::Deferred(Deferral::SubmissionUncertain)) => Uncertain,
                (Unknown, Decision::Deferred(Deferral::RequestUnknown)) => Unknown,
                (RequestState::Unclaimed, Decision::Deferred(_)) => RequestState::Unclaimed,
                case => panic!("unexpected decision for {id}: {case:?}"),
            };
        }
        assert!(admitted <= budget.remaining - budget.reserved_for_reads);
        assert!(admitted <= 24_u32.saturating_sub(outside + occupied));
        if tick == 5 {
            assert_eq!(admitted, 2);
        }
    }

    assert_eq!(sent.len(), 394);
    assert_eq!(lost_reply, Some(id(2)));
    for request in &requests {
        let expected = match request.id {
            value if value == id(1) || Some(value) == lost_reply => Uncertain,
            value if value == id(6) => Unknown,
            _ if request.repository == repo(5) => RequestState::Unclaimed,
            _ => PreviouslySubmitted(Completed),
        };
        assert_eq!(request.state, expected, "final state for {}", request.id);
    }
}
