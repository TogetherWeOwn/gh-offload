# Proposed command and execution contract

This is the proposed full contract. The [CLI reference](cli.md) covers the implemented commands, including opt-in detached public dispatch on Unix. The [plan](plan.md) records the release decisions. The [research](research.md) explains the platform limits.

## What a caller sees

Install the standalone Rust executable on Linux, macOS or Windows. It talks to GitHub directly. The optional GitHub CLI extension uses the same program and accepts the same arguments as `gh offload`. No particular workstation, other dispatch tool or local Docker installation is required. With an explicit `--repo OWNER/PROJECT --sha COMMIT` a caller can dispatch from outside a checkout. Working with local changes requires a local repository.

Every dispatched task runs on a standard GitHub-hosted Actions runner for the selected project. One job can execute a whole sequence on that runner. A later job starts fresh. A caller can reconnect to a running job's status or start a new one from saved work.

```sh
gh-offload doctor
gh-offload init
gh-offload snapshot create rust-db --from ./rust-db.toml
gh-offload run --snapshot rust-db --dry-run -- cargo test --locked
gh-offload run --public --disposable --detach --json --repo OWNER/PROJECT --sha FULL_COMMIT -- cargo test --locked
gh-offload logs REQUEST --follow --verbose
gh-offload wait REQUEST --json
gh-offload fetch REQUEST --output ./results
gh-offload checkpoint list REQUEST
gh-offload run --from-checkpoint CHECKPOINT -- cargo test parser
```

On first use check whether the project already has a compatible workflow. If it is missing, offer `init`. Show the exact change, explain why GitHub needs it, and offer to open a setup PR. Display the review link and any missing permissions. Reuse an existing setup PR on subsequent attempts. Once merged, verify the installed revision and let the caller continue the original request after rechecking its source, cost and permissions. Never merge on the caller's behalf during setup.

`--public` acknowledges that the displayed task inputs and outputs are suitable for public release. It cannot grant access to unpublished changes, provider credentials or private checkpoints. Omit it for protected work. A public project without private delivery can still run public checks that only produce reproducible outputs approved for publication. Mark these in the template. An editing job always needs a verified recovery destination.

The detached public path also requires `--disposable`. The caller confirms that the job needs no secrets, lasting changes, or private recovery. This path uses an already installed workflow and a committed public source. Its live evidence is pending.

`--dry-run` previews a request. The dry run may read GitHub metadata. It creates no resources, runs no project hooks and sends no command to GitHub. It reports the repository, source, runner label, setup revision, public fields, private destination, requested authority, billing category, timeout, retention and missing prerequisites.

| Operation | Contract |
| --- | --- |
| `doctor`, `init` | Check authentication, project visibility, workflow policy and revision, eligible standard runners, archive availability and pending approvals. Show unknowns explicitly. |
| `run` | Treat everything after `--` as an argument vector. Use `-- sh -lc '…'` for intentional shell syntax. No command catalog is required. |
| `status`, `wait`, `logs`, `fetch`, `cancel` | Address one request. Show a provider link and attempt. Wait for a terminal state or detach on local timeout. Attempt cancellation only on explicit request. |
| `snapshot create`, `list`, `show`, `remove` | Save and inspect local setup revisions. Removing a name leaves historical requests, checkpoints and registry content alone. |
| `checkpoint list`, `checkpoint show`, `recover`, `run --from-checkpoint` | Show saved work, audience, completeness, expiry and restore requirements. Restoring to a new job creates a new request ID. |
| `agent` | Serve one approved public Actions command to local Codex over MCP. Direct runner sign-in remains a separate planned mode. |

### Terminal and agent output

* The terminal shows the request ID before submission, then the provider link and state. Send progress to stderr. Keep task output separate. Escape terminal control sequences in rendered remote messages.
* `--json` writes one versioned object to stdout for success or failure. `--jsonl` writes sequenced state and output events with a final result when attached. Detached submission returns an acknowledgement with a request ID. It says nothing about success of the task. Noninteractive modes never prompt.
* The minimum record is `schema_version`, `request_id`, `backend`, `repo_id`, `source`, `snapshot_digest`, `remote`, `phase`, `outcome`, `exit_code`, `outputs`, `error`, and `next_action`. Use strings for provider IDs. A missing process exit is null. Include the Actions run, attempt, job, checkpoint state and any parent request in the record.
* An attached command returns its known exit code when results are complete. A local usage or policy refusal returns 2, unresolved state 3, confirmed infrastructure failure 4, cancellation 130, and remote timeout 124. Commands can return these numbers too. Automation must inspect the typed outcome. Preserve a known child exit separately when result retrieval fails. A local wait timeout or Ctrl-C detaches and prints how to reconnect.
* Show queue, runner startup, setup, command, upload and recovery status. Follow GitHub steps as available. Mark delayed output and distinguish a quiet command from lost contact.
* `logs REQUEST_ID` retrieves delayed public logs on demand for the original completed disposable public check. It uses the saved attempt and reads the job by ID. When a dedicated token is configured, the CLI verifies the saved repository's public visibility before reading the attempt and before downloading the log. Storage requests are anonymous. [Read the public logs command reference](cli.md#read-delayed-public-job-logs)
* Planned P5a `logs --follow --verbose` gives the authorized viewer the most detail the tools expose, including resolved versions, cache hits, timestamps, both output streams, retries, tool activity, published agent messages and checkpoint receipts. Keep credentials and undisclosed model reasoning out. Filters and the public reporter run independently. Higher verbosity never expands the public output.
* For protected work, follow authenticated private output in numbered chunks. Reconnect from the last verified event, flag gaps and suppress duplicates. Preserve order within each stream. Offer the same events as `--jsonl`. Keep private output off unattended consoles unless the caller selected an approved destination. If private delivery fails, do not send the details to GitHub.

Example of a lost reply, with unrelated fields omitted.

```json
{
  "schema_version": 1,
  "request_id": "req_7f3a",
  "backend": "actions",
  "phase": "reconciling",
  "outcome": "unknown",
  "exit_code": null,
  "next_action": "gh-offload status req_7f3a"
}
```

## One reusable setup

Write a **template** once to describe what a task needs. Save it as a **snapshot** to lock the resolved setup under a name. The same repository can have several names. A shared Rust toolchain definition can be reused across projects. A repository-specific name takes precedence over a shared one. Preview the source and exact revision before execution.

| Example template | What it requests | What it avoids adding |
| --- | --- | --- |
| `rust-build` | Git, the project's Rust toolchain and required system libraries | Agent CLIs and database services |
| `rust-db` | The Rust build tools plus a healthy Postgres instance | Agent CLIs |
| `codex-review` | Agent essentials plus Codex | Other agents, Rust and Postgres unless the task needs them |
| `claude-fix` | Agent essentials, Claude Code and the Rust build tools | A database unless the selected tests require one |
| `antigravity-lead` | Agent essentials, Antigravity and a pinned `gh-offload` binary | Toolchains used only by delegated jobs |

Proposed agent essentials are a shell, Git, GitHub CLI, search and file tools, CA certificates, and the selected agent's runtime. Use available compatible host tools first. The host can already contain other programs. A minimal template avoids installing or starting extras. Use a minimal pinned workload image when the exact installed toolset matters.

Build a template from reusable tool and service definitions. Reject conflicting pins or dependency cycles. Record the resolved versions, image digests, service readiness checks and setup inputs. Changing a shared definition creates a new revision on the next save. Existing snapshots remain unchanged. Keep a tool that takes a long time to install in a prepared image when measurements justify it. Reuse prepared layers locally or in a reachable registry. A fresh runner must still obtain its tools or pull the image. Saving a template alone eliminates repeated configuration.

For example, the following native tool check can belong to a `rust-build` template.

```toml
version = 1
runtime = "native"
platform = "linux/amd64"

[[checks]]
argv = ["rustc", "--version"]
expect_prefix = "rustc 1.90.0 "

[[checks]]
argv = ["cargo", "--version"]
expect_prefix = "cargo 1.90.0 "
```

The example checks for specific versions. It cannot install them by itself. A caller can declare bounded setup commands or select a prebuilt image. Treat any setup command as executable code that requires trust. Never run setup when inspecting a recipe.

1. Parse a versioned recipe. Accept explicit tool checks, setup arguments, working directory, image digests, service definitions, readiness checks, and cache inputs. Resolve paths under the declared root. Reject unknown fields and environment imports. Keep secrets, Git objects, machine IDs, prompts, and result paths out of the recipe.
2. Normalize the declared inputs, schema version, platform, and referenced file contents. Compute a digest locally. Store immutable revisions under the user data directory. Replace the name pointer atomically. Resolve once before dispatch. A changed input produces a new revision. Updating an alias cannot change a queued run.
3. For small portable setups, send the normalized recipe with the request. No registry or server is required for native packages already on the host. A larger setup must reference a reviewed file at the chosen commit or an accessible, pinned image. Never upload an image or change package visibility automatically.
4. For container mode, check Docker access, registry permissions, CPU architecture, free disk and file ownership. Support bounded Compose services as an optional input. Normalize only the declared subset. Reject unsupported hooks, host mounts, ambient variables and privileges before launch. Give each isolated run its own network, volumes and health deadline. Tear down only its resources.
5. Recheck actual host capabilities on every fresh runner. Record setup times, resolved tools and cache hits. A missing tool triggers the declared setup or an explicit failure. A restored checkpoint cannot grant new privileges or change the workflow.
6. Cache keys include repository, trust scope, OS, architecture, tool versions, recipe revision and dependency lock digests. Restore from reviewed sources only. A cache miss reruns setup. Make writes a separate trusted operation. Disable job cache access where it is unnecessary using [cache permissions](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#cache-mode). Never cache credentials or a whole home directory.

A recipe pins only declared inputs. A native host can change underneath it. An image leaves the host kernel, external services and network responses outside the guarantee. Save the observed versions and actual source separately in the result. A rerun requires a new request ID.

## Source and trust

**Default to the version on GitHub.** When a checkout is available, check for relevant local differences including unpushed commits before submitting. If it matches, proceed without a source question. Otherwise pause and explain the impact in plain language. For example, “Two changes on this computer are missing from GitHub, including a new test. Running now would skip that test.” Offer to use the GitHub version, include reviewed changes privately if supported, or stop. Never guess which edits matter. Automation can pin an explicit revision or supply an approved selection. With ambiguous intent, return `source_decision_required` and the available actions.

Suppose a developer pushed commit A on `fix-parser`, edited `src/main.rs`, added a test, and then requested a build. A fresh checkout of A misses both edits. A local commit B also stays on the developer's machine until pushed or explicitly transferred. Show which version would run. Offer the exact pushed commit or an approved transfer of selected changes. Leave local files and Git history untouched. Even an encrypted transfer exposes the files to the authorized program and any services it calls.

A separate decision governs whether the remote task may publish its own changes. A task starting at A can create a new branch, commit a fix and open a PR without ever receiving the developer's local changes. If unpublished work was transferred, disclose whether the task can include it in a push before granting write access.

A trusted developer or authorized automation selects the repository. Resolve the host, immutable repository ID, current visibility, default branch, requested commit and actual execution identity. Confirm the commit is available to that repository. Do not silently use the remote branch tip when the local tree differs. Check visibility and policy again at execution. Treat any previous disclosure as irreversible.

| Situation | Proposed behavior |
| --- | --- |
| Public Actions | Acknowledge the public run and visible metadata. For a public build, only approved public inputs and outputs may use GitHub. For a protected task, use the private channel below. No flag grants permission to disclose credentials. |
| Private Actions | Run inside the same private repository. Explain that its readers may see results and that compute can be metered. Never redirect work into a public repository. |
| Unpublished edits | Require an explicit selection. Preview tracked additions, changes, deletions and selected untracked files. Reject ignored files, credentials, path escapes and unsupported submodules. If approved, use a private transfer and verify base and file hashes. Otherwise require a pushed commit. No automatic push. |
| Fork or unknown trust | Refuse protected inputs, credentials and write access. Running untrusted content on the same host as confidential data is outside this design. |
| Existing local edits | Preserve local changes. Restore into a fresh checkout. Require an explicit destination before applying a patch or replacing a file locally. |

The CLI trusts only the local user's explicit policy and reviewed remote configuration. A repository may request capabilities but cannot grant itself publication, spending or write rights. Bind remembered choices to host, user, repository ID, backend, visibility, and policy revision. Invalidate them on relevant changes. Unknown billability requires approval before a metered action. Show provider, payer when known, timeout, retention and remaining uncertainty. Never promise that a wall-clock limit caps a provider bill.

## Keep private data out of public Actions logs

**Proposed design.** Use Actions for execution. For confidential input, detailed output and recovery, try [Cloudflare R2 with a Worker](research.md#saving-work-after-a-failure) in the owner's account first. Use a private bucket with no public domain, public preview URL or caching. The Worker checks access and transfers data. It never runs project commands or makes model requests. Compare Amazon S3 under the same conditions. No owner has to choose a storage format per task. A public job always leaves visible metadata such as the workflow, actor, ref, timing and conclusion.

Once per owner, guide an administrator through configuring the private destination and its limits. Verify access with a harmless write, read and removal before relying on it. Protect both uploads and downloads. Check the caller's authenticated identity and project membership against an owner-managed access list. Public repository read access alone never grants private access. Default to the requester and designated recovery administrators. Use an independently authenticated owner session for the private service. Never forward the caller’s GitHub token to it. Disable request and response body logging and avoid sensitive URL contents. Separate projects and requests, including their quotas and encryption settings.

1. Before dispatch, create a private request containing the command, prompt, file selections, output policy and permitted workflow revision. On GitHub send only a random, non-secret request ID and fixed protocol version for protected work. The ID never authorizes a download. Keep task text out of run names, matrix fields, event payloads, job names, paths and command-line flags.
2. Run a small reviewed launcher from a pinned revision under a protected ref. Bind the private request to the exact returned run and first attempt through an authenticated control path. If attribution is lost, withhold the payload until reconciled. A different run cannot claim it by copying the public ID.
3. Authenticate the job to the private store using [GitHub OIDC](https://docs.github.com/en/actions/reference/security/oidc). Verify audience, issuer, expiration, repository ID, actor, approved workflow and ref, run ID and attempt. Use the actual signed claims and a server-side request binding. Grant narrowly scoped access for this job only. OIDC proves job identity. It cannot establish which process inside the job made a request.
4. Before reading private input, disable public debug and shell tracing and reject debug runs and unauthorized reruns. Keep arbitrary command arguments and private data out of workflow expressions. Launch the process through a fixed entry point. Capture both output streams from the start, including setup, tool errors, crashes and cleanup. Strip inherited workflow control channels from child environments. Give tools no access to the runner's command files, console or private store credentials. Verify the isolation boundary before enabling confidential work.
5. The public reporter accepts only fixed states such as `started`, `running`, `saved`, `failed` and an opaque correlation ID. It never echoes user text or raw errors. Do not write protected data into annotations, step summaries, outputs, cache entries, artifacts, debug logs or diagnostics. On failure report a safe code and retain details privately where possible. If the private path is unavailable, stop protected work. A private task never degrades to a public one.
6. Send detailed output and recovery files to the private destination using authenticated, encrypted transfers. Enforce separate read access for the caller. Exclude credentials even from private receipts. Validate recipients and retention before transfer. Public commits, PR descriptions, review comments and file names are separate publication events. Authorize the intended output and inspect it for unintended disclosure.
7. Test with synthetic markers in inputs, both streams, filenames, tool output, structured events, patches, failures and cancellation. Examine the actual public run, event-visible fields, checks, annotations, artifacts and downloadable logs as an ordinary reader. Verify the authorized reader can recover the intended details. Confirm another run and a rerun cannot retrieve them. A leak blocks release.

This design addresses accidental disclosure in trusted jobs. GitHub cannot make public run metadata private. A malicious process with control of the runner, network or unrestricted GitHub writes could intentionally disclose data. If a task needs confidentiality and its trust boundary cannot be established, refuse it. A private output channel does not make an otherwise unsupported provider login acceptable.

## Execution and recovery

Use a single Rust package with a small CLI and library modules. Use a direct HTTPS client with a pinned GitHub REST API version. Accept supported user and GitHub App authentication through an approved credential source. Distinguish the caller's GitHub identity from the job's identity and from any model provider. Do not put credentials in command arguments. Test redirects, pagination, conditional requests and failure responses with fixtures. The client's normal dispatch path needs no GitHub CLI installation.

| Record | Owner | Meaning |
| --- | --- | --- |
| `SnapshotRevision` | Local immutable store | Normalized environment and readiness requirements |
| `Request` | Local journal | Unique ID, chosen target, expected source, revision, approved scope, deadlines and requested outputs |
| `ActionsAttempt` | GitHub Actions | Host, repo ID, workflow ID and revision, run ID and attempt. Keep the requested source SHA distinct from the workflow SHA. |
| `Checkpoint` | Approved storage | Request, attempt, job ID, source, setup digest, generation, file manifest, integrity, completion status, audience and expiry |
| `Batch` | Local journal | Related request IDs, admission policy, independent item outcomes and budget |
| `Result` | CLI after validation | Separate provider state, setup status, task exit, collection status, observed inputs, and output digests |

Store each request separately with private permissions. Exclude secrets and raw prompts, and avoid saving complete command bodies by default. Write through a temporary file and atomic rename. Claim a caller-supplied request ID before any network mutation. Concurrent local submissions with identical intent join. Conflicting reuse fails. The local journal cannot provide cross-device exactly-once execution. Other devices can inspect known remote IDs. Require an explicit new request to run again.

### Actions

The proposed setup is one small file, `.github/workflows/gh-offload.yml`, per participating repository. Let `init` preview the change and optionally open a setup PR on request. The workflow becomes dispatchable after it lands on the default branch. The file receives requests and enforces the project's runner and permission policy. Keep tool selections in task templates. Adding a normal template within the existing policy needs no workflow edit. Granting new privileges or upgrading pinned workflow logic may need another review. Without the file, report the setup path and stop. No backend fallback.

1. Generate a small reviewed `workflow_dispatch` workflow on the project's default branch. Pin actions and the helper by immutable revision. The dispatcher selects a trusted workflow ref and passes the exact source SHA separately. Reject unexpected workflow revisions or origins. Limit the runner to the approved hosted labels, enforce actor and source policy in the workflow, and refuse expired requests and automatic reruns.
2. Send a size-checked public request or protected request ID in the body of the versioned API call. Use a request marker in the run title. Never interpolate caller text into workflow shell source. Parse arguments as data and launch the selected executable directly. Explicit shell invocation is still supported. Default to read-only checkout with credential persistence disabled. Resolve any additional GitHub access separately under the reviewed policy.
3. Persist the returned run ID and attempt. If the reply is lost, search the expected workflow's paginated runs for the request marker, time window, repository, actor and workflow revision. Match the precise request before adopting it. A missing, conflicting or multiple match stays unresolved. Never retry a submission because a lookup is empty.
4. Record setup, command exit and collection separately. Send a result receipt and selected files to their approved destination even on ordinary command failure. Bound output size and retention. Keep the workflow conclusion consistent with failure. Verify run, attempt, request, commit, setup and artifact digests before extraction. Refuse path traversal, links, duplicate paths and oversized archives. A digest checks transfer integrity. It cannot prove a hostile job told the truth.
5. Respect [rate-limit headers](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api), back off with jitter and reuse state when unchanged. [Cancel](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation) is a request. Wait for the observed outcome. A missing receipt after termination stays unknown unless independent evidence proves the command never started.

The selected public file reader uses the saved request and original checked job. It verifies the upload and checks the archive against the saved selection before publishing into a fresh local directory. Immutable journal evidence supports verification of that directory on retry without a network read. The child exit remains available through the independent result receipt. [Fetch selected public files](cli.md#fetch-selected-public-files).

### Recover work on a fresh runner

The setup snapshot answers "which tools?" The checkpoint answers "which work survived?" A checkpoint never includes machine memory, active processes, an entire runner disk, credentials or provider login folders. A checkout can often be reconstructed without storing the same source files hundreds of times.

| Save mode | Contents | Restore behavior |
| --- | --- | --- |
| Record | Approved request metadata, workflow and source revisions, tool versions, result, external effects and output references | Inspect the attempt. A rerun needs new authority and any missing inputs. |
| Changes | Record plus binary-safe changes, deletions, selected new files, reports, private logs and declared outputs | Check out the exact base, apply the changes and verify file contents and modes. |
| Project archive | Approved project files, changes, outputs, optional application exports and a task handoff note | Restore into a clean directory, verify the manifest and import declared data. Document omissions. |

Choose coverage automatically. Save a result record for every request. Save approved reports and diagnostics even for failed checks. Treat agents, general commands and any task that can produce unique files as editing jobs unless explicitly restricted to disposable work. Before starting them, verify a private destination and a recoverable baseline. Save their project changes and outputs automatically, even if the command fails. Use an archive when a base would otherwise be unavailable. Exclude credentials, login state, device files, unrelated home directories and reproducible caches. Identify excluded or unsupported inputs before starting. Never advertise full recovery when required state cannot be exported.

Include new local commits and their necessary Git objects even when the working tree is clean. Preserve branch tips, staged and unstaged changes, selected new files, intended deletions and safe file modes. Verify a restore with no access to the original runner. Avoid archiving the whole Git directory, which can include credentials, configuration and executable hooks. A branch reference alone can move or disappear. If durable recovery is requested, keep an approved copy of the exact source or a durable base with the archive. Keep required application state through supported exports such as a Postgres dump. Agent continuation uses a safe handoff note and the actual Git state unless an official client supports a verified, credential-free resume mechanism.

Start with a verified baseline. Save at milestones, before a long test or a publication step and on ordinary exit including failure. Initially target a save every minute while files change. Measure the actual gap between completed saves. Reserve time for a final save before the deadline. Detect files that change during capture and retry or mark the generation partial. An abrupt termination or storage failure can lose work since the last completed save. Write immutable generations, verify the contents, then publish the completion marker last. Show the last verified time and any unsaved interval. Distinguish partial, missing, expired and corrupted data. A successful command can have a failed backup.

For an interrupted or failed job, keep the last verified recovery point and everything needed to restore it until the work is recovered, exported or explicitly discarded. Preserve the previous good copy while validating its replacement. Separate disposable and unresolved data. Propose 30 days for completed job records and ordinary logs, subject to owner policy. Show retention and cost before enabling storage. Never delete the only saved copy to free space for another job. If writes fail, attempt a bounded retry, report the last successful save and suspend further edits where possible. If capacity runs out, block new editing jobs. A budget needs headroom for unfinished uploads.

Offer `gh-offload recover REQUEST` to locate the latest complete save, explain any unsaved interval and restore files into a separate directory without re-executing the task. An authorized caller on another machine can list outstanding recoveries through the private service without the original CLI journal. Include a plain-language receipt such as “Tests failed. Your two commits and three uncommitted changes were saved. The last 12 seconds could not be verified.” Keep private filenames and details out of GitHub. Track unresolved work until someone verifies recovery.

A new request can select a verified checkpoint and supply a new command. Recheck the repository, source, trust, permissions, storage policy and cost. Inspect existing commits, branches, PRs and child jobs before continuing. Never silently repeat a side effect. Downloading an artifact locally works only while it remains available. A disconnected laptop cannot guarantee permanent retention by itself.

### Scale without starving ordinary CI

Aim for up to 500 standard jobs where the account permits. Read available evidence, respect operator-selected headroom for ordinary CI and allow GitHub to queue jobs. Show admitted, queued, running, completed and unresolved counts separately. A local limit covers this caller's work. It cannot reserve capacity or coordinate all clients by itself.

Start with independent dispatches. For compatible work, compare a batch with several bounded job matrices. Group only requests with the same project, visibility, trusted workflow, authority and cancellation needs. Keep matrix entries public-safe. Use one immutable ID per job, disable unrelated fail-fast cancellation and record item-level results. A workflow cancellation can cancel the whole group. Never present it as individual cancellation.

Page through run and job lists, coalesce reads by workflow, adjust polling to the remaining quota and use jittered backoff. Fetch detailed logs only on demand. Distinguish API request concurrency from runner concurrency. Count children toward the same allowance and avoid keeping a parent in the last slot while it waits on queued work. Provider and account limits apply separately to agent jobs.

## GitHub access inside a task

Expose Git, `gh`, and the GitHub API to authorized programs on the runner. A task may use any operation its effective identity and repository rules allow. Avoid a fixed catalog of supported GitHub operations. For example, a user can authorize an agent to create a branch, commit its edits, push and open a PR in one assignment. The user need not retrieve a patch first.

Propose read-only GitHub access for routine checks. For work that needs writes, preflight the authenticated identity, repository, requested permissions, credential lifetime and workflow policy. If the required scope cannot be enforced, do not claim isolation. Use approved, short-lived repository credentials where available. Never bake them into templates. A credential accessible to a task can also be used by programs it starts.

Return the actual branch, commit and PR URL when available. After an interrupted push or PR creation, inspect the remote branch and open PRs before retrying. Surface required checks and approvals. The [research](research.md#github-access-from-a-running-task) explains why the chosen identity matters.

### Optional dispatch from an agent

An agent with `gh-offload` installed can push a feature commit and ask another runner to build that SHA using `rust-build`. Supply the child recipe by immutable revision or by an explicitly exported bundle of approved recipes. A remote agent cannot see arbitrary names stored only on the developer's laptop. Sending a child's recipe does not install its tools in the parent.

Resolve the child request independently. Give it its own identity, source, permissions, timeout and result. Link the parent and child request IDs. Never forward the parent's credentials or assume unpushed edits are present. On disconnect, locate the recorded child before submitting anything else. Report unfinished children when a parent stops.

Require explicit delegation permission. Initially allow one child at one level within the remaining job budget and deadline. Broader limits require explicit project policy. Test a parent waiting for a child when the last available runner slot is occupied. Prefer detached submission when waiting could block the child. These controls can govern calls through the CLI. An unrestricted credential that can call GitHub directly can also dispatch outside the CLI. Enforce hard limits at a trusted service or provider boundary where required.

## Coding agents

The [agent's GitHub Actions tool](agent-actions.md) runs approved public checks for an existing local Codex session. The runner receives the exact source SHA and command arguments through the reviewed public workflow. Codex control, sign-in, and prompt stay local. The existing journal binds the command to the verified Actions result.

The following design covers future direct agent jobs.

The agent gets an assignment and the authority necessary for that assignment. Its goal can include editing files, running tools, pushing a branch, opening a PR, monitoring checks and fixing failures. A report, patch or PR is an example of a result. The CLI should impose no fixed menu of outcomes. Collect evidence of what happened, what remains and which operations need authorization. Keep normal review and deployment rules.

For example, after a trusted agent template and private delivery have been configured, an eligible assignment could look like this.

```sh
gh-offload agent --snapshot claude-fix --prompt-stdin --detach --json < assignment.txt
gh-offload logs REQUEST --follow --verbose
gh-offload recover --list
```

Read the assignment from the caller's input without placing it in shell arguments, workflow inputs or the journal. Resolve authorization before forwarding it. A human can enter the same instruction through a private prompt. The selected template requests tools. Only the approved project policy can grant authority. Return a link to the PR, the checks observed and the last verified save privately.

### What changes with the interaction model

Consider "Fix the parser regression, run the tests and open a PR."

| Experience | If the agent needs a product decision | What a follow-up means |
| --- | --- | --- |
| Independent assignment | Save progress and report the decision needed. Release the runner. | Start a new Actions job with the answer and last verified checkpoint. |
| Live steering | Pause for a bounded time on an authenticated private channel. | The same process can accept an answer only if that official CLI supports it. Waiting consumes a slot and job time. |
| Interactive terminal | The operator drives a terminal throughout the task. | No general terminal is in the Actions proposal. It would need separate feasibility and policy review. |

Recommend the first experience for launch. An independent agent can work through many steps. It can still encounter blocked permissions, service limits or deadlines. The second experience also requires a secure input channel. Choose the interaction separately from which GitHub operations the agent may perform.

### Subscription boundary

Run the unmodified official CLI on the GitHub machine. Use the provider's supported sign-in. Only that CLI makes provider requests using the subscription. If sign-in requires the owner, say so privately before beginning paid or long-running work. The CLI, remote helper and optional Harness Switch integration must not read or forward subscription credentials, proxy model traffic or install login folders from a saved workspace. No automatic fallback to API billing, another account, another provider or another execution host. Keep model usage limits separate from runner capacity.

Trust the approved workflow and the code selected for that job. Sharing an operating-system account within the job does not disqualify it. This trust does not extend to an unreviewed ref, a fork or a different job. Require a supported subscription sign-in for the selected [provider](research.md#agent-compatibility) and repository.

Before using a real account, trace the origin of requests with a synthetic service and inspect what a public reader can see. Check dispatch inputs, run names, logs, annotations, summaries and artifacts on success, failure, cancellation and retry. Keep credentials out of checkpoints and child job payloads. Limit public reporting to approved status fields. If private delivery fails, stop without publishing the private output.

Harness Switch runs on the runner and can select an authorized account. Each fresh runner still needs supported sign-in. Avoid automatic retries or account changes after an ambiguous error. Return missing authorization, required decisions, quota exhaustion, timeout, cancellation, provider failure and incomplete recovery separately.
