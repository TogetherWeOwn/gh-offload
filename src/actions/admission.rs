//! Offline admission for independent, single-runner Actions requests.

use std::collections::{BTreeMap, HashSet};
use std::num::NonZeroU64;

use crate::journal::Id;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capacity {
    pub ceiling: u32,
    pub reserved_for_ci: u32,
    pub max_observation_age: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Observation<T> {
    Unknown,
    Incomplete,
    Complete { observed_at: u64, value: T },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationIssue {
    Unknown,
    Incomplete,
    Stale,
    FromFuture,
}

impl<T: Copy> Observation<T> {
    fn fresh(self, now: u64, max_age: u64) -> Result<T, ObservationIssue> {
        match self {
            Self::Unknown => Err(ObservationIssue::Unknown),
            Self::Incomplete => Err(ObservationIssue::Incomplete),
            Self::Complete { observed_at, value } => {
                let age = now
                    .checked_sub(observed_at)
                    .ok_or(ObservationIssue::FromFuture)?;
                if age > max_age {
                    return Err(ObservationIssue::Stale);
                }
                Ok(value)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ApiBudget {
    pub remaining: u32,
    pub reserved_for_reads: u32,
    pub retry_at: Option<u64>,
    pub reset_at: Option<u64>,
}

impl ApiBudget {
    fn writes(self, now: u64) -> Result<u32, Deferral> {
        if let Some(retry_at) = self.retry_at.filter(|&time| now < time) {
            return Err(Deferral::ApiBackoff { retry_at });
        }
        if self.reset_at.is_some_and(|time| now >= time) {
            return Err(Deferral::ApiWindowExpired);
        }
        Ok(self.remaining.saturating_sub(self.reserved_for_reads))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepositoryBudget {
    Ineligible,
    Available { slots: u32, retry_at: Option<u64> },
}

impl RepositoryBudget {
    fn slots(self, now: u64) -> Result<u32, Deferral> {
        match self {
            Self::Ineligible => Err(Deferral::RepositoryIneligible),
            Self::Available { slots, retry_at } => match retry_at.filter(|&time| now < time) {
                Some(retry_at) => Err(Deferral::RepositoryBackoff { retry_at }),
                None => Ok(slots),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub id: Id,
    pub repository: NonZeroU64,
    pub state: RequestState,
    /// Runner demand includes a child that must overlap its parent and is not
    /// already accounted for elsewhere in the input.
    pub runners: RunnerDemand,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunnerDemand {
    One,
    ParentAndChild,
}

impl RunnerDemand {
    fn slots(self) -> u32 {
        match self {
            Self::One => 1,
            Self::ParentAndChild => 2,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestState {
    /// The caller verified there is no local claim for this request.
    Unclaimed,
    /// The local claim state could not be established.
    Unknown,
    /// A claim exists and the outcome remains unresolved, even if a run list is empty.
    Uncertain,
    PreviouslySubmitted(RunState),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RunState {
    Submitted,
    Queued,
    Running,
    /// Completion was verified for the bound attempt.
    Completed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Candidate,
    Deferred(Deferral),
    PreviouslySubmitted(RunState),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Deferral {
    RequestUnknown,
    SubmissionUncertain,
    RunnerObservation(ObservationIssue),
    NoRunnerSlots,
    ChildNeedsSlot,
    RepositoryObservation(ObservationIssue),
    RepositoryIneligible,
    RepositoryBackoff { retry_at: u64 },
    NoRepositorySlots,
    ApiObservation(ObservationIssue),
    ApiBackoff { retry_at: u64 },
    ApiWindowExpired,
    NoApiWrites,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidInput {
    HeadroomExceedsCapacity,
    DuplicateRequest(Id),
}

/// Return one advisory decision per unique request, in input order.
///
/// The runner load covers all work outside this roster in the same capacity
/// pool, including competing clients and queued work. Repository budgets are
/// remaining admissions for the current pass, net of existing workflow load.
/// For a new request, report the first blocker among runner, repository and
/// API budgets, in that order.
/// Supply times in seconds on the same clock. A later plan needs a refreshed
/// view of any claims and API calls made since this one.
///
/// Candidates carry no permission or reservation. Use the existing submission
/// path and its durable journal claim before sending anything.
pub fn plan(
    capacity: Capacity,
    now: u64,
    unrelated_load: Observation<u32>,
    api: Observation<ApiBudget>,
    repositories: &BTreeMap<NonZeroU64, Observation<RepositoryBudget>>,
    requests: &[Request],
) -> Result<Vec<(Id, Decision)>, InvalidInput> {
    let remaining = capacity
        .ceiling
        .checked_sub(capacity.reserved_for_ci)
        .ok_or(InvalidInput::HeadroomExceedsCapacity)?;
    let mut ids = HashSet::with_capacity(requests.len());
    let mut slots = unrelated_load
        .fresh(now, capacity.max_observation_age)
        .map(|load| remaining.saturating_sub(load))
        .map_err(Deferral::RunnerObservation);
    for request in requests {
        if !ids.insert(request.id.to_string()) {
            return Err(InvalidInput::DuplicateRequest(request.id));
        }
        if let Ok(slots) = &mut slots
            && !matches!(
                request.state,
                RequestState::Unclaimed | RequestState::PreviouslySubmitted(RunState::Completed)
            )
        {
            *slots = slots.saturating_sub(request.runners.slots());
        }
    }

    let mut writes = api
        .fresh(now, capacity.max_observation_age)
        .map_err(Deferral::ApiObservation)
        .and_then(|budget| budget.writes(now));
    let mut repo_slots = BTreeMap::new();
    Ok(requests
        .iter()
        .map(|request| {
            let decision = match request.state {
                RequestState::Unknown => Decision::Deferred(Deferral::RequestUnknown),
                RequestState::Uncertain => Decision::Deferred(Deferral::SubmissionUncertain),
                RequestState::PreviouslySubmitted(run) => Decision::PreviouslySubmitted(run),
                RequestState::Unclaimed => {
                    let repo = repo_slots.entry(request.repository).or_insert_with(|| {
                        repositories
                            .get(&request.repository)
                            .copied()
                            .unwrap_or(Observation::Unknown)
                            .fresh(now, capacity.max_observation_age)
                            .map_err(Deferral::RepositoryObservation)
                            .and_then(|budget| budget.slots(now))
                    });
                    match admit(request.runners, &mut slots, repo, &mut writes) {
                        Ok(()) => Decision::Candidate,
                        Err(reason) => Decision::Deferred(reason),
                    }
                }
            };
            (request.id, decision)
        })
        .collect())
}

fn admit(
    demand: RunnerDemand,
    slots: &mut Result<u32, Deferral>,
    repo_slots: &mut Result<u32, Deferral>,
    writes: &mut Result<u32, Deferral>,
) -> Result<(), Deferral> {
    let slots = slots.as_mut().map_err(|reason| *reason)?;
    let needed = demand.slots();
    if *slots == 0 {
        return Err(Deferral::NoRunnerSlots);
    }
    if *slots < needed {
        return Err(Deferral::ChildNeedsSlot);
    }
    let repo_slots = repo_slots.as_mut().map_err(|reason| *reason)?;
    if *repo_slots == 0 {
        return Err(Deferral::NoRepositorySlots);
    }
    let writes = writes.as_mut().map_err(|reason| *reason)?;
    if *writes == 0 {
        return Err(Deferral::NoApiWrites);
    }
    *slots -= needed;
    *repo_slots -= 1;
    *writes -= 1;
    Ok(())
}
