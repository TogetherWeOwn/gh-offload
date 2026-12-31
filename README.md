# gh offload

Run a development task on a standard GitHub Actions runner in its own repository. Keep the setup for the next job and save the work you want to recover.

**Planning only.** The proposed Rust program runs on its own as `gh-offload`. Installing it as a GitHub CLI extension also gives you `gh offload`. There is no installable release yet.

[Review the plan](docs/plan.md) · [Read the command contract](docs/design.md) · [Check the research](docs/research.md) · [Read the project brief](docs/brief.md)

## Run Codex on a GitHub machine today

`scripts/gh-offload-codex` is an interim tool until the Rust CLI exists. It starts unmodified Codex on a GitHub-hosted runner against a public repository and waits for the result:

```sh
scripts/gh-offload-codex --repo OWNER/NAME "Fix the failing test in src/lib.rs and run cargo test"
scripts/gh-offload-codex --repo OWNER/NAME --detach "..."   # prints a JOB_ID
scripts/gh-offload-codex wait JOB_ID --apply                 # fetch the reply and apply the patch
```

Codex uses the operator's ChatGPT subscriptions without any sign-in on the runner. The runner joins the operator's NetBird network as a temporary peer that can reach only Switcher's sharing port on the operator's server, and Codex's requests go through that [Switcher](https://github.com/00xmario/Switcher). Tokens and their refreshes stay on the server. The prompt, the reply and the patch are public, because they appear in this public repository's Actions run. Details are in [codex-agent.yml](.github/workflows/codex-agent.yml).

## What happens the first time

1. Choose a repository and describe the job to your agent or run the command yourself. The CLI checks whether the repository is ready.
2. If setup is missing, the CLI offers to open one pull request. Someone with permission reviews and merges it. The CLI rechecks the setup before sending work. You can reuse it for different tasks.
3. By default the job uses the version already on GitHub. If the copy on your computer differs, the CLI explains what would be missing. It will not send or publish local edits without permission.
4. Follow progress, disconnect and check back later, or collect the results. An authorized coding agent can work through the task, run checks and open its own pull request. If it needs a decision, it saves progress so you can answer later.

## If a task fails

The CLI should tell you what failed, what it saved and how to continue. Editing jobs save work privately as they go, even when your computer is offline. If the machine vanishes, the last verified save remains available. Recent edits can still be lost between saves. Restoring files never automatically repeats a command, push or pull request.

The [recommended private storage](docs/research.md#saving-work-after-a-failure) is Cloudflare R2, with a small access service in the owner's account. It lets you retrieve work after disconnecting. Storage and requests can cost money. A setup check should catch missing access before an editing job starts.

## A build today and a follow-up tomorrow

These examples show the proposed interface. The first run is a public build using a pushed commit and a saved Rust setup. The last two examples show how to recover an editing job or continue from one of its private saves on a fresh runner.

```sh
gh-offload run --snapshot rust-build --dry-run -- cargo build --locked
gh-offload run --snapshot rust-build --public --detach -- cargo build --locked
gh-offload status REQUEST
gh-offload logs REQUEST --follow
gh-offload fetch REQUEST --output ./results
gh-offload recover EDITING_REQUEST
gh-offload run --from-checkpoint CHECKPOINT -- cargo test --locked
```

A **snapshot** fixes the setup. A **checkpoint** records work completed during a job. A fresh runner can reconstruct saved files. A process, shell, or in-memory database ends with the original job.

Each project can have several [task templates](docs/design.md#one-reusable-setup). A Rust build needs no agent installation. A database test can add Postgres. An agent can receive GitHub permissions to create branches, push commits, open PRs and optionally dispatch a build using a different template.

## What matters before dispatch

* [Standard hosted runner compute](docs/research.md#capacity-and-cost) is free for public repositories. Private jobs draw on the owner's included usage and may incur costs. The design targets up to 500 concurrent standard jobs on eligible Enterprise accounts, subject to shared capacity and GitHub limits.
* Public jobs always reveal some metadata. The [privacy design](docs/design.md#keep-private-data-out-of-public-actions-logs) keeps sensitive task details in a separate private destination. Only approved public content can use public logs or artifacts. Protected work stops if private delivery is unavailable.
* Run Harness Switch and the selected unmodified client on the GitHub machine. Trust the approved job, keep credentials out of public output and use only the official client for provider requests. [Subscription support](docs/evidence/agent-access.md) varies by provider. Never fall back to paid APIs.

We will measure repeat builds, tests with services and agent sessions separately and give all three equal weight.

Automation gets a request ID, structured progress, a verified result and an explicit recovery status. A lost connection should never cause the CLI to repeat work on its own.
