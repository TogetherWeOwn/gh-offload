#!/usr/bin/env python3
"""Exercise the official Codex 0.180.0 turn loop against a local Responses fixture."""

import argparse
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import queue
import signal
import socket
import stat
import subprocess
import tempfile
import threading
import time

MODEL = "gpt-5.5"
PROMPT = "Run the synthetic turn experiment."
DONE = "Fixture finished."
TIMEOUT = 45
PATCH = """*** Begin Patch
*** Update File: note.txt
@@
-worker-before
+worker-after
*** End Patch"""
TOOLS = (
    {"type": "custom_tool_call", "name": "apply_patch", "input": PATCH},
    {"type": "function_call", "name": "exec_command",
     "arguments": json.dumps({"cmd": "pwd -P && cat note.txt", "yield_time_ms": 1000})},
    {"type": "function_call", "name": "exec_command",
     "arguments": json.dumps({"cmd": "printf 'fixture-exit\n'; exit 17", "yield_time_ms": 1000})},
)


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def tool_output(items, call_id, kind):
    matches = [
        item["output"] for item in items
        if item.get("call_id") == call_id and item.get("type") == kind
    ]
    require(len(matches) == 1, f"Expected one {kind} for {call_id}")
    output = matches[0]
    if isinstance(output, list):
        output = "\n".join(part["text"] for part in output if part["type"] == "input_text")
    require(isinstance(output, str), f"Expected text for {call_id}")
    return output


class Responses(BaseHTTPRequestHandler):
    timeout = 5

    def log_message(self, *_):
        pass

    def do_POST(self):
        try:
            require(self.path == "/v1/responses", "Unexpected fixture URL")
            require("Authorization" not in self.headers, "Unexpected Authorization header")
            size = int(self.headers.get("Content-Length", 0))
            require(0 < size <= 2 * 1024 * 1024, "Unexpected request size")
            request = json.loads(self.rfile.read(size))
            require(request["model"] == MODEL and request["stream"], "Unexpected provider request")
            step = self.server.requests
            require(step <= len(TOOLS), "Unexpected extra Responses request")
            items = request["input"]
            if step == 0:
                require(any(
                    item.get("role") == "user"
                    and any(part.get("text") == PROMPT for part in item["content"])
                    for item in items
                ), "Fixture did not receive the synthetic prompt")
            else:
                kind = TOOLS[step - 1]["type"] + "_output"
                self.server.outputs.append(tool_output(items, f"call-{step}", kind))

            if step < len(TOOLS):
                tool = TOOLS[step]
                require(any(
                    spec["name"] == tool["name"] and spec["type"] ==
                    ("custom" if tool["type"] == "custom_tool_call" else "function")
                    for spec in request["tools"] if "name" in spec
                ), f"Codex did not offer {tool['name']}: "
                   f"{[(spec.get('type'), spec.get('name')) for spec in request['tools']]}")
                item = dict(tool, call_id=f"call-{step + 1}")
            else:
                item = {"type": "message", "role": "assistant", "id": "message-fixture",
                        "content": [{"type": "output_text", "text": DONE}]}

            self.server.requests += 1
            response = {"id": f"response-{step + 1}"}
            events = (
                {"type": "response.created", "response": response},
                {"type": "response.output_item.done", "item": item},
                {"type": "response.completed", "response": response},
            )
            body = "".join(f"data: {json.dumps(event)}\n\n" for event in events).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except (RuntimeError, ValueError, KeyError, IndexError, OSError) as exc:
            self.server.errors.append(str(exc))
            self.send_error(400, "Fixture rejected request")


def child_env(home):
    home.mkdir()
    temp = home / "tmp"
    temp.mkdir()
    return {
        "HOME": str(home), "CODEX_HOME": str(home / "codex"), "TMPDIR": str(temp),
        "XDG_DATA_HOME": str(home / "data"), "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_CACHE_HOME": str(home / "cache"), "XDG_STATE_HOME": str(home / "state"),
        "PATH": "/usr/bin:/bin", "SHELL": "/bin/bash", "LANG": "C.UTF-8",
        "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null",
        "RUST_LOG": "warn",
    }


def setup(root, codex, port):
    client, worker = root / "client", root / "worker"
    app_env = child_env(root / "app-home")
    worker_env = child_env(root / "worker-home")
    app_codex, worker_codex = Path(app_env["CODEX_HOME"]), Path(worker_env["CODEX_HOME"])
    app_codex.mkdir()
    worker_codex.mkdir()
    for repo, before in [(client, "client-before"), (worker, "worker-before")]:
        repo.mkdir()
        (repo / "note.txt").write_text(before + "\n")
        subprocess.run(["git", "init", "-q", "--template="], cwd=repo, env=app_env,
                       check=True, timeout=5)
        subprocess.run(["git", "add", "note.txt"], cwd=repo, env=app_env, check=True, timeout=5)
        subprocess.run(
            ["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
             "commit", "-qm", "Synthetic checkout"],
            cwd=repo, env=dict(app_env, GIT_AUTHOR_DATE="2000-01-01T00:00:00Z",
                               GIT_COMMITTER_DATE="2000-01-01T00:00:00Z"),
            check=True, timeout=5,
        )

    (app_codex / "config.toml").write_text(f"""
model = "{MODEL}"
model_provider = "fixture"
check_for_update_on_startup = false
web_search = "disabled"
allow_login_shell = false
approval_policy = "never"
sandbox_mode = "workspace-write"

[sandbox_workspace_write]
network_access = false
exclude_slash_tmp = true
exclude_tmpdir_env_var = true

[analytics]
enabled = false

[features]
apps = false
plugins = false
remote_models = false
unified_exec = true
apply_patch_freeform = true

[model_providers.fixture]
name = "Offline fixture"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
stream_idle_timeout_ms = 5000
""")
    argv = ["-i", *(f"{key}={value}" for key, value in worker_env.items()),
            str(codex), "exec-server", "--listen", "stdio"]
    (app_codex / "environments.toml").write_text(f"""
default = "fixture"
include_local = false

[[environments]]
id = "fixture"
program = "/usr/bin/env"
args = {json.dumps(argv)}
cwd = {json.dumps(str(worker))}
""")
    return client, worker, app_env


def tree(root):
    entries = {}
    for path in sorted(root.rglob("*")):
        mode = path.lstat().st_mode
        require(stat.S_ISREG(mode) or stat.S_ISDIR(mode), "Unexpected entry in synthetic checkout")
        entries[str(path.relative_to(root))] = (
            mode, path.read_bytes() if stat.S_ISREG(mode) else None,
        )
    return entries


def run_turn(process, worker, client):
    messages = queue.Queue()

    def read_messages():
        for line in process.stdout:
            messages.put(line)
        messages.put(None)

    threading.Thread(target=read_messages, daemon=True).start()
    deadline = time.monotonic() + TIMEOUT
    items = []

    def send(method, params=None, request_id=None):
        msg = {"method": method}
        if params is not None:
            msg["params"] = params
        if request_id is not None:
            msg["id"] = request_id
        process.stdin.write(json.dumps(msg) + "\n")
        process.stdin.flush()

    def receive(predicate):
        while time.monotonic() < deadline:
            try:
                line = messages.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty:
                break
            require(line is not None, "App-server closed stdout")
            msg = json.loads(line)
            if "id" in msg and "method" in msg:
                raise RuntimeError(f"Unexpected server request: {msg['method']}")
            if msg.get("method") == "item/completed":
                items.append(msg["params"])
            if predicate(msg):
                return msg
        raise RuntimeError("Timed out waiting for app-server")

    def request(method, params, request_id):
        send(method, params, request_id)
        reply = receive(lambda msg: msg.get("id") == request_id)
        require("error" not in reply, f"{method} failed: {reply.get('error')}")
        return reply["result"]

    request("initialize", {
        "clientInfo": {"name": "offline-turn-fixture", "version": "1"},
        "capabilities": {"experimentalApi": True},
    }, 1)
    send("initialized")
    thread = request("thread/start", {
        "cwd": str(client), "ephemeral": True, "approvalPolicy": "never",
        "environments": [{"environmentId": "fixture", "cwd": str(worker)}],
    }, 2)["thread"]
    require(thread["ephemeral"] and thread["path"] is None, "Expected an ephemeral thread")
    turn = request("turn/start", {
        "threadId": thread["id"], "input": [{"type": "text", "text": PROMPT, "text_elements": []}],
    }, 3)["turn"]
    completion = receive(lambda msg: msg.get("method") == "turn/completed"
                         and msg["params"]["threadId"] == thread["id"]
                         and msg["params"]["turn"]["id"] == turn["id"])
    finished = completion["params"]["turn"]
    require(finished["status"] == "completed", f"Turn failed: {finished.get('error')}")
    return [event["item"] for event in items
            if (event["threadId"], event["turnId"]) == (thread["id"], turn["id"])]


def verify(server, items, client_before, worker_before, client, worker):
    require(not server.errors, f"Responses fixture errors: {server.errors}")
    require(server.requests == 4 and len(server.outputs) == 3,
            "Expected four provider requests, three carrying tool results")
    patch, read, nonzero = server.outputs
    changes = [item for item in items if item["type"] == "fileChange"]
    commands = [item for item in items if item["type"] == "commandExecution"]
    print(f"Fixture patch output: {patch.strip()}")
    print(f"Fixture read output: {read.strip()}")
    print(f"Fixture exit output: {nonzero.strip()}")
    for command in commands:
        print(f"App-server command: status={command['status']} exit={command['exitCode']}")
    require(tree(client) == client_before, "The client checkout changed")
    print("Client checkout unchanged (entry names, modes, and bytes)")
    worker_expected = dict(worker_before)
    worker_expected["note.txt"] = (worker_before["note.txt"][0], b"worker-after\n")
    require(tree(worker) == worker_expected, "Worker tree differs from the expected single edit")
    print("Worker checkout changed only at note.txt")
    require([change["status"] for change in changes] == ["completed"], "Patch item did not complete")
    require("Exit code: 0" in patch and "M note.txt" in patch,
            "Fixture did not see the successful patch result")
    require([item["exitCode"] for item in commands] == [0, 17], "Expected exit codes 0 and 17")
    require(all(Path(item["cwd"]) == worker for item in commands), "Command cwd was not the worker")
    require(str(worker) in read and "worker-after" in read, "Fixture did not see worker cwd and bytes")
    require("fixture-exit" in nonzero and "exited with code 17" in nonzero,
            "Fixture did not see exit 17 and its output")
    require(any(item["type"] == "agentMessage" and item["text"] == DONE for item in items),
            "Fixture final message missing from the turn")
    print("PASS: built-in turn tools edited and ran in the selected worker")


def exercise(codex, scratch, harness_switch=None):
    with tempfile.TemporaryDirectory(prefix="codex-turn-", dir=scratch) as directory:
        root = Path(directory).resolve()
        require(not root.is_relative_to(Path("/tmp")), "Scratch must be outside /tmp")
        with HTTPServer(("127.0.0.1", 0), Responses) as server:
            server.requests, server.outputs, server.errors = 0, [], []
            client, worker, env = setup(root, codex, server.server_port)
            client_before, worker_before = tree(client), tree(worker)
            launcher = [codex]
            if harness_switch is not None:
                require(codex.name == "codex" and ":" not in str(codex.parent),
                        "Harness Switch needs a codex executable on PATH")
                env["PATH"] = f"{codex.parent}:/usr/bin:/bin"
                launcher = [harness_switch, "codex"]
                version = subprocess.check_output([harness_switch, "--version"], env=env,
                                                  cwd=client, text=True, timeout=5).strip()
                require(version == "harness-switch 0.1.0", "Unexpected Harness Switch version")
                print("Launcher: Harness Switch 0.1.0")
            else:
                print("Launcher: direct")
            version = subprocess.check_output([*launcher, "--version"], env=env, cwd=client,
                                              text=True, timeout=5).strip()
            require(version == "codex-cli 0.180.0", f"Expected Codex 0.180.0, got {version}")
            print(version)
            service = threading.Thread(target=server.serve_forever, daemon=True)
            service.start()
            try:
                with subprocess.Popen(
                    [*launcher, "app-server", "--listen", "stdio://"], cwd=client, env=env,
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                    text=True, start_new_session=True,
                ) as process:
                    try:
                        items = run_turn(process, worker, client)
                    finally:
                        with suppress(ProcessLookupError):
                            os.killpg(process.pid, signal.SIGKILL)
                verify(server, items, client_before, worker_before, client, worker)
            except RuntimeError as exc:
                for error in server.errors:
                    print(f"Fixture error: {error}")
                raise SystemExit(f"FAIL: {exc}") from exc
            finally:
                server.shutdown()
                service.join()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codex", required=True, type=Path)
    parser.add_argument("--scratch", required=True, type=Path)
    parser.add_argument("--harness-switch", type=Path, help="Repeat the turn through Harness Switch")
    args = parser.parse_args()
    require(os.getuid() != 0, "Run the experiment as an unprivileged user")
    require({name for _, name in socket.if_nameindex()} == {"lo"},
            "Run in an isolated Linux network namespace with only loopback")
    codex = args.codex.resolve(strict=True)
    exercise(codex, args.scratch)
    if args.harness_switch is not None:
        exercise(codex, args.scratch, args.harness_switch.resolve(strict=True))


if __name__ == "__main__":
    main()
