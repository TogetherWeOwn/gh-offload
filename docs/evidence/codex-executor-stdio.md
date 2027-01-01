# Codex 0.180.0 split execution over stdio

Codex 0.180.0 can start a separately configured stdio executor and select it for an app-server thread. Its executor protocol can read and edit a checkout and run commands. The app-server's direct file and command methods require a local environment. Turn tools use the selected environment in source. This experiment stops before inference, so it leaves the model-driven route and a cross-machine job connection unverified.

## Reproduce the local proof

Run this from the repository root on Linux with Python 3.11 or newer, Git, libseccomp 2, and the official Codex 0.180.0 package. Pass `--codex /path/to/bin/codex` to select an extracted package.

```sh
python3 experiments/codex-executor/prove.py
```

The script uses two synthetic Git checkouts and separate temporary `HOME`, `CODEX_HOME`, and XDG directories. It supplies explicit process environments. The app-server launches its configured executor via `/usr/bin/env -i` because Codex's stdio launcher applies environment overrides to the inherited environment. The script blocks IP socket creation before starting either server and verifies that the restriction is active. The fixture uses fixed commands and a trusted binary. Its same-host processes share the filesystem namespace, so the proof establishes process, configuration, and workspace placement. Separate machines are required to test the production trust boundary. [Stdio child launch in pinned source](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/src/client_transport.rs#L996-L1076)

The branch's Linux Package check uses the official `codex-package-x86_64-unknown-linux-musl.tar.gz` release asset with SHA-256 `2cb8bcc392ab7d5a18e767bbd7350fbd88d499ada25d6ba7baaf33dc10b70cb2`. The package manifest supplies the version reported by the executor handshake. The single-binary asset reports `0.0.0` in that field even when `codex --version` reports `0.180.0`. The CI step is restricted to this branch's pull request and runs the same script. Both the installed package and the archive pinned for that step passed locally. [Official release digests](https://github.com/openai/codex/releases/expanded_assets/rust-v0.180.0), [BuildInfo version resolution](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/build-info/src/lib.rs#L115-L131)

```text
codex-cli 0.180.0: IP socket creation denied in proof and its children
app-server skills/list: fixture skill discovered, executor pending -> ready
app-server environment/info: executor cwd verified
app-server thread/start: fixture selected with executor cwd
fs/readFile rejected: -32603 local filesystem is not configured
fs/writeFile rejected: -32603 local filesystem is not configured
command/exec rejected: -32603 local environment is not configured
process/spawn rejected: -32603 local environment is not configured
thread/shellCommand rejected: -32603 local environment is not configured
environment/info rejected: -32603 failed to get info for environment `unsupported-stdio-url`: exec-server connection attempt failed: failed to connect to exec-server websocket `stdio://`: HTTP format error: empty string
app-server thread/read: live client thread, no rollout in either home
exec-server fs/readFile, fs/writeFile, process/start: edit, stdout and exit 17 verified
Git diff and command cwd: executor only. Fresh executor session preserved the edit.
```

## Which interface routes work

| Interface | Codex 0.180.0 behavior |
| --- | --- |
| App-server `environments.toml` with `program`, `args`, and `cwd` | Starts a child using plain stdio. With `include_local = false` and the fixture as the default, `skills/list` discovers an executor-side skill and connects to the executor. Experimental `thread/start.environments` selects that environment and its cwd. |
| App-server `fs/*`, `command/exec`, `process/spawn`, and `thread/shellCommand` | Resolve the local environment. The proof removes it and checks the exact refusals. Selecting a thread environment does not give these calls an executor routing parameter. |
| App-server `environment/add` and the CLI's top-level `--remote` | The registration RPC accepts the supplied `stdio://` string at registration and fails as a WebSocket connection when used. The CLI's `--remote` connects the TUI to another app-server. It changes the app-server location and has a different protocol. |
| Executor `--listen stdio` | Plain newline-delimited executor JSON-RPC. Use `initialize`, then `initialized`. File RPCs take absolute `file:` URIs and base64 bytes. `process/start` takes executor-native argv, cwd, and environment. `process/output` and `process/exited` carry the result. A fresh process has a new executor session ID. |
| Executor `--listen stdio-mux` | The server implements HTTP/2 CONNECT on its pipes. The `environments.toml` stdio child client sends plain JSON-RPC lines. The proof exercises the matching plain mode. |

The probe sends file and process requests to a second official `exec-server` process directly. It checks the original tracked bytes, round-trips the edit, observes the command's stdout and exit 17, and checks the resulting Git diff and cwd on disk. A fresh exec-server session reads the same edit. The client checkout stays clean. The app-server thread ID and both executor session IDs are distinct. A turnless app-server thread is readable while the client is running and creates no rollout in either home. [Executor protocol](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/README.md), [Stdio transport source](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/src/server/transport.rs#L150-L175), [Stdio multiplexing source](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/src/server/stdio_mux.rs#L27-L74)

The first pathway to test for agent work is Codex's turn routing. The selected environment has its own filesystem and process backend. The unified execution and apply-patch runtimes use that environment. Keep the official client and its existing permission and approval policy in that path. The direct wire probe uses fixed requests to a disposable checkout, so its successful write also leaves native turn permission enforcement unverified. [Environment configuration](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/src/environment_toml.rs#L120-L212), [Thread selection](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/app-server-protocol/src/protocol/v2/thread.rs#L153-L160), [Unified execution runtime](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/core/src/tools/runtimes/unified_exec.rs#L568-L645), [Apply-patch runtime](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/core/src/tools/runtimes/apply_patch.rs#L162-L242)

## T3 Code and the next Actions proof

T3 Code needs to start the official app-server on the trusted client with an environment binding for the selected job before starting the thread. Harness Switch remains on that client and uses the CLI's supported sign-in flow. The job starts the official exec-server with its own clean home and the synthetic or authorized checkout. This experiment uses an explicit app-server client, so it leaves T3 Code's ability to supply that binding and keep an existing thread attached unverified.

The smallest transport interface to evaluate is one private stdio connection bound to one authorized job attempt. The trusted client configures a local stdio program for that binding. The program's stdin and stdout carry executor JSON-RPC bytes unchanged. The job side owns the executor process, readiness, and lifetime. Bind the connection to the expected repository, revision, run ID, attempt, executor version, and workspace before sending requests. Keep diagnostics off stdout, enforce bounded I/O and a deadline, and close the connection on cancellation or loss. Treat an interrupted mutation without a receipt as unknown. Inspect the intended checkout or checkpoint before retrying. The plain stdio client starts a fresh session when it starts a new child, so recovery needs a separately verified workspace checkpoint. [Stdio client startup](https://github.com/openai/codex/blob/cc8ab2ea5654c15673ca3095fee461c88429a0c3/codex-rs/exec-server/src/client_transport.rs#L591-L603)

The standard Actions dispatch interface creates a run and returns run metadata. A runner's process stdin and stdout need a separate approved data path. Keep transport identity scoped to the job and independent of the subscription. Subscription credentials, prompts, and private output stay outside public logs and artifacts. The Package CI check puts both fixture processes on one GitHub Linux host. The open proof is a private connection between a trusted client and a separate credential-free runner, followed by public and private repository tests of turn routing, permissions, interruption, recovery, and authorized subscription use. [GitHub workflow dispatch API](https://docs.github.com/en/rest/actions/workflows#create-a-workflow-dispatch-event)
