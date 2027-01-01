# Save and preview a local setup

A snapshot saves a resolved TOML recipe on the caller's machine. It does not capture a running machine or upload the checkout. Preview before any dispatch.

Use an existing recipe or save a minimal native recipe as `setup.toml` in a fresh directory.

```toml
version = 1
runtime = "native"
platform = "linux/amd64"
```

Replace `OWNER/NAME` and `FULL_SHA` with the repository and full commit SHA. Choose an unused alias unless replacement is intended. A repository alias takes precedence over a shared alias.

```sh
gh-offload snapshot list --repo OWNER/NAME
gh-offload snapshot create rust-check --repo OWNER/NAME --from setup.toml
gh-offload snapshot show rust-check --repo OWNER/NAME
gh-offload run --dry-run --offline --snapshot rust-check --repo OWNER/NAME \
  --sha FULL_SHA -- cargo test --locked
```

Omit `--repo` on `snapshot create` to share an alias across repositories. Save the reported `sha256:…` digest to select that exact revision even if the alias changes. Keep credentials out of recipes and referenced files.

## Run a reviewed setup

Use the [public checks guide](checks.md) first. Live snapshots require Linux x64 with no services or agent. For a container, read the [container guide](https://github.com/TogetherWeOwn/gh-offload/blob/main/docs/container.md). Verify the image is publicly available, trusted, pinned by SHA-256 and includes Python 3 for the runner user. Inspect the resolved recipe and every setup command, tool and check. Confirm the whole recipe and command can be public and that the exact digest is approved. A changed alias requires fresh review. Never copy a digest directly from a changed recipe into an approved command.

```sh
gh-offload run --public --disposable --detach --repo OWNER/NAME \
  --sha FULL_SHA --snapshot rust-check --approve-snapshot sha256:DIGEST \
  -- cargo test --locked
```

Setup runs again on each fresh checkout. Cache declarations do not restore files. A nonzero exit can come from setup or the task. Use the public logs to identify which failed.
