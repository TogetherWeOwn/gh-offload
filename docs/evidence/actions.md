# P0 Actions checkpoint probe

[The fixture](../../experiments/actions/checkpoint.yml) writes a fixed 25-byte file,
records the task's exit code in a separate file, and fails the first job with
exit 17. A second standard Ubuntu job downloads that attempt's artifact and
checks the file against a fixed SHA-256 digest. The expected workflow conclusion
is `failure`. The probe passes only when the task fails with 17, upload succeeds,
and the second job verifies the restored bytes.

## Prepare and dispatch

1. In the repository designated by the lead, install `checkpoint.yml` at
   `.github/workflows/checkpoint.yml` on its default branch through the fixture
   repository's normal approval process. Use the approved ref and verify its
   commit contains exactly the fixture. The copy under `experiments/` is inactive.
2. Before dispatch, record the repository, workflow ID and path, ref, expected
   commit SHA, dispatch actor, and UTC submission time. Generate and record a
   fresh `marker=$(openssl rand -hex 16)`. GitHub displays the input in the run
   title before shell validation. Use only a newly generated, non-secret marker.
3. With the lead's live-test approval, send one POST with an authorized GitHub
   CLI login. Set `repo` to the designated `OWNER/REPO` and `ref` to the approved
   default branch. Record the HTTP status, returned run ID, and initial attempt
   (1). GitHub documents HTTP 200 with a run ID and URLs for this API version.
   [Dispatch API](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10#create-a-workflow-dispatch-event)

   ```bash
   jq -n --arg ref "$ref" --arg marker "$marker" '{ref:$ref, inputs:{marker:$marker}}' |
     gh api -i -X POST -H 'X-GitHub-Api-Version: 2026-03-10' \
       "repos/$repo/actions/workflows/checkpoint.yml/dispatches" --input -
   ```

If the acknowledgement is lost, keep the same recorded intent and use GET
requests only. Page through the expected workflow's runs in the submission
window and match the exact title. Check the full candidate set before filtering
by actor, branch or commit. Filtering first can hide a conflicting marker.
Require exactly one match. Confirm the repository and head repository, workflow
ID and path, dispatch event, branch, expected SHA, actor, triggering actor, first
attempt and UTC creation time. A rerun cannot establish the original binding.
If the run was already bound before a rerun, inspect the saved first attempt.

```bash
gh api --paginate -X GET -H 'X-GitHub-Api-Version: 2026-03-10' \
  "repos/$repo/actions/workflows/checkpoint.yml/runs" \
  -f created="$from..$to" -f per_page=100 |
  jq --arg title "P0 checkpoint $marker" '.workflow_runs[] | select(.display_title == $title)'
```

Set `from` and `to` to UTC bounds around the submission. The command displays
candidates only. Repeat the GET within the approved observation window if the
listing lags. A failed, incomplete or capped listing leaves the dispatch
unresolved, as do zero, conflicting or multiple matches. Keep the receipt and
do not resubmit it.
For a lost-acknowledgement trial, withhold the response from the operator doing
the lookup and compare their recovered ID with the retained response afterward.

## Verify the first attempt

Set `run` to the bound run ID. Save these responses while the artifact exists.

```bash
api() { gh api -H 'X-GitHub-Api-Version: 2026-03-10' "$@"; }
api "repos/$repo/actions/runs/$run/attempts/1"
api "repos/$repo/actions/runs/$run/attempts/1/jobs"
api --paginate "repos/$repo/actions/runs/$run/artifacts"
```

- Require a completed workflow with conclusion `failure`. Require two distinct
  job IDs, each with label `ubuntu-24.04`. **Fail and save** must fail with
  **Validate fixture request** successful, **Run synthetic task** failed, and
  **Upload checkpoint** successful. Require **Restore and verify** and all
  three of its fixture steps to succeed. A skipped or missing step fails the
  probe regardless of the run conclusion. GitHub provisions a fresh VM per
  standard Ubuntu job. [Hosted runners](https://docs.github.com/en/actions/how-tos/manage-runners/github-hosted-runners/use-github-hosted-runners)
- In the first job's attempt-specific log, confirm `run_id=<run> attempt=1 task_exit=17`
  and GitHub's process-exit diagnostic. Confirm the second job logs
  `run_id=<run> attempt=1 restored_task_exit=17` after the payload checksum.
  View the jobs from the attempt's Jobs API response to avoid switching to a
  newer attempt.
- Match the artifact named `checkpoint-<run>-1` to the run. Record its artifact
  ID, size, archive digest, `created_at`, `expires_at`, and `expired`. The workflow
  requests one day of retention. Use the API's actual expiry. Download the named
  artifact as a repository reader before expiry and compare both files with
  their expected contents.

  ```bash
  set -euo pipefail
  verify_dir=$(mktemp -d)
  gh run download "$run" -R "$repo" -n "checkpoint-$run-1" -D "$verify_dir"
  printf 'gh-offload P0 checkpoint\n' | cmp - "$verify_dir/payload.txt"
  printf '17\n' | cmp - "$verify_dir/exit-code.txt"
  ```

- For each approved visibility, record whether a signed-out request can list
  the artifact metadata and whether it can download the archive. Compare with
  the signed-in reader's download. Record status codes without saving signed
  redirect URLs. Public metadata or reader downloads are compatible with this
  fixture because both files are synthetic.
  [Artifact API](https://docs.github.com/en/rest/actions/artifacts?apiVersion=2026-03-10)
- Record one row per attempt with repository visibility, workflow SHA, run and
  attempt, runner labels and job IDs, outcome, artifact ID and bytes, and observed
  usage or billing class. Record caller dispatch and lookup elapsed time
  separately from provider timestamps. Use run creation, run start, job start,
  and step start/end timestamps to describe wait, setup, command, upload, download,
  and verification. The Jobs API gives second-level timestamps and may round
  short steps to zero. Report queue and provisioning together where the timestamps
  cannot isolate them. Record the first time a GET sees the artifact, if sampled,
  as an observation bound. Report missing timings and unavailable cost data as
  unknown. [Attempt Jobs API](https://docs.github.com/en/rest/actions/workflow-jobs?apiVersion=2026-03-10#list-jobs-for-a-workflow-run-attempt)

## Evidence before live testing

- Verified the two commit pins against the official Git tags and inspected their
  action manifests. The download action supports same-run retrieval without an
  explicit GitHub token. The upload action supports one-day retention.
  [Upload v7.0.2](https://github.com/actions/upload-artifact/tree/cf430e030ddbb5b0abf93d22962f4752f3646cd9)
  [Download v8.0.2](https://github.com/actions/download-artifact/tree/9000827ccba6bdab643e8b6fd33ac0654aef8333)
- Read-only observation on 2026-12-31. The public canary's attempt 1 Jobs GET
  returned HTTP 200 without authentication. Its admission step failed and its
  check was skipped. The step records had second-level start and end timestamps.
  [Canary attempt](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139/attempts/1)
- For an existing artifact in the public upload action repository, an
  unauthenticated metadata GET returned 200 and the archive GET returned 401.
  The metadata exposed size, digest, an expiry timestamp, and the owning run ID.
  [Artifact metadata](https://api.github.com/repos/actions/upload-artifact/actions/artifacts/11475405383)
- The offline check runs the workflow's shell blocks with separate temporary
  runner directories and simulates file transfer. It checks admission, actual
  process exit, the saved status, and successful, missing, and corrupted
  restores. Run it with Python 3 and PyYAML. Use actionlint for workflow syntax.

  ```bash
  python3 experiments/actions/check_fixture.py
  actionlint experiments/actions/checkpoint.yml
  ```

No live fixture was installed or dispatched for this change. GitHub scheduling,
artifact handoff and expiry, private visibility, lost-response reconciliation,
and billing for this fixture await live evidence.
