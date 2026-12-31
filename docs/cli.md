# Standalone preview commands

Install with `cargo install --locked --path .` from the source directory. Use the resulting `gh-offload` binary from any directory.

```sh
gh-offload doctor
gh-offload doctor --repo TogetherWeOwn/gh-offload --json
gh-offload run --dry-run --offline --jsonl --repo TogetherWeOwn/gh-offload \
  --sha a400234dcb6b577818ac2bb612d376fb6b25a0b5 -- cargo test --locked
gh-offload agent --provider codex --offline --repo TogetherWeOwn/gh-offload
```

- `doctor` can check the metadata credential alone. Add `--repo OWNER/PROJECT` to check a repository and its expected workflow. Add `--sha FULL_COMMIT` to check a specific commit.
- `init --repo OWNER/PROJECT` checks the workflow setup for a public GitHub.com project. See [Preview repository setup](#preview-repository-setup).
- `run --dry-run` requires one GitHub.com `OWNER/PROJECT`, a full 40-character commit SHA, and a nonempty executable after `--`. Quote arguments as needed for your shell. The CLI treats the resulting argument vector literally. It reports the argument count and redacts all elements, including the executable.
- `--offline` skips network and credential reads. The result marks GitHub metadata unknown. A syntactically valid offline preview can still return exit 0.
- `--public` records a publication acknowledgement for the proposed request. Public Actions metadata can be seen by anyone. The acknowledgement grants no authority to publish task data.
- `agent --provider codex|claude-code|antigravity` uses known visibility to explain the applicable refusal. The optional `--prompt-stdin` flag is recognized so callers can inspect the refusal without the CLI consuming their input.
- `--help` and `--version` describe the local binary. Job operations such as `status` and `cancel` return a refusal.

## Preview repository setup

1. Run `gh-offload init --repo OWNER/PROJECT`. GitHub Actions needs a workflow file to define the job the repository will allow. The command checks the repository and its default branch for `.github/workflows/gh-offload.yml`. Add `--dry-run` for the same read-only check.
2. To see the exact file when it is missing, use an approved GitHub user token through `GH_OFFLOAD_GITHUB_TOKEN`. The preview identifies the actor the workflow would allow and pins the default branch commit you reviewed. The workflow accepts only checks with public inputs and output. [Read the workflow policy](actions-template.md).
3. If a setup pull request already exists, follow its review link. The lookup covers the same repository's `gh-offload/setup` branch to the default branch and verifies that the proposed change adds only the setup workflow. If setup is missing, share the proposed file and base commit with a maintainer. Automated creation is disabled. An explicit `--open-pr` returns the existing setup pull request or a refusal.

Private, internal, archived, and fork repositories are outside the setup policy. The command reports unknown data when an access check fails. GitHub may require Administration read access to report repository-wide Actions settings. A repository push role alone leaves the token's setup write permissions unknown. If the file exists but differs from the preview, ask a maintainer to review the drift. An active workflow with matching bytes can report ready while the repository-wide setting is unknown. Dispatch remains disabled.

The `setup` field in `--json` and `--jsonl` contains the repository and base SHA, actor, observed Actions setting, write permission diagnosis, setup state, and submission result. For a missing workflow and verified actor, `setup.state.preview.contents` contains the proposed file bytes as a string.

## Metadata and prerequisites

The online path uses HTTPS GET requests to `api.github.com` with REST version `2026-03-10`. It connects directly using bundled trust roots. Proxies and redirects are disabled. The CLI reads the repository, asks GitHub for the SHA of the named commit, and checks for `.github/workflows/gh-offload.yml`. A returned SHA confirms what the endpoint served. Ref reachability and approval require separate verification, especially for forks. A visible, active workflow supplies no proof of an approved policy revision. Offline mode uses no cached approvals. [Repositories](https://docs.github.com/en/rest/repos/repos?apiVersion=2026-03-10#get-a-repository), [commits](https://docs.github.com/en/rest/commits/commits?apiVersion=2026-03-10#get-a-commit), and [workflows](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10#get-a-workflow).

Online mode reads only `GH_OFFLOAD_GITHUB_TOKEN` for authentication. Set it in the process environment through your approved secret manager. Use a short-lived GitHub user token or installation token limited to the intended repositories. Private previews need read access to repository metadata, contents for the SHA, and Actions for the workflow check. GitHub may hide an inaccessible resource behind a 404 and may omit a resolvable user ID for an installation credential. The CLI reports those observations as unknown. Unset the variable to use anonymous public reads. [Authenticated user](https://docs.github.com/en/rest/users/users?apiVersion=2026-03-10#get-the-authenticated-user).

The preview suggests a standard Linux runner. Runner availability, payer, workflow approval, permissions, private delivery, timeout, and retention can remain unknown. The CLI does not start commands, run hooks, launch providers, send task data, or write a journal entry. The separate Unix journal primitive reserves a request ID for a caller-bound opaque intent before a future mutation. Existing claims require reconciliation. A local claim cannot coordinate submissions across devices.

## Result contract

`--json` writes one object with `schema_version: 1`. `--jsonl` adds `sequence: 1` and `event: "result"` to the same object. Both formats cover parse errors and refusals. Place format flags before the command delimiter `--`.

| Process exit | Typed outcome |
| --- | --- |
| 0 | `diagnosed`, `previewed`, `help`, or `version` |
| 2 | `refused` |
| 3 | `unknown` when selected online repository or commit metadata could not be verified, or a credential-only doctor check cannot resolve the user |
| 4 | `infrastructure_failure` for a local failure to generate a request ID. Output failure also exits 4. |

The result includes `request_id`, `backend`, `repo_id`, `source`, `snapshot_digest`, `remote`, `phase`, `outcome`, `exit_code`, `outputs`, `error`, and `next_action`. Provider IDs are strings. An available preview includes an authentication observation, repository and workflow observations, and a plan. The preview ID is for correlation. It cannot be used to resume a job. `remote`, `snapshot_digest`, and the child `exit_code` are null. A successful preview means that the CLI prepared or diagnosed the request. The job did not run.
