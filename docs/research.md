# What GitHub can carry over from Boat

Reviewed on 2026-12-31. This is a feasibility study. These experiments used existing workflow records, API reads and local configuration. They started no GitHub jobs, codespaces or offloaded agents.

Three requests sound like "get me a GitHub machine."

| Need | Distinguishing question | GitHub mechanism |
| --- | --- | --- |
| Batch execution | Does one command finish the work? | An Actions job |
| Persistent development environment | Must the next command see files the last command wrote? | A named codespace |
| Reproducible setup | Must a fresh host have the same tools and services? | A local recipe, optionally using pinned images |

The first release needs all three. A job has a result, a machine has a lifetime, and a recipe can be reused by either. Giving each its own identifier lets a caller ask what happened after a disconnect.

GitHub also offers [Copilot cloud sandboxes](https://docs.github.com/en/copilot/concepts/security-governance-and-network-settings/about-cloud-sandboxes). GitHub creates and manages them for Copilot sessions. That model does not give a caller the independent machine lifecycle needed to run their choice of command or coding agent.

## What to borrow from Boat

The [CLI reference](https://docs.boat.dev/cli-reference) and local help for Boat 1.0.210 establish two useful defaults. A one-shot command owns the lifetime of its sandbox and returns the command's exit status. Explicit machine commands let a caller decide when to stop. A script can parse events without scraping progress text.

| Boat behavior | Proposed equivalent | Boundary |
| --- | --- | --- |
| `run --from NAME -- COMMAND` | `gh offload run --snapshot NAME -- COMMAND` | Actions provisions a fresh runner. Queue time and result retrieval remain visible. |
| `new`, `list`, `exec`, `ssh` | Create or select a codespace, then execute commands by ID or open a shell | Account, permissions, SSH server and machine availability matter. |
| [Background commands](https://docs.boat.dev/long-running-tasks/background-commands) | Detach, inspect, wait, collect output, cancel | GitHub tracks workflow runs. A detached process inside a codespace needs its own record. |
| Push and pull files | Copy explicitly selected files to or from a codespace. Collect job outputs as artifacts. | An Actions dispatch has bounded inputs and no ongoing interactive file channel. |
| [Named snapshots](https://docs.boat.dev/snapshots) and [environments](https://docs.boat.dev/environments) | Reuse a local setup revision independently of the source and credential bindings | Boat saves disk separately from settings. Memory and active processes are outside its disk snapshot. |
| [Idempotent creation](https://docs.boat.dev/api/v1) | Persist an intent before submission and recover by evidence | GitHub's dispatch schema provides no equivalent caller-supplied idempotency key. A lost reply can remain unresolved. |

The [Python SDK](https://docs.boat.dev/sdks/python) offers synchronous and asynchronous clients. The [TypeScript SDK](https://docs.boat.dev/sdks/typescript) uses promises and async iteration. Both distinguish a quick command from following a longer one, expose command results, transfer files, and wrap the sandbox lifecycle. Borrow that separation in Rust. Give agents a versioned output contract before adding language bindings.

## The hosting boundary

[GitHub's product terms](https://docs.github.com/en/site-policy/github-terms/github-terms-for-additional-products-and-features) connect hosted work to the software project in the repository. They restrict commercial resale of the services and prohibit remote desktop use of Actions. Codespaces is for development and testing. Run work in the user's own eligible project. Keep the command interface open to different tools. Exclude unrelated compute, production hosting, and keepalive schemes. The extension repository distributes the tool. It should never receive another repository's jobs or credentials.

| Property | GitHub Actions | GitHub Codespaces |
| --- | --- | --- |
| Lifetime | [Hosted jobs](https://docs.github.com/en/actions/reference/limits) have a six-hour execution limit. [Standard multi-core hosted runners](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners) start fresh. | [Lifecycle](https://docs.github.com/en/codespaces/about-codespaces/understanding-the-codespace-lifecycle) limits each active session to 12 hours. The default [idle timeout](https://docs.github.com/en/codespaces/setting-your-user-preferences/setting-your-timeout-period-for-github-codespaces) is 30 minutes. Organization rules can shorten it. |
| Storage | Upload selected files before the runner goes away. [Artifacts](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts) have a retention period and a repository audience. | Disconnecting leaves an active machine. Stopping ends processes. Saved files persist until deletion. [Rebuilding](https://docs.github.com/en/codespaces/developing-in-a-codespace/rebuilding-the-container-in-a-codespace) preserves `/workspaces` and replaces most other paths. [Inactive workspaces](https://docs.github.com/en/codespaces/setting-your-user-preferences/configuring-automatic-deletion-of-your-codespaces) expire. |
| Start | A [manual workflow](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow) must exist on the default branch. The dispatch ref is a branch or tag. | [Create](https://docs.github.com/en/rest/codespaces/codespaces) selects a repository ref, available [machine type](https://docs.github.com/en/rest/codespaces/machines), and optionally a repository dev container path. Creation can return before the machine is usable. |
| Identity | Workflow dispatch needs Actions write permission. A GitHub App installation can dispatch. Keep the job's [token](https://docs.github.com/en/actions/concepts/security/github_token) separate from the caller's credential. | User lifecycle endpoints support user-authorized tokens. Check those endpoints independently of machine discovery. The [workspace token](https://docs.github.com/en/codespaces/reference/security-in-github-codespaces) can carry repository write access. |
| Connection | [Jobs and steps](https://docs.github.com/en/rest/actions/workflow-jobs) provide status and log downloads. The documented endpoints give no continuous stdout guarantee. | [GitHub CLI SSH](https://cli.github.com/manual/gh_codespace_ssh) requires an SSH server in the container. [Copy](https://cli.github.com/manual/gh_codespace_cp) accepts literal remote paths. Keep expansion off. |
| Cost | [Standard public runner compute is free](https://docs.github.com/en/billing/concepts/product-billing/github-actions). Private runs consume plan allowances and can incur charges. Larger runners can cost money even on public repositories. | [Compute and storage](https://docs.github.com/en/billing/concepts/product-billing/github-codespaces) accrue separately. Stopping ends compute charges. Retained storage can still accrue charges. Public repository visibility does not make Codespaces free. |

Account budgets, storage, registry access, and model inference have different owners. [GitHub budgets](https://docs.github.com/en/billing/how-tos/set-up-budgets) can send alerts without blocking use. Confirm the effective settings before relying on them. A local timeout cannot guarantee a currency ceiling.

## What each repository needs

The [manual dispatch rule](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow) applies to the workflow file on the default branch. The job can check out a different commit. A project can keep a small entry workflow and call [shared logic pinned to a commit](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows). The [calling repository](https://docs.github.com/en/actions/reference/workflows-and-actions/reusing-workflow-configurations) supplies the hosted runner context and receives the bill. Its Actions policy must allow that dependency. Keep the workflow in the target repository even if many projects use the same implementation.

### GitHub access from a running task

An agent can create local commits with Git. Pushing them needs repository write authority. Opening a PR needs pull request permission and a permitted identity. The repository's [Actions settings](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/managing-github-actions-settings-for-a-repository) can disallow PR creation with the built-in token.

The [built-in Actions token](https://docs.github.com/en/actions/concepts/security/github_token) behaves differently from a developer login. Pushes with that token generally do not trigger push workflows. Opening or updating a PR with it can leave CI waiting for approval. Explicit workflow dispatch is an exception to the usual event suppression. [Dispatch requires Actions write access](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10). Test the selected identity against the project's real review and CI rules. Show pending approvals instead of reporting that checks passed.

## Dispatch and recovery evidence

1. Compared GitHub's [published REST schema](https://github.com/github/rest-api-description/blob/f6e4f83cce295bae027f1e53bb6d36c97c945f5e/descriptions/api.github.com/api.github.com.2026-03-10.json) with the unversioned schema. [Version 2026-03-10](https://docs.github.com/en/rest/about-the-rest-api/breaking-changes) removes `return_run_details`. A successful [workflow dispatch](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10) returns HTTP 200 with a run ID and URLs. Pin that version. Requests without a [version header](https://docs.github.com/en/rest/about-the-rest-api/api-versions) have a different default.
2. Inspected public Actions records. [One dispatch](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065621485) and [another](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065621434) share the same commit, title, and creation second. Picking the latest run for a branch or SHA can pick someone else's work. Use the returned ID. For a lost response, match a unique request marker and validate the run before binding it.
3. Inspected the first attempt's job steps. In [one failure](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139), admission failed and the check was skipped. In [a successful run](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52002321954) the check ran. A workflow conclusion cannot reconstruct a process exit code. Record both. Pin the [attempt](https://docs.github.com/en/rest/actions/workflow-runs) across reruns and verify the [result artifact](https://docs.github.com/en/rest/actions/artifacts).
4. Compared read-only GitHub App requests. The repository machine catalog was available. Listing the current user's codespaces returned HTTP 403. Distinguish machine discovery from authority to act as a user. An error on one backend should leave the other usable.
5. The [dispatch input envelope](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch) permits up to 25 top-level inputs and 65,535 characters. Keep one bounded request, check its encoded length locally, and keep source archives and credentials out of it.

For reproducibility, inspect the jobs using `gh api repos/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139/attempts/1/jobs`. Historical records can expire. These observations establish failure cases. They do not measure queue latency or prove a new workflow works.

## What a local snapshot can guarantee

| Option | Useful for | Where it breaks |
| --- | --- | --- |
| Native tools and version checks | Fast path for a simple linter on a prepared host | Host packages change. Fail the check or run a declared setup step. |
| [Image by digest](https://docs.docker.com/dhi/core-concepts/digests/) | Reuse exact user-space tools on compatible architectures | A cold image pull can dominate a short task. An image has no source selection, live process, or running database. |
| [Compose services](https://docs.docker.com/compose/intro/compose-application-model/) | Database, queue, and sidecar dependencies with [health checks](https://docs.docker.com/compose/how-tos/startup-order/) | A Compose file can import local paths and environment. It cannot checkpoint the host. |
| [Actions cache](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching) | Restore expensive downloads | Entries can be evicted and shared with readers. Never depend on a hit for correctness or store secrets. |
| [Dev container](https://docs.github.com/en/codespaces/setting-up-your-project-for-codespaces/adding-a-dev-container-configuration/introduction-to-dev-containers) and [Codespaces prebuild](https://docs.github.com/en/codespaces/prebuilding-your-codespaces/about-github-codespaces-prebuilds) | Prepare a particular repository, branch and container configuration | A local file cannot directly select an unpublished remote configuration. Prebuilds use Actions and storage. Later lifecycle hooks can still run. |
| [GitHub custom runner images](https://docs.github.com/en/actions/how-tos/manage-runners/larger-runners/use-custom-images) | Organization-managed VM setup | Require eligible larger runners and organization plans. Unsuitable as a universal prerequisite. |

### A local Compose experiment

Rendered the same file in two directories with Docker Compose v5.5.1. The file specified a tool image, a `.:/work` bind mount, a value-free `DEMO_SETTING` entry, and a Postgres service. Each run had a different synthetic value. The project name was fixed and the environment file was empty.

[Compose config](https://docs.docker.com/reference/cli/docker/compose/config/) expanded the host paths and [passed the local variable through](https://docs.docker.com/compose/how-tos/environment-variables/set-environment-variables/). The rendered documents differed. Clearing that variable and preserving relative paths with `--no-path-resolution` produced identical documents. This compared configuration only. No image was pulled.

Store explicit, portable inputs in the snapshot. Reject implicit variable inheritance, bind mounts outside the declared root, and ambiguous service state. Make Compose optional. Keep image preparation, file transfer and machine creation separate. The [implementation plan](plan.md) tests native versus image setup before choosing a performance default.

## Agent compatibility

| Agent | Documented unattended interface | First proof needed |
| --- | --- | --- |
| Codex | [`codex exec --json`](https://developers.openai.com/codex/noninteractive/) emits events. The [official GitHub Action](https://developers.openai.com/codex/github-action/) provides a credential proxy and permission controls. | Compare the supported Action with direct execution. Check the final message, read-only operation and an explicitly writable scratch tree. |
| Claude Code | [`claude -p`](https://code.claude.com/docs/en/headless) supports structured output. Its [GitHub integration](https://code.claude.com/docs/en/github-actions) documents credential options. | Verify a bounded tool policy, no interactive prompts and an explicit terminal outcome. |
| Antigravity | [`agy -p`](https://antigravity.google/docs/cli/headless/) supports JSON and streamed events. [Gemini API authentication](https://antigravity.google/docs/install/?tab=cli) requires the provider setting and the environment key together. | Test an empty home directory, valid credentials, missing credentials and a tool requiring approval. Confirm the CLI exits instead of hanging. |

These interfaces establish feasibility. The provider still sees submitted context. Native agents in a codespace may see its Git credentials, secrets and files. A read-only prompt cannot enforce a read-only environment. Use a trust decision before starting any code. [Actions security guidance](https://docs.github.com/en/actions/reference/security/secure-use) and [Codespaces security guidance](https://docs.github.com/en/codespaces/reference/security-in-github-codespaces) apply separately.

## Research scope

Used the [GitHub Docs index](https://docs.github.com/llms.txt), searched the English documentation source at GitHub Docs revision `4810584fb4e8cbac9a162cda0bdcad0b35de0dea`, and read the linked sections, CLI manuals and API schemas relevant to these decisions. This is a task-specific review. It does not claim a line-by-line reading of every GitHub product manual. Recheck hosted policy, quotas, agent interfaces and versioned APIs before release.
