# Snapshots

A snapshot saves the resolved setup declared by a TOML recipe. Save a shared alias for use across repositories, or pass `--repo OWNER/PROJECT` to save a repository alias.

```sh
gh-offload snapshot create rust-build --from examples/snapshots/rust-build.toml
gh-offload snapshot list --repo Example/Fixture
gh-offload snapshot show rust-build --repo Example/Fixture
gh-offload run --dry-run --snapshot rust-build --repo Example/Fixture \
  --sha 0123456789abcdef0123456789abcdef01234567 -- cargo build --locked
gh-offload snapshot remove rust-build
```

- `create` replaces the selected alias after saving its immutable revision.
- `list` shows shared aliases. With `--repo`, it shows the aliases available to that repository.
- `show` displays the resolved recipe and digest. With `--repo`, a repository alias takes precedence over a shared alias with the same name.
- `remove` deletes the alias in the specified scope. Use `--repo` to remove a repository alias or omit it to remove a shared alias. Removing an alias retains every saved revision.
- `run --dry-run --snapshot` resolves the alias once using the requested repository. The command reports the source SHA and snapshot digest. Pass the reported `sha256:…` digest to `snapshot show` or `run --dry-run --snapshot` to select that exact revision, even after the alias changes or is removed.

Alias names start with a lowercase ASCII letter or digit and use at most 64 lowercase letters, digits, hyphens, or underscores. Repository scope is case-insensitive. Supply the repository explicitly. The CLI uses the specified local data directory even when run outside a Git checkout.

## Recipe version 1

The [schema](../schema/snapshot-v1.json) describes the data parsed from TOML. The resolved recipe must declare `version = 1`, a `runtime` of `native` or `container`, and an explicit `platform`. The available platforms are `linux`, `macos`, and `windows` with `amd64` or `arm64`. Container runtimes and services require a Linux platform. A container runtime requires an `image`. A native runtime can declare services independently.

| Field | Declaration |
| --- | --- |
| `components` | Recipe paths and SHA-256 pins. Each component declares `version = 1`. Hash the UTF-8 TOML file after converting CRLF to LF. |
| `tools` | Tool names and exact numeric versions such as `1.90.0`. |
| `checks` | Literal argument vectors and required output prefixes. |
| `image` | A container image reference pinned with `@sha256:` and 64 lowercase hexadecimal digits. |
| `services` | A name, a pinned image, and a readiness command with a timeout. |
| `setup` | Ordered literal argument vectors, timeouts, and optional checkout-relative working directories. The default directory is `.`. |
| `files`, `cache_inputs` | Explicit input paths. The snapshot records their hashes and byte counts. Keep the matching files with the source you plan to use. |
| `agent` | A declared `codex`, `claude-code`, or `antigravity` provider. Its status is `blocked`. |

Paths in `components`, `files`, and `cache_inputs` are relative to the directory containing the recipe passed to `--from`. Use forward slashes and regular files. The CLI refuses traversal, absolute paths, links, device names, and common credential paths. Setup and readiness timeouts range from 1 to 900 seconds. The root and up to 64 components share a 1 MiB recipe budget. Up to 256 referenced files share an 8 MiB input budget. The stored JSON revision can be up to 2 MiB.

The CLI resolves components in declaration order. It collects each component once and puts its setup steps before the including recipe's steps. Repeated identical checks, tool pins, and service definitions collapse to one. Conflicting definitions and cycles cause a refusal. Equivalent resolved inputs produce the same digest regardless of the alias, repository, directory, comments, or field ordering. A change to a declared version, setup step, or referenced file can change the digest.

Use only data you intend to save locally. The schema accepts no environment imports, secrets, prompts, host mounts, privileges, or Compose hooks. Command arguments are literals. Keep credentials out of literal recipe values and files. The CLI fingerprints input files without storing or printing their contents.

## Reuse a snapshot on a public runner

On Unix, a disposable public check can reuse a **`linux/amd64`** revision with native setup or a [digest-pinned container](container.md). The project needs the same reviewed public workflow, authorized actor and full source SHA as a plain public check. The CLI refuses other platforms, services and agents before submission.

For example, save this recipe as `check.toml` beside a Rust project's `Cargo.toml` and `Cargo.lock`. Both files must have the same paths and bytes at the chosen GitHub commit.

```toml
version = 1
runtime = "native"
platform = "linux/amd64"
files = ["Cargo.toml"]
cache_inputs = ["Cargo.lock"]

[[setup]]
argv = ["mkdir", "-p", "reports"]
cwd = "."
timeout_seconds = 5

[[checks]]
argv = ["cargo", "--version"]
expect_prefix = "cargo "
```

Replace `OWNER/PROJECT` and `FULL_SHA` with the approved public repository and 40-digit commit. Review the resolved recipe, including commands inherited from components.

```sh
gh-offload snapshot create check --repo OWNER/PROJECT --from check.toml
gh-offload snapshot show check --repo OWNER/PROJECT --json
gh-offload run --dry-run --snapshot check --repo OWNER/PROJECT \
  --sha FULL_SHA -- cargo test --locked
```

**Only submit data approved for public disclosure.** The dispatch includes the resolved recipe, setup and check arguments, paths, byte counts, hashes, expected versions, and the task command. Logs and selected outputs are public. The CLI sends no local file bodies. Treat setup, checks and checked-out code as trusted executable code.

After review, replace `sha256:DIGEST` below with the complete `snapshot_digest` from `show`. Both alias and digest selectors require separate approval of that exact revision. A preview grants no approval.

```sh
gh-offload run --public --disposable --detach --repo OWNER/PROJECT \
  --sha FULL_SHA --snapshot check --approve-snapshot sha256:DIGEST \
  -- cargo test --locked
```

The client resolves the selector once. If the alias now selects another digest, submission stops. Pass the reviewed digest to both options to use a retained revision directly. Keep the request ID for `status` and `wait`. The journal records the digest and fingerprints the wrapped command and output selection. A conflicting retry cannot submit another job. Use a fresh request ID for each new run.

### What runs

The existing workflow checks out the pinned source and starts a fixed, isolated `python3` bootstrap. The recipe and task arguments travel as separate literal arguments. The bootstrap performs no shell expansion.

1. Check the recipe digest and host platform. Verify the size and SHA-256 of every `files` and `cache_inputs` entry before setup. Missing files, links and mismatches stop the run. Cache inputs only verify the checkout. No cache is restored or saved.
2. Run every setup step in order on every fresh checkout. Each step uses its checkout-relative directory and timeout. The directory must exist when the step starts and cannot traverse links. Filesystem changes persist within the job. A child process cannot export environment changes to later steps.
3. For each tool pin, run `NAME --version` and compare the first token beginning with a digit or `v` followed by a digit on the first stdout line with the exact pin. Run each explicit check and require stdout to start with its declared prefix. Each probe must exit zero within 30 seconds. Provide any installation commands in `setup`.
4. Replace the bootstrap with the task in the checkout root. The workflow preserves the task's exit or signal. A failure before launch produces a nonzero bootstrap exit and a fixed stage message in the public log. The receipt covers the whole invocation, so an exit code alone cannot establish that the task started. Setup and probe output is suppressed.

The workflow's 15-minute timeout covers the entire job. The bootstrap uses six entries of the 64-argument limit. Each argument, including the resolved recipe JSON, must fit in 4,096 UTF-8 bytes. The entire encoded request, including workflow metadata and selected outputs, must fit in 8,192 bytes.

Live runs accept the usual `--public-output RELATIVE_FILE` options before `--`. The workflow can collect those files even when setup or the task fails. Approve their paths and possible contents separately. Snapshot previews omit output selection.

## Inspect examples and results

- [Rust build](../examples/snapshots/rust-build.toml) composes the pinned Rust tools and tracks a fixture lockfile.
- [Service tests](../examples/snapshots/rust-db.toml) adds a Postgres declaration and readiness check. The image digest is synthetic.
- [Minimal coding agent](../examples/snapshots/codex-review.toml) declares Git, GitHub CLI, Ripgrep, and Codex with provider dispatch blocked.

Snapshot management commands and snapshot previews use local files. They skip GitHub, credentials, Docker, and registry access. They never run recipe commands, inspect installed tools, or start services. A snapshot grants no job permissions. Source access, workflow approval, billing, and provider access remain subject to the preview's prerequisites.

Add `--json` for one versioned result or `--jsonl` for one sequenced result. Local snapshot success records use `backend: "local"`, `phase: "snapshot"`, and a `snapshot.operation` field. Create and show include the resolved recipe, including declared command arguments. Snapshot previews retain the Actions preview fields and include `snapshot_digest` and the selected alias scope when selected by name. Errors include a stable `error.code`. Invalid inputs and missing aliases or revisions return exit 2. Store failures and integrity errors return exit 4.

Snapshots live beneath the operating system's per-user local data directory in `gh-offload/snapshots-v1`. To place them elsewhere, set `GH_OFFLOAD_DATA_DIR` to an absolute path on a local filesystem you control. The CLI uses a `snapshots-v1` directory beneath it. The CLI creates user-private storage and publishes alias changes atomically. Concurrent saves of one alias can select either completed revision. Both revisions remain available by digest.
