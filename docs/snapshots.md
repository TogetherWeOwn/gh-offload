# Local snapshots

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

## Inspect examples and results

- [Rust build](../examples/snapshots/rust-build.toml) composes the pinned Rust tools and tracks a fixture lockfile.
- [Service tests](../examples/snapshots/rust-db.toml) adds a Postgres declaration and readiness check. The image digest is synthetic.
- [Minimal coding agent](../examples/snapshots/codex-review.toml) declares Git, GitHub CLI, Ripgrep, and Codex with provider dispatch blocked.

Snapshot commands and snapshot previews use local files. They skip GitHub, credentials, Docker, and registry access. They never run recipe commands, inspect installed tools, or start services. A snapshot grants no job permissions. Source access, workflow approval, billing, and provider access remain subject to the preview's prerequisites.

Add `--json` for one versioned result or `--jsonl` for one sequenced result. Local snapshot success records use `backend: "local"`, `phase: "snapshot"`, and a `snapshot.operation` field. Create and show include the resolved recipe, including declared command arguments. Snapshot previews retain the Actions preview fields and include `snapshot_digest` and the selected alias scope when selected by name. Errors include a stable `error.code`. Invalid inputs and missing aliases or revisions return exit 2. Store failures and integrity errors return exit 4.

Snapshots live beneath the operating system's per-user local data directory in `gh-offload/snapshots-v1`. To place them elsewhere, set `GH_OFFLOAD_DATA_DIR` to an absolute path on a local filesystem you control. The CLI uses a `snapshots-v1` directory beneath it. The CLI creates user-private storage and publishes alias changes atomically. Concurrent saves of one alias can select either completed revision. Both revisions remain available by digest.
