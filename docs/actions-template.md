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

The [public dispatch CLI](cli.md#submit-a-disposable-public-check) authenticates the caller and checks the public repository, the active workflow, the selected source, and the exact installed bytes at the resolved default branch commit. It repeats mutable checks before claiming and sending the request. The encoder checks the request against the supplied policy. GitHub accepts a branch name for dispatch, so the ref can still move between the last check and the POST. The reviewed workflow checks its own SHA before launching the command.

The CLI accepts the exact preceding receipt-only workflow for runs without a public output selection. Selected outputs require the updated template. A repository maintainer can render it with the approved policy, compare it with the installed file, and submit the update through the repository's normal pull request review. Review the rendered workflow bytes, including the upload steps and policy.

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
| `public_outputs` | Optional sorted list of one to eight distinct [public file paths](cli.md#keep-selected-public-files). Omit the field for a receipt-only run. |

The inner JSON has an 8,192-byte limit. Use a fresh request ID for each intended check. This workflow refuses GitHub reruns by requiring attempt 1. Distinct dispatches are distinct runs even when their markers match. The client owns submission and recovery.

## Submission and recovery library

`actions::submit` uses the caller's verified policy, numeric workflow ID, and opaque intent ID. Mint a new intent ID if any part of the approval changes. The library stores both IDs, the expected run metadata, and a salted fingerprint of any output selection in a private journal. The CLI adds a salted command fingerprint to detect different arguments on reuse. The journal omits the raw dispatch body and selected paths.

Use the same journal across local processes. It must reside on a caller-controlled Unix filesystem with durable file and directory sync and atomic no-clobber publication. Keep the directory, its ancestors, and its records under the caller's control. The journal cannot protect against a writer who can replace its records, or coordinate submissions across different journals or machines.

`submit` reserves the request ID before sending once. A crash after the reservation can leave a claim for a request that never reached GitHub. All responses other than a valid HTTP 200 acknowledgement leave the outcome uncertain. `actions::recover` looks up the requested ID without a command or another dispatch. A saved binding always refers to attempt 1.

If a concurrent lookup and the dispatch acknowledgement identify different runs, the journal retains both observations. Later calls report a conflict, even after a restart. Inspect the runs in GitHub before deciding how to proceed. Neither submission nor recovery chooses between conflicting run IDs.

Recovery scans the workflow listing for runs created between claim time and expiry. It requires a consistent count below GitHub's 1,000-result search cap and exactly one matching title and run identity across all pages. The search assumes a synchronized local clock and that GitHub has made the run visible. Later reads can resolve delayed visibility after an empty scan. A conflicting marker or run identity holds the claim for inspection. The head SHA and run metadata identify the dispatch candidate. Execution and the checked-out source require separate evidence.

The CLI sends an authenticated JSON POST directly to GitHub's pinned REST endpoint with version `2026-03-10`. The client disables redirects and makes no automatic POST retries. Recovery verifies pagination links before following a page. Synthetic tests exercise the HTTPS transport, process exit, persistent recovery, and concurrent claims. [REST dispatch contract](https://docs.github.com/en/rest/actions/workflows#create-a-workflow-dispatch-event) and [workflow listing contract](https://docs.github.com/en/rest/actions/workflow-runs#list-workflow-runs-for-a-workflow).

## Runner behavior

The job uses `ubuntu-24.04` with a 15-minute timeout and read-only contents permission. The reviewed YAML contains the Python helper. The helper uses the runner's installed Python and Git. It checks the public dispatch event, repository ID, allowed actor, attempt, workflow ref, and commit before checking out any source. It fetches the exact commit from the public Git endpoint anonymously. The fetch fails if GitHub requires credentials. It verifies the detached checkout's SHA and checks the deadline again before launch.

The helper launches the approved argument vector directly in the checkout with a small environment. It withholds GitHub file-command paths and credentials from the child environment and pauses workflow command processing while the child writes to the public log. The executable and source must be trusted. The runner is disposable, and this policy depends on the approved actor using public-safe commands and dependencies. A check can invoke its own interpreters or access the network.

A refusal or failed setup prints `Task skipped:` with a reason and fails the step with code 78. An ordinary child exit is passed through to the workflow, including exit 78 from a child that ran. A launch failure fails the step with code 78. If the child is signaled, the step uses 128 plus the signal number and the receipt has no numeric exit code. Cancellation or timeout can interrupt reporting. GitHub event delivery and artifact publication need a separate approved fixture.

## Public result receipt

The helper writes one `result.json` file in a fresh directory under the runner's temporary directory, outside the source checkout. The upload step runs after an ordinary check failure if the helper published that file path and the run is still active. The workflow uploads the file as a standard ZIP named `gh-offload-result-v1-<run_id>-<attempt>` using the pinned [upload-artifact v7.0.2 action](https://github.com/actions/upload-artifact/releases/tag/v7.0.2). The ZIP must contain only `result.json` at its root. The ZIP limit is 256 KiB and the uncompressed JSON limit is 16 KiB.

The artifact requests one day of retention. Download it before expiry. Treat artifacts in the public repository as public data because readers with repository access can retrieve them. Retained artifacts can use Actions artifact storage under the account's plan. [GitHub artifact access](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts), [GitHub Actions storage usage](https://docs.github.com/en/billing/concepts/product-billing/github-actions).

The [version 1 schema](../schema/result-v1.json) defines the receipt structure. Here is a receipt for a child that exited with code 17.

```json
{
  "schema_version": 1,
  "request_id": "req_0123456789abcdef0123456789abcdef",
  "repository_id": "123",
  "actor_id": "456",
  "run_id": "789",
  "attempt": 1,
  "job": "public-check",
  "workflow_sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "source_sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
  "outcome": {"state": "exited", "exit_code": 17}
}
```

The request ID is `req_` followed by the 32 lowercase hexadecimal digits of the dispatch marker. The three GitHub IDs are positive decimal strings without leading zeros. `attempt` is a positive integer. Both commit SHAs are 40 lowercase hexadecimal digits. `outcome` is exactly one of the following objects.

| State | Other fields |
| --- | --- |
| `exited` | `exit_code`, an integer from 0 to 255. |
| `start_failed` | None. The approved child could not be launched. |
| `signaled` | None. The child terminated on a signal. |

The receipt contains only the fields above. The approved command, arguments, and output remain public through the dispatch and logs. A skipped preflight can leave no receipt. Cancellation, expiry, and failed collection can also leave the child outcome unknown. A workflow conclusion and its log lines cannot supply an exit code in place of a verified receipt.

After verifying the artifact metadata, transfer digest, and ZIP layout, pass the member bytes to `result::ExpectedReceipt::validate`. Build the expected identity from the saved claim and the independently verified run attempt. The validator rejects duplicate or unknown fields and returns a typed `TaskOutcome` only when the identity and outcome are valid. A matching digest verifies the transfer. The approved executable and source remain part of the trust boundary.
