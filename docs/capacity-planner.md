# Offline capacity planner

The planner is a Rust library API. The CLI submits individual public checks.

The [P4 admission planner](../src/actions/admission.rs) takes an ordered roster and returns
one decision per request ID. It considers one pool of standard Actions runners and one
shared API budget at a time. Callers supply any policy or workflow limits as remaining
admissions for each repository. Requests that hit a repository limit, retry deadline, or
eligibility restriction leave room for requests later in the roster.

The runner ceiling covers unrelated load, including visible work from competing clients.
Leave unrelated load out of the roster, and include all of this client's outstanding work
that shares the pool. The planner subtracts the CI headroom, unrelated load, and the runner
demand of claimed or potentially claimed requests. Submitted, queued, running, and unresolved
requests hold capacity until there is verified evidence that releases it. A parent that
must run alongside an uncounted child needs two slots. Previously submitted and completed
requests retain their own decisions. Duplicate IDs or headroom above the ceiling reject
the entire input.

Supply complete observations with their timestamps and an explicit maximum age. Unknown,
partial, stale, and future-dated observations defer new candidates in the affected scope.
With a complete pool observation, a partial repository page can hold that repository while
others make progress. Keep existing claims and bound attempts in the roster when pages are
missing. Only a verified absence of a local journal claim yields `Unclaimed`. An accepted
request with a lost reply stays `Uncertain`, including after an empty run list.

Each candidate uses one planned write from the shared API budget after the read allowance.
An API backoff applies across the pool. A repository backoff applies to that repository.
At the retry deadline the supplied budget still applies. Provide a refreshed API observation
after a reset to resume admissions. Plans use the supplied clock and perform no I/O.

Treat candidates as advice for the current snapshot. Recheck policy and use the existing
journal-backed submission path for each candidate. The atomic journal claim controls
submission. A stale plan can still recommend an ID during a race, and separate clients
can see the same spare capacity.

## Run the offline demonstration

```sh
cargo test --locked --test capacity
```

The simulation follows 500 synthetic requests across five repositories under a simulated
29-slot ceiling with five slots of CI headroom. It checks every ID on every pass and limits
each round by runner demand and API budget. A separate Unix fixture reopens a real local
journal after a synthetic lost reply and checks that replay produces only one mock dispatch.

The 500 figure is the number of simulated requests. Live GitHub concurrency and cost
require an approved stress test. Production integration, multi-client reservations,
child orchestration, and comparisons with matrix jobs remain for later review.
