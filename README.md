# gh offload

Preview a development task against an exact commit on GitHub.com. The standalone Rust CLI reports the source, potential runner charges, who could see a future run, and which prerequisites still need verification.

**Public dispatch preview.** Install from source with stable Rust. On Unix, you can approve a draft setup pull request for an eligible public repository and submit a disposable public check after the reviewed workflow is installed. The live setup, dispatch, recovery, storage, and subscription isolation trials are pending. Landing requires P0 readiness and owner review.

## Install and preview

Build from source until the first release. The [installation guide](docs/usage/install.md) also covers checksums, upgrades and removal.

```sh
cargo install --locked --path .
gh-offload doctor --offline
gh-offload init --offline --repo TogetherWeOwn/gh-offload
gh-offload run --dry-run --offline --repo TogetherWeOwn/gh-offload \
  --sha a400234dcb6b577818ac2bb612d376fb6b25a0b5 -- cargo test --locked
```

Run the installed command from any directory. The explicit repository and full SHA select the GitHub version regardless of local edits. Add `--offline` to skip GitHub and credential reads. Add `--json` for one versioned result, or `--jsonl` for a sequenced final event. Both report a null job exit code. The preview keeps the executable and arguments out of its output and metadata requests.

Anonymous GitHub reads cover public repositories. Use an explicitly approved GitHub token for private metadata. [Read the CLI reference](docs/cli.md).

Use `snapshot create` to save a local setup. Select an alias or exact digest with `run --dry-run --snapshot`. [Read the local snapshot reference](docs/snapshots.md).

On Unix, use `run --public --disposable --detach` to submit an approved public check and `status REQUEST_ID` to look it up. Once you have a saved binding, use `wait REQUEST_ID` to follow that GitHub Actions attempt. The task result stays unknown. [Wait for a saved run attempt](docs/cli.md#wait-for-a-saved-run-attempt).

Local Codex sessions can submit and verify one approved public check through `agent --provider codex --stdio`. [Use the agent's GitHub Actions tool with Harness Switch or T3 Code](docs/agent-actions.md).

## Run Codex on a GitHub machine today

`scripts/gh-offload-codex` is an interim tool until the Rust CLI covers it. It starts unmodified Codex on a GitHub-hosted runner against a public repository and waits for the result:

```sh
scripts/gh-offload-codex --repo OWNER/NAME "Fix the failing test in src/lib.rs and run cargo test"
scripts/gh-offload-codex --repo OWNER/NAME --detach "..."   # prints a JOB_ID
scripts/gh-offload-codex wait JOB_ID --apply                 # fetch the reply and apply the patch
```

Codex uses the operator's ChatGPT subscriptions without any sign-in on the runner. The runner joins the operator's NetBird network as a temporary peer that can reach only Switcher's sharing port on the operator's server, and Codex's requests go through that [Switcher](https://github.com/00xmario/Switcher). Tokens and their refreshes stay on the server. The prompt, the reply and the patch are public, because they appear in this public repository's Actions run. Details are in [codex-agent.yml](.github/workflows/codex-agent.yml).

## Planned execution

The [design](docs/design.md) describes how a reviewed workflow would run tasks on GitHub Actions. Standard GitHub-hosted compute is free for public repositories. Private jobs draw on included usage and may incur charges. Public runs reveal workflow metadata. The privacy design routes confidential inputs and outputs through a separately verified private destination. [Read the platform research](docs/research.md).

Private checkpoints will preserve approved work so it can be restored on a fresh runner. Run Harness Switch or Switcher and the selected unmodified client on the GitHub machine. Trust the approved job, keep credentials out of public output and use only the official client for provider requests. [Subscription support](docs/evidence/agent-access.md) varies by provider. Never fall back to paid APIs. [Read the release plan](docs/plan.md) and [project brief](docs/brief.md).
