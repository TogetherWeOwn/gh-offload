# Public Actions workflow template

[The template](../templates/actions/gh-offload.yml) is inactive. It accepts disposable repository checks whose command, arguments, and output are approved for publication. GitHub can expose dispatch inputs, run metadata, and logs. Review the data before submitting it.

## Render and inspect locally

The Rust example uses a synthetic repository, numeric IDs, and commit. Both commands print to standard output.

```sh
cargo run --locked --example actions_template -- workflow > /tmp/gh-offload-example.yml
actionlint /tmp/gh-offload-example.yml
cargo run --locked --example actions_template -- request
```

[The library](../src/actions/workflow.rs) exposes `WorkflowPolicy::new`, `render`, and `encode_request`. Give the policy the canonical GitHub repository name, its numeric ID, one allowed actor ID, and the default branch. The policy can pin a separately reviewed public source commit. A policy without that pin accepts the default branch commit that ran the workflow as the source. It refuses other source commits.

A future dispatch client must authenticate the caller, confirm that GitHub reports the repository as public, and verify that the default branch contains the approved rendered workflow at the resolved commit. It must also confirm that the selected source is public in that repository. Treat a moved ref or changed policy as a refusal. The encoder checks the request against the supplied policy. The client owns remote verification and approval to publish.

## Dispatch body

The workflow path is `.github/workflows/gh-offload.yml`. Serialize `Dispatch` as the body of the GitHub workflow dispatch request. Its `ref` is the policy's default branch. Its two string inputs are `marker` and `request`. Use a random journal ID as the marker. GitHub sets the title to `gh-offload <marker>` before code runs. The encoder emits only lowercase hexadecimal there. A caller bypassing the encoder can put arbitrary text in that input, so the workflow title alone is insufficient evidence of approval or execution.

The `request` input is a UTF-8 JSON object encoded as a string. The helper refuses duplicate or unknown fields.

| Field | Accepted value |
| --- | --- |
| `version` | Integer `1`. |
| `publication` | String `public`. |
| `repository_id`, `actor_id` | The policy's numeric IDs as decimal strings. |
| `workflow_ref` | The canonical `owner/repo/.github/workflows/gh-offload.yml@refs/heads/BRANCH`. |
| `workflow_sha` | The exact reviewed default branch commit as 40 lowercase hex digits. |
| `source_sha` | The exact approved source commit as 40 lowercase hex digits. |
| `marker` | 32 lowercase hex digits matching the separate `marker` input. |
| `issued_at`, `expires_at` | Nonnegative integer Unix seconds. The helper requires `issued_at <= now < expires_at` and a window of at most 900 seconds. |
| `argv` | One to 64 strings. The first is a nonempty executable and cannot start with a hyphen. Subsequent strings can be empty. Each string is at most 4,096 UTF-8 bytes and contains no NUL. |

The inner JSON has an 8,192-byte limit. Use a fresh request ID for each intended check. This workflow refuses GitHub reruns by requiring attempt 1. Distinct dispatches are distinct runs even when their markers match. The client owns submission and recovery.

## Submission and recovery library

`actions::submit` uses the caller's verified policy, numeric workflow ID, and opaque intent ID. Mint a new intent ID if any part of the approval changes, including the command. The library stores both IDs and the expected run metadata in a private journal. It retains neither the dispatch body nor a digest of the command. It compares all stored intent fields when a caller reuses a request ID.

Use the same journal across local processes. It must reside on a caller-controlled Unix filesystem with durable file and directory sync and atomic no-clobber publication. Keep the directory, its ancestors, and its records under the caller's control. The journal cannot protect against a writer who can replace its records, or coordinate submissions across different journals or machines.

`submit` reserves the request ID before sending once. A crash after the reservation can leave a claim for a request that never reached GitHub. All responses other than a valid HTTP 200 acknowledgement leave the outcome uncertain. `actions::recover` looks up the requested ID without a command or another dispatch. A saved binding always refers to attempt 1.

If a concurrent lookup and the dispatch acknowledgement identify different runs, the journal retains both observations. Later calls report a conflict, even after a restart. Inspect the runs in GitHub before deciding how to proceed. Neither submission nor recovery chooses between conflicting run IDs.

Recovery scans the workflow listing for runs created between claim time and expiry. It requires a consistent count below GitHub's 1,000-result search cap and exactly one matching title and run identity across all pages. The search assumes a synchronized local clock and that GitHub has made the run visible. A listing is not a snapshot. Later reads can resolve delayed visibility, and an empty or ambiguous scan leaves the claim uncertain. The head SHA and run metadata identify the dispatch candidate. Execution and the checked-out source require separate evidence.

The transport is injectable and has no live implementation. Its contract pins REST version `2026-03-10`. An adapter must verify the authenticated endpoint and pagination links and disable redirects and implicit POST retries. The synthetic tests exercise process exit, persistent recovery, and concurrent claims without contacting GitHub. See the [REST dispatch contract](https://docs.github.com/en/rest/actions/workflows#create-a-workflow-dispatch-event) and the [workflow listing contract](https://docs.github.com/en/rest/actions/workflow-runs#list-workflow-runs-for-a-workflow).

## Runner behavior

The job uses `ubuntu-24.04` with a 15-minute timeout and read-only contents permission. The reviewed YAML contains the Python helper. The helper uses the runner's installed Python and Git. It checks the public dispatch event, repository ID, allowed actor, attempt, workflow ref, and commit before checking out any source. It fetches the exact commit from the public Git endpoint anonymously. The fetch fails if GitHub requires credentials. It verifies the detached checkout's SHA and checks the deadline again before launch.

The helper launches the approved argument vector directly in the checkout with a small environment. The executable and source must be trusted. The runner is disposable, and this policy depends on the approved actor using public-safe commands and dependencies. A check can invoke its own interpreters or access the network. The template gives it no job token, configured secret, privileged setup, or submodule download.

A refusal or failed setup prints `Task skipped:` with a reason and fails the step with code 78. A launched task reports `Task exited:` and returns the child's exit code. A signal maps to 128 plus the signal number. Runner cancellation or timeout can interrupt reporting. A local check can exercise the helper, but GitHub event delivery, the runner image, and live run reconciliation need a separate approved fixture.
