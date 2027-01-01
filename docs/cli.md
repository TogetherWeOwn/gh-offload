# Standalone CLI reference

Install with `cargo install --locked --path .` from the source directory. Use the resulting `gh-offload` binary from any directory.

```sh
gh-offload doctor
gh-offload doctor --repo TogetherWeOwn/gh-offload --json
gh-offload run --dry-run --offline --jsonl --repo TogetherWeOwn/gh-offload \
  --sha a400234dcb6b577818ac2bb612d376fb6b25a0b5 -- cargo test --locked
```

- [`private`](protected.md) previews, submits, and recovers a synthetic private command on Linux and macOS. This path requires separate storage setup and has no public fallback.
- `doctor` can check the metadata credential alone. Add `--repo OWNER/PROJECT` to check a repository and its expected workflow. Add `--sha FULL_COMMIT` to check a specific commit.
- [`source inspect --sha FULL_SHA`](source.md) checks which changes a fresh checkout would miss in a trusted local Git worktree. Inspection is offline.
- `init --repo OWNER/PROJECT` checks the workflow setup for a public GitHub.com project. See [Preview repository setup](#preview-repository-setup).
- `run --dry-run` requires one GitHub.com `OWNER/PROJECT`, a full 40-character commit SHA, and a nonempty executable after `--`. Quote arguments as needed for your shell. The CLI treats the resulting argument vector literally. It reports the argument count and redacts all elements, including the executable.
- `--offline` skips network and credential reads. The result marks GitHub metadata unknown. A syntactically valid offline preview can still return exit 0.
- [`batch`](batch.md) previews or schedules a manifest of independent public checks on Unix. Retain the manifest and request IDs for reconnection.
- `snapshot create|list|show|remove` manages local snapshots on Linux, macOS, and Windows. Select a saved alias or exact digest with `run --dry-run --snapshot NAME|sha256:DIGEST` to preview it offline. Live public checks accept a native or [container](container.md) Linux x64 snapshot with `--approve-snapshot sha256:DIGEST`. [Read the snapshot commands and recipe reference](snapshots.md).
- `--public` acknowledges publication of the command, arguments, run metadata, and output. In a dry run it records the acknowledgement for the preview.
- `agent --provider codex --stdio` serves the [agent's GitHub Actions tool](agent-actions.md) for a preapproved disposable public check. Codex control and sign-in stay local.
- [Run Codex on a GitHub machine](#run-codex-on-a-github-machine) with `agent --provider codex`. The `claude-code` and `antigravity` providers still explain why they cannot run and leave stdin unread.
- `claude-smoke --dry-run` reports the status of the standalone Claude Code smoke preview. See [Preview the Claude Code smoke workflow](#preview-the-claude-code-smoke-workflow).
- `--help` and `--version` describe the local binary.

## Run Codex on a GitHub machine

**Only submit public work.** The dispatch repository publishes the prompt, reply, and patch in its Actions run. The artifact also includes the transcript and stderr. Keep secrets and unpublished code out of the prompt. Use `--public` to acknowledge publication, including when you read the prompt from stdin.

Use the Linux or macOS client. Set `GH_OFFLOAD_GITHUB_TOKEN` through your secret manager. The token needs metadata, contents and Actions variables read access and Actions write access on the target repository. Use Actions read access to follow the run and download results. Before reading stdin, the CLI checks public visibility, the enrolled repository ID and the installed workflow bytes. It refuses private, internal, and unverified targets. You cannot dispatch offline.

```sh
gh-offload agent --provider codex --repo OWNER/NAME --public -- Fix the failing test
gh-offload agent --provider codex --repo OWNER/NAME --public --ref topic/fix \
  --model gpt-6.2-sol --effort max --timeout 30 --detach --prompt-stdin < prompt.txt
```

Choose one prompt source. The CLI joins words after `--` with spaces. Use `--prompt-stdin` to preserve line breaks. The prompt must be nonempty UTF-8. GitHub [limits the combined workflow inputs](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#onworkflow_dispatchinputs) to 65,535 characters. The CLI uses a conservative 65,535-byte limit on the UTF-8 JSON for all inputs, including the job ID, settings and escaped characters. If the inputs are too large, the CLI refuses them before saving a request or dispatching a job.

GitHub checks out the target's default branch unless you select `--sha FULL_SHA` with 40 hexadecimal digits or `--ref REF` with a branch, tag, or commit. Local edits stay on your machine. Set `--model MODEL` and `--effort LEVEL` independently for each task. Supported effort names are `low`, `medium`, `high`, `xhigh`, `max`, `ultra` and `persistent`. The chosen model must support the requested level. Omit either flag to keep its default. Explicitly empty values for `--ref` or `--model` are rejected.

The runner timeout defaults to 60 minutes and accepts 5 to 300 whole minutes. The attached client allows five extra minutes for queueing and collection. If the client times out, reconnect with the same request ID.

[Prepare the target project](#prepare-a-repository-for-codex) before its first job. [GitHub's Actions terms](https://docs.github.com/en/site-policy/github-terms/github-terms-for-additional-products-and-features#actions) tie hosted work to the software project associated with the workflow repository. The run URL, logs and artifacts belong to the target project. The job checks out one commit under `work/`.

For a [pull request review](../.agents/skills/gh-offload/references/codex.md#review-a-pull-request), pin the head with `--sha`. Include the exact comparison SHAs in the prompt and state whether Codex may fetch them from the same public repository. Verify `repo` and `base_sha` in `result.json`. Here `base_sha` is the checked-out PR head. Check `stderr.txt` and `transcript.txt` for command output. Treat any unverified comparison as incomplete, even with exit 0.

Omit `--via` and unset `GH_OFFLOAD_AGENT_REPO`. For compatibility, `--via` takes precedence over that variable. If set, the effective value must match `--repo`. A conflicting value stops dispatch. Existing request IDs still resolve on their original host. Never submit the prompt again to move an existing job.

By default the CLI waits, prints Codex's reply, and saves the files under `./gh-offload-results/REQUEST_ID/`. Inspect `changes.patch` before applying it. The CLI leaves your checkout unchanged. With `--detach`, stdout gives the request ID or a structured acknowledgement. Use that ID on the same machine to reconnect.

```sh
gh-offload status REQUEST_ID
gh-offload wait REQUEST_ID --timeout 600 --jsonl
gh-offload fetch REQUEST_ID --output ./codex-result
```

The private journal stores the request ID, repositories, target ref, and a SHA-256 digest of the prompt. The request ID doubles as the workflow job ID. If the dispatch response is lost, use the same ID with `status`, `wait`, or `fetch`. These commands use only GET requests. They look for the exact run title `codex REQUEST_ID` until the CLI saves a binding. A search that reaches GitHub's 1,000-run limit, has inconsistent pagination or yields no match leaves the outcome unknown. Once GitHub acknowledges a run, the CLI keeps that run ID even when its details are temporarily unavailable. Attached runs and `wait` try up to 15 reads for a delayed run or title. They require a matching title, repository, run ID and first attempt before collecting results. Multiple matches report a conflict. Starting `agent` again creates a new request.

Online `status` reports the workflow state. `wait` follows it and checks for the result artifact on completion. Its local timeout is in seconds and defaults to 300. Both leave `exit_code` null. Use `fetch` to download `codex-result-REQUEST_ID`. Omit `--output` to use the default directory, or choose a fresh directory under an existing parent. The workflow requests seven days of retention.

The files are `reply.md`, `changes.patch`, `transcript.txt`, `result.json`, and `stderr.txt`. A failed Codex process can leave no reply. The files can total up to 64 MiB, with limits of 1 MiB for the reply and 16 KiB for the receipt. The CLI checks the archive digest, filenames, sizes, and receipt identity before publishing files. For a full commit SHA, the reported checkout must match that exact revision. A repeat fetch downloads the archive again and verifies the existing directory before accepting it.

Attached runs and `fetch` return `codex_exit` from `result.json`. Structured results report `command_exited`, the numeric `exit_code`, and saved paths in `outputs`. A completed workflow without a valid result artifact leaves the outcome unknown and returns 3.

GitHub can upload a partial archive after a cancellation or timeout. If the artifact is missing or fails validation, the CLI names the interruption in `error.message`. Check `provider.conclusion` for `cancelled` or `timed_out`. The Codex exit stays unknown. Treat the task as incomplete and inspect the original run before starting another job.

### Codex Fast mode

Use `--model gpt-6.3-astra --fast` for one new remote Codex job. This works with either client. Effort remains independent. Omit `--fast` to leave the service tier unset. [Fast can use more plan allowance](https://developers.openai.com/codex/speed/).

```sh
gh-offload agent --provider codex --public --repo OWNER/NAME \
  --sha FULL_SHA --model gpt-6.3-astra --fast --effort high -- Run the unit tests
```

The workflow passes `-c 'service_tier="fast"'` to that Codex process. [Codex sends `priority`](https://developers.openai.com/codex/config-reference/#service_tier) in its request. The runner log confirms the request. Actual service depends on the provider. The flag does not change saved settings or existing jobs.

Upgrade clients first. Each row of [the compatibility list](../scripts/codex-workflows.sha256) pairs the bundled workflow SHA-256 with its approved predecessor. The previous workflow accepts ordinary jobs only. Fast requires the exact current workflow. If preflight reports `fast_workflow_required`, update the target workflow before submitting. To roll back, omit the flag and restore the previous workflow through a pull request. Keep the updated clients for recovery by request ID.

### Prepare a repository for Codex

1. Open a reviewed pull request adding [codex-agent.yml](../.github/workflows/codex-agent.yml) unchanged under `.github/workflows/` on the target's default branch. Keep branch protections and existing review requests. If a workflow with that name already exists, stop and reconcile it with its owner.
2. Protect the target's `codex-live` environment. Allow only the reviewed default branch and retain required reviewers. Review who can write workflows and dispatch jobs. The selected checkout and the prompt must be trusted. The agent has full access to the disposable runner.
3. Set the environment secrets `NETBIRD_MANAGEMENT_URL`, `NETBIRD_SETUP_KEY` and `SWITCHER_CLIENT_JSON` through the operator's approved secret manager. Use a CI-only network key and a revocable pairing. Verify `SWITCHER_HOST` if the server address differs. Never put credentials in the workflow, prompt or dispatch inputs.
4. After the merge and environment checks, set the repository Actions variable `GH_OFFLOAD_CODEX_REPO_ID` to the target's numeric GitHub repository ID. The workflow compares it with the running repository. Leave it unset until ready. Both clients check exact workflow bytes. See [Fast mode](#codex-fast-mode) for rolling upgrades. Review updates before upgrading.
5. Submit one approved public development check against a known commit in that project. Verify the run URL, receipt, base SHA and result. Fetch twice with the same ID. If anything is missing, hold new jobs and reconnect. Removing the variable disables new submissions without affecting saved requests.

### GitHub API capacity for Codex

The Rust CLI reports GitHub's last known quota in `github_quota` when headers are available. `limit` and `remaining` count requests. `resource` names the budget. `reset_at` and `retry_at` are Unix seconds. Missing values are null. A positive count without a reset can be combined with a later reset from a sibling process. Until then, `partial_until` gives the local expiry of the partial reading in Unix seconds. On a throttle, check `error.retry_after_seconds` before reconnecting. These fields describe GitHub API calls, separate from the model provider's usage.

For a secondary limit without server timing guidance, waiters back off for at least one minute. Repeated secondary limits increase the delay exponentially, with at most three retries per invocation.

With 64 or fewer requests left and a known future reset, periodic run checks pause even outside the notification feed. Explicit verification can still use the remaining budget. If the count is too low to dispatch and GitHub gives no reset time, the reported delay includes the local expiry of that partial reading.

An attached submission can wait up to five minutes to restart the read-only preflight. Detached submissions return a refusal immediately if the known budget is too low. The client never automatically retries a dispatch POST. Keep the original request ID if submission is uncertain. Attached jobs and `wait` resume throttled GitHub reads when the delay fits the remaining local wait time. A longer delay, Ctrl-C or a timeout leaves the remote job alone. Reconnect with the original ID.

If artifact storage throttles a download, the CLI stops and reports the longer of the storage and GitHub API delays in `error.retry_after_seconds`. Wait that long, then run `gh-offload fetch <request-id>` with the original ID. Other jobs can still use the available GitHub API quota.

For multiple T3 Code threads on one machine, configure the [optional Rust completion monitor](../services/monitor/README.md). Use one private data directory for processes sharing a GitHub installation budget. With the monitor, prefer `wait` over loops of `status` calls. An event triggers another GitHub check. It cannot certify a result. The shell helper does its own polling.

### When Codex hits a limit

The runner starts Codex once. If Codex exits, the workflow attempts to upload the result, diagnostics, and any partial patch. A cancelled job or hard timeout can leave no result. A local wait timeout only detaches the client.

For attached runs or `fetch`, capture JSON even on a nonzero exit. A verified nonzero Codex exit includes an advisory `codex_failure` object and `next_action`. For example, a provider that reports a delay in seconds can produce this field.

```json
{"codex_failure":{"reason":"rate_limited","retry_after_seconds":25,"patch_available":true}}
```

The CLI checks the last Codex error line in `stderr.txt`. HTTP 429 can indicate either throttling or an account limit. An explicit quota error such as `insufficient_quota` in the provider's error code or type takes precedence over the status. A message can be missing, misleading, or quoted from a tool. The receipt controls the exit code. The hint never starts a job.

| Reason | Next step |
| --- | --- |
| `rate_limited` | Pause submissions. Honor the provider's delay. A null delay means the CLI has no reliable number of seconds. |
| `usage_limit` | Check the account's reset time or available capacity before starting more work. |
| `provider_refusal` | Stop and report the refusal. Do not retry the task or bypass safeguards. |
| `unknown` | Inspect the transcript and diagnostics before deciding whether to retry. |

If `patch_available` is true, inspect the saved patch first. A new dispatch starts a fresh job. Reconnect with the same ID for GitHub read errors, missing acknowledgements, or an unfinished run. A GitHub API rate limit is separate from a Codex failure.


## Preview the Claude Code smoke workflow

```sh
gh-offload claude-smoke --dry-run
gh-offload claude-smoke --render-workflow > /tmp/claude-smoke.yml
actionlint /tmp/claude-smoke.yml
```

Both commands run offline. The dry run exits 2 with `claude_smoke_blocked`. The renderer writes the inactive [workflow template](../templates/agents/claude-smoke.yml) to standard output. Review it outside `.github/workflows/`.

The template targets a first-attempt manual run on the protected default branch of `TogetherWeOwn/gh-offload`. It selects the source from PR #30 by full commit SHA. On GitHub-hosted Linux, the pinned official Anthropic action would install and run Claude Code for a single task that reads the public README. The template accepts zero dispatch inputs. The project-owned reporting step discards the temporary prompt and execution files and emits only `succeeded` or `failed`. The template has no artifact or private result delivery step.

The proposed setup requires a GitHub environment named `claude-smoke`, restricted to `main`, with required independent reviewers and bypass disabled. The OAuth token belongs only in that environment under `CLAUDE_CODE_OAUTH_TOKEN`. Reviewers must verify that the same name is absent from repository and organization secrets. The official action receives the token through its dedicated OAuth input. The workflow supplies the read-only GitHub token separately and configures no alternative model provider. [Anthropic's Pro and Max setup guide](https://github.com/anthropics/claude-code-action/blob/bbf0250c9672175517039bce8e01e0ec1dfc7b23/docs/setup.md) and [GitHub environment protection](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments).

Keep the job disabled. Live environment gating, subscription billing and the action's GitHub-visible output need separate owner-approved validation. The action has its own logging, including in normal mode. The local status tests cover only the reporting step. Private prompts and results require the planned private delivery path before use.

The [signed-out Claude Code experiment](evidence/claude-cli-signed-out.md) checks the official CLI directly and through Harness Switch with a clean home and no network access.

## Preview repository setup

1. Run `gh-offload init --repo OWNER/PROJECT`. GitHub Actions needs a workflow file to define the job the repository will allow. The command checks the repository and its default branch for `.github/workflows/gh-offload.yml`. Add `--dry-run` for the same read-only check.
2. To see the exact file when it is missing, use an approved GitHub user token through `GH_OFFLOAD_GITHUB_TOKEN`. The preview identifies the actor the workflow would allow and pins the default branch commit you reviewed. The workflow accepts only checks with public inputs and output. [Read the workflow policy](actions-template.md).
3. If a setup pull request already exists, follow its review link. The lookup checks the same repository's `gh-offload/setup` branch and verifies that the change adds only the setup workflow. If setup is missing, review the proposal with a maintainer.

Private, internal, archived, and fork repositories are outside the setup policy. GitHub may require repository Administration read access to report Actions settings. An active workflow with matching bytes can report ready while the repository-wide setting is unknown. Live dispatch requires verified enabled Actions and repository push access.

### Open an approved draft setup pull request

`--open-pr` alone checks for an existing pull request or shows the proposed file and approval value. On Unix, pass that value with `--approve` after reviewing the proposal. The approval binds the repository name and ID, actor ID, default branch, base SHA, file path, and exact file bytes.

**The setup branch and draft pull request are public.** Creating either can trigger ordinary repository CI. The CLI uses the fixed `gh-offload/setup` branch and submits a draft PR for manual review.

```sh
gh-offload init --repo OWNER/PROJECT --open-pr --approve APPROVAL
```

Use a repository-scoped GitHub user token for an actor with verified push access. GitHub must report enabled Actions. A fine-grained token needs Metadata read, Administration read to check Actions settings, Contents write to create Git objects and the branch, Workflows write to add the workflow, and Pull requests write to open the draft. A classic token needs `repo` for the settings check and `workflow` for the workflow file. Rulesets, organization policy, and token restrictions may still block a write. [Actions settings](https://docs.github.com/en/rest/actions/permissions?apiVersion=2026-03-10#get-github-actions-permissions-for-a-repository), [Git references](https://docs.github.com/en/rest/git/refs?apiVersion=2026-03-10#create-a-reference), [pull requests](https://docs.github.com/en/rest/pulls/pulls?apiVersion=2026-03-10#create-a-pull-request), and [classic scopes](https://docs.github.com/en/apps/oauth-apps/building-oauth-apps/scopes-for-oauth-apps).

### Recover a setup request

If GitHub's identity, actor, base, or workflow proposal changed before submission, run `init` again and review the current state. An existing setup branch or PR can block a new proposal. Inspect it with a maintainer.

If a write is refused or unconfirmed, check the attempt from the same Unix account using the same GitHub actor.

```sh
gh-offload init --repo OWNER/PROJECT --setup-status
```

The CLI records attempts in the private `~/.gh-offload-setup-v1` directory before sending a write. Status and repeated approvals use read-only reconciliation. A lost branch response can leave the branch without a PR. A lost or malformed PR response can still resolve to a verified review URL. A moved default branch, changed proposal, missing object, or unreadable response can leave the attempt unresolved.

Keep the local record. After a rate limit, wait for the limit to reset before checking status again. If the result stays unresolved, have a maintainer inspect the setup branch and related PRs in GitHub and decide how to proceed manually.

After a maintainer reviews and merges the PR, run bare `init` to check the installed workflow. The default setup policy accepts the current default branch SHA when the installed workflow matches the reviewed policy for the actor.

In `--json` or `--jsonl`, read the file and approval from `setup.state.preview.contents` and `setup.state.preview.approval`. An explicit request or status check can return `setup.attempt` with a reason or a verified review URL.

## Metadata and prerequisites

The CLI uses direct HTTPS to `api.github.com` with bundled trust roots and REST version `2026-03-10`. Proxies and redirects are disabled. Read-only commands use GET. Preview checks the repository, the requested SHA, and whether GitHub lists `.github/workflows/gh-offload.yml`. Disposable check dispatch also checks the exact workflow bytes and current ref. Offline mode uses no cached approvals. [Repositories](https://docs.github.com/en/rest/repos/repos?apiVersion=2026-03-10#get-a-repository), [commits](https://docs.github.com/en/rest/commits/commits?apiVersion=2026-03-10#get-a-commit), and [workflows](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10#get-a-workflow).

Online mode reads only `GH_OFFLOAD_GITHUB_TOKEN` for authentication. Set it in the process environment through your approved secret manager. Use a short-lived GitHub user token or installation token limited to the intended repositories. Private previews need read access to repository metadata, contents for the SHA, and Actions for the workflow check. GitHub may hide an inaccessible resource behind a 404 and may omit a resolvable user ID for an installation credential. The CLI reports those observations as unknown. Unset the variable to use anonymous public reads. [Authenticated user](https://docs.github.com/en/rest/users/users?apiVersion=2026-03-10#get-the-authenticated-user).

The preview suggests a standard Linux runner for `linux/amd64` snapshots and requests without a snapshot. For other snapshot platforms, `plan.runner` is null. Runner availability, payer, workflow approval, permissions, private delivery, timeout, and retention can remain unknown.

A dry run treats commands as data and leaves the submission journal untouched.

## Submit a disposable public check

Use the Unix client with a public, unarchived, non-fork GitHub.com repository that already has the reviewed workflow on its default branch. The workflow uses the standard `ubuntu-24.04` runner. The source must be a full GitHub commit SHA approved by the installed workflow. Local files, Git changes, and environment variables are outside the request.

Use `--public` when you approve publication of the executable, arguments, run metadata, and all output. Use `--disposable` to confirm that the check needs no secrets, lasting changes, or private recovery. Review the command, source, and likely outputs before submitting. The CLI treats the arguments literally and cannot determine what a program will do or disclose. Use an approved GitHub user token for the workflow's allowed actor. The CLI verifies repository push access and enabled Actions. GitHub enforces the token's Actions write permission when it receives the dispatch. [Create a workflow dispatch event](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10#create-a-workflow-dispatch-event).

```sh
gh-offload run --public --disposable --detach --json --repo OWNER/PROJECT \
  --sha FULL_COMMIT -- printf '%s\n' 'public readiness check' ''
```

The CLI flushes the request ID to stderr before sending. Stdout holds the final result. A `bound` result identifies a GitHub run and attempt. The task exit stays null. If the reply is lost, redirected, rate limited, or otherwise unverified, the result stays `unknown` unless the journal already has a verified binding. The CLI makes one POST attempt per new claim and sends zero POSTs during recovery.

Use `--request-id REQUEST_ID` if you need to choose the ID before launching the CLI. Keep the same ID, repository, SHA, arguments, and public output selection when recovering a submission through `run`. A repeated ID can only look up the original operation. Conflicting reuse is refused. Add `--offline` to recover from a saved binding without GitHub or credentials. A new offline run is refused. Use a fresh ID for a separate, explicitly authorized check.

Local HTTPS tests cover submission and recovery. Live GitHub dispatch, execution, and recovery still require an approved P0 trial.

### Keep selected public files

Repeat `--public-output RELATIVE_FILE` before `--` to publish up to eight files from the runner's checkout. Use only filenames and contents you would publish in the repository. The paths are public request data. The upload requests one day of retention.

Cargo can hard-link a release binary to another file in its build directory. The runner refuses hard links. Copy the binary to a new directory and select the copy.

```sh
	gh-offload run --public --disposable --detach --repo OWNER/PROJECT --sha FULL_COMMIT \
	  --public-output public-build/my-program -- sh -c \
	  'cargo build --release --locked && mkdir public-build && cp target/release/my-program public-build/'
```

Use the same selection with `run --dry-run --public` to list the exact paths without dispatching. Each path is at most 240 ASCII bytes. Separate path segments with `/`. Segments can contain letters, digits, underscores, hyphens, and dots, and must start with a letter, digit, underscore, or hyphen. The selection can include up to 64 MiB total. It requires the reviewed workflow with public output support.

The runner collects regular files at these paths after the command returns, including after a nonzero exit. Duplicate declarations are refused. Directories, hidden paths, globs, and links are refused. If any file is missing, unsafe, changes during collection, or exceeds the limit, the workflow reports a collection failure and uploads no selected files. With no selection, the workflow only collects the result receipt.

The artifact `gh-offload-outputs-v1-RUN_ID-ATTEMPT.zip` contains `manifest.json` and members named `file-01` through `file-08` in sorted selection order. The [manifest schema](../schema/public-outputs-v1.json) records the request, attempt, workflow and source revisions, and each member's exact path, byte count, and SHA-256 digest. The archive stores bytes without the original file permissions. View the artifact on the GitHub Actions run page or retrieve the verified files with [fetch](#fetch-selected-public-files).

### Submit with a GitHub App installation

Add `--github-app-installation` to the detached public command when your trusted launcher supplies a dedicated installation token in `GH_OFFLOAD_GITHUB_TOKEN` and its verified grant in `GH_OFFLOAD_TRUSTED_APP_GRANT`. The reviewed workflow must already pin the numeric ID of the app's bot account and approve the source SHA. The regular user mode checks the user's repository push permission.

The CLI checks the token's single-repository scope using GitHub's installation repository list. It checks the public, non-fork repository, discovered app and bot identity, enabled Actions, and exact workflow policy before dispatch. It binds a run only after GitHub identifies both the actor and triggering actor as the pinned bot.

Use the same opt-in flag and request ID when repeating `run`. For online recovery with `status`, status refresh, and `wait`, supply a current token and grant for the same installation. A saved binding can be read locally. The CLI's cancellation command requires a user-submitted run.

#### Trusted launcher handoff

The trusted launcher must verify its approved app, app owner, installation, and repository owner against GitHub's installation and app APIs. It must derive the grant from GitHub's successful issuance of the exact token passed to the CLI. Scope that token to the one approved repository and to Actions write, Administration read, Contents read, and Metadata read. Administration read is required to verify that Actions is enabled. Use the grant for development of the approved repository. [Token issuance](https://docs.github.com/en/rest/apps/apps?apiVersion=2026-03-10#create-an-installation-access-token-for-an-app) · [Repository Actions settings](https://docs.github.com/en/rest/actions/permissions#get-github-actions-permissions-for-a-repository)

The installation token can list its repository access. Installation identity is available to the issuer via app-authenticated endpoints, and effective permissions are part of the issuance response. The app registration's permissions describe the app. A token can carry a narrower grant. If your trusted launcher cannot verify and pass the issuance metadata, the CLI refuses installation-mode dispatch. [Installation repository list](https://docs.github.com/en/rest/apps/installations?apiVersion=2026-03-10#list-repositories-accessible-to-the-app-installation) · [App-authenticated repository installation](https://docs.github.com/en/rest/apps/apps?apiVersion=2026-03-10#get-a-repository-installation-for-the-authenticated-app)

Pass one JSON object in `GH_OFFLOAD_TRUSTED_APP_GRANT`. The environment must be controlled by the verified launcher. Keep both variables out of prompts and repository configuration. The following shape uses synthetic values.

```json
{
  "version": 1,
  "identity": {
    "installation_id": 935,
    "app_id": 707,
    "app_owner_id": 824,
    "repository_owner_id": 146
  },
  "repository_id": 11,
  "app_slug": "synthetic-runner",
  "expires_at": "2026-12-31T12:00:00Z",
  "token_sha256": "<64 lowercase hexadecimal digits>",
  "permissions": {
    "actions": "write",
    "administration": "read",
    "contents": "read",
    "metadata": "read"
  }
}
```

Use GitHub's RFC 3339 expiration and hash the exact bearer token bytes with SHA-256, excluding the `Bearer ` prefix and any newline. The CLI uses the hash to match the grant to the token. It looks up the numeric bot ID on GitHub and checks that ID against the reviewed workflow. [GitHub's bot identity lookup example](https://github.com/actions/create-github-app-token#configure-git-cli-for-an-apps-bot-user)

## Find an interrupted submission

```sh
gh-offload status req_0123456789abcdef0123456789abcdef --json
gh-offload status req_0123456789abcdef0123456789abcdef --offline
```

Use the original 32-digit hexadecimal request ID. The `req_` prefix is optional. A preview never creates a submission claim.

On Unix, status looks for `journal-v1` under the same per-user data directory used for snapshots. Set `GH_OFFLOAD_DATA_DIR` to an absolute path to override it. The usual base directory is `$XDG_DATA_HOME/gh-offload` or `~/.local/share/gh-offload` on Linux and `~/Library/Application Support/gh-offload` on macOS. Use a private, local journal owned by your user. Looking up an absent request creates no directory or record. Windows returns `journal_unsupported`.

Status uses the repository recorded in the claim. It returns a saved run and attempt without network access. Otherwise it searches the original submission window with bounded GitHub Actions HTTPS GET requests. It saves a binding only after checking the matching run and all pages. Recovery for GitHub App submissions needs the [trusted launcher handoff](#trusted-launcher-handoff). Other public runs can be read anonymously. For private runs, provide an approved credential with Actions read access through `GH_OFFLOAD_GITHUB_TOKEN`. Offline status skips both network and credential reads. [List workflow runs for a workflow](https://docs.github.com/en/rest/actions/workflow-runs?apiVersion=2026-03-10#list-workflow-runs-for-a-workflow).

Status returns `bound` with `remote.run_id`, `remote.attempt`, and `remote.url` when it identifies the original attempt. The task exit remains unknown. Exit 3 means the submission is unresolved. Use `error.code` to distinguish a missing claim, conflicting evidence, and an uncertain submission. For uncertain submissions, `error.reason` describes limits such as delayed visibility, inaccessible runs, incomplete pages, or rate limiting. An empty listing leaves submission uncertain. Repeat status with the original ID to check for delayed visibility. A conflicting match stays on hold in the journal.

### Refresh a saved run attempt

```sh
gh-offload status req_0123456789abcdef0123456789abcdef --refresh --json
```

Use plain `status` first if the request has no saved binding. `--refresh` reads the saved attempt and its jobs with GitHub Actions HTTPS GET requests. It keeps the original attempt even after a rerun. `--offline` and `--refresh` are mutually exclusive. [Get a workflow run attempt](https://docs.github.com/en/rest/actions/workflow-runs#get-a-workflow-run-attempt), [List jobs for a workflow run attempt](https://docs.github.com/en/rest/actions/workflow-jobs#list-jobs-for-a-workflow-run-attempt).

The human report shows GitHub's workflow, job, and step progress. JSON and JSONL put those states and conclusions in `provider` with job IDs, step numbers, known step names, and available timestamps. Refresh reads up to 100 jobs and 100 steps per job. A successful read returns `bound` and CLI exit 0. Even when GitHub reports `success`, the task's `exit_code` is null and `outputs` is empty.

If GitHub denies access, rate-limits the read, or returns missing or inconsistent data, refresh returns exit 3 with a reason and the saved binding. Open that attempt in GitHub or repeat `status --refresh` with the original request ID. For rate limits, wait until GitHub allows reads again.

### Wait for a saved run attempt

```sh
	gh-offload wait req_0123456789abcdef0123456789abcdef --timeout 120
	gh-offload wait req_0123456789abcdef0123456789abcdef --jsonl
```

On Unix, `wait` follows the original saved GitHub Actions attempt using HTTPS GET requests. If the binding is missing, use plain `status REQUEST_ID` to recover it first. Supply `GH_OFFLOAD_GITHUB_TOKEN` with Actions read access to download the public result receipt. The CLI sends the token only to GitHub's API.

After GitHub confirms the original attempt finished and the expected job uploaded its receipt, `wait` checks the archive digest and validates the receipt against the saved request. A workflow with conclusion `failure` can have a verified child exit such as 17. On a later wait, the CLI rechecks the attempt and job and can reuse the verified receipt evidence in the private journal.

The local timeout covers polling and receipt collection and defaults to 300 seconds. `--timeout` accepts whole seconds from 1 to 3600. The CLI polls about every 12 seconds and stops on a read failure or rate limit. Wait until GitHub allows reads again after a rate limit. On local timeout or Ctrl-C, repeat `wait` with the same request ID to reconnect. The remote job continues independently. If a read is in flight when you press Ctrl-C, the client can take up to five seconds to return.

Human progress goes to stderr. It shows the attempt link and changes in workflow, job, and step state. Stdout holds the final report. `--json` writes just the final record. `--jsonl` writes a `progress` record for each changed timeline and one final `result` record. `sequence` starts at 1 for each invocation. Reconnecting reads the current timeline. `--json` and `--jsonl` are mutually exclusive. `wait` accepts neither `--offline` nor `--refresh`.

The final record uses `phase: "wait"`. The last verified timeline appears in `provider` when available. `collection.state` reports `verified` or `failed` once the wait evaluates a terminal attempt for a receipt. A failed collection includes `collection.reason.code` and any available `retry_after_seconds`. Missing or invalid evidence leaves the outcome `unknown` with exit 3.

For a selected public archive, `public_output_collection` reports the upload seen in the job timeline. It reports `uploaded` or `failed` with a reason when the timeline provides that evidence. The result receipt still determines the command exit, even if an output staging or upload failure causes the workflow to fail.

Inspect `outcome`, `command.state`, and `error.reason` in automation. A verified numeric exit reports `command_exited` and returns the child's code from 0 to 255. `command.state` distinguishes `exited`, `start_failed`, and `signaled`. A start failure returns 4. A signal returns 3. Both leave `exit_code` null. If the CLI verifies an exit but cannot save the evidence, it returns 4 and still reports the verified exit in `command` and `exit_code`.

A remote cancellation returns `cancelled` and exit 130. A remote timeout returns `timed_out` and exit 124. A local timeout returns `unknown` and exit 3 with `error.reason: "wait_timed_out"`. Local Ctrl-C returns `unknown` and exit 130 with `error.reason: "wait_interrupted"`.

## Cancel a saved detached command

```sh
gh-offload cancel req_0123456789abcdef0123456789abcdef
gh-offload cancel req_0123456789abcdef0123456789abcdef --ack-run-scope --json
```

On Unix, the first command checks the saved run and shows the scope of cancellation. Use `--ack-run-scope` to authorize an ordinary cancellation of the **entire GitHub Actions workflow run**. If the binding is missing, recover it with plain `status REQUEST_ID` before using `cancel`. The repository, workflow, run, and first attempt come from the original private journal. [GitHub REST API for workflow cancellation](https://docs.github.com/en/rest/actions/workflow-runs?apiVersion=2026-03-10#cancel-a-workflow-run).

Use the approved GitHub actor that submitted the command. Its credential in `GH_OFFLOAD_GITHUB_TOKEN` must identify that user, have repository write access and satisfy GitHub's cancellation permissions. GitHub requires Actions write permission for fine-grained credentials, or the `repo` scope for classic tokens. The CLI verifies the saved public repository, active workflow, reviewed workflow revision, and single active `public-check` job before sending a request. If the job list is empty or ambiguous, retry the preview when the job becomes visible. A rerun, an unrelated run, or grouped work is refused.

GitHub's POST takes a run ID. It has no way to bind the write to an attempt. A rerun can start after the last read and before GitHub processes the request. The scope acknowledgement covers this race.

HTTP 202 records that GitHub accepted the request. A later verified read establishes whether the saved attempt was cancelled or finished another way. HTTP 409 can occur as the run finishes. If access changes or a reply is lost, check the reported request state and repeat `cancel REQUEST_ID` for current observations. Use `wait REQUEST_ID` to reconnect to the original attempt and retrieve its result when available.

The private local journal durably claims one cancellation per repository and run before sending the POST. After that claim, later invocations only read, even if the earlier process stopped before sending or GitHub rejected the request. Keep the claim. If a run stays active and the reply is unresolved or access was denied, an authorized maintainer can inspect the run in GitHub and decide what to do. Separate journals, other clients, and GitHub's own controls are outside this protection.

Both structured formats report `phase` as `cancel` and `cancellation.scope` as `workflow_run`. The `cancellation.request` field is `not_sent`, `accepted`, `conflict`, `rejected`, or `unconfirmed`. `cancellation.http_status` records a known HTTP reply. `cancellation.observed` carries a verified workflow status and conclusion when available. `cancellation_ready` means the preview found an eligible active target. `finished` means GitHub confirmed a terminal conclusion other than cancellation. `cancelled` reports a verified cancellation regardless of who requested it. The command result remains separate.

## Read delayed public job logs

```sh
	gh-offload logs req_0123456789abcdef0123456789abcdef
	gh-offload logs req_0123456789abcdef0123456789abcdef --json
	gh-offload logs req_0123456789abcdef0123456789abcdef --jsonl
```

On Unix, use the request ID for a detached disposable public check. If the journal has no saved run binding, use `status REQUEST_ID` to recover it. The CLI verifies the original attempt and its single completed `public-check` job. It asks GitHub for that job's log by ID, even if the workflow has since been rerun. [GitHub's workflow job logs API](https://docs.github.com/en/rest/actions/workflow-jobs#download-job-logs-for-a-workflow-run)

`logs` uses anonymous GitHub API reads when `GH_OFFLOAD_GITHUB_TOKEN` is unset. If GitHub returns 401 or 403 without a rate limit, check repository access and use an approved credential with Actions read access. When configured, the CLI sends that token only to `api.github.com`. Before reading an attempt with a token and again before downloading the log, the CLI checks that the saved repository still has the same ID and public visibility. The storage download always uses a separate anonymous HTTPS request.

Use disposable public checks only for commands and output you can publish permanently. Keep secrets out of the command, arguments, and all output. GitHub may publish a log after the job finishes or make the log unavailable later. Wait until GitHub allows reads again after a rate limit.

Human output prefixes each untrusted log line with `| `. All formats normalize CRLF line breaks and escape terminal controls and workflow command delimiters. Invalid UTF-8 bytes become replacement characters. The CLI keeps the first 1 MiB of source bytes and marks larger logs as truncated.

Structured output uses `phase: "logs"`. Success returns exit 0 with `outcome: "logs_read"` and a `logs` object containing `job_id`, `text`, `truncated`, and `utf8_replaced`. `--jsonl` writes one `result` event at sequence 1. Treat `logs.text` as untrusted display text. A successful read reports log availability. The child exit is available through `wait` when its receipt verifies.

Missing, expired, or unverifiable evidence returns exit 3 with a diagnostic and no log text. The CLI keeps log text in the explicit `logs` response. Live streaming and confidential delivery are future work.

After a cancellation request, use the same request ID for `wait` and `logs`. If the job finishes before GitHub cancels it, `wait` can still return the verified child exit. `logs` reads the completed job once GitHub publishes its log.

## Fetch selected public files

```sh
	gh-offload fetch req_0123456789abcdef0123456789abcdef --output ./results
	gh-offload fetch req_0123456789abcdef0123456789abcdef --output ./results --jsonl
```

On Linux and macOS, use the original request ID and the private journal that recorded the selection and run binding. If the binding is missing, recover it with plain `status REQUEST_ID`. Fetch requires the original completed `public-check` job and its successful selected output upload. The workflow can have conclusion `failure` after the child exits nonzero. Supply `GH_OFFLOAD_GITHUB_TOKEN` with Actions read access for the download. GitHub's API receives the token. Approved storage receives a separate HTTPS GET without credentials.

Choose a new directory under an existing, caller-controlled parent on a local filesystem that supports atomic directory rename without replacement. Fetch checks the exact artifact name, original run metadata, archive length and SHA-256, manifest identity, saved file selection, and each file's size and SHA-256. It accepts the producer's stored ZIP layout and up to 64 MiB total file content. It stages the ZIP and files privately beside the destination, then publishes the whole directory at once. Published files have owner read and write permissions and no execute bits. To run a downloaded binary, inspect it and set its executable bit explicitly.

A repeat with the same destination checks the files and directory layout against the verified evidence in the journal. If they match, the CLI returns success without a network request, even after expiry. If the destination changed or has unrelated files, choose a fresh directory. Concurrent first fetches can both download while the destination is absent. Only one can publish to the same path. The other verifies the winning files.

After Ctrl-C or a failed transfer, repeat fetch with the same request ID and destination. Fetch either verifies the completed directory or starts the download again while the artifact is available. If the process was killed abruptly, remove only the abandoned `.gh-offload-fetch-*` staging directory after confirming no fetch is using it. Wait for GitHub's rate limit to reset before retrying a rate-limited fetch. Individual API requests have a five-second timeout and the storage read has a 30-second timeout, within a 90-second overall budget.

Human output reports the run link and retrieval result. JSON uses `phase: "fetch"` and `outcome: "fetched"` on success. `retrieval.state` is `published` or `already_verified`, with verified archive metadata and file paths, sizes, and digests in `retrieval`. JSONL writes a single `result` event with sequence 1. Success exits 0. Unresolved retrieval exits 3, local staging or journal errors exit 4, and Ctrl-C exits 130. Inspect `error.code` and `next_action` when fetch fails. Fetch leaves `exit_code` null and leaves the saved command receipt to `wait`, which can still return the child's exit 17 after a successful fetch.

GitHub's upload action uses the exact filename for a single-file `archive: false` upload. Fetch expects the artifact API redirect to serve those bytes and checks the reported size and digest. A live trial of that API behavior is pending. [Pinned upload action contract](https://github.com/actions/upload-artifact/blob/cf430e030ddbb5b0abf93d22962f4752f3646cd9/action.yml), [GitHub artifact API](https://docs.github.com/en/rest/actions/artifacts#download-an-artifact).

## Result contract

`--json` writes one object with `schema_version: 1`. `--jsonl` adds `sequence` and `event` to the object. Both `wait` and attached Codex runs can emit progress before the final record. Both formats cover parse errors and refusals. Place format flags before the command delimiter `--`.

| Process exit | Typed outcome |
| --- | --- |
| 0–255 | `command_exited` with the verified child exit |
| 0 | `diagnosed`, `previewed`, `snapshot`, `submitted`, `bound`, `setup_pull_verified`, `cancellation_ready`, `finished`, `logs_read`, `fetched`, `help`, or `version` |
| 2 | `refused` |
| 3 | `unknown` when the requested observation or command result is unresolved, or `command_signaled` |
| 4 | `infrastructure_failure` for a verified child start failure or a local request ID, journal, or snapshot store failure. Output failure also exits 4. |
| 124 | `timed_out` for a remote workflow timeout |
| 130 | `cancelled` for a remote workflow cancellation, or `unknown` for local Ctrl-C during `wait` or `fetch` |

The result includes `request_id`, `backend`, `repo_id`, `source`, `snapshot_digest`, `remote`, `phase`, `outcome`, `exit_code`, `outputs`, `error`, and `next_action`. Provider IDs are strings. An available dry run includes authentication, repository and workflow observations, and a plan. Its request ID is for correlation. A verified numeric child exit appears in `exit_code`. Other records leave it null. A saved binding supplies the `remote` run and attempt.

Snapshot creation, inspection, previews, successful submissions and bound status records with a selected snapshot report its revision in `snapshot_digest`. The field can be null on other records. A snapshot dry run also reports the requested platform in `snapshot.platform`.
