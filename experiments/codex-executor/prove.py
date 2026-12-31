#!/usr/bin/env python3
"""Exercise the Codex 0.180.0 app-server and exec-server without inference."""

import argparse
import asyncio
import base64
import ctypes
import errno
import json
import shutil
import socket
import subprocess
import sys
import tempfile
from contextlib import asynccontextmanager
from pathlib import Path

VERSION = "0.180.0"
TIMEOUT = 15


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def deny_network():
    # Keep Unix socketpairs available for process runtimes. Both servers use pipes.
    class Compare(ctypes.Structure):
        _fields_ = [
            ("arg", ctypes.c_uint),
            ("op", ctypes.c_uint),
            ("datum_a", ctypes.c_uint64),
            ("datum_b", ctypes.c_uint64),
        ]

    seccomp = ctypes.CDLL("libseccomp.so.2")
    seccomp.seccomp_init.argtypes = [ctypes.c_uint32]
    seccomp.seccomp_init.restype = ctypes.c_void_p
    seccomp.seccomp_rule_add_array.argtypes = [
        ctypes.c_void_p, ctypes.c_uint32, ctypes.c_int, ctypes.c_uint,
        ctypes.POINTER(Compare),
    ]
    seccomp.seccomp_syscall_resolve_name.argtypes = [ctypes.c_char_p]
    seccomp.seccomp_load.argtypes = [ctypes.c_void_p]
    seccomp.seccomp_release.argtypes = [ctypes.c_void_p]

    allow = 0x7FFF0000  # SCMP_ACT_ALLOW
    deny = 0x00050000 | errno.EPERM  # SCMP_ACT_ERRNO(EPERM)
    compare_ne = 1  # SCMP_CMP_NE
    rules = seccomp.seccomp_init(allow)
    check(rules, "could not initialize seccomp")
    try:
        non_unix = Compare(0, compare_ne, socket.AF_UNIX, 0)
        for name, compare in [(b"socket", non_unix), (b"io_uring_setup", None)]:
            number = seccomp.seccomp_syscall_resolve_name(name)
            check(number >= 0, f"unknown syscall {name!r}")
            count = 0 if compare is None else 1
            check(seccomp.seccomp_rule_add_array(rules, deny, number, count, compare) == 0,
                  f"could not restrict {name!r}")
        check(seccomp.seccomp_load(rules) == 0, "could not enable network restriction")
    finally:
        seccomp.seccomp_release(rules)

    for family in (socket.AF_INET, socket.AF_INET6):
        try:
            with socket.socket(family, socket.SOCK_STREAM):
                raise RuntimeError("IP socket creation was allowed")
        except OSError as error:
            check(error.errno == errno.EPERM, "IP socket probe did not return EPERM")


def fixture(root, name):
    home = root / name
    for directory in ("codex", "repo", "tmp", "config", "cache", "data", "state", "run"):
        (home / directory).mkdir(parents=True)
    env = {
        "HOME": str(home),
        "CODEX_HOME": str(home / "codex"),
        "TMPDIR": str(home / "tmp"),
        "PATH": "/usr/bin:/bin",
        "SHELL": "/bin/bash",
        "LC_ALL": "C",
        "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_CACHE_HOME": str(home / "cache"),
        "XDG_DATA_HOME": str(home / "data"),
        "XDG_STATE_HOME": str(home / "state"),
        "XDG_RUNTIME_DIR": str(home / "run"),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": "/dev/null",
    }
    repo = home / "repo"
    (repo / "marker.txt").write_text(f"{name} original\n")
    git(repo, env, "init", "--quiet", "--initial-branch=fixture", "--template=")
    git(repo, env, "add", "marker.txt")
    git(repo, env, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "Synthetic checkout")
    (home / "codex" / "config.toml").write_text(
        'check_for_update_on_startup = false\n'
        'web_search = "disabled"\n'
        '[analytics]\nenabled = false\n'
        '[features]\nshell_snapshot = false\n'
    )
    return repo, env


def git(repo, env, *args):
    return subprocess.check_output(
        ["/usr/bin/git", *args], cwd=repo, env=env, text=True, timeout=TIMEOUT,
    )


class Rpc:
    def __init__(self, process):
        self.process = process
        self.request_id = 0
        self.notifications = []

    async def send(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        await asyncio.wait_for(self.process.stdin.drain(), TIMEOUT)

    async def receive(self):
        line = await self.process.stdout.readline()
        check(line, "RPC server closed stdout")
        message = json.loads(line)
        check("id" not in message or "method" not in message,
              "unexpected server request")
        return message

    async def call(self, method, params, error=None):
        self.request_id += 1
        await self.send({"id": self.request_id, "method": method, "params": params})
        try:
            async with asyncio.timeout(TIMEOUT):
                while True:
                    message = await self.receive()
                    if message.get("id") == self.request_id:
                        break
                    check("id" not in message, "unexpected response ID")
                    self.notifications.append(message)
        except TimeoutError as exc:
            raise RuntimeError(f"{method} timed out") from exc
        if error is not None:
            code, detail = error
            actual = message.get("error", {})
            check(actual.get("code") == code and detail in actual.get("message", ""),
                  f"{method}: expected {error!r}, received {message}")
            print(f"{method} rejected: {actual['code']} {actual['message']}")
            return
        check("result" in message, f"{method} failed: {message}")
        return message["result"]

    async def notify(self, method):
        await self.send({"method": method, "params": {}})

    async def process_result(self, process_id):
        stdout = bytearray()
        async with asyncio.timeout(TIMEOUT):
            while True:
                message = self.notifications.pop(0) if self.notifications else await self.receive()
                params = message.get("params", {})
                if params.get("processId") != process_id:
                    continue
                if message["method"] == "process/output" and params["stream"] == "stdout":
                    stdout.extend(base64.b64decode(params["chunk"]))
                if message["method"] == "process/exited":
                    return params["exitCode"], bytes(stdout)


@asynccontextmanager
async def server(argv, cwd, env):
    process = await asyncio.create_subprocess_exec(
        *argv, cwd=cwd, env=env, stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.DEVNULL,
    )
    try:
        yield Rpc(process)
    finally:
        process.stdin.close()
        try:
            await asyncio.wait_for(process.wait(), TIMEOUT)
        except TimeoutError:
            process.kill()
            await process.wait()
            raise RuntimeError("server failed to stop after stdin closed")
    check(process.returncode == 0, f"server exited with {process.returncode}")


async def app_init(app):
    await app.call("initialize", {
        "clientInfo": {"name": "gh-offload-proof", "version": "1"},
        "capabilities": {"experimentalApi": True},
    })
    await app.notify("initialized")


async def prove_app(codex, client_repo, client_env, worker_repo, worker_env):
    app_home = Path(client_env["CODEX_HOME"])
    exec_argv = [str(codex), "exec-server", "--listen", "stdio"]
    clean_argv = ["-i", *(f"{name}={value}" for name, value in worker_env.items()), *exec_argv]
    (app_home / "environments.toml").write_text(
        'default = "fixture"\ninclude_local = false\n'
        '[[environments]]\nid = "fixture"\nprogram = "/usr/bin/env"\n'
        f'args = {json.dumps(clean_argv)}\ncwd = {json.dumps(str(worker_repo))}\n'
    )
    skill = worker_repo / ".agents" / "skills" / "fixture-proof" / "SKILL.md"
    skill.parent.mkdir(parents=True)
    skill.write_text("---\nname: fixture-proof\ndescription: Synthetic executor proof.\n---\n")
    command = [str(codex), "app-server", "--listen", "stdio://"]
    env_params = {"environmentId": "fixture"}
    async with server(command, client_repo, client_env) as app:
        await app_init(app)
        pending = await app.call("environment/status", env_params)
        check(pending["status"] == "pending", "executor should start on demand")

        catalog = await app.call("skills/list", {"cwds": [str(worker_repo)], "forceReload": True})
        check(any(item["name"] == "fixture-proof" for item in catalog["data"][0]["skills"]),
              "app-server did not discover the fixture skill")
        ready = await app.call("environment/status", env_params)
        check(ready["status"] == "ready", "skills/list did not connect to the executor")
        info = await app.call("environment/info", env_params)
        check(info["cwd"] == worker_repo.as_uri(), "executor reported the wrong cwd")
        print("app-server skills/list: fixture skill discovered, executor pending -> ready")
        print("app-server environment/info: executor cwd verified")

        started = await app.call("thread/start", {
            "cwd": str(client_repo),
            "environments": [{**env_params, "cwd": str(worker_repo)}],
        })
        thread = started["thread"]
        check(thread["environments"][0]["environmentId"] == "fixture",
              "thread did not select the stdio executor")
        check(thread["environments"][0]["cwd"] == str(worker_repo),
              "thread did not retain the executor cwd")
        print("app-server thread/start: fixture selected with executor cwd")

        path = str(worker_repo / "marker.txt")
        no_fs = (-32603, "local filesystem is not configured")
        no_exec = (-32603, "local environment is not configured")
        await app.call("fs/readFile", {"path": path}, error=no_fs)
        await app.call("fs/writeFile", {"path": path, "dataBase64": "YmFkCg=="}, error=no_fs)
        await app.call("command/exec", {"command": ["/usr/bin/false"]}, error=no_exec)
        await app.call("process/spawn", {
            "command": ["/usr/bin/false"], "processHandle": "fixture", "cwd": str(worker_repo),
        }, error=no_exec)
        await app.call("thread/shellCommand", {
            "threadId": thread["id"], "command": "exit 17",
        }, error=no_exec)
        await app.call("environment/add", {
            "environmentId": "unsupported-stdio-url", "execServerUrl": "stdio://",
        })
        await app.call("environment/info", {"environmentId": "unsupported-stdio-url"},
                       error=(-32603, "failed to connect to exec-server websocket `stdio://`"))
        read = await app.call("thread/read", {"threadId": thread["id"], "includeTurns": False})
        check(read["thread"]["id"] == thread["id"], "app-server lost its live thread")

    for home in (app_home, Path(worker_env["CODEX_HOME"])):
        check(not list(home.glob("sessions/**/rollout-*.jsonl")),
              "starting a thread without a turn unexpectedly wrote a rollout")
    print("app-server thread/read: live client thread, no rollout in either home")
    return thread["id"]


async def executor_init(executor, repo):
    hello = await executor.call("initialize", {"clientName": "gh-offload-proof"})
    await executor.notify("initialized")
    info = hello["environmentInfo"]
    check(info["executorVersion"] == VERSION, "unexpected exec-server version")
    check(info["cwd"] == repo.as_uri(), "exec-server started in the wrong checkout")
    return hello["sessionId"]


async def prove_executor(codex, client_repo, client_env, repo, env, thread_id):
    command = [str(codex), "exec-server", "--listen", "stdio"]
    marker = {"path": (repo / "marker.txt").as_uri()}
    edited = b"executor edited\n"
    async with server(command, repo, env) as executor:
        session_id = await executor_init(executor, repo)
        original = await executor.call("fs/readFile", marker)
        check(base64.b64decode(original["dataBase64"]) == b"executor original\n",
              "executor did not read the initial Git file")
        await executor.call("fs/writeFile", {
            **marker, "dataBase64": base64.b64encode(edited).decode("ascii"),
        })
        result = await executor.call("fs/readFile", marker)
        check(base64.b64decode(result["dataBase64"]) == edited, "executor edit did not round-trip")

        await executor.call("process/start", {
            "processId": "fixture-command", "cwd": repo.as_uri(),
            "argv": ["/bin/sh", "-ec",
                     'test "$(cat marker.txt)" = "executor edited"\n'
                     'test "$HOME" = "$FIXTURE_HOME"\n'
                     'test -z "${APP_SERVER_ONLY+x}"\n'
                     'pwd > command-cwd.txt\n'
                     'printf "fixture stdout\\n"\n'
                     'exit 17'],
            "env": {**env, "FIXTURE_HOME": env["HOME"]}, "tty": False,
        })
        exit_code, stdout = await executor.process_result("fixture-command")
        check(exit_code == 17, f"fixture command exited {exit_code} instead of 17")
        check(stdout == b"fixture stdout\n", f"unexpected command output: {stdout!r}")
        print("exec-server fs/readFile, fs/writeFile, process/start: edit, stdout and exit 17 verified")

    async with server(command, repo, env) as executor:
        new_session = await executor_init(executor, repo)
        result = await executor.call("fs/readFile", marker)
        check(base64.b64decode(result["dataBase64"]) == edited, "edit disappeared after restart")
    check(len({session_id, new_session, thread_id}) == 3, "session IDs overlapped")
    check((repo / "command-cwd.txt").read_text() == f"{repo}\n", "command ran elsewhere")
    check("-executor original\n+executor edited\n" in git(repo, env, "diff", "--", "marker.txt"),
          "executor checkout does not contain the expected Git diff")
    check(git(client_repo, client_env, "status", "--porcelain") == "", "client checkout changed")
    print("Git diff and command cwd: executor only. Fresh executor session preserved the edit.")


async def prove(codex, root):
    client_repo, client_env = fixture(root, "client")
    worker_repo, worker_env = fixture(root, "executor")
    client_env["APP_SERVER_ONLY"] = "synthetic canary"
    version = subprocess.check_output(
        [codex, "--version"], cwd=client_repo, env=client_env, text=True, timeout=TIMEOUT,
    ).strip()
    check(version == f"codex-cli {VERSION}", f"expected Codex {VERSION}, got {version}")
    print(f"{version}: IP socket creation denied in proof and its children")
    thread_id = await prove_app(codex, client_repo, client_env, worker_repo, worker_env)
    await prove_executor(codex, client_repo, client_env, worker_repo, worker_env, thread_id)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codex", default="codex", help="path to the official Codex binary")
    args = parser.parse_args()
    binary = shutil.which(args.codex)
    check(binary, "Codex executable was not found")
    check(sys.platform == "linux" and sys.version_info >= (3, 11),
          "the proof needs Linux and Python 3.11 or newer")
    deny_network()
    with tempfile.TemporaryDirectory(prefix="codex-executor-proof-") as root:
        asyncio.run(prove(Path(binary).resolve(), Path(root).resolve()))


if __name__ == "__main__":
    main()
