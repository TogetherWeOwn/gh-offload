# Save and preview a local setup

A snapshot saves a resolved TOML recipe on the caller's machine. It does not capture a running machine or upload the checkout. Use snapshots only with `run --dry-run`.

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
