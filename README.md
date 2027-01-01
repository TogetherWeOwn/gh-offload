# gh offload

Run Codex against a public GitHub repository or preview a development task against an exact commit. The standalone Rust CLI reports the source, potential runner charges, who could see a future run, and which prerequisites still need verification.

**Public preview.** Install from source with stable Rust. On Unix, you can approve a draft setup pull request for an eligible public repository and submit a disposable check after the reviewed workflow is installed. [Public trials](docs/evidence/public-checks.md) verified command exits, a native snapshot, selected output, cancellation, reconnection and a two-task batch. Use synthetic data only for private trials. See the [merge and release policy](docs/plan.md#merge-and-release-policy).

## Install and preview

Build from source until the first release. The [installation guide](docs/usage/install.md) also covers checksums, upgrades and removal.

```sh
cargo install --locked --path .
gh-offload doctor --offline
gh-offload init --offline --repo TogetherWeOwn/gh-offload
gh-offload run --dry-run --offline --repo TogetherWeOwn/gh-offload \
  --sha a400234dcb6b577818ac2bb612d376fb6b25a0b5 -- cargo test --locked
```

Run the installed command from any directory. The explicit repository and full SHA select the GitHub version regardless of local edits. Add `--offline` to skip GitHub and credential reads. Add `--json` for one versioned result, or `--jsonl` for a sequenced final event. Both preview formats report a null job exit code. The preview keeps the executable and arguments out of its output and metadata requests.

Use [`source inspect --sha FULL_SHA`](docs/source.md) to check which local changes a clean checkout would miss.

Anonymous GitHub reads cover public repositories. Use an explicitly approved GitHub token for private metadata. [Read the CLI reference](docs/cli.md).

Use [`batch`](docs/batch.md) to schedule independent public checks with a concurrency ceiling and reserved headroom. Keep the same manifest and journal when reconnecting.

Use `snapshot create` to save a local setup. Select an alias or exact digest with `run --dry-run --snapshot`. For disposable public checks, review the native or [container recipe](docs/container.md) and pass its exact digest with `--approve-snapshot`. [Read the snapshot reference](docs/snapshots.md).

On Unix, use `run --public --disposable --detach` to submit an approved public check and `status REQUEST_ID` to look it up. Once you have a saved binding, use `wait REQUEST_ID` to follow that GitHub Actions attempt. The task result stays unknown. [Wait for a saved run attempt](docs/cli.md#wait-for-a-saved-run-attempt).

Local Codex sessions can submit and verify one approved public check through `agent --provider codex --stdio`. [Use the agent's GitHub Actions tool with Harness Switch or T3 Code](docs/agent-actions.md).

## Use the gh-offload skill

The [gh-offload skill](.agents/skills/gh-offload/SKILL.md) helps agents recognize requests to run work on GitHub machines. It links to separate guides for [public checks](.agents/skills/gh-offload/references/checks.md), [local snapshots](.agents/skills/gh-offload/references/snapshots.md), and [Codex jobs](.agents/skills/gh-offload/references/codex.md).

To use it across repositories, copy the entire `.agents/skills/gh-offload` directory into `~/.agents/skills/`, including `references/`. Replace any older `gh-offload-codex` skill. Install the CLI separately.

## Run Codex on a GitHub machine

On Linux or macOS, set `GH_OFFLOAD_GITHUB_TOKEN` to an approved token with Actions write access to the dispatch repository. Use a public project with [its own reviewed workflow and protected environment](docs/cli.md#prepare-a-repository-for-codex). New jobs run in the target repository. **The prompt, reply, and patch are public** in the dispatch repository's Actions run.

```sh
gh-offload agent --provider codex --repo OWNER/NAME --model gpt-6.3-astra --effort high --public -- \
  "Fix the failing test in src/lib.rs and run cargo test"
```

Add `--fast` before `--` to request [Fast mode](docs/cli.md#codex-fast-mode) for this Astra job. It can use more of your plan allowance.

The CLI waits for Codex, prints the reply, and saves the patch under `gh-offload-results/REQUEST_ID/`. Add `--detach` to get the request ID immediately. [Follow the run and fetch its files](docs/cli.md#run-codex-on-a-github-machine).

When several threads wait on Codex jobs, [share completion notifications](services/monitor/README.md) to reduce GitHub API calls. The Rust CLI reports GitHub quota and reset times when available.

The [gh-offload-codex shell helper](scripts/gh-offload-codex) remains available as a fallback for Codex jobs.

Codex uses the operator's ChatGPT subscriptions without any sign-in on the runner. The runner joins the operator's NetBird network as a temporary peer that can reach only Switcher's sharing port on the operator's server, and Codex's requests go through that [Switcher](https://github.com/00xmario/Switcher). Tokens and their refreshes stay on the server. Details are in [codex-agent.yml](.github/workflows/codex-agent.yml).

## Planned execution

The [design](docs/design.md) describes how a reviewed workflow would run tasks on GitHub Actions. Standard GitHub-hosted compute is free for public repositories. Private jobs draw on included usage and may incur charges. Public runs reveal workflow metadata. The privacy design routes confidential inputs and outputs through a separately verified private destination. [Read the platform research](docs/research.md).

The experimental [private command path](docs/protected.md) uses the [storage prototype](services/storage/README.md). Use synthetic fixtures only until live disclosure and recovery tests pass.

Private checkpoints will preserve approved work so it can be restored on a fresh runner. Run Harness Switch or Switcher and the selected unmodified client on the GitHub machine. Trust the approved job, keep credentials out of public output and use only the official client for provider requests. [Subscription support](docs/evidence/agent-access.md) varies by provider. Never fall back to paid APIs. [Read the release plan](docs/plan.md) and [project brief](docs/brief.md).
