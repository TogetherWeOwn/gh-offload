# gh offload

Run a development command on GitHub, or keep a workspace for the next command.

**Planning only.** This repository contains a proposal for a Rust extension to GitHub CLI. There is no installable release yet.

[Review the plan](docs/plan.md) · [Read the command contract](docs/design.md) · [Check the research](docs/research.md) · [Read the project brief](docs/brief.md)

## Two ways to work

Use a fresh GitHub Actions runner for a lint, build, test, or other repository task. Keep a named GitHub Codespace when several commands need to share files. Both paths are planned for public and private repositories in the first release.

These examples show the proposed interface.

```sh
gh offload run --dry-run -- cargo test --locked
gh offload run --public --snapshot rust-build -- cargo build --locked

gh offload new --name parser --snapshot rust-db
gh offload exec parser -- cargo test parser
gh offload ssh parser
gh offload stop parser
```

A snapshot name selects a saved setup for a task. A Rust build can use just the Rust toolchain. A database test adds Postgres. A Codex review gets the agent tools it needs. Each repository can have several [task templates](docs/design.md#one-reusable-setup). A named machine keeps your working files between sessions. Stopping it ends running processes.

Humans get a run link and a clear outcome. Automation gets a request ID, structured events and a result it can retrieve after disconnecting. The proposed agent presets cover Codex, Claude Code and Antigravity. Other programs can run through the same command interface. Authorized tasks can use Git, GitHub CLI and the GitHub API directly to push a branch, open a pull request or perform other work. An agent can optionally have `gh offload` available to dispatch another task.

Public Actions work can expose commands, logs and results. Codespaces, private jobs and model calls can incur charges. The [open decisions](docs/plan.md#decisions-for-review) cover disclosure, spending, credentials, local edits and publishing changes.
