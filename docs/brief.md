# What to ask the CLI to do

A person or coding agent should be able to say "run this on GitHub again" and choose what carries over. For a build, keep the setup and choose a commit. For an investigation, restore the saved files too. Every new command runs on a fresh standard GitHub Actions runner in the project repository.

## Words that change the design

Ranked by how much they affect the first release. Each example is an instruction a person could give a coding agent.

| Term and source | What it means here | Example instruction |
| --- | --- | --- |
| 1. [GitHub-hosted runner](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners) | A fresh execution environment runs one job for a repository. | Run this commit's tests and return their exit code. |
| 2. [Workflow artifact](https://docs.github.com/en/actions/concepts/workflows-and-actions/workflow-artifacts) | A job can leave files for retrieval before they expire. | Restore the last verified project changes on a fresh runner. |
| 3. [Snapshot](https://docs.boat.dev/snapshots) | Boat captures disk state, which differs from the reusable setup recipe proposed here. | Tell me which files would survive a restart and which setup details transfer to another host. |
| 4. [Image digest](https://docs.docker.com/dhi/core-concepts/digests/) | A content identifier selects the same image even if a tag moves. | Reuse the compiler image from the last successful build. |
| 5. [Job matrix](https://docs.github.com/en/actions/how-tos/write-workflows/choose-what-workflows-do/run-job-variations) | A workflow can start several jobs from a set of inputs. | Split the test suite into independent groups and collect each result. |
| 6. [Workflow dispatch](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10) | An API request starts a specific workflow with declared inputs. | Dispatch the reviewed workflow and save the exact run ID. |
| 7. [Idempotency key](https://docs.boat.dev/api/v1) | A service can use a caller's key to recognize repeated requests and avoid duplicate work. | Recover the original request before considering another submission. |
| 8. [Retention period](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts) | GitHub removes artifacts after a configured interval. | Tell me when each saved file expires and whether another copy exists. |
| 9. [Cache](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching) | A disposable copy speeds up setup when its key matches. | Repeat with an empty cache and compare the results. |
| 10. [Job concurrency](https://docs.github.com/en/actions/reference/limits) | GitHub limits the number of jobs running at once. | Show which jobs are queued and leave capacity for CI. |
| 11. [Headless mode](https://antigravity.google/docs/cli/headless/) | An agent takes a prompt and exits without an interactive terminal. | Return one structured result or a specific approval error. |

## Three useful comparisons

**Batch scheduling.** Borrow the separate submit, inspect, cancel and collect operations of [workflow runs](https://docs.github.com/en/rest/actions/workflow-runs). A job ID survives the caller disconnecting. A completed job cannot accept another command.

**Container distribution.** Borrow the digest from an [image registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry) and service readiness from [Compose](https://docs.docker.com/compose/how-tos/startup-order/). The image fixes tool files. It cannot preserve a database's contents or a running debugger.

**Backup and restore.** Borrow the separate save and restore operations from [Boat snapshots](https://docs.boat.dev/snapshots). Actions can reconstruct a project from a commit, recorded changes and approved outputs. A runner disappearing before the upload finishes can lose the latest edits.

## What a professional would check first

Start with the exact ref, credential audience, owner of the bill, and proof the process ran. A green orchestration step can coexist with a skipped command. A public log can disclose an unpublished change even if the command succeeded. A retry can launch a second paid agent after the first response was lost.

Use the versioned API schemas, actual run and attempt records, raw process statuses, rendered Compose settings, file digests, and provider usage records. Compare a native run with a pinned image on the same input. Interrupt a submission, a file transfer, and a running command. Verify results against GitHub's records and the expected file contents. Keep first-run and repeated-run measurements separate.

## Revised request for implementation after approval

> Build a standalone Rust program called `gh-offload` with an optional `gh offload` invocation for people and agents using GitHub.com public and private software repositories. Dispatch every job to standard GitHub Actions runners in the target project. Design for up to 500 simultaneous jobs where the plan permits. Let callers run their own programs. Offer one guided setup pull request per project and use the exact code on GitHub unless the caller chooses otherwise. Explain any missing local work in plain language. Save minimal task templates. Preserve work automatically through failures and restore the last verified checkpoint on a new runner. Report any unsaved interval.
>
> Run Harness Switch and the selected unmodified client on the GitHub machine. Trust the approved job. Only Codex, Claude Code or Antigravity may make requests using its own subscription. Keep credentials out of public output and saved work. Never substitute paid API usage or another execution host.
>
> Let authorized work use Git, GitHub CLI and the API directly, including creating branches, pushing commits and opening pull requests. Design an optional way for a remote agent to dispatch another job with its own setup and permissions. Distinguish the files sent at startup from what the running task may publish.
>
> Before remote work, show what is sent, who can see it, which account can be charged, and how to stop it. Provide detailed private progress to authorized callers and safe public status. Return a verifiable command result or explain why the result remains unknown. Preserve existing work on reconnect and prevent silent replays.
>
> Prototype each choice an experiment can settle within approved access and cost. Recommend the simplest option that passes the same correctness, privacy, and recovery cases. Report cold and warm time to a usable result with the raw observations. Give repeat builds, tests with services and agent sessions equal priority. Recommend engineering defaults in plain language. Respect owner authorization for publication, spending and write access. Use the approved [plan](plan.md) for scope.
