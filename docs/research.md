# What GitHub can carry over from Boat

Reviewed on 2026-12-31. This is a feasibility study. These experiments used existing workflow records, API reads and local configuration. They started no GitHub jobs, codespaces or offloaded agents.

The current plan uses **standard GitHub-hosted Actions runners for all dispatched jobs**. A [codespace](https://docs.github.com/en/codespaces/about-codespaces/understanding-the-codespace-lifecycle) is a separate cloud development workspace with [compute and storage billing](https://docs.github.com/en/billing/concepts/product-billing/github-codespaces). It was considered when the goal sounded like keeping a machine. The clarified goal is to preserve useful work while using Actions capacity. Codespaces is out of scope.

GitHub also offers [Copilot cloud sandboxes](https://docs.github.com/en/copilot/concepts/security-governance-and-network-settings/about-cloud-sandboxes). GitHub manages those for Copilot sessions. They do not provide the requested general Actions execution model.

## What to borrow from Boat

The [CLI reference](https://docs.boat.dev/cli-reference) and local help for Boat 1.0.210 establish useful behavior. A one-shot command returns the child's exit status. Scripts can parse events without scraping progress text. Users can inspect and collect work later.

| Boat behavior | Proposed equivalent | Boundary |
| --- | --- | --- |
| `run --from NAME -- COMMAND` | `gh-offload run --snapshot NAME -- COMMAND` | Actions provisions a fresh runner. Queue time and result retrieval remain visible. |
| [Background commands](https://docs.boat.dev/long-running-tasks/background-commands) | Detach, inspect, wait, collect output, cancel | Reconnect to the workflow record. No interactive access to a finished job. |
| Push and pull files | Select a verified input revision and collect approved artifacts | A dispatch has bounded inputs. Unpublished changes require a separate transfer decision. |
| [Named snapshots](https://docs.boat.dev/snapshots) and [environments](https://docs.boat.dev/environments) | Reuse a setup revision and separately restore project checkpoints | Boat can capture a disk. Actions recovery depends on files exported before termination. |
| [Idempotent creation](https://docs.boat.dev/api/v1) | Persist an intent before submission and recover by evidence | GitHub's dispatch schema provides no equivalent caller-supplied idempotency key. A lost reply can remain unresolved. |

The [Python SDK](https://docs.boat.dev/sdks/python) offers synchronous and asynchronous clients. The [TypeScript SDK](https://docs.boat.dev/sdks/typescript) uses promises and async iteration. Both distinguish a quick command from following a longer one, expose command results, transfer files, and wrap the sandbox lifecycle. Borrow that separation in Rust. Give agents a versioned output contract before adding language bindings.

## The hosting boundary

[GitHub's product terms](https://docs.github.com/en/site-policy/github-terms/github-terms-for-additional-products-and-features) connect hosted work to the software project in the repository. They restrict commercial resale of the services and prohibit remote desktop use of Actions. Run work in the user's own eligible project. Keep the command interface open to different tools. Exclude unrelated compute, production hosting, and keepalive schemes. The CLI repository distributes the tool. It should never receive another repository's jobs or credentials.

### Capacity and cost

[GitHub Actions limits](https://docs.github.com/en/actions/reference/limits) list 500 concurrent standard jobs for Enterprise, a six-hour execution limit per hosted job, and at most 256 jobs in a matrix. These are separate limits. The organization API confirmed the Enterprise plan. The hosted-runner limits endpoint returned public IP information only. The plan ceiling gives no guarantee of immediate availability. [Current jobs](https://docs.github.com/en/actions/how-tos/manage-runners/github-hosted-runners/view-current-jobs) and ordinary CI compete for capacity. No load test ran.

A single matrix cannot express 500 jobs. Multiple independent workflow runs can share the capacity. For example, two groups of 250 fit the matrix count limit if their payloads fit and policy matches. A single cancellation can affect an entire workflow. Use separate runs when tasks need independent cancellation, permissions or results. Test the input size limit, runner queues and [REST API quotas](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api) independently. Polling every job every few seconds would waste API capacity.

[Actions billing](https://docs.github.com/en/billing/concepts/product-billing/github-actions) treats standard hosted compute in public repositories as free. Private runs draw on the repository owner's included usage and can incur charges. Storage has its own rules. A larger runner can incur charges even on a public project. Exclude larger and self-hosted runners. [GitHub budgets](https://docs.github.com/en/billing/how-tos/set-up-budgets) can be configured for alerts alone. A CLI time limit cannot guarantee a currency ceiling. Keep work tied to its own project and respect GitHub's acceptable-use rules at any scale.

### What survives a job

[Multi-core hosted runners](https://docs.github.com/en/actions/concepts/runners/github-hosted-runners) start fresh. The job must publish or export whatever a later run needs. [Artifact downloads](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/download-workflow-artifacts) are available to repository readers signed into GitHub. The usual retention is 90 days and can vary. Check the returned expiry for each artifact. Removing a run can remove its [artifacts](https://docs.github.com/en/actions/concepts/workflows-and-actions/workflow-artifacts).

Git commits preserve published source. A checkpoint can preserve unpushed changes, a report, selected binaries, and an application export such as a database dump. Restrict its audience before transfer. A public artifact cannot serve as a private backup. A cache can disappear. [Cancellation](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-cancellation) can interrupt the final upload. Save explicitly at meaningful points during a long task. Report the last verified checkpoint and any later gap.

## What each repository needs

The [manual dispatch rule](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/manually-run-a-workflow) applies to the workflow file on the default branch. The job can check out a different commit. A project can keep a small entry workflow and call [shared logic pinned to a commit](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows). The [calling repository](https://docs.github.com/en/actions/reference/workflows-and-actions/reusing-workflow-configurations) supplies the hosted runner context and receives the bill. Its Actions policy must allow that dependency. Keep the workflow in the target repository even if many projects use the same implementation.

This is why the proposed first use offers a setup pull request in each project. A merge installs the reusable entry point. The CLI should check the existing workflow, offer a link to any pending setup, and avoid sending the same request twice. A normal GitHub checkout includes only changes that reached the selected commit.

### GitHub access from a running task

An agent can create local commits with Git. Pushing them needs repository write authority. Opening a PR needs pull request permission and a permitted identity. The repository's [Actions settings](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/managing-github-actions-settings-for-a-repository) can disallow PR creation with the built-in token.

The [built-in Actions token](https://docs.github.com/en/actions/concepts/security/github_token) behaves differently from a developer login. Pushes with that token generally do not trigger push workflows. Opening or updating a PR with it can leave CI waiting for approval. Explicit workflow dispatch is an exception to the usual event suppression. [Dispatch requires Actions write access](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10). Test the selected identity against the project's real review and CI rules. Show pending approvals instead of reporting that checks passed.

## Dispatch and recovery evidence

1. Compared GitHub's [published REST schema](https://github.com/github/rest-api-description/blob/f6e4f83cce295bae027f1e53bb6d36c97c945f5e/descriptions/api.github.com/api.github.com.2026-03-10.json) with the unversioned schema. [Version 2026-03-10](https://docs.github.com/en/rest/about-the-rest-api/breaking-changes) removes `return_run_details`. A successful [workflow dispatch](https://docs.github.com/en/rest/actions/workflows?apiVersion=2026-03-10) returns HTTP 200 with a run ID and URLs. Pin that version. Requests without a [version header](https://docs.github.com/en/rest/about-the-rest-api/api-versions) have a different default.
2. Inspected public Actions records. [One dispatch](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065621485) and [another](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065621434) share the same commit, title, and creation second. Picking the latest run for a branch or SHA can pick someone else's work. Use the returned ID. For a lost response, match a unique request marker and validate the run before binding it.
3. Inspected the first attempt's job steps. In [one failure](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139), admission failed and the check was skipped. In [a successful run](https://github.com/TogetherWeOwn/boat-offload-canary/actions/runs/52002321954) the check ran. A workflow conclusion cannot reconstruct a process exit code. Record both. Pin the [attempt](https://docs.github.com/en/rest/actions/workflow-runs) across reruns and verify the [result artifact](https://docs.github.com/en/rest/actions/artifacts).
4. Inspecting [workflow jobs](https://docs.github.com/en/rest/actions/workflow-jobs) established status, job and step log download interfaces. There is no documented guarantee of an uninterrupted stdout stream through those endpoints.
5. The [dispatch input envelope](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#workflow_dispatch) permits up to 25 top-level inputs and 65,535 characters. Keep one bounded request, check its encoded length locally, and keep source archives and credentials out of it.

For reproducibility, inspect the jobs using `gh api repos/TogetherWeOwn/boat-offload-canary/actions/runs/52065733139/attempts/1/jobs`. Historical records can expire. These observations establish failure cases. They do not measure queue latency or prove a new workflow works.

## What a local snapshot can guarantee

| Option | Useful for | Where it breaks |
| --- | --- | --- |
| Native tools and version checks | Fast path for a simple linter on a prepared host | Host packages change. Fail the check or run a declared setup step. |
| [Image by digest](https://docs.docker.com/dhi/core-concepts/digests/) | Reuse exact user-space tools on compatible architectures | A cold image pull can dominate a short task. An image has no source selection, live process, or running database. |
| [Compose services](https://docs.docker.com/compose/intro/compose-application-model/) | Database, queue, and sidecar dependencies with [health checks](https://docs.docker.com/compose/how-tos/startup-order/) | A Compose file can import local paths and environment. It cannot checkpoint the host. |
| [Actions cache](https://docs.github.com/en/actions/reference/workflows-and-actions/dependency-caching) | Restore expensive downloads | Entries can be evicted and shared with readers. Never depend on a hit for correctness or store secrets. |
| [GitHub custom runner images](https://docs.github.com/en/actions/how-tos/manage-runners/larger-runners/use-custom-images) | Organization-managed VM setup | Require eligible larger runners and organization plans. Unsuitable as a universal prerequisite. |

### A local Compose experiment

Rendered the same file in two directories with Docker Compose v5.5.1. The file specified a tool image, a `.:/work` bind mount, a value-free `DEMO_SETTING` entry, and a Postgres service. Each run had a different synthetic value. The project name was fixed and the environment file was empty.

[Compose config](https://docs.docker.com/reference/cli/docker/compose/config/) expanded the host paths and [passed the local variable through](https://docs.docker.com/compose/how-tos/environment-variables/set-environment-variables/). The rendered documents differed. Clearing that variable and preserving relative paths with `--no-path-resolution` produced identical documents. This compared configuration only. No image was pulled.

Store explicit, portable inputs in the snapshot. Reject implicit variable inheritance, bind mounts outside the declared root, and ambiguous service state. Make Compose optional. Keep image preparation, file transfer and machine creation separate. The [implementation plan](plan.md) tests native versus image setup before choosing a performance default.

## Public status and private output

Tested two reporting strategies locally with a synthetic command that wrote a made-up marker to both streams, including a changed spelling and an annotation-like line, then exited with code 17. Replacing exact matches left transformed text in the output. A reporter that emitted only fixed states produced `started` and `failed`. This was a local comparison of two reporting designs. It did not exercise GitHub's masking system or prove isolation on Actions.

[GitHub's security guidance](https://docs.github.com/en/actions/reference/security/secure-use) describes the limits of masking. [Diagnostic logging](https://docs.github.com/en/actions/how-tos/monitor-workflows/enable-debug-logging) can increase the disclosure surface on a rerun. Treat ordinary and debug attempts separately. Use the same restricted public status regardless of private verbosity. Inspect logs, annotations, artifacts and other visible results in a real public fixture before accepting sensitive tasks.

[GitHub OIDC](https://docs.github.com/en/actions/reference/security/oidc) can identify a job to an external private destination using signed claims. Check the trusted workflow, repository, actor, ref, run and attempt against an independent authorization for that request. A public request ID alone is insufficient. Verify the destination can enforce each required check. If it cannot, the protected mode needs a different design. The CLI remains usable for ordinary public tasks without this infrastructure.

## Saving work after a failure

The owner needs recovery even if the CLI has disconnected. Propose **Cloudflare R2 Standard behind a small owner-controlled Worker** for the first prototype. Test Amazon S3 against the same recovery cases before settling the choice. Either choice adds a private data service for protected jobs. Neither service runs the development task or receives an agent login.

| Criterion | Cloudflare R2 | Amazon S3 |
| --- | --- | --- |
| Access | Buckets [start private](https://developers.cloudflare.com/r2/buckets/public-buckets/). A [Worker binding](https://developers.cloudflare.com/r2/api/workers/workers-api-usage/) lets the service use R2 without sharing bucket credentials with the runner. | Use [Block Public Access](https://docs.aws.amazon.com/AmazonS3/latest/userguide/access-control-block-public-access.html) and an authorized service role. Verify resource policies and ownership. |
| Interrupted writes | [Strong consistency](https://developers.cloudflare.com/r2/reference/consistency/) and [conditional creation](https://developers.cloudflare.com/r2/api/s3/conditional-operations/) support distinct generations with a final completion record. Test the chosen interface and multipart completion. | [Conditional writes](https://docs.aws.amazon.com/AmazonS3/latest/userguide/conditional-writes.html) protect existing keys. [Versioning](https://docs.aws.amazon.com/AmazonS3/latest/userguide/Versioning.html) gives an additional recovery path for unintended replacements and deletions. |
| Repeated restores | [Direct R2 egress is free](https://developers.cloudflare.com/r2/pricing/). Storage, operations and [Worker requests and CPU](https://developers.cloudflare.com/workers/platform/pricing/) can cost money. | [S3 charges](https://aws.amazon.com/s3/pricing/) depend on storage, requests, region and transfer. Include retrieval by Actions runners and clients. |

R2 is the first choice because a failed job may be restored many times to different runners. S3 is especially attractive where a team already operates AWS or needs native object versioning. Benchmark identical small edits, a large archive, a disconnected client and a failed final upload. Include authorization, service logs, request volume, bytes, recovery latency and operator setup. No bucket or service was provisioned during planning.

For example, 500 continuously active jobs writing one log object every five seconds would produce 360,000 writes per hour before checkpoint traffic. This estimate assumes every interval contains output. Coalesce messages, skip empty intervals and test quieter jobs separately. Keep [automatic expiry](https://developers.cloudflare.com/r2/buckets/object-lifecycles/) away from unresolved work and any data its recovery depends on.

## Agent compatibility

Use the provider's ordinary supported sign-in and unmodified client. Keep all login material out of public GitHub surfaces and saved work. The requirement has two parts. Billing must use the owner's subscription, and only the official agent may use the associated credential to make model requests. An ordinary secret injected into an Actions job does not establish that boundary. GitHub documents how other processes on a [compromised runner](https://docs.github.com/en/actions/concepts/security/compromised-runners) can access credentials available to a job. [Log masking](https://docs.github.com/en/actions/reference/security/secure-use) cannot enforce which executable uses a credential.

| Official client | Documented support | What remains open |
| --- | --- | --- |
| [Codex](https://learn.chatgpt.com/docs/non-interactive-mode) | The advanced ChatGPT-managed CI path is for trusted environments. OpenAI explicitly excludes public or open-source repositories from that workflow. | Keep that path off for public and open-source projects. Private CI still needs isolation and a supported sign-in flow. [Codex access tokens](https://learn.chatgpt.com/docs/enterprise/access-tokens) are specific to eligible ChatGPT workspaces. GitHub Enterprise alone supplies no such entitlement. |
| [Claude Code](https://code.claude.com/docs/en/github-actions) | Anthropic documents subscription-backed Actions operation and [use of the unmodified client](https://code.claude.com/docs/en/legal-and-compliance). | First candidate for a controlled feasibility test. Verify account ownership, billing and exclusive use by the official client. Ordinary workflow secret injection alone fails the exclusivity requirement. |
| [Antigravity](https://antigravity.google/docs/faq/) | Google allows the unmodified CLI through supported interfaces, including [headless mode](https://antigravity.google/docs/cli/headless/). It restricts direct third-party credential use and pooling across users. | The [authentication guide](https://antigravity.google/docs/install/?tab=cli) describes sign-in without a browser on the machine. A person still completes authorization. Other CI options use different credentials. No unattended personal-subscription path on fresh runners was verified. An API key or cloud account would change the billing model. |

### Harness Switch

Reviewed [Harness Switch at revision 9bbfcb9](https://github.com/TogetherWeOwn/harness-switch/blob/9bbfcb9c9582a8d358e7a17501e6b5f759e547cb/README.md) and its public launch and adapter code. It selects a configured account home and starts an official CLI. The official client handles model requests. An empty runner has no such authenticated home. The wrapper also clears some inherited authentication overrides, including the Claude subscription token environment variable. Combining that launch mode with the documented Actions configuration requires a compatibility check.

Evaluate it only as an optional selector where provider rules permit use of the owner's accounts. It cannot provide remote sign-in or credential isolation by itself. Keep login directories, provider sessions and account inventory out of job payloads, checkpoints, public logs and artifacts. If provider support or isolation is missing, return an explicit unsupported result. Never switch to a separately billed API.

## Research scope

Used the [GitHub Docs index](https://docs.github.com/llms.txt), searched the English documentation source at GitHub Docs revision `4810584fb4e8cbac9a162cda0bdcad0b35de0dea`, and read the linked sections, CLI manuals and API schemas relevant to these decisions. This is a task-specific review. It does not claim a line-by-line reading of every GitHub product manual. Recheck hosted policy, quotas, agent interfaces and versioned APIs before release.
