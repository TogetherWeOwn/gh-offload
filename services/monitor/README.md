# Share Codex completion notifications

When several processes wait for Codex on one machine, the Rust CLI can share one feed of completed GitHub runs. This optional Cloudflare Worker receives signed webhooks and keeps an expiring index in D1. No daemon or changes to target workflows are required.

## How it works

GitHub sends the repository's `workflow_run` deliveries, including unrelated workflows, to the Worker. Only enroll public projects whose operators allow that transfer. The Worker verifies the signature over the raw body and accepts at most 1 MiB. It records only the first attempt of a completed `workflow_dispatch` run of `.github/workflows/codex-agent.yml` in an allowed public repository. D1 stores a sequence number, numeric repository and run IDs, and a timestamp. Duplicate deliveries have no effect on existing records. Reads exclude rows after 24 hours and an hourly trigger removes expired rows. The Worker has no GitHub credentials.

An authenticated GET to `/v1/completions?after=0` returns up to 256 rows in ascending order. Use the last ID as the next exclusive cursor. The response has this shape.

```json
{"events":[{"id":1,"repo":456,"run":789}]}
```

A matching repository and run wake the client for a fresh GitHub check. The normal run identity, attempt, artifact and receipt checks still apply. The feed cannot submit jobs or choose an artifact.

## Set up the Worker

1. Install stable Rust, add the Wasm target and install the pinned build tool. Verify the standalone crate locally.

   ```sh
   cd services/monitor
   rustup target add wasm32-unknown-unknown
   cargo install --locked worker-build --version '=0.8.7'
   cargo test --locked
   worker-build --release --no-opt . --locked
   ```

2. Create a separate D1 database named `gh-offload-monitor`. Apply [schema.sql](schema.sql). In a private deployment copy of [wrangler.toml](wrangler.toml), set the database ID and the comma-separated numeric `ALLOWED_REPOSITORY_IDS`. Leave logging disabled. Deploy the generated `build/index.js` loader and its `build/index_bg.wasm` module with the D1 binding and hourly trigger.
3. Set two independent secret bindings through a secret manager. Use 32 random bytes encoded as 64 lowercase hex characters for each. Set `WEBHOOK_SECRET` as the GitHub webhook signing secret and `READ_TOKEN` as the client bearer token. The same read token can read all enrolled run IDs. Use separate deployments for different trust boundaries.
4. In each approved repository add a webhook for **Workflow runs** only, JSON delivery, SSL verification enabled, with the signing secret and URL `https://WORKER_HOST/v1/hooks`. Verify the ping and an actual completion. Avoid adding duplicate hooks. A successful ping alone does not test the database.
5. Create `codex-monitor/` next to `journal-v1/` in the CLI data directory. With `GH_OFFLOAD_DATA_DIR` set this is `$GH_OFFLOAD_DATA_DIR/codex-monitor`. The current user must own the directory (0700) and `config.json` (0600). Have a secret manager supply the actual read token. Use an HTTPS origin without a trailing slash, credentials, port or path.

   ```json
   {"origin":"https://monitor.example.com","read_token":"REPLACE_WITH_64_LOWERCASE_HEX_DIGITS","repository_ids":[456]}
   ```

Keep these secrets outside the checkout and all public prompts. Only the dedicated read token goes to the configured origin. The client disables redirects and proxies. Use a single private, local filesystem directory per shared GitHub installation budget. For a different feed, start with an empty `codex-monitor` directory so old cursors cannot mask events.

## Verify and operate

Start with one approved job. Save its ID, use `gh-offload wait REQUEST_ID --json`, then `gh-offload fetch REQUEST_ID --json`. Verify the same run in D1 and in local `feed.json`. Check the reply, exit code and source in the fetched receipt. Repeat fetch with the same ID. Inspect only numeric metadata during troubleshooting.

- Processes share a file lock and the most recent 1,024 notifications. While waiting, one process refreshes the feed about every five seconds. A failed refresh backs off for 30 seconds. Missed events trigger a GitHub recheck after four minutes, or two minutes during an outage. If GitHub still reports pending after a notification, the client checks once more after ten seconds. Shorter waits can time out first.
- With at most 64 GitHub requests left in the current window, periodic fallback checks pause to leave capacity for submissions. Explicit reads and matching completions still consume budget. The reserve is advisory, since other processes may use the same installation. A new submission needs at least four requests for its preflight and dispatch. See [quota and retry behavior](../../docs/cli.md#github-api-capacity-for-codex).
- Missing or invalid configuration leaves the usual polling path in place. To roll back, remove the private client configuration, restart waits by original ID, then disable only the monitor's repository hooks. Preserve the journal and existing workflows. Retire the separate Worker and database when no clients need them.
