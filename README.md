# gh offload

Preview a development task against an exact commit on GitHub.com. The standalone Rust CLI reports the source, potential runner charges, who could see a future run, and which prerequisites still need verification.

**Combined CLI preview.** Install from source with stable Rust. Preview workflow setup, save local snapshots, and inspect recorded submissions on Unix. GitHub writes and job dispatch are disabled. The P0 live dispatch, recovery, storage, and subscription isolation proofs are pending. Landing this preview requires P0 readiness and owner review.

## Install and preview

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

On Unix, `status REQUEST_ID` can look up an existing submission claim. It can identify a run and attempt, while the task result stays unknown. [Find an interrupted submission](docs/cli.md#find-an-interrupted-submission).

## Planned execution

The [design](docs/design.md) describes how a reviewed workflow would run tasks on GitHub Actions. Standard GitHub-hosted compute is free for public repositories. Private jobs draw on included usage and may incur charges. Public runs reveal workflow metadata. The privacy design routes confidential inputs and outputs through a separately verified private destination. [Read the platform research](docs/research.md).

Private checkpoints will preserve approved work so it can be restored on a fresh runner. Codex, Claude Code, and Antigravity previews refuse dispatch until the applicable subscription and isolation requirements are met. [Read the release plan](docs/plan.md) and [project brief](docs/brief.md).
