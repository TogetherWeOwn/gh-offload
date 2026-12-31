# Release plan for gh offload

**Review draft. Implementation has not started.** The first release lets a person or agent run a command on a fresh Actions runner or keep working in a named GitHub Codespace. Both use the same local setup names. The project is a Rust extension for GitHub CLI, distributed as `gh offload`.

Start with [the command examples](design.md), [platform evidence](research.md), or [the revised engineering brief](brief.md). The labels below identify proposed pull requests. None has been opened.

## Delivery order

The first release includes both execution paths. Parallel work can branch from main once its listed predecessors have landed. Keep one integration owner for the CLI command registry. Each row owns the files listed in its section, plus the corresponding tests and manual page. Changes to a shared public contract require a compatibility check with both backends.

| ID | Depends on | What a reviewer can do |
| --- | --- | --- |
| P0 | Current main, after plan approval | Compare GitHub's actual capabilities against the proposed contract |
| P1 | P0 | Run the extension locally and preview a request |
| P2 | P1 | Compose minimal task templates and save local setup revisions |
| P3 | P1 | Submit and recover an Actions command |
| P4 | P1 | Start, inspect, stop and resume a codespace |
| P5 | P3 | Follow jobs and collect verified results |
| P6 | P4 | Execute, detach, reconnect and transfer files |
| P7 | P2, P5, P6 | Use one snapshot on either host |
| P8 | P5, P6 | Preserve source identity and transfer selected local work |
| P8a | P5, P6 | Use Git, GitHub CLI and the API directly inside an authorized task |
| P9 | P7, P8, P8a | Run coding agents and retrieve their work |
| P9a | P9, if selected for launch | Dispatch a child task from an equipped agent |
| P10 | P9, plus P9a if selected | Verify and package the first release |

P2, P3 and P4 can proceed independently. P5 and P6 can proceed independently. P7, P8 and P8a can proceed independently once their dependencies land. P0 reports evidence before the design is fixed. P1 through P10 change what users see and require owner review before merge. Publishing a release requires a separate go-ahead.

## Decisions for review

**Confirmed.** Use `TogetherWeOwn/gh-offload`, the command `gh offload`, public planning documents, Rust, both public and private repositories, and both one-shot jobs and persistent machines at launch. Support arbitrary repository development commands and the three named coding agents. This round covers planning and project setup only.

**Confirmed task behavior.** Each repository can use multiple minimal templates. A build should avoid installing agents. An agent should get its essential tools and the components chosen for its task. Authorized tasks must be able to use Git, GitHub CLI and the API from the remote machine, including branching, committing, pushing and opening PRs. The tool should impose no fixed list of allowed GitHub commands. GitHub permissions and repository rules still apply.

**Proposed defaults.** The following positions are open for review. They grant no authority to spend money, run code, publish user work, change another repository, or supply credentials.

| Decision | Recommendation | Consequence |
| --- | --- | --- |
| D1. Host choice | `run` selects Actions. `new` and `exec` select Codespaces. | No surprise fallback, secret transfer or new charge when a backend fails. |
| D2. Installation | Offer a one-time PR adding a reviewed dispatch workflow per project. Offer Codespaces without an Actions install. | Ordinary changes to task templates need no new workflow PR. |
| D3. Local edits | When local work differs, ask which files to send or which pushed commit to use. Require automation to specify the source. | Prefer an explicit transfer to a trusted codespace for unpublished work. Direct transfer into Actions is an open transport decision. |
| D4. Snapshot | Resolve each task template into an immutable local revision. Use prepared images for slow setup where measured. | Reuse tools across commits. Keep source, command and credentials separate. |
| D5. Persistence | Keep named files and workspace state, support a shell and detached commands while active. | Restart can recover files. An interrupted process needs explicit recovery or application checkpoints. |
| D6. Spending | Require scoped opt-in for potentially metered work and explicit public disclosure for public Actions. | Agents can use approved policies. Unknown cost or a changed disclosure boundary fails closed. |
| D7. Identity | Accept user or installation credentials for supported Actions operations. Use a user-authorized identity for Codespaces. | No automatic switch to a more privileged login. No browser prompt from a noninteractive run. |
| D8. Agents | Ship Codex, Claude Code and Antigravity presets, plus direct commands and interactive SSH. | Default to a report or patch. A task authorized to write can push and open a PR directly. Keep private prompts off public Actions. |
| D9. Progress | Show step status, links and available logs on Actions. Offer live SSH on a machine. | No custom relay or promise of continuous Actions stdout. |
| D10. Distribution | GitHub.com and standard Linux x64 execution first. Test Linux x64 and macOS arm64 clients first. | Broaden the client and host matrix on demonstrated demand. Do not change any existing routing tool. |
| D11. Speed | Prioritize a repeat Rust check and measure service and agent setup separately. | Choose the default using time to useful results. No speedup is assumed. |
| D12. Child jobs | Offer the extension as an optional component of selected agent templates. Confirm launch timing and delegation limits. | A parent can request a separate build without installing build tools itself. Each child needs independent authorization. |

Where a decision changes a user-visible contract, amend this table and [the design](design.md) together before implementation. Decide licensing with the owner before distributing binaries.

## Evidence required for each change

Use the [WWD skillpack](https://github.com/TogetherWeOwn/wwd-skillpack) during implementation. Question each added step with wwed, establish the simplest verifiable design with wwpd, and check experimental claims with wwdd. Apply pstack's planning, architecture, writing, review and benchmark guidance at the relevant step. During planning the skillpack revision was `95508945959fb0b10a493b533e65b4f67a41a4cd`.

Each section has a local check, a live check, and a performance check. These are future verification tasks. Keep the project's normal CI, access controls and review rules. Only use approved fixture repositories, synthetic inputs and authorized budgets. Public fixtures must contain nothing confidential. Never replay a real user's unknown job to gather evidence.

Before changing a measured path, capture the same scenario on its base commit. For a new operation, use the direct GitHub CLI or REST equivalent and record the absence of an earlier extension baseline. Alternate baseline and candidate at least five times each where budget permits. Record one row per attempt with the source, setup digest, cache state, provider IDs, timing stages, outcome, byte counts and observed usage. Split queue, provisioning, setup, command and collection time. Measure operator wait time separately from provider execution. Report the median and range, failures, retries, and missing receipts. Verify that the command actually ran. A noisy or incomplete comparison is inconclusive.

The thresholds below are **proposed review budgets**, not measured results. Compare equivalent work and output. A missed budget requires investigation and a recorded decision. A privacy leak, an unintended write, a duplicated submission, or a false success blocks release.

### P0. Prove the platform assumptions

- [ ] Start from approved main. Limit changes to `experiments/` and `docs/evidence/`. Put temporary workflows only in authorized fixture repositories.
- [ ] Compare direct dispatch with recovery after a deliberately dropped acknowledgement. Compare SSH disconnect with stopping a machine. Check which user credentials, agent modes and container capabilities are actually available.
- [ ] **Local.** Replay sanitized response fixtures for HTTP 200, 202, 403, 429, and no response. Distinguish accepted, refused and unknown outcomes.
- [ ] **Live.** In public and private fixtures, run a marker command returning 17. Recover its exact run and attempt. Start a test codespace, save a sentinel, disconnect, reconnect, stop and resume. Verify file persistence and process loss. Record actual costs and clean up only disposable fixtures.
- [ ] **Performance.** Time direct `gh` requests, empty job setup and SSH round trips. Reject any design requiring more than one mutating submission for a single normal request or a blind resubmission after a lost reply.
- [ ] Record the recommendation, rejected options and open gaps. Stop for review if the required experience needs another service or spending authority.

### P1. Preview one typed request

- [ ] After P0, create `Cargo.toml`, `Cargo.lock`, `src/{main,lib,cli,request,policy,output,journal}.rs`, `src/github/`, `tests/cli/` and the package's own CI checks.
- [ ] Expose `doctor`, `--dry-run`, terminal, JSON and JSON Lines modes. Resolve account, repository, visibility, source, requested executable, billing class and acknowledgements. Persist request identity before mutations.
- [ ] **Local.** Test empty and quoted arguments, Unicode, missing auth, unsupported hosts, stale policy, ambiguous repositories, simultaneous requests and journal interruption. Verify output schemas and no secret-bearing diagnostics.
- [ ] **Live.** Use the installed local extension in two fixtures. Dry-run an ordinary build. Confirm no workflows, machines, branches or provider calls were created. Check a denied Codespaces identity leaves Actions discovery available.
- [ ] **Performance.** Compare an offline dry run with the base CLI startup. Investigate more than 150 ms median added local time or any network call in offline mode.

### P2. Save a local snapshot

- [ ] After P1, own `src/snapshot/`, `schema/snapshot-v1.json`, and `examples/snapshots/`.
- [ ] Implement local create, list, show and remove. Compose reusable components into repository-specific templates. Show the resolved installation list and digest. Do not execute setup during creation or inspection.
- [ ] **Local.** Test two repositories with different definitions of the same name. Equivalent resolved inputs have the same digest. Changing a declared dependency changes it. Reject conflicting versions, cycles, escaping paths and inherited secrets. Updating a name cannot change an active revision.
- [ ] **Live.** Create the example in two clean user directories with different environment values. Compare revisions. Remove the name and verify a retained request still identifies its exact revision.
- [ ] **Performance.** Compare with reading the same fixture on the base. For a 100 KiB manifest, investigate over 200 ms median local overhead or any unrequested network, Docker or registry call.

### P3. Dispatch a command once

- [ ] After P1, own `src/actions/{init,dispatch,reconcile}.rs`, `templates/actions/` and the small versioned remote executor in `src/worker/`.
- [ ] Generate a reviewable workflow without overwriting existing files. Enforce the allowed workflow revision, actor, time bound, visibility, source and permissions remotely. Pass literal arguments and verify the checked-out SHA. Use a pinned helper with independently verified bytes.
- [ ] **Local.** Validate generated YAML with actionlint. Test moved refs, missing default-branch workflow, dropped responses, repeated IDs, multiple matches, reruns, malformed requests and literal shell metacharacters.
- [ ] **Live.** Dispatch two distinct commands on the same commit, then repeat one local request ID. Each distinct marker runs once. Drop one response. Reconcile by the correct marker or return unknown. Verify public and private projects stay separate.
- [ ] **Performance.** Compare with direct dispatch on the same fixture. Require one dispatch POST per new request and zero on recovery. Investigate over one second of median added client time excluding GitHub service time.

### P4. Manage a named machine

- [ ] After P1, own `src/codespaces/{client,lifecycle,identity}.rs` and `tests/codespaces/lifecycle/`.
- [ ] Support create, list, inspect, stop, resume and delete. Resolve actual ownership, machine size, idle timeout, retention and pending operations. Track provider identity independently of local aliases.
- [ ] **Local.** Test timeouts, an ambiguous creation response, renamed machines, duplicate aliases, policy denial, unavailable SSH, stale IDs, unsaved work and simultaneous starts.
- [ ] **Live.** Create one authorized codespace. Lose the create acknowledgement. Reconcile the original machine. Stop it, resume it and verify a sentinel file. Demonstrate refusal to delete dirty work. Confirm disposal of the agreed disposable fixture.
- [ ] **Performance.** Compare direct and wrapped start to SSH readiness. Investigate more than one readiness poll interval of added median delay or more than one created machine.

### P5. Return the actual job result

- [ ] After P3, own `src/actions/{observe,logs,artifacts,cancel}.rs`, `src/result.rs`, the result portion of the workflow template, and `schema/result-v1.json`.
- [ ] Implement status, wait, logs, fetch and cancel. Bind the receipt to the exact attempt. Separate child exit, workflow failure, collection failure and unknown outcome.
- [ ] **Local.** Cover skipped setup, cancellation races, expired artifacts, redirected downloads, invalid digests, duplicate entries and paths outside the destination. Never forward the GitHub authorization header to another host.
- [ ] **Live.** Compare exit 0, exit 17, a pre-command failure and a cancelled long command. Disconnect the caller, reconnect, and fetch a known binary. Match its digest. Verify no second dispatch and no false green result.
- [ ] **Performance.** Compare direct status and download calls with the wrapper. Investigate terminal-state lag above one configured poll interval plus two seconds, or a second full download of an already verified artifact.

### P6. Work inside the same machine

- [ ] After P4, own `src/codespaces/{ssh,exec,transfer,command}.rs`, `src/worker/machine/` and `tests/codespaces/commands/`.
- [ ] Implement shell, stateful execution, detached operation, logs, cancellation, and explicit push and pull. Keep one private directory per command. Preserve user edits and avoid concurrent writes to the same working tree.
- [ ] **Local.** Check literal paths, spaces, signals, lost connections, stale process IDs, simultaneous writers, interrupted transfers and unknown completion. A failed transfer cannot replace a known-good destination.
- [ ] **Live.** Edit a file, inspect it in a second command, detach a build, close SSH, reconnect and retrieve its result. Stop a second active command by stopping the fixture machine. Resume and confirm the task is never silently replayed.
- [ ] **Performance.** Compare a warm trivial command against direct `gh codespace ssh`. Investigate more than one additional SSH round trip per attached command. Transfer a fixed file and validate bytes and digest.

### P7. Reuse setup across hosts

- [ ] After P2, P5 and P6, own `src/runtime/`, `src/worker/setup/`, `tests/parity/` and the setup portion of the workflow template.
- [ ] Resolve a revision on each host. Run capability checks, native setup or a digest-pinned container. Support optional services, readiness deadlines, cache restoration and per-run cleanup. Report missing capabilities before launching the workload.
- [ ] **Local.** Test cache-key changes, missing images, incompatible platforms, service timeout, unauthorized mounts and conflicting resource names.
- [ ] **Live.** Verify a Rust build installs no agent, a Codex review starts no database and only the database test starts Postgres. Run that migration on a fresh runner and a resumed codespace. Compare versions, file ownership, database isolation and results. Repeat with an empty cache and a changed lockfile.
- [ ] **Performance.** Compare native, warm cache and pinned image on the same commit, then on a follow-up commit. Report cold pull time and warm end-to-end delay. Prefer the simpler path unless the alternative improves median warm time by at least 15% beyond observed noise with equal results. Investigate cold regressions over 20%.

### P8. Preserve source and local edits

- [ ] After P5 and P6, own `src/source/`, `src/patch/` and `tests/source/`.
- [ ] Reconcile pushed source, working tree and explicit transfers. Provide isolated worktrees, a file preview, base and content verification, safe partial transfer handling and a patch export path. Revisit the transport if D3 changes.
- [ ] **Local.** Cover changed, deleted, renamed, binary, ignored, untracked, symlink and submodule entries. Verify public refusal happens before data leaves the client. A changed base or missing file fails explicitly.
- [ ] **Live.** Send a selected change to a private fixture workspace. Verify the remote digest, intended deletion and absence of an excluded sentinel. Produce a patch, then verify it in a fresh checkout. Preserve existing dirty files.
- [ ] **Performance.** Compare with copying the selected files directly. For a small edit in a large checkout, allow zero unrelated file bodies in the transfer. Investigate more than 20% median transport overhead above the same manifest transfer.

### P8a. Use GitHub directly from the machine

- [ ] After P5 and P6, own `src/github/access.rs`, `src/worker/identity.rs`, the reviewed workflow permission policies and `tests/github-access/`.
- [ ] Separate installed tools from granted authority. Support Git, `gh` and API access for arbitrary trusted commands. Surface the effective identity, access gaps and CI implications. Preserve existing approval gates.
- [ ] **Local.** Test missing, expired and insufficient credentials. Confirm that installing the CLI alone grants no permission, that no credentials enter saved templates or results, and that recovery checks existing writes first.
- [ ] **Live.** On each approved backend, run a read-only task and a trusted writer. Have the writer create a branch, commit a fixture edit, push, open a PR and read it back through the API. Verify branch, actor, SHA, CI state and required approvals. Simulate a lost response and verify a single PR. Do not merge.
- [ ] **Performance.** Compare with the same direct Git and GitHub CLI sequence. Reject duplicate pushes or PRs. Investigate more than two additional authorization round trips per task.

### P9. Run a bounded coding task

- [ ] After P7, P8 and P8a, own `src/agents/`, `templates/agents/`, `tests/agents/` and agent recipes. Keep provider-specific code out of generic dispatch.
- [ ] Add reviewed presets and provider-specific status handling. Separate prompt transport, permission policy, secret references and output routing. Support reports, patches and direct authorized repository operations through P8a.
- [ ] **Local.** Test synthetic provider events for malformed output, no credentials, access denied, required approval, model failure, timeouts, cancellation and credential redaction. Include a repository instruction asking for an unauthorized action. The policy must hold regardless of model output.
- [ ] **Live.** For each authorized provider, run a small read-only report and a one-file patch task in disposable fixtures. Check expected changes, unchanged unrelated files, no unsolicited writes, reported costs where available and no private text in public logs. Verify both backends or mark a missing combination unsupported pending owner review.
- [ ] **Performance.** Compare with direct invocation of the same provider version and prompt. Separate inference time. Investigate more than two seconds of added median orchestration after setup or any duplicate model submission. Never perform extra paid trials outside the approved budget.

### P9a. Delegate a task from a remote agent

- [ ] If selected for launch, follow P9. Own `src/delegation/`, the optional extension component and `tests/delegation/`.
- [ ] Resolve a child setup independently. Track parent and child IDs, remaining allowance, deadline, depth, cancellation policy and outstanding work. Distinguish CLI policy from limits enforced by GitHub.
- [ ] **Local.** Test unavailable templates, denied delegation, exhausted limits, competing requests for the last slot and lost acknowledgements. Never forward the parent credential as payload.
- [ ] **Live.** An authorized agent pushes a feature commit and dispatches a plain Rust build against that exact SHA. Verify the child has no agent credentials, the parent can retrieve the result, and a disconnected parent can find the original child. Test a queue with a single available runner.
- [ ] **Performance.** Compare with direct dispatch. Reject duplicate child jobs and indefinite waiting for capacity. Record both parent and child compute use.

### P10. Validate the release as a user

- [ ] After P9 and any selected P9a work, own `docs/usage/`, `README.md`, `tests/acceptance/`, release packaging and `.github/workflows/release.yml`. Obtain the distribution and licensing decision before publishing.
- [ ] Build [precompiled extension assets](https://docs.github.com/en/github-cli/github-cli/creating-github-cli-extensions) with GitHub CLI platform suffixes, checksums and provenance. Document installation, upgrade, removal, invalidation of old policies, and compatibility with an older installed project workflow.
- [ ] **Local.** Run formatting, Clippy, tests, schema compatibility and package checks. A version mismatch must refuse unsafe work and explain the upgrade path.
- [ ] **Live.** Use an isolated GitHub CLI configuration and approved test distribution. Install, run a lint, collect a failed build, reuse a machine, exercise each supported agent and remove the extension. Test both repository visibilities. Verify no residual machines, services or credentials outside the retention policy.
- [ ] **Performance.** Compare the release build with the previous main build on the P1, P5, P6 and P7 probes. Investigate regressions above 10% beyond noise. Record the platform matrix, unresolved cases and rollback instructions before the owner decides on release.

## Rollback and completion

Disable the project workflow to block new dispatches. Inspect in-flight requests individually. Stopping a local client does not cancel remote work. Export wanted edits before deleting a workspace. Revoke dedicated credential bindings, remove generated files through normal repository review, and retain access to receipts until their documented expiry. Downgrade the extension only if it can read the stored state safely.

The release is ready for an owner decision when the two execution paths, setup reuse, source isolation, recovery, cost controls and agent matrix have actual evidence. Missing access or inconclusive results stay visible. A passing build alone cannot close those checks.
