---
name: gh-offload
description: Use when a task calls for offloading work to GitHub machines or running commands, builds, tests, linters, or coding agents such as Codex on GitHub-hosted Actions runners. Also use for gh-offload setup, previews, snapshots, or reconnecting to offloaded jobs to check status, read logs, or fetch results and patches. Skip ordinary local builds, workflow edits, and unrelated CI troubleshooting.
---

# Offload work to GitHub

## Choose the task

Read only the guides needed for the request. For an existing job, follow the guide for the client that submitted it.

- **Test a private command** only in an explicitly authorized synthetic fixture. Read [Private trials](references/private.md). Never route private tasks through public dispatch.
- **Run a command** such as a build, lint, or test suite. Read [Public checks](references/checks.md) for workflow setup, preview, dispatch, status, logs, cancellation, and selected files.
- **Schedule independent public checks** with a concurrency ceiling. Read [Public checks](references/checks.md) and [Batches](references/batch.md).
- **Save or reuse a local setup.** Read [Snapshots](references/snapshots.md) to create, inspect, preview, or run an approved native or container recipe. For dispatch, also follow the public checks guide.
- **Have Codex work on a GitHub runner** or retrieve its reply and patch. Read [Codex](references/codex.md) for prompts, model and effort, and the `gh-offload-codex` helper.

If asked to run Claude Code, Antigravity, or another unsupported agent on the runner, explain that only Codex can run there through this CLI today. Never substitute a different agent without permission.

## Before dispatch

If work depends on a trusted local checkout, run `gh-offload source inspect --sha FULL_SHA --json` there. Keep paths private. When `source.decision_required` is true, identify what the runner would miss. Use the published revision only if it matches the caller's intent. Keep local edits off public runners. Stop if the intended source is unclear.

Use `gh-offload doctor --offline` to check the local CLI without contacting GitHub. For authenticated CLI operations, supply `GH_OFFLOAD_GITHUB_TOKEN` through the caller's approved credential manager.

Confirm authorization for the public run and any cost. Check the target repository, revision, and workflow. The runner starts from a clean GitHub checkout. Local changes stay local.

Standard checks and Codex jobs require a public repository. Treat commands, prompts, logs, and returned files as public. Stop before dispatch if the task needs secrets, private code, or confidential results. A preview never authorizes a submission.

## Reconnect without duplicating work

Keep the original request ID and local journal. For a Rust CLI request, use `gh-offload status REQUEST_ID --json` on the same machine. If acknowledgement was lost, use the `req_…` ID printed to stderr before submission. For a helper job ID, follow the Codex guide instead.

If the outcome is uncertain, repeat the lookup with the same ID. Stop on conflicting matches. A local timeout leaves the remote job running. Report the verified task exit separately from the workflow conclusion.
