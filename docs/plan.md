# Release plan for gh offload

**Public preview.** The Rust CLI can inspect GitHub metadata and preview setup. On Unix it can open an explicitly approved draft setup pull request and submit or recover an approved disposable public check against an installed workflow. [Live public checks](evidence/public-checks.md) cover a native snapshot, cancellation, selected files and a small batch. Public Codex jobs have returned patches. Private execution, larger workloads and the remaining acceptance trials still need evidence. The checkboxes below track complete milestones.

Start with [the preview commands](cli.md), [the planned command contract](design.md), [platform evidence](research.md), or [the revised engineering brief](brief.md).

## The experience to build

Give the agent a goal such as “Fix the failing Rust test, run the suite and open a pull request.” It should check that the project is ready, choose the saved tools for that task and work independently with the permissions it needs. You can close the terminal. When you return you should see the result, the pull request if one was made, and any unfinished steps. You can follow the details privately while it works.

If the test fails or the agent needs a decision, keep the work automatically and explain what happened. When you return, restore the latest verified save on a fresh machine. Report any time after the last save honestly. This avoids paying for a runner to wait for a reply. Live steering can be evaluated after this works reliably. Keep GitHub approval rules in place.

Protect unpublished work with a private destination in the owner's account. Try Cloudflare R2 first because downloads can be frequent and the caller may be offline. GitHub still runs every task. Run the unmodified official client on the GitHub runner. Check that the provider supports subscription sign-in for the project and that the job protects private output before sending a prompt. Never charge for an API as a substitute.

## Delivery order

Each row below owns its listed files, corresponding tests and manual page. Branch from main once the listed dependencies have landed. Review shared command and result formats before dependent work.

| ID | Depends on | What a reviewer can do |
| --- | --- | --- |
| P0 | Current main, after plan approval | Compare GitHub's actual capabilities against the proposed contract |
| P1 | P0 | Run the standalone binary locally and preview a request |
| P2 | P1 | Compose minimal task templates and save local setup revisions |
| P3 | P1 | Submit and recover an Actions command |
| P4 | P3 | Schedule independent jobs and batches within available capacity |
| P5 | P3 | Observe jobs and collect verified results |
| P5a | P5 | Keep task details and private output out of public logs |
| P6 | P5a | Save and restore project checkpoints |
| P7 | P2, P5 | Reuse setup on fresh runners |
| P8 | P6 | Preserve source identity and transfer selected local work |
| P8a | P5a | Use Git, GitHub CLI and the API directly inside an authorized task |
| P9 | P7, P8, P8a | Run subscription-backed official agents where supported |
| P9a | P4, P9 | Dispatch a child task from an equipped agent |
| P10 | P9a | Verify and package the first release |

P2 and P3 can proceed independently, then P4 and P5. P7 can proceed alongside P5a. P6 and P8a can proceed independently. P0 reports evidence before the design is fixed. The owner has authorized autonomous implementation and merging of current and future gh-offload pull requests. Continue through the plan without requesting individual merge approvals.

## Merge and release policy

- Have a non-author review the exact head against the current base, exercise the change, and record the evidence. Keep private evidence private.
- Resolve blocking findings, preserve existing review requests and holds, and verify all required checks before merging. Recheck any changed head. Respect branch and deployment protections.
- This standing authorization covers merging. It does not change task permissions, cost limits, deployment approvals, or the separate approval required to publish a release.

## Decisions for review

### Confirmed requirements

* **Standalone.** Ship a portable Rust executable, `gh-offload`. Preserve the requested `gh offload` spelling for people who install it as a GitHub CLI extension. The standalone path must work without GitHub CLI, a particular host, an existing router, an AI agent, a Docker installation on the caller, or a resident local service.
* **Actions only.** Use standard GitHub-hosted runners for public and private projects. Maximize the value of free public compute. Aim for 500 simultaneous jobs where account capacity permits. Use each repository for its own development work. See [limits and billing](research.md#capacity-and-cost).
* **Recoverable work.** Preserve as much approved project state as practical after the runner is gone. Keep setup reuse and recovery separate. A later job can restore a checkpoint. A finished runner cannot resume a running process.
* **Flexible setup.** Each repository can use multiple minimal templates. Give builds, service-backed tests and repeated agent tasks equal weight. Avoid installing tools or starting services a task does not need.
* **Task authority.** Support arbitrary development commands. An authorized agent can take the necessary steps to finish its assignment, including using Git, GitHub CLI and the API to push branches, open PRs and follow CI. Avoid a fixed outcome menu. Honor repository rules and existing human approvals.
* **Subscription use.** Trust the approved job and its selected code. Only the unmodified official client makes provider requests with its subscription. Protect credentials from publication. Verify subscription billing and never fall back to paid APIs.
* **Observability.** Give the authorized caller the most detail available. Keep confidential inputs, output and unpublished work out of public logs and artifacts. Make any gaps in live or saved data visible.

### Recommended defaults

These are engineering recommendations for the review draft. Validate them with the experiments below. Planning grants no authority to spend money, launch work or provide credentials.

| Decision | Recommendation | Consequence |
| --- | --- | --- |
| D1. Capacity | Select standard Linux runners first. Allow callers to set a ceiling and leave room for ordinary CI. | Quotas and queue availability govern actual parallelism. |
| D2. Installation | Detect missing setup and offer one guided pull request per project. Find any existing setup request, show who can approve it and recheck after merge. | Ordinary changes to task templates need no new workflow PR. |
| D3. Local edits | Default to the exact version on GitHub. If local work differs, pause and explain what the job would miss. Let the caller use GitHub's copy, include reviewed files privately or stop. | Send unpublished files only over an approved private path. |
| D4. Snapshot | Save an immutable local revision for each task setup. Use prepared images where measured. | Reuse tools across commits independently of credentials and project state. |
| D5. Recovery | Automatically save each result, logs and declared reports. Preserve editing work during execution and on failure. | Retain unresolved work and its restore dependencies. Show the last verified save and any gap. Never depend on the caller staying online. |
| D6. Spending | Allow eligible standard public compute. Check the owner's configured spending limits for private compute, storage and overages. Do not incur unapproved charges. | Show known payer, limits and unknown charges. A private repo never becomes public to save money. |
| D7. Identity | Support approved GitHub user and GitHub App credentials directly. Keep provider credentials separate. | No dependency on a pre-existing sign-in on a particular host. |
| D8. Agents | Start with independent assignments and checkpoint-based follow-ups. | Live steering needs a private two-way channel and consumes runner time while waiting. |
| D9. Privacy | Start with private Cloudflare R2 and a small access service. Benchmark S3 on the same recovery cases. | Public reporting for protected tasks is limited to safe status and GitHub metadata. Block protected jobs without a verified private destination. |
| D10. Distribution | Test Linux, macOS and Windows clients. Provide binaries for supported architectures. | No integration with an existing routing tool. Publish a tested support matrix. |
| D11. Speed | Compare the three workload classes separately. | A faster build cannot hide slower service startup or agent recovery. |
| D12. Child jobs | Include optional child dispatch for selected templates. Default to one level, one child and the parent's remaining overall budget unless policy allows more. | Every child needs independent authorization, tools and recovery records. |

Keep this table and [the design](design.md) aligned as evidence changes. Confirm licensing before distributing binaries.

## Evidence required for each change

Use `poteto-mode` throughout implementation, starting with P0. Apply other pstack skills as needed. For example, use `architect` when defining interfaces, `benchmark-checklist` when measuring performance and `technical-writing` when documenting commands.

Use the [WWD skillpack](https://github.com/TogetherWeOwn/wwd-skillpack) alongside pstack. Question each added step with `wwed`, establish the simplest verifiable design with `wwpd` and check experimental claims with `wwdd`. Planning used WWD revision `95508945959fb0b10a493b533e65b4f67a41a4cd`.

Each section has a local check, a live check, and a performance check. These are future verification tasks. Keep the project's normal CI, access controls and review rules. Only use approved fixture repositories, synthetic inputs and authorized budgets. Public fixtures must contain nothing confidential. Never replay a real user's unknown job to gather evidence.

Before changing a measured path, capture the same scenario on its base commit. For a new operation, use the direct GitHub CLI or REST equivalent and record the absence of an earlier CLI baseline. Alternate baseline and candidate at least five times each where budget permits. Record one row per attempt with the source, setup digest, cache state, provider IDs, timing stages, outcome, byte counts and observed usage. Split queue, provisioning, setup, command and collection time. Measure operator wait time separately from provider execution. Report the median and range, failures, retries, and missing receipts. Verify that the command actually ran. A noisy or incomplete comparison is inconclusive.

The thresholds below are **proposed review budgets**. No release benchmarks have run. Compare equivalent work and output. A missed budget requires investigation and a recorded decision. A privacy leak, an unintended write, a duplicated submission, or a false success blocks release.

### P0. Prove the platform assumptions

- [ ] Start from approved main. Limit changes to `experiments/` and `docs/evidence/`. Put temporary workflows only in authorized fixture repositories.
- [ ] Compare dispatch with recovery after a deliberately dropped acknowledgement. Verify the runner label, billing class, artifact expiry and visibility. Assess each provider's subscription rules and public output handling before testing any real account.
- [ ] **Local.** Replay sanitized response fixtures for HTTP 200, 202, 403, 429 and no response. Distinguish accepted, refused and unknown outcomes. Model a private-store outage and a public log leak with synthetic data.
- [ ] **Live.** In approved public and private fixtures, run a marker command returning 17. Recover its exact run and attempt. Save a synthetic checkpoint, restore on a fresh runner and compare file hashes. Record costs. Keep real credentials out of these probes.
- [ ] **Performance.** Time direct REST requests, empty job setup and checkpoint transfer. Reject more than one mutating submission for a single normal request or a blind resubmission after a lost reply.
- [ ] Report which cases are supported, blocked by provider policy or unproven. Compare the recommended storage options in an authorized test account using only synthetic objects and an approved budget. Measure setup, restore time, transfer cost and request volume. Record the choice and assumptions.

### P1. Preview one typed request

- [ ] After P0, create `Cargo.toml`, `Cargo.lock`, `src/{main,lib,cli,request,policy,output,journal}.rs`, `src/github/`, `tests/cli/` and the package's own CI checks.
- [ ] Talk to GitHub over HTTPS directly. Offer an explicit repository and revision without a local checkout. Expose `doctor`, `--dry-run`, terminal, JSON and JSON Lines modes. Resolve account, repository, visibility, source, requested executable, billing class and acknowledgements. Persist request identity before mutations.
- [ ] **Local.** Test empty and quoted arguments, Unicode, missing auth, unsupported hosts, stale policy, ambiguous repositories, simultaneous requests and journal interruption. Verify output schemas and no secret-bearing diagnostics.
- [ ] **Live.** Install a standalone binary on a clean client without GitHub CLI. Dry-run an ordinary build. Confirm no workflows, branches or provider calls were created. Compare with the optional extension invocation.
- [ ] **Performance.** Compare an offline dry run with the base CLI startup. Investigate more than 150 ms median added local time or any network call in offline mode.

### P2. Save a local snapshot

- [ ] After P1, own `src/snapshot/`, `schema/snapshot-v1.json`, and `examples/snapshots/`.
- [ ] Implement local create, list, show and remove. Compose reusable components into repository-specific templates. Show the resolved installation list and digest. Do not execute setup during creation or inspection.
- [ ] **Local.** Test two repositories with different definitions of the same name. Equivalent resolved inputs have the same digest. Changing a declared dependency changes it. Reject conflicting versions, cycles, escaping paths and inherited secrets. Updating a name cannot change an active revision.
- [ ] **Live.** Create the example in two clean user directories with different environment values. Compare revisions. Remove the name and verify a retained request still identifies its exact revision.
- [ ] **Performance.** Compare with reading the same fixture on the base. For a 100 KiB manifest, investigate over 200 ms median local overhead or any unrequested network, Docker or registry call.

### P3. Dispatch a command once

Local synthetic HTTPS tests exercise draft setup creation, dispatch to configured repositories, and recovery. The live and performance trials below are still open.

- [ ] After P1, own `src/actions/{init,dispatch,reconcile}.rs`, `templates/actions/` and the small versioned remote executor in `src/worker/`.
- [ ] Guide first use with a single setup PR. Detect a pending PR, missing rights, disabled Actions, merge or drift without overwriting existing files. Recheck approval before submitting the original job. Enforce the allowed workflow revision, actor, time bound, visibility, source and permissions remotely. Pass literal arguments and verify the checked-out SHA. Use a pinned helper with independently verified bytes.
- [ ] **Local.** Validate generated YAML with actionlint. Test moved refs, missing default-branch workflow, dropped responses, repeated IDs, multiple matches, reruns, malformed requests and literal shell metacharacters.
- [ ] **Live.** Try first use twice. Confirm one setup PR, no early dispatch and no automatic merge. After authorized setup, dispatch two distinct commands on the same commit, then repeat one local request ID. Each distinct marker runs once. Drop one response. Reconcile by the correct marker or return unknown. Verify public and private projects stay separate.
- [ ] **Performance.** Compare with direct dispatch on the same fixture. Require one dispatch POST per new request and zero on recovery. Investigate over one second of median added client time excluding GitHub service time.

### P4. Schedule independent jobs and batches

- [ ] After P3, own `src/actions/{batch,admission,quota}.rs`, the batch workflow template and `tests/capacity/`.
- [ ] Track each request through submission, queue and completion. Compare independent dispatch with grouped matrices for compatible workloads. Respect API quotas, per-workflow limits, policy headroom and cancellation scope.
- [ ] **Local.** Simulate 500 outstanding jobs across repositories with pagination, throttling, competing clients, stale observations, a slow project, mixed permissions and a parent waiting for its last slot. No request may disappear or execute twice.
- [ ] **Live.** Start with a small approved workload. Confirm independent results and cancellation. Increase only within approved real project demand and available capacity. Keep the 500-job claim unverified until demonstrated under real conditions.
- [ ] **Performance.** Compare against direct REST dispatch and monitoring on the same fixtures. Count API calls, concurrent requests, queue delay, active jobs and unused slots. Fail on any lost result, repeated write or ignored server backoff. Never run a synthetic 500-job public stress test by default.

### P5. Return the actual job result

- [ ] After P3, own `src/actions/{observe,logs,artifacts,cancel}.rs`, `src/result.rs`, the result portion of the workflow template, and `schema/result-v1.json`.
- [ ] Implement status, wait, logs, fetch and cancel. Expose the step timeline, delayed output and reconnect instructions in human and structured formats. Bind the receipt to the exact attempt. Separate child exit, workflow failure, collection failure and unknown outcome.
- [ ] **Local.** Cover skipped setup, cancellation races, expired artifacts, redirected downloads, invalid digests, duplicate entries and paths outside the destination. Never forward the GitHub authorization header to another host.
- [ ] **Live.** Compare exit 0, exit 17, a pre-command failure and a cancelled long command. Disconnect the caller, reconnect, and fetch a known binary. Match its digest. Verify no second dispatch and no false green result.
- [ ] **Performance.** Compare direct status and download calls with the wrapper. Investigate terminal-state lag above one configured poll interval plus two seconds, or a second full download of an already verified artifact.

### P5a. Protect detailed task input and output

- [ ] After P5, own `src/private/`, `src/worker/reporter.rs`, the protected workflow path, the optional private access service under `services/storage/`, its owner setup guide and `tests/disclosure/`. Use the D9 prototype selected by P0.
- [ ] Validate the owner, caller, trusted workflow, run and attempt. Prevent public reads and disable body logging. Use a private request and opaque public reference. Authenticate the approved job, capture task output before it reaches GitHub and stream sequenced private events to authorized callers. Provide `logs --follow --verbose` and `--jsonl` with gap detection, tool events and resumable delivery. Restrict the public reporter to fixed status values. No subscription credential is involved in this proof.
- [ ] **Local.** Exercise synthetic markers in arguments, private input, both output streams, tool traces, errors, paths, debug and summary channels. Test a new client discovering old recoveries, a revoked reader and attempted access across repositories. Test a denied identity, wrong attempt, interrupted upload, missing event and duplicate reconnect.
- [ ] **Live.** In an approved public fixture, verify a reader sees no markers in run inputs, names, jobs, logs, annotations, artifacts, check summaries, reruns or diagnostics. Confirm the authenticated client sees the expected details. Simulate storage failure, cancellation and a different job requesting the data. Refuse release if confidentiality depends on masking alone.
- [ ] **Performance.** Compare against unbuffered private capture. Target less than five seconds of added median event delay during healthy operation. Report gaps and dropped events. Require zero disclosure even during backpressure.

### P6. Save and restore checkpoints

- [ ] After P5a, own `src/checkpoint/`, `schema/checkpoint-v1.json` and `tests/recovery/`.
- [ ] Implement automatic recovery, `recover REQUEST`, incremental saves, content verification, atomic completion, expiry reporting and restore into a fresh Actions checkout. Distinguish archive failure from command failure. Protect unresolved work from cleanup. Stop new editing tasks before approved storage fills.
- [ ] **Local.** Cover clean trees with unpushed commits, staged plus unstaged changes, binary files, executable bits, deletions, new files, link escapes, expired or incomplete generations, missing base revisions, tampered manifests, interrupted writes and sensitive file exclusions.
- [ ] **Live.** Create an unpushed commit, edit and save files, export a fixture database, then interrupt the next save. Repeat with an ordinary failed test and an abrupt cancellation. A new job restores the last complete generation, reports the gap and verifies file contents and database state. Recover on a different client with the originating CLI offline. Verify expired ordinary logs leave unresolved work recoverable and private.
- [ ] **Performance.** Compare a full transfer with a small incremental change. Record bytes, time, projected retention cost and largest unprotected interval. Try a one-minute save interval for changed files plus milestones. Measure the actual loss window during upload failure. Reject a successful recovery claim for any incomplete generation.

### P7. Reuse setup on fresh Actions runners

- [ ] After P2 and P5, own `src/runtime/`, `src/worker/setup/`, `tests/parity/` and the setup portion of the workflow template.
- [ ] Resolve a revision on each fresh runner. Run capability checks, native setup or a digest-pinned container. Support optional services, readiness deadlines, cache restoration and per-run cleanup. Report missing capabilities before launching the workload.
- [ ] **Local.** Test cache-key changes, missing images, incompatible platforms, service timeout, unauthorized mounts and conflicting resource names.
- [ ] **Live.** Verify a Rust build installs no agent, a review setup starts no database and only the database test starts Postgres. Repeat across fresh runners with a cold cache, a warm cache and a changed lockfile. Compare results and observed versions.
- [ ] **Performance.** Compare native setup, warm cache and pinned image separately for Rust checks, service-backed tests and repeated agent setup. Revisit with actual provider runs in P9. Measure cold and warm delay, bytes and cost. Prefer the simpler path unless the alternative improves median warm time by at least 15% beyond noise with equal results. Investigate cold regressions over 20% in any class.

### P8. Preserve source and local edits

- [ ] After P6, own `src/source/`, `src/patch/` and `tests/source/`.
- [ ] Explain missing work and offer the three D3 choices. Resolve the exact source once. Handle unattended ambiguity explicitly. Provide isolated worktrees, a file preview, base and content verification, safe partial transfer handling and a patch export path. Prevent setup or ordinary dispatch from publishing a local edit.
- [ ] **Local.** Cover unpushed commits and changed, deleted, renamed, binary, ignored, untracked, symlink and submodule entries. Verify public refusal happens before data leaves the client. A changed base or missing file fails explicitly.
- [ ] **Live.** Send a selected change to an approved fixture through the private input path. Verify the remote digest, intended deletion and absence of an excluded sentinel. Produce a patch, then verify it in a fresh checkout. Preserve existing dirty files.
- [ ] **Performance.** Compare with copying the selected files directly. For a small edit in a large checkout, allow zero unrelated file bodies in the transfer. Investigate more than 20% median transport overhead above the same manifest transfer.

### P8a. Use GitHub directly from the machine

- [ ] After P5a, own `src/github/access.rs`, `src/worker/identity.rs`, the reviewed workflow permission policies and `tests/github-access/`.
- [ ] Separate installed tools from granted authority. Support Git, `gh` and API access for arbitrary trusted commands. Surface the effective identity, access gaps and CI implications. Preserve existing approval gates.
- [ ] **Local.** Test missing, expired and insufficient credentials. Confirm that installing the CLI alone grants no permission, that no credentials enter saved templates or results, and that recovery checks existing writes first.
- [ ] **Live.** On standard Actions runners, run a read-only task and a trusted writer. Have the writer create a branch, commit a fixture edit, push, open a PR and read it back through the API. Verify branch, actor, SHA, CI state and required approvals. Simulate a lost response and verify a single PR. Do not merge.
- [ ] **Performance.** Compare with the same direct Git and GitHub CLI sequence. Reject duplicate pushes or PRs. Investigate more than two additional authorization round trips per task.

### P9. Complete an agent assignment using an eligible subscription

- [ ] After P7, P8 and P8a, own `src/agents/`, `templates/agents/`, `tests/agents/` and agent recipes. Keep provider-specific code out of generic dispatch.
- [ ] Support open-ended assignments with independent execution, tool use, direct authorized GitHub operations and follow-up from a checkpoint. Run Harness Switch and the selected official client on the GitHub machine. The client handles model traffic. Never fall back to API charges.
- [ ] **Local.** Test unsupported public logins, absent credentials, blocked tools, model errors, quota exhaustion, approval needs and cancellation. Confirm that the official client makes the provider requests. Check for synthetic credential markers in public workflow inputs, logs, annotations, summaries, artifacts, checkpoints and child job payloads. Repeat on failure, cancellation and retry. Reject unsupported modes before transferring a prompt.
- [ ] **Live.** Verify the approved job, request origin and public output with synthetic data before using any real subscription. For each eligible provider and repository context, verify billing and run a complete fixture task through test, change, branch and PR. Surface CI approvals. Recheck private logs and recovery after interruption. Mark unsupported combinations explicitly for owner review.
- [ ] **Performance.** Compare with direct invocation of the same official version and prompt. Separate inference, setup and recovery time. Investigate over two seconds of added median orchestration after setup. Fail on any duplicate model submission or unintended API charge. Report all three workload classes independently.

### P9a. Delegate a task from a remote agent

- [ ] After P4 and P9, own `src/delegation/`, the optional agent template component and `tests/delegation/`.
- [ ] Resolve a child setup independently. Track parent and child IDs, remaining allowance, deadline, depth, cancellation policy and outstanding work. Distinguish CLI policy from limits enforced by GitHub.
- [ ] **Local.** Test unavailable templates, denied delegation, exhausted limits, competing requests for the last slot and lost acknowledgements. Never forward the parent credential as payload.
- [ ] **Live.** An authorized agent pushes a feature commit and dispatches a plain Rust build against that exact SHA. Verify the child has no agent credentials, the parent can retrieve the result, and a disconnected parent can find the original child. Test a queue with a single available runner.
- [ ] **Performance.** Compare with direct dispatch. Reject duplicate child jobs and indefinite waiting for capacity. Record both parent and child compute use.

### P10. Validate the release as a user

- [ ] After P9a, own `docs/usage/`, `README.md`, `tests/acceptance/`, release packaging and `.github/workflows/release.yml`. Obtain the distribution and licensing decision before publishing.
- [ ] Package standalone executables with checksums and provenance. Supply [optional GitHub CLI extension assets](https://docs.github.com/en/github-cli/github-cli/creating-github-cli-extensions) with the required platform suffixes. Document installation, upgrade, removal and compatibility with older project workflows.
- [ ] **Local.** Run formatting, Clippy, tests, schema compatibility and package checks. A version mismatch must refuse unsafe work and explain the upgrade path.
- [ ] **Live.** Install on clean Linux, macOS and Windows clients without other project tools. Run a lint, collect a failed build, restore a checkpoint and exercise eligible agents. Test the optional extension separately. Verify public and private projects and retention settings.
- [ ] **Performance.** Compare the release build with the previous main build on the P1, P4, P5, P5a, P6, P7 and P9 probes. Investigate regressions above 10% beyond noise. Record the platform matrix, unresolved cases and rollback instructions before the owner decides on release.

## Rollback and completion

Disable the project workflow to block new dispatches. Inspect in-flight requests individually. Stopping a local client does not cancel remote work. Verify retained checkpoints before changing storage policy. Revoke dedicated credential bindings, remove generated files through normal repository review, and retain access to receipts until their documented expiry. Downgrade the CLI only if it can read the stored state safely.

The release is ready for an owner decision when standard runner capacity, setup reuse, protected output, recovery, cost controls and the agent support matrix have actual evidence. Missing access or inconclusive results stay visible. A passing build alone cannot close those checks.
