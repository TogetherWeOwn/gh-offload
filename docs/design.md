# Proposed command and execution contract

This is a review draft. None of the commands below are installed by this repository yet. The [plan](plan.md) records the release decisions. The [research](research.md) explains the platform limits.

## What a caller sees

A job uses a fresh Actions runner in the selected project. A named machine uses a codespace owned by the authenticated user. Choosing a machine explicitly is the only way to run on one. Losing access to one backend never switches the caller to the other.

```sh
gh offload doctor
gh offload init --actions
gh offload snapshot create rust-db --from ./rust-db.toml
gh offload run --snapshot rust-db --dry-run -- cargo test --locked
gh offload run --snapshot rust-db --public --detach --json -- cargo test --locked
gh offload wait REQUEST --json
gh offload fetch REQUEST --output ./results
```

`init` writes a local workflow for the project to review. It reports when the workflow still needs to land on the default branch. The dry run may read GitHub metadata. It creates no resources, runs no project hooks, and discloses no command to GitHub. It reports the repository, source, backend, setup revision, effective audience, requested authority, billing category, timeout, and missing prerequisites.

```sh
gh offload new --name fix-parser --snapshot rust-db --idle-timeout 30m
gh offload exec fix-parser -- cargo test parser
gh offload exec fix-parser --detach -- cargo build --release
gh offload ssh fix-parser
gh offload pull fix-parser ./target/report.json ./report.json
gh offload stop fix-parser
gh offload resume fix-parser
gh offload exec fix-parser -- git status --short
```

`exec` uses that workspace's current files. It reports the actual HEAD and dirty state. `run --machine fix-parser` instead requests an isolated worktree on the same host for a specific commit. Neither command resets existing edits. A stopped machine needs an explicit resume. If a capability is missing, show the remedy and exit before starting the task.

| Operation | Contract |
| --- | --- |
| `doctor`, `init` | Check authentication, project visibility, workflow policy and revision, access to both backends, required host tools, and pending approvals. Show unknowns as unknowns. Review generated changes before installation. |
| `run`, `exec` | Treat everything after `--` as an argument vector. Use `-- sh -lc '…'` for intentional shell syntax. No command catalog is required. |
| `status`, `wait`, `logs`, `fetch`, `cancel` | Address one request. Show a provider link and attempt. Wait for a terminal state or detach on local timeout. Attempt cancellation only on explicit request. |
| `new`, `list`, `ssh`, `stop`, `resume`, `delete` | Use a repository-scoped alias or exact machine ID. Show ownership, idle timer and expiry. Refuse ambiguous names. Check unsaved work before deletion and require explicit confirmation of the identified machine. |
| `push`, `pull` | Copy named paths to or from a selected machine. Show a file manifest first for directory transfers. Reject unexpected overwrites. |
| `snapshot create`, `list`, `show`, `remove` | Save and inspect local revisions. Removing a name leaves running work, machines and registry content alone. |
| `agent` | Run a tested provider preset with a bounded task and explicit output policy. Direct invocation of other tools stays available through `run` and `exec`. |

### Terminal and agent output

* The terminal shows the request ID before submission, then the provider link and state. Send progress to stderr. Keep task output separate. Escape terminal control sequences in rendered remote messages.
* `--json` writes one versioned object to stdout for success or failure. `--jsonl` writes sequenced state and output events with a final result when attached. Detached submission returns an acknowledgement with a request ID. It says nothing about success of the task. Noninteractive modes never prompt.
* The minimum record is `schema_version`, `request_id`, `backend`, `repo_id`, `source`, `snapshot_digest`, `remote`, `phase`, `outcome`, `exit_code`, `outputs`, `error`, and `next_action`. Use strings for provider IDs. A missing process exit is null. A machine execution and an Actions attempt have different remote fields.
* An attached command returns its known exit code when results are complete. A local usage or policy refusal returns 2, unresolved state 3, confirmed infrastructure failure 4, cancellation 130, and remote timeout 124. Commands can return these numbers too. Automation must inspect the typed outcome. Preserve a known child exit separately when result retrieval fails. A local wait timeout or Ctrl-C detaches and prints how to reconnect.
* For Actions, follow job and step states and fetch available logs. Show when output is delayed. For Codespaces, stream through SSH when attached. Detached jobs keep offset-addressable logs in their own workspace directory. No relay server or undocumented streaming endpoint is assumed.

Example of a lost reply, with unrelated fields omitted.

```json
{
  "schema_version": 1,
  "request_id": "req_7f3a",
  "backend": "actions",
  "phase": "reconciling",
  "outcome": "unknown",
  "exit_code": null,
  "next_action": "gh offload status req_7f3a"
}
```

## One reusable setup

A local name points to an immutable recipe revision. The following illustrates a native setup. A container variant can pin the workload and service images by digest and declare a database readiness check.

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
4. Use the same workload inside either host. For container mode, check Docker access, registry permissions, CPU architecture, free disk and file ownership. Support bounded Compose services as an optional input. Normalize only the declared subset. Reject unsupported hooks, host mounts, ambient variables and privileges before launch. Give each isolated run its own network, volumes and health deadline. Tear down only its resources.
5. The outer codespace can use the repo's existing dev container. It must support SSH and any required runtime. Selecting a local snapshot never rewrites the remote dev container. A machine remembers its setup revision and rechecks it on resume. A missing or mismatched tool produces an explicit repair choice.
6. Cache keys include repository, trust scope, OS, architecture, tool versions, recipe revision and dependency lock digests. Restore from reviewed sources only. A cache miss reruns setup. Make writes a separate trusted operation. Disable job cache access where it is unnecessary using [cache permissions](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#cache-mode). Never cache credentials or a whole home directory.

A recipe pins only declared inputs. A native host can change underneath it. An image leaves the host kernel, external services and network responses outside the guarantee. Save the observed versions and actual source separately in the result. A rerun requires a new request ID.

## Source and trust

A trusted developer or authorized automation selects the repository. Resolve the host, immutable repository ID, current visibility, default branch, requested commit and actual execution identity. Confirm the commit is available to that repository. Do not silently use the remote branch tip when the local tree differs. Check visibility and policy again at execution. Treat any previous disclosure as irreversible.

| Situation | Proposed behavior |
| --- | --- |
| Pushed source on public Actions | Require `--public` for the whole request. Include command, setup, arguments, logs, artifacts and possible patches in the disclosure. Reject any input marked private. |
| Private Actions | Run inside the same private repository. Explain that its readers may see results and that compute can be metered. Never redirect work into a public repository. |
| Unpublished edits | Prefer explicit transfer into an isolated worktree on a trusted codespace. Preview tracked additions, changes, deletions and explicitly selected untracked files. Reject ignored files, credentials, path escapes and unsupported submodules. Verify base and file hashes before executing. No automatic push. |
| Fork or unknown trust | Refuse privileged runs and prevent repository content from granting authority. Do not offer a normal codespace as an untrusted-code sandbox. The operator's isolation rules still apply. |
| Existing dirty workspace | Show changes and preserve them. Require an explicit target before copying, applying a patch, replacing a file, or deleting anything. |

The extension trusts only the local user's explicit policy and reviewed remote configuration. A repository may request capabilities but cannot grant itself publication, spending or write rights. Bind remembered choices to host, user, repository ID, backend, visibility, and policy revision. Invalidate them on relevant changes. Unknown billability requires approval before a metered action. Show provider, payer when known, timeout, retention and remaining uncertainty. Never promise that a wall-clock limit caps a provider bill.

## Execution and recovery

Use a single Rust package with a small CLI and library modules. Parse GitHub responses at the boundary. Prefer `gh api` with an explicit version for REST and `gh codespace ssh` for connections. Prove argument handling, redirection, conditional requests and authentication with fixtures before choosing more dependencies. Do not read tokens into command arguments. No daemon is needed on the caller's laptop.

| Record | Owner | Meaning |
| --- | --- | --- |
| `SnapshotRevision` | Local immutable store | Normalized environment and readiness requirements |
| `Request` | Local journal | Unique ID, chosen target, expected source, revision, approved scope, deadlines and requested outputs |
| `ActionsAttempt` | GitHub Actions | Host, repo ID, workflow ID and revision, run ID and attempt. Keep the requested source SHA distinct from the workflow SHA. |
| `Machine` | GitHub Codespaces | Owner, repo ID, immutable machine ID, provider name, workspace, observed state and retention |
| `MachineCommand` | Workspace command record | Machine ID, request ID, working directory, process identity, start marker, output offsets and terminal receipt |
| `Result` | CLI after validation | Separate provider state, setup status, task exit, collection status, observed inputs, and output digests |

Store each request separately with private permissions. Exclude secrets and raw prompts, and avoid saving complete command bodies by default. Write through a temporary file and atomic rename. Claim a caller-supplied request ID before any network mutation. Concurrent local submissions with identical intent join. Conflicting reuse fails. The local journal cannot provide cross-device exactly-once execution. Other devices can inspect known remote IDs. Require an explicit new request to run again.

### Actions

1. Generate a small reviewed `workflow_dispatch` workflow on the project's default branch. Pin actions and the helper by immutable revision. The dispatcher selects a trusted workflow ref and passes the exact source SHA separately. Reject unexpected workflow revisions or origins. Limit the runner to the approved hosted labels, enforce actor and source policy in the workflow, and refuse expired requests and automatic reruns.
2. Send a size-checked data envelope via stdin to the versioned API. Use a request marker in the run title. Never interpolate caller text into workflow shell source. Parse arguments as data and launch the selected executable directly. Explicit shell invocation is still supported. Do not grant the generic executor publishing rights or provider secrets. Use read-only checkout with credential persistence disabled.
3. Persist the returned run ID and attempt. If the reply is lost, search the expected workflow's paginated runs for the request marker, time window, repository, actor and workflow revision. Match the precise request before adopting it. A missing, conflicting or multiple match stays unresolved. Never retry a submission because a lookup is empty.
4. Record setup, command exit and collection separately. Upload a small result receipt and requested files even on ordinary command failure. Bound output size and retention. Keep the workflow conclusion consistent with failure. Verify run, attempt, request, commit, setup and artifact digests before extraction. Refuse path traversal, links, duplicate paths and oversized archives. A digest checks transfer integrity. It cannot prove a hostile job told the truth.
5. Respect [rate-limit headers](https://docs.github.com/en/rest/using-the-rest-api/best-practices-for-using-the-rest-api), back off with jitter and reuse state when unchanged. [Cancel](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation) is a request. Wait for the observed outcome. A missing receipt after termination stays unknown unless independent evidence proves the command never started.

### Codespaces

1. Preflight user access, machine sizes, repository configuration, requested permissions and costs. On create, persist a unique marker in the display name. Observe the actual machine ID, owner and repository, then wait for availability and SSH readiness. Resolve an ambiguous create by listing matching owned machines. Do not create another machine on timeout.
2. Use a fixed remote launcher with a data channel for arguments. Check the actual checkout and working directory before starting. Serialize stateful edits per workspace by default. Isolated runs use separate directories. Do not treat file or environment access inside one machine as tenant isolation.
3. For detached execution, claim a request directory under `/workspaces`, record process identity and start time, and persist output offsets and completion atomically. Test that the process survives SSH disconnect. Verify identity before signalling anything. Never cancel by PID alone. A restart without a matching receipt yields an interrupted or unknown task. Do not restart the command implicitly.
4. A stop warns about active commands and keeps saved files. Resume rechecks trust, credentials and service readiness. A delete reports outstanding changes, active work and expiry, then requires explicit confirmation. Unknown remote state blocks destructive cleanup. An idle timer belongs to GitHub. No artificial activity extends it.

## Coding agents

An agent can be the caller or the program being run. A local agent can submit any allowed command, persist its request ID and return later. A remote agent can receive a task and produce a report or patch. These examples use an approved active machine.

```sh
gh offload agent codex --machine fix-parser --prompt-file ./task.txt --output patch --detach --json
gh offload agent claude --machine fix-parser --prompt-file ./review.txt --output report
gh offload agent antigravity --machine fix-parser --prompt-file ./review.txt --output report
```

Each preset checks that the provider is installed and authorized, the requested output mode is supported, and the workspace is available. If another task owns the workspace, show that request ID and stop. A provider's own conversation state belongs to that provider.

Offer a provider preset as a convenience over the same execution contract. Read a prompt from stdin or a selected file and classify its audience before choosing the transport. Keep raw prompts out of CLI history, run titles and diagnostic logs. Use the provider's documented unattended authentication and separate [Actions secrets](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/use-secrets) from [Codespaces secrets](https://docs.github.com/en/codespaces/managing-your-codespaces/managing-your-account-specific-secrets-for-github-codespaces). Never copy login directories or local session files.

For trusted Actions agents, use a separate reviewed path with an approved executable, fixed secret bindings, protected refs and any required environment review. No user-supplied setup hooks share that privileged execution path. For Codespaces, disclose existing ambient credentials. A tool allowlist or read-only prompt alone cannot contain repository code. A caller requiring stronger isolation must receive a refusal if the host cannot enforce it.

Report missing credentials, a blocked tool, an unavailable model, timeout, cancellation, provider failure and an invalid result distinctly. Never change providers on failure. Collect a report or patch against a recorded base. Check size, changed paths and binary changes. Applying a patch or publishing a proposed branch is a separate authorized operation. Never merge, push to a protected branch, or replace required CI.
