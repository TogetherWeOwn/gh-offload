# Codex turn with a selected executor

This experiment starts the official Codex 0.180.0 app-server and stdio exec-server
on the same Linux machine. The app-server starts in one synthetic Git checkout.
An ephemeral thread selects a different checkout through `environments.toml`.
The driver sends `initialize`, `thread/start`, and `turn/start`. The app-server owns
the turn loop and invokes its built-in `apply_patch` and `exec_command` tools.

## Run

Use an isolated Linux VM with only loopback, Python 3.9 or later, Git, Bash, and
the official Codex 0.180.0 release bundle. Run as an unprivileged user. Linux must
allow the stock Codex bubblewrap sandbox to create namespaces. Put the script
and release bundle in the VM without exposing real checkouts or auth directories.
Use a writable scratch directory outside `/tmp`.

```sh
python3 -I -B experiments/codex-turn/test_turn.py \
  --codex /path/to/official-release/bin/codex --scratch /path/to/scratch
```

Package CI stages the checksum-pinned release on hosted Linux. The test can only
reach loopback. Its mount namespace hides the CI checkout and the runner's home.
The job runs for two pull requests from this repository.

- `codex/isolated-turn` into `p5/combined-controls` runs Codex directly.
- `codex/hosted-harness-switch` into `codex/isolated-turn` also builds
  [Harness Switch from pinned source](https://github.com/TogetherWeOwn/harness-switch/tree/0a5b054d2b08e1d37143c77e6e6ecffd80d573ea)
  and repeats the turn through `harness-switch codex app-server`.

To reproduce the comparison, add `--harness-switch /path/to/harness-switch`
to the command above. Each run gets new checkouts, empty account directories,
and its own scripted responses. Both use the same official Codex binary and
the same file and command checks. The experiment exercises the launcher.
It does not sign in, test subscription access, or switch between real accounts.

## What a pass establishes

- The relative patch changes only the worker's `note.txt`. The client checkout
  keeps its entry names, file modes, and bytes, including Git metadata.
- The first command reports the worker directory and the edited bytes and exits
  with code 0. The second emits `fixture-exit` and exits with code 17.
- The local Responses fixture receives all three results by call ID. The
  app-server publishes the command exit codes and finishes the turn.

The fixture uses the bundled `gpt-5.5` tool metadata with a custom provider on an
ephemeral loopback port. It returns four fixed Responses streams, rejects an
authorization header, limits requests to 2 MiB, and uses no provider credentials.
The app-server driver waits up to 45 seconds. The experiment keeps
`workspace-write`, command network access disabled, and approval policy
`never`. [Versioned app-server documentation](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/app-server/README.md)
and [versioned configuration schema](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/config.schema.json).

## Observations

An offline Debian Linux VM passed with the stock Codex sandbox. The patch
returned exit 0 and `M note.txt`. The read returned the worker directory and
`worker-after`. The deliberate failure returned `fixture-exit` with exit 17.
The fixture received each of those results and the client checkout was unchanged.

In a stock network-disabled container, the fixture received three error results.
The patch reported a write failure and both commands failed with exit 1 when
bubblewrap could not create a user namespace. The client checkout was unchanged.
The test failed. The sandbox stayed enabled.

The [hosted comparison](https://github.com/TogetherWeOwn/gh-offload/actions/runs/52907811334/job/163797747874)
passed at `9a7b120`. Direct Codex and Harness Switch both changed only
`note.txt` in the worker checkout and returned command exit codes 0 and 17.
The scripted replies leave live model behavior, sign-in, account switching,
T3 integration and private repositories unverified.
