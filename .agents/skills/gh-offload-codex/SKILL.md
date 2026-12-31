---
name: gh-offload-codex
description: Dispatch an independent Codex task on a public GitHub repository with gh-offload, select a model and reasoning effort, or reconnect to retrieve the reply and patch. Use when the user wants Codex to work on a GitHub-hosted runner and the task and results can be public.
---

# Run Codex on a GitHub runner

## Before dispatch

- Confirm the user authorized a public run and the target repository and revision are trusted. The workflow gives Codex full access to the disposable runner.
- Check the dispatch destination before sending a prompt. Both clients default to `TogetherWeOwn/gh-offload`. The Rust CLI uses `GH_OFFLOAD_AGENT_REPO` or an explicit `--via` override. The shell helper uses `GH_OFFLOAD_REPO`. Use only a trusted workflow.
- The prompt, reply, patch, transcript, and diagnostics are public. Keep credentials, private code, and unpublished findings out of the job. Stop if the task needs private inputs or results.
- The runner gets a clean GitHub checkout. Local changes stay local. The Rust CLI accepts `--sha` for a full commit ID. Both clients accept `--ref` for a branch, tag, or commit. Otherwise the runner uses the default branch.
- State the goal, relevant files, and checks to run. Ask Codex to leave edits uncommitted and report test results. The supplied workflow returns a patch and has read-only repository access.

## Start a job with the Rust CLI

Use `gh-offload` on Linux or macOS. Supply `GH_OFFLOAD_GITHUB_TOKEN` through the caller's approved credential manager. It needs metadata access to both repositories and Actions write access to dispatch. Reconnecting and downloading require Actions read access.

Choose the model and effort independently per run. Omit either flag for its default. Use an effort level the chosen model supports. The CLI accepts `low`, `medium`, `high`, `xhigh`, `max`, `ultra`, and `persistent`.

Replace `OWNER/NAME` with the public target. For an attached job, use `--json` for a structured result or omit it to print the reply.

```sh
gh-offload agent --provider codex --public --repo OWNER/NAME --json \
  --model gpt-6.2-sol --effort high -- \
  "Fix the failing test in src/lib.rs. Run cargo test --locked and report the result."
```

For a detached job, put only the approved public prompt in `prompt.txt`. Run the command directly so errors stay visible.

```sh
gh-offload agent --provider codex --public --repo OWNER/NAME \
  --effort high --timeout 30 --detach --prompt-stdin < prompt.txt
```

On success, save the request ID printed to stdout. If the CLI refuses the submission, stop and report the error.

## Reconnect and verify

Replace `REQUEST_ID` with the saved ID on the same machine. If the connection drops before acknowledgement, use the `req_…` ID printed to stderr before submission. Running `agent` again creates a new request.

```sh
gh-offload status REQUEST_ID --json
gh-offload wait REQUEST_ID --timeout 600 --jsonl
gh-offload fetch REQUEST_ID --json
```

The job timeout is in minutes. The local wait timeout is in seconds. A local timeout leaves the remote job running. If the run is uncertain, repeat `status` with the same ID. Stop on conflicting matches.

An attached run or `fetch` returns the Codex exit code when it verifies the result. In JSON, check for `outcome` equal to `command_exited` and inspect `exit_code`. A completed workflow alone cannot confirm the task succeeded.

In `gh-offload-results/REQUEST_ID/`, check `base_sha` in `result.json` against the intended checkout. Read `reply.md` if present. Failed jobs can omit it, so check `stderr.txt` and `transcript.txt` for details. Inspect `changes.patch` before applying it. Run the relevant checks in an approved environment before proposing the changes.

## Use the shell helper when the Rust CLI is unavailable

For a new job, use `gh-offload-codex` on PATH or `scripts/gh-offload-codex` from the gh-offload checkout. It requires Bash, an authenticated GitHub CLI, and `jq`. Verify public visibility before calling the helper. It submits the prompt before the runner checks the target.

```sh
job=$(gh-offload-codex --repo OWNER/NAME --model gpt-6.2-sol --effort high \
  --detach "Run cargo test --locked and report any failures.") &&
  gh-offload-codex wait "$job" --json
```

Use the helper's job ID with its own `wait` command. It downloads the files to `gh-offload-results/JOB_ID/`. Never switch clients to resubmit an uncertain job.
