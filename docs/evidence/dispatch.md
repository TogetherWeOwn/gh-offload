# P0 dispatch recovery

The probe models one logical request. It records ambiguous submission before sending the
single simulated POST. Repeated submission returns the recorded state. Recovery calls
only the workflow run listing. It binds a run after the listing yields one validated
marker match across all pages.

## Response fixtures

The request uses `X-GitHub-Api-Version: 2026-03-10`. The synthetic 200 body uses
`workflow_run_id`, `run_url`, and `html_url`. The probe checks both URLs against the
request repository and returned ID. The list body uses `total_count` and
`workflow_runs`. Each synthetic run uses the response fields the probe reads. The
transport fixture supplies the next page number that a real adapter would read from
the `Link` header. See the [pinned REST schema][schema] and [workflow run examples][runs].

| POST observation | Probe state |
| --- | --- |
| 200 with run 421 and consistent URLs | Returned run 421 |
| 403 or 429 with a GitHub-shaped error body | Refused by the fixture response |
| 202, 204 or 503 | Ambiguous with the original status |
| No reply | Ambiguous without a reply |
| Malformed JSON, wrong ID field or URLs pointing to a different run | Ambiguous with a malformed reply |
| 403 with an HTML body | Ambiguous with a malformed reply |

The refusal fixtures assume a direct, authenticated GitHub response. A JSON error
body alone cannot establish its origin. Every response case checks one simulated POST
across the initial call and a repeated submission.

## Dropped reply examples

The fixed marker is `gh-offload request synthetic-51d768ea`. Recovery checks the exact
`display_title`, repository ID, workflow ID and path, dispatch event, actor and
triggering actor IDs, first attempt, head branch, head SHA and creation window.
The [public canary record](https://api.github.com/repos/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139)
reports the workflow file in `path` and the branch separately in `head_branch`.
Two branches may point at the same commit, so the probe requires both to match
and refuses to adopt a run with a missing branch.

| Listing after the dropped reply | Probe result |
| --- | --- |
| Unrelated run on page one, run 421 with the marker on page two | Recovered run 421, attempt 1 |
| Empty result or two unrelated runs with the same commit, title and creation second | Absent. Submission stays ambiguous and a later read can recover it. |
| Runs 421 and 422 both carry the marker on different pages | Conflict. Submission stays ambiguous. |
| Marker matches but repository, workflow, actor, event, SHA or time differs | Conflict. Submission stays ambiguous. |
| Marker belongs to attempt 2 of run 421 after a rerun | Conflict. Submission stays ambiguous. |
| Page missing, malformed, rate limited, repeated, inconsistent or at the search cap | Incomplete. Submission stays ambiguous. |

The tests count one initial simulated POST and zero additional POSTs through recovery
and repeated submission for each fixture. A complete scan requires a stable count and
unique run IDs across all pages. The probe treats a capped scan as incomplete because
a competing marker may be outside the returned results.

## Reproduce

Run from the repository root with Rust and Cargo installed.

```sh
cargo test --locked --manifest-path experiments/dispatch/Cargo.toml
```

All six integration tests passed locally on the initial probe commit
`70c9371dbc58b518e9a92ae89625e8ced26feccc`. The branch checks were added later.

## Evidence still needed

The probe exercises in-memory request state and synthetic HTTP records. A durable
journal must claim the request before the POST and restore that claim after process
failure. The probe models neither journal persistence nor coordination across callers.

A live test remains necessary to verify the marker appears as expected, the run becomes
visible after a dropped reply, and the listing exposes the expected ref, actor and
attempt. A complete-looking listing can still miss a run during concurrent changes
or delayed visibility. The listed path and head SHA are fixture checks. They do not
establish an immutable workflow revision or the SHA the job checks out. Live transport,
redirect policy, pagination header parsing, queue timing, costs and job execution
remain unverified. The base commit has no dispatch implementation to benchmark.

[schema]: https://github.com/github/rest-api-description/blob/f6e4f83cce295bae027f1e53bb6d36c97c945f5e/descriptions/api.github.com/api.github.com.2026-03-10.json
[runs]: https://docs.github.com/en/rest/actions/workflow-runs?apiVersion=2026-03-10
