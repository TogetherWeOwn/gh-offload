# Use the agent's GitHub Actions tool

`gh-offload agent --provider codex --stdio` gives a local Codex session three MCP tools for one approved project check on GitHub Actions. The official Codex CLI and Harness Switch handle control and sign-in on the trusted client. The runner receives the approved public argument vector and runs it against the pinned source. It receives no local environment, workspace files, Codex prompt, session files, or credentials from the client.

Use the Unix client and a public repository with the [reviewed disposable workflow](cli.md#submit-a-disposable-public-check). The workflow must allow the exact source SHA and the numeric actor ID of the GitHub user or app bot that submits the check. Review the program, arguments, source, and likely output before opting in. The workflow passes the arguments literally. Use public-safe arguments and repository-relative paths. GitHub can publish all task output. A disposable check needs no secrets, lasting changes, or private recovery.

## Connect Codex in Harness Switch or T3 Code

Choose a fresh random 32-digit hexadecimal request ID for each approved check. For example, generate one with `openssl rand -hex 16`. Keep that ID in the server configuration when resuming the same task.

Add the following to the trusted project's `.codex/config.toml`. Replace the executable path, repository, SHA, and request ID with your approved values. Replace the example Cargo arguments with the exact command to run on the runner.

```toml
[mcp_servers.public_check]
command = "/absolute/path/to/gh-offload"
args = [
  "agent", "--provider", "codex", "--stdio",
  "--repo", "OWNER/PROJECT",
  "--sha", "FULL_COMMIT",
  "--public", "--disposable",
  "--request-id", "REQUEST_ID",
  "--", "cargo", "test", "--locked",
]
env_vars = ["GH_OFFLOAD_GITHUB_TOKEN"]
tool_timeout_sec = 120

[mcp_servers.public_check.tools.start]
approval_mode = "prompt"
```

Set `GH_OFFLOAD_GITHUB_TOKEN` in the trusted launch environment using your approved credential manager. Forward the variable by name as shown. Keep the token value out of TOML, CLI arguments, and conversation. The local MCP process uses this separate GitHub credential for the existing API checks and Actions dispatch. If you use `GH_OFFLOAD_DATA_DIR` to choose a journal, add that variable name to `env_vars` and use the same journal for recovery. [Codex MCP configuration](https://developers.openai.com/codex/mcp/)

- **CLI.** From the trusted project directory, start a session with `harness-switch codex`. The client discovers `public_check` from the project config.
- **T3 Code.** Use the Codex entry whose binary path points to `harness-switch-codex` and whose Codex home override is unset. Start the project's Codex session with the project as its working directory. Supply the GitHub variable in the environment of the T3 Code process that launches Codex. The same project config is loaded by the official Codex app-server. [Harness Switch setup for T3 Code](https://github.com/TogetherWeOwn/harness-switch#use-it)

For a GitHub App installation, add `"--github-app-installation"` to `args` before `"--"`. Add `"GH_OFFLOAD_TRUSTED_APP_GRANT"` to `env_vars` alongside `"GH_OFFLOAD_GITHUB_TOKEN"`. The [trusted launcher handoff](cli.md#trusted-launcher-handoff) must supply both values. The workflow runs the approved command. Codex and its sign-in run on the trusted client.

## Submit and reconnect

| Tool | What it returns |
| --- | --- |
| `start` | Submits the preapproved check and returns the bound attempt or a refusal or unresolved submission. Repeating the request after a claim exists only looks it up. |
| `status` | Checks the journal and refreshes the saved attempt. If there is a claim but no binding, it checks GitHub for the original run. Repeat to refresh a newly recovered binding. |
| `wait` | Waits up to 30 seconds for a saved attempt and verifies its receipt. A local timeout leaves the GitHub run in place. If the binding is missing, use `status` first. |

All tools accept empty arguments. Starting the process, listing the tools, or sending malformed input cannot submit a job. Each tool returns one JSON object in MCP text content with `task` and `result`. The task includes the request ID, repository, source SHA, and public disposable scope. The result uses the [CLI result fields](cli.md#result-contract). A run URL identifies an attempt. A verified receipt supplies the command exit or failure. A nonzero result sets MCP `isError` and keeps the result fields intact. Public logs, signed download URLs, and arbitrary remote text are excluded from tool responses.

Reconnect with the exact same configuration and local journal. The saved claim binds the request ID to the repository, SHA, executable, and arguments. A reused ID with different values reports a conflict. The tool checks the repository's public visibility before resuming a saved claim. If a submission response is lost, keep the same ID and use `status`. Use the same ID with ordinary CLI commands such as `gh-offload status REQUEST_ID --json` and `gh-offload wait REQUEST_ID --json`.

The CLI help lists `--stdio` alongside the direct sign-in preview. Running `agent` without `--stdio` still reports the direct mode refusal. Private repository execution, direct runner sign-in, and prompt forwarding are unavailable in this mode.

## Synthetic stdio transcript

The following sends a handshake, a discovery request, and a read-only status call to a local binary. It expects no preexisting claim.

```sh
proof_dir=$(mktemp -d)
env -i HOME="$proof_dir" GH_OFFLOAD_DATA_DIR="$proof_dir" \
  target/debug/gh-offload agent --provider codex --stdio \
  --repo example/checks --sha bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb \
  --public --disposable --request-id 0123456789abcdef0123456789abcdef \
  -- cargo test --locked <<'JSONL'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"synthetic","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"status","arguments":{}}}
JSONL
```

The responses contain these fields. The initialized notification receives no reply.

```text
id=1 protocolVersion=2025-11-25
id=2 tools=start,status,wait
id=3 isError=true request_id=req_0123456789abcdef0123456789abcdef error.code=submission_missing
```

`cargo test --locked codex_mcp_recovers_through_cli_and_verifies_the_same_public_command` exercises the full exchange against loopback HTTPS with synthetic data. It covers a lost reply, delayed visibility, recovery from the CLI, reconnects, and a verified exit 17. A separate local check used Codex CLI 0.180.0 through Harness Switch 0.1.0 with isolated homes and network connections blocked. The official app-server discovered all three tools and returned the expected `submission_missing` result for `status` without a model turn. Live GitHub execution and a T3 Code UI session remain unverified.
