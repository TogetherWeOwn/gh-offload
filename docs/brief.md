# What to ask the CLI to do

A developer should be able to say "run this on GitHub again" without first rebuilding a machine or explaining the project to an agent. The important distinction is what "again" preserves. For a build, keep the setup and choose a commit. For an investigation, keep the workspace too. For a replay, identify the previous inputs and check which ones are still available.

## Words that change the design

Ranked by how much they affect the first release. Each example is an instruction a person could give a coding agent.

| Term and source | What it means here | Example instruction |
| --- | --- | --- |
| 1. [GitHub-hosted runner](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners) | A fresh execution environment runs one job for a repository. | Run this commit's tests and return their exit code. |
| 2. [Codespace](https://docs.github.com/en/codespaces/about-codespaces/understanding-the-codespace-lifecycle) | A saved development workspace lets later commands see earlier edits. | Reconnect to my existing workspace and inspect the failing test. |
| 3. [Snapshot](https://docs.boat.dev/snapshots) | Boat captures disk state, which differs from the reusable setup recipe proposed here. | Tell me which files would survive a restart and which setup details transfer to another host. |
| 4. [Image digest](https://docs.docker.com/dhi/core-concepts/digests/) | A content identifier selects the same image even if a tag moves. | Reuse the compiler image from the last successful build. |
| 5. [Dev container](https://docs.github.com/en/codespaces/setting-up-your-project-for-codespaces/adding-a-dev-container-configuration/introduction-to-dev-containers) | A project configuration describes how to create a development environment. | Check whether this project's existing setup supports SSH and Docker. |
| 6. [Workflow dispatch](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10) | An API request starts a specific workflow with declared inputs. | Dispatch the reviewed workflow and save the exact run ID. |
| 7. [Idempotency key](https://docs.boat.dev/api/v1) | A service can use a caller's key to recognize repeated requests and avoid duplicate work. | Recover the original request before considering another submission. |
| 8. [Artifact](https://docs.github.com/en/actions/concepts/workflows-and-actions/workflow-artifacts) | A file kept after a job can carry a report, patch or binary back to the caller. | Download only the test report for this attempt and verify it. |
| 9. [Cache](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching) | A disposable copy speeds up setup when its key matches. | Repeat with an empty cache and compare the results. |
| 10. [Prebuild](https://docs.github.com/en/codespaces/prebuilding-your-codespaces/about-github-codespaces-prebuilds) | GitHub prepares a particular branch and container configuration before someone creates a codespace. | Measure whether preparation saves more time than it costs for this project. |
| 11. [Headless mode](https://antigravity.google/docs/cli/headless/) | An agent takes a prompt and exits without an interactive terminal. | Return one structured result or a specific approval error. |

## Three useful comparisons

**Batch scheduling.** Borrow the separate submit, inspect, cancel and collect operations of [workflow runs](https://docs.github.com/en/rest/actions/workflow-runs). A job ID survives the caller disconnecting. A completed job cannot accept another command.

**Container distribution.** Borrow the digest from an [image registry](https://docs.github.com/en/packages/working-with-a-github-packages-registry/working-with-the-container-registry) and service readiness from [Compose](https://docs.docker.com/compose/how-tos/startup-order/). The image fixes tool files. It cannot preserve a database's contents or a running debugger.

**Cloud development.** Borrow the distinction between disconnecting, stopping and deleting from [Codespaces](https://docs.github.com/en/codespaces/about-codespaces/understanding-the-codespace-lifecycle). A retained disk makes repeated editing convenient. It also introduces drift and storage costs. Use a fresh checkout for a repeatable verification run.

## What a professional would check first

Start with the exact ref, credential audience, owner of the bill, and proof the process ran. A green orchestration step can coexist with a skipped command. A public log can disclose an unpublished change even if the command succeeded. A retry can launch a second paid agent after the first response was lost.

Use the versioned API schemas, actual run and attempt records, raw process statuses, rendered Compose settings, file digests, and provider usage records. Compare a native run with a pinned image on the same input. Interrupt a submission, a file transfer, and a running command. Verify results against GitHub's records and the expected file contents. Keep first-run and repeated-run measurements separate.

## Revised request for implementation after approval

> Build `gh offload` in Rust for people and agents using GitHub.com public and private software repositories. Give one-shot jobs an exact run identity and persistent workspaces an explicit lifecycle. Let callers run their own programs, including unattended Codex, Claude Code, and Antigravity. Save minimal task templates per repository and reuse them independently of source and credentials.
>
> Let authorized work use Git, GitHub CLI and the API directly, including creating branches, pushing commits and opening pull requests. Design an optional way for a remote agent to dispatch another job with its own setup and permissions. Distinguish the files sent at startup from what the running task may publish.
>
> Before remote work, show what is sent, who can see it, which account can be charged, and how to stop it. Return a verifiable command result or explain why the result remains unknown. Preserve existing work on reconnect and prevent silent replays.
>
> Prototype each choice an experiment can settle within approved access and cost. Recommend the simplest option that passes the same correctness, privacy, and recovery cases. Report cold and warm time to a usable result with the raw observations. Leave publication, spend, write authority, and other product choices to the owner. Use the approved [plan](plan.md) for scope.
