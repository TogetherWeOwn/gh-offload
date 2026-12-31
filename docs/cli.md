# Standalone preview and submission status

Install with `cargo install --locked --path .` from the source directory. Use the resulting `gh-offload` binary from any directory.

```sh
gh-offload doctor
gh-offload doctor --repo TogetherWeOwn/gh-offload --json
gh-offload run --dry-run --offline --jsonl --repo TogetherWeOwn/gh-offload \
  --sha a400234dcb6b577818ac2bb612d376fb6b25a0b5 -- cargo test --locked
gh-offload agent --provider codex --offline --repo TogetherWeOwn/gh-offload
```

- `doctor` can check the metadata credential alone. Add `--repo OWNER/PROJECT` to check a repository and its expected workflow. Add `--sha FULL_COMMIT` to check a specific commit.
- `run --dry-run` requires one GitHub.com `OWNER/PROJECT`, a full 40-character commit SHA, and a nonempty executable after `--`. Quote arguments as needed for your shell. The CLI treats the resulting argument vector literally. It reports the argument count and redacts all elements, including the executable.
- `--offline` skips network and credential reads. The result marks GitHub metadata unknown. A syntactically valid offline preview can still return exit 0.
- `--public` records a publication acknowledgement for the proposed request. Public Actions metadata can be seen by anyone. The acknowledgement grants no authority to publish task data.
- `agent --provider codex|claude-code|antigravity` uses known visibility to explain the applicable refusal. The optional `--prompt-stdin` flag is recognized so callers can inspect the refusal without the CLI consuming their input.
- `--help` and `--version` describe the local binary. Commands such as `init` and `cancel` return a refusal.

## Metadata and prerequisites

The online path uses HTTPS GET requests to `api.github.com` with REST version `2026-03-10`. It connects directly using bundled trust roots. Proxies and redirects are disabled. The CLI reads the repository, asks GitHub for the SHA of the named commit, and checks for `.github/workflows/gh-offload.yml`. A returned SHA confirms what the endpoint served. Ref reachability and approval require separate verification, especially for forks. A visible, active workflow supplies no proof of an approved policy revision. Offline mode uses no cached approvals. [Repositories](https://docs.github.com/en/rest/repos/repos?apiVersion=2026-03-10#get-a-repository), [commits](https://docs.github.com/en/rest/commits/commits?apiVersion=2026-03-10#get-a-commit), and [workflows](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10#get-a-workflow).

Online mode reads only `GH_OFFLOAD_GITHUB_TOKEN` for authentication. Set it in the process environment through your approved secret manager. Use a short-lived GitHub user token or installation token limited to the intended repositories. Private previews need read access to repository metadata, contents for the SHA, and Actions for the workflow check. GitHub may hide an inaccessible resource behind a 404 and may omit a resolvable user ID for an installation credential. The CLI reports those observations as unknown. Unset the variable to use anonymous public reads. [Authenticated user](https://docs.github.com/en/rest/users/users?apiVersion=2026-03-10#get-the-authenticated-user).

The preview suggests a standard Linux runner. Runner availability, payer, workflow approval, permissions, private delivery, timeout, and retention can remain unknown. The CLI does not start commands, run hooks, launch providers, send task data, or write a journal entry. The separate Unix journal primitive reserves a request ID for a caller-bound opaque intent before a future mutation. Existing claims require reconciliation. A local claim cannot coordinate submissions across devices.

## Find an interrupted submission

```sh
gh-offload status req_0123456789abcdef0123456789abcdef --json
gh-offload status req_0123456789abcdef0123456789abcdef --offline
```

Use the original 32-digit hexadecimal request ID. The `req_` prefix is optional. A preview never creates a submission claim. CLI dispatch is disabled.

On Unix, status looks for `journal-v1` under the same per-user data directory used for local setup, or under the absolute directory set in `GH_OFFLOAD_DATA_DIR`. The usual base directory is `$XDG_DATA_HOME/gh-offload` or `~/.local/share/gh-offload` on Linux and `~/Library/Application Support/gh-offload` on macOS. Use a private, local journal owned by your user. Looking up an absent request creates no directory or record.

Status uses the repository recorded in the claim. It returns a saved run and attempt without network access. Otherwise it searches the original submission window with bounded GitHub Actions HTTPS GET requests. It saves a binding only after checking the matching run and all pages. Public runs can be read anonymously. For private runs, provide an approved credential with Actions read access through `GH_OFFLOAD_GITHUB_TOKEN`. Offline status skips both network and credential reads. [List workflow runs for a workflow](https://docs.github.com/en/rest/actions/workflow-runs?apiVersion=2026-03-10#list-workflow-runs-for-a-workflow).

Status returns `bound` with `remote.run_id`, `remote.attempt`, and `remote.url` when it identifies the original attempt. The task exit remains unknown. Exit 3 means the submission is unresolved. Use `error.code` to distinguish a missing claim, conflicting evidence, and an uncertain submission. For uncertain submissions, `error.reason` describes limits such as delayed visibility, inaccessible runs, incomplete pages, or rate limiting. An empty listing leaves submission uncertain. Repeat status with the original ID to check for delayed visibility.

## Result contract

`--json` writes one object with `schema_version: 1`. `--jsonl` adds `sequence: 1` and `event: "result"` to the same object. Both formats cover parse errors and refusals. Place format flags before the command delimiter `--`.

| Process exit | Typed outcome |
| --- | --- |
| 0 | `diagnosed`, `previewed`, `bound`, `help`, or `version` |
| 2 | `refused` |
| 3 | `unknown` when metadata or a submission binding could not be verified |
| 4 | `infrastructure_failure` for a local request ID or journal failure. Output failure also exits 4. |

The result includes `request_id`, `backend`, `repo_id`, `source`, `snapshot_digest`, `remote`, `phase`, `outcome`, `exit_code`, `outputs`, `error`, and `next_action`. Provider IDs are strings. An available preview includes an authentication observation, repository and workflow observations, and a plan. Its request ID is for correlation. Its `remote` field is null. Both preview and submission status return null for `snapshot_digest` and the task `exit_code`.
