"""Run one owner-bound, trusted task on a GitHub-hosted Linux runner."""

import base64
import codecs
import hashlib
import http.client
import json
import os
import re
import selectors
import signal
import stat
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor, wait
from contextlib import ExitStack, closing, contextmanager, suppress
from pathlib import Path
from urllib.parse import parse_qsl, urlencode, urlsplit

MAX_RECOVERY = 64 * 1024 * 1024
MAX_RESPONSE = 1024 * 1024 + 1024  # Worker input plus the claim envelope
DIRECTORY = os.O_DIRECTORY | os.O_NOFOLLOW


def require(condition):
    if not condition:
        raise ValueError()


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode()


def request(url, token, method, body=None):
    target = urlsplit(url)
    require(
        target.scheme == "https"
        and target.hostname
        and target.username is None
        and not target.fragment
        and token
        and not re.search(r"\s", token)
    )
    path = target.path + ("?" + target.query if target.query else "")
    headers = {"Authorization": "Bearer " + token}
    if isinstance(body, dict):
        headers["Content-Type"] = "application/json"
        body = encode(body)
    elif body is not None:
        headers["Content-Type"] = "application/octet-stream"
    # Direct HTTPS only. Never follow a redirect with credentials or a private body.
    with closing(http.client.HTTPSConnection(target.hostname, target.port, timeout=15)) as conn:
        conn.request(method, path, body=body, headers=headers)
        response = conn.getresponse()
        data = response.read(MAX_RESPONSE + 1)
        require(len(data) <= MAX_RESPONSE)
        return response.status, json.loads(data.decode())


class Job:
    def __init__(self, request_id):
        origin = urlsplit(os.environ["GH_OFFLOAD_STORAGE_URL"])
        require(
            origin.scheme == "https"
            and origin.hostname
            and origin.username is None
            and origin.path in ("", "/")
            and not origin.query
            and not origin.fragment
        )
        self.request_id = request_id
        self.url = f"https://{origin.netloc}/v1/jobs/{request_id}/"
        self.refresh_at = 0

    def send(self, method, path, body=None):
        if time.monotonic() >= self.refresh_at:
            oidc = urlsplit(os.environ["ACTIONS_ID_TOKEN_REQUEST_URL"])
            query = dict(parse_qsl(oidc.query))
            query["audience"] = "gh-offload-storage"
            status, result = request(
                oidc._replace(query=urlencode(query)).geturl(),
                os.environ["ACTIONS_ID_TOKEN_REQUEST_TOKEN"],
                "GET",
            )
            require(status == 200 and isinstance(result["value"], str))
            self.token = result["value"]
            self.refresh_at = time.monotonic() + 120
        return request(self.url + path, self.token, method, body)

    def claim(self):
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            status, result = self.send("POST", "claim")
            if status == 200:
                return result["input"]
            require(status == 409 and result == {"error": "binding_conflict"})
            time.sleep(max(0, min(2, deadline - time.monotonic())))
        raise TimeoutError()

    def put(self, path, body):
        status, result = self.send("PUT", path, body)
        require(status == 200 and result.get("stored") is True)

    def complete(self, code):
        state = "failed" if code else "succeeded"
        status, result = self.send("POST", "complete", {"state": state, "exit_code": code})
        require(status == 200 and result == {"state": state})


def validate_context():
    env = os.environ
    expected = (
        f"{env['GITHUB_REPOSITORY']}/.github/workflows/gh-offload-private.yml@{env['GITHUB_REF']}"
    )
    require(
        env["GITHUB_SERVER_URL"] == "https://github.com"
        and env["RUNNER_ENVIRONMENT"] == "github-hosted"
        and env["RUNNER_OS"] == "Linux"
        and env["GITHUB_EVENT_NAME"] == "workflow_dispatch"
        and env["GITHUB_RUN_ATTEMPT"] == "1"
        and env["GITHUB_REF"].startswith("refs/heads/")
        and env["GITHUB_WORKFLOW_REF"] == expected
        and env["GITHUB_WORKFLOW_SHA"] == env["GITHUB_SHA"]
        and re.fullmatch("[0-9a-f]{40}", env["GITHUB_SHA"])
    )
    require(
        all(
            env.get(name, "").lower() in ("", "0", "false")
            for name in ("RUNNER_DEBUG", "ACTIONS_STEP_DEBUG", "ACTIONS_RUNNER_DEBUG")
        )
    )
    request_id = env["GH_OFFLOAD_REQUEST_ID"]
    require(re.fullmatch("[0-9a-f]{32}", request_id))
    return request_id


def validate_path(path, existing):
    require(isinstance(path, str) and path.isascii() and 1 <= len(path) <= 240)
    path = path.lower()
    parts = path.split("/")
    require(parts[0] not in ("receipt.json", "changes.patch"))
    for part in parts:
        require(re.fullmatch("[a-z0-9_-][a-z0-9_.-]*", part) and not part.endswith("."))
        require(not re.fullmatch(r"con|prn|aux|nul|com[0-9]|lpt[0-9]", part.split(".")[0]))
        require(
            part
            not in (
                "credentials",
                "credentials.json",
                "credentials.toml",
                "secrets",
                "secrets.toml",
            )
        )
    for name in existing:
        name = name.lower()
        require(
            path != name and not path.startswith(name + "/") and not name.startswith(path + "/")
        )


def validate_task(task, sha):
    require(
        isinstance(task, dict)
        and task.keys() - {"restore_patch"} == {"version", "repo", "sha", "argv", "files", "outputs", "timeout_seconds"}
        and type(task["version"]) is int
        and task["version"] == 1
        and task["repo"] == os.environ["GITHUB_REPOSITORY"]
        and task["sha"] == sha
        and type(task["timeout_seconds"]) is int
        and 1 <= task["timeout_seconds"] <= 900
    )
    argv = task["argv"]
    require(
        isinstance(argv, list)
        and argv
        and argv[0]
        and all(
            isinstance(arg, str) and "\0" not in arg and len(arg.encode()) <= 131071 for arg in argv
        )
    )
    require(
        isinstance(task["files"], list)
        and len(task["files"]) <= 8
        and isinstance(task["outputs"], list)
        and len(task["outputs"]) <= 8
    )
    overlays = {}
    for item in task["files"]:
        require(isinstance(item, dict) and item.keys() == {"path", "data"})
        path, data = item["path"], item["data"]
        validate_path(path, overlays)
        require(isinstance(data, str))
        raw = base64.b64decode(data, validate=True)
        require(base64.b64encode(raw).decode() == data)
        overlays[path] = raw
    for index, path in enumerate(task["outputs"]):
        validate_path(path, task["outputs"][:index])
    return overlays


def mount(fd):
    with open(f"/proc/self/fdinfo/{fd}", encoding="ascii") as info:
        return next(line for line in info if line.startswith("mnt_id:"))


@contextmanager
def regular_file(root, path, *, create=False):
    with ExitStack() as opened:
        directory = root
        *parents, leaf = path.split("/")
        for part in parents:
            if create:
                with suppress(FileExistsError):
                    os.mkdir(part, dir_fd=directory)
            directory = os.open(part, DIRECTORY, dir_fd=directory)
            opened.callback(os.close, directory)
            require(mount(directory) == mount(root))
        try:
            fd = os.open(leaf, os.O_PATH | os.O_NOFOLLOW, dir_fd=directory)
        except FileNotFoundError:
            if not create:
                raise
            fd = os.open(
                leaf,
                os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                mode=0o600,
                dir_fd=directory,
            )
        opened.callback(os.close, fd)
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and mount(fd) == mount(root))
        # Reopen the checked inode, never a path that could have changed since validation.
        with open(f"/proc/self/fd/{fd}", "wb" if create else "rb") as file:
            yield file


def checkout(work, env, sha):
    source = os.environ["GITHUB_WORKSPACE"]
    git = ["git", "-c", "core.hooksPath=/dev/null"]
    options = {"env": env, "stdin": subprocess.DEVNULL, "stderr": subprocess.DEVNULL, "timeout": 90}
    head = subprocess.check_output(git + ["rev-parse", "--verify", "HEAD"], cwd=source, **options)
    require(head == sha.encode() + b"\n")
    subprocess.check_call(
        git + ["clone", "--no-checkout", "--no-hardlinks", "--", source, work],
        stdout=subprocess.DEVNULL,
        **options,
    )
    subprocess.check_call(
        git + ["checkout", "--detach", sha], cwd=work, stdout=subprocess.DEVNULL, **options
    )


def restore(task, work, env, sha):
    encoded = task["restore_patch"]
    require(isinstance(encoded, str))
    patch = base64.b64decode(encoded, validate=True)
    require(base64.b64encode(patch).decode() == encoded)
    if not patch:
        return
    subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", "apply", "--binary", "--index", "-"],
        input=patch, cwd=work, env=env, check=True, timeout=60,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    require(changes(work, env, sha) == patch)


class TaskUploads:
    """One outstanding write, with ordered diagnostics after shutdown."""

    def __init__(self, job, pool):
        self.job = job
        self.pool = pool
        self.stopping = False
        self.checkpoint_failed = False
        self.pending = None
        self.deferred = []
        self.seq = 0

    def put(self, route, body):
        if self.stopping:
            return False
        future = self.pool.submit(self.job.put, route, body)
        while not self.stopping and not future.done():
            wait([future], timeout=0.05)
        # A signal and the response can arrive during the very same wait.
        # Freeze the command before processing even a completed response.
        if self.stopping:
            self.pending = (route, future)
            return False
        future.result()
        return True

    def event(self, stream, data):
        body = {"stream": stream, "data": data}
        if self.stopping:
            self.deferred.append(body)
            return
        self.seq += 1
        if not self.put(f"events/{self.seq}", body) and self.pending is None:
            # A signal arrived between allocating a sequence and submitting it.
            self.seq -= 1
            self.deferred.append(body)

    def finish(self):
        failed = self.checkpoint_failed
        if self.pending is not None:
            route, future = self.pending
            try:
                future.result()
            except (ValueError, OSError, http.client.HTTPException):
                failed = True
                reason = "output_incomplete" if route.startswith("events/") else "checkpoint_failed"
                self.deferred.insert(0, {"stream": "system", "data": reason})
        # A failed diagnostic must not prevent final collection. Never reuse
        # a sequence whose acknowledgement may have been lost.
        for body in self.deferred:
            self.seq += 1
            try:
                self.job.put(f"events/{self.seq}", body)
            except (ValueError, OSError, http.client.HTTPException):
                failed = True
        return failed


def run_task(task, work, env, saves, uploads):
    try:
        child = subprocess.Popen(
            task["argv"],
            cwd=work,
            env=env,
            start_new_session=True,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
    except OSError:
        return "start_failed", 127

    interrupted = 0

    def stop():
        with suppress(ProcessLookupError):
            os.killpg(child.pid, signal.SIGKILL)

    def interrupt(number, frame):
        nonlocal interrupted
        uploads.stopping = True
        # Delivery may still be in progress after the command has exited.
        if child.poll() is None and not interrupted:
            interrupted = 124 if number == signal.SIGALRM else 128 + number
        stop()

    with child, selectors.DefaultSelector() as streams:
        handlers = {
            sig: signal.signal(sig, interrupt)
            for sig in (signal.SIGALRM, signal.SIGINT, signal.SIGTERM)
        }
        try:
            signal.alarm(task["timeout_seconds"])
            for name in ("stdout", "stderr"):
                decoder = codecs.getincrementaldecoder("utf-8")(errors="replace")
                streams.register(getattr(child, name), selectors.EVENT_READ, (name, decoder))

            def emit(key, block):
                name, decoder = key.data
                text = decoder.decode(block, final=not block)
                if text:
                    uploads.event(name, text)

            while streams.get_map() or child.poll() is None:
                if not uploads.stopping and child.poll() is None:
                    try:
                        saves.tick(uploads.put)
                    except (ValueError, OverflowError, OSError, http.client.HTTPException, subprocess.SubprocessError):
                        uploads.checkpoint_failed = True
                        uploads.stopping = True
                        stop()
                        uploads.event("system", "checkpoint_failed")
                if uploads.stopping:
                    child.wait()
                    # Freeze both pipes before any more network I/O. A detached
                    # writer could otherwise refill them during every upload.
                    pending = []
                    incomplete = False
                    for key in streams.get_map().values():
                        os.set_blocking(key.fd, False)
                        try:
                            data = os.read(key.fd, 256 * 1024)
                            pending.append((key, data))
                            if data and os.read(key.fd, 1):
                                incomplete = True
                        except BlockingIOError:
                            incomplete = True
                    for key, data in pending:
                        for offset in range(0, len(data), 32768):
                            emit(key, data[offset:offset + 32768])
                        emit(key, b"")
                    if incomplete:
                        uploads.event("system", "output_incomplete")
                    break
                for key, _ in streams.select(timeout=0.5):
                    if uploads.stopping:
                        break
                    block = os.read(key.fd, 32 * 1024)
                    emit(key, block)
                    if not block:
                        streams.unregister(key.fileobj)
            code = child.wait()
            if interrupted and code == -signal.SIGKILL:
                return ("timed_out" if interrupted == 124 else "interrupted"), interrupted
            if code < 0:
                return "signaled", 128 - code
            return "exited", code
        finally:
            signal.alarm(0)
            stop()
            for sig, previous in handlers.items():
                signal.signal(sig, previous)


def changes(work, env, sha):
    argv = ["git", "diff", "--binary", "--full-index", "--no-ext-diff", "--no-textconv", sha, "--"]
    with subprocess.Popen(
        argv,
        cwd=work,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    ) as diff:
        try:
            data = diff.stdout.read(MAX_RECOVERY + 1)
            if len(data) > MAX_RECOVERY:
                raise OverflowError()
            require(diff.wait() == 0)
            return data
        finally:
            diff.kill()


def selected_bytes(root, path, remaining):
    with regular_file(root, path) as file:
        info = os.fstat(file.fileno())
        if info.st_size > remaining:
            raise OverflowError()
        data = file.read(info.st_size + 1)
        require(
            len(data) == info.st_size
            and os.fstat(file.fileno()).st_ctime_ns == info.st_ctime_ns
        )
        return data


class Checkpoints:
    """Save tracked edits and declared outputs to the current job's private store."""

    def __init__(self, job, task, root, work, env):
        self.job = job
        self.task = task
        self.root = root
        self.work = work
        self.env = env
        self.sent = set()
        self.remaining = MAX_RECOVERY
        self.generation = 0
        self.next_save = 0

    def capture(self):
        require(os.path.samestat(os.fstat(self.root), os.stat(self.work, follow_symlinks=False)))
        patch = changes(self.work, self.env, self.task["sha"])
        files = [("changes.patch", "changes.patch", patch)]
        remaining = MAX_RECOVERY - len(patch)
        for index, path in enumerate(self.task["outputs"], 1):
            try:
                data = selected_bytes(self.root, path, remaining)
            except (ValueError, OSError):
                continue
            files.append((f"file-{index}", path, data))
            remaining -= len(data)
        return files

    def tick(self, put=None):
        if put is None:
            put = self.job.put
        if time.monotonic() < self.next_save:
            return
        self.generation += 1
        self.next_save = time.monotonic() + 60 if self.generation < 16 else float("inf")
        captured_at = int(time.time())
        files = self.capture()
        # A concurrent edit can skip this generation. A hard failure must stop the task.
        if files != self.capture():
            require(self.generation != 1)
            return
        manifest = {
            "version": 1,
            "request_id": self.job.request_id,
            "repo": self.task["repo"],
            "sha": self.task["sha"],
            "generation": self.generation,
            "captured_at": captured_at,
            "files": [],
        }
        for name, path, data in files:
            digest = hashlib.sha256(data).hexdigest()
            if digest not in self.sent:
                require(len(data) <= self.remaining)
                if put("outputs/blob-" + digest, data) is False:
                    return
                self.remaining -= len(data)
                self.sent.add(digest)
            manifest["files"].append(
                {"name": name, "path": path, "size": len(data), "sha256": digest}
            )
        body = encode(manifest)
        require(len(body) <= 16 * 1024)
        checksum = hashlib.sha256(body).hexdigest()
        put(f"outputs/save-{self.generation:02}-{checksum}", body)


def freeze(task, root, work, env):
    # Freeze all final bytes before any event or file upload. A detached
    # writer can keep modifying the checkout after the process group stops.
    selected = []
    incomplete = False
    try:
        require(os.path.samestat(os.fstat(root), os.stat(work, follow_symlinks=False)))
        patch = changes(work, env, task["sha"])
    except (ValueError, OverflowError, OSError):
        patch = None
    if patch is not None:
        remaining = MAX_RECOVERY - len(patch)
        for index, path in enumerate(task["outputs"], 1):
            try:
                data = selected_bytes(root, path, remaining)
            except (ValueError, OverflowError, OSError):
                incomplete = True
                continue
            selected.append((f"file-{index}", path, data))
            remaining -= len(data)
    return patch, selected, incomplete


def collect(job, task, result, frozen, uploads_failed):
    kind, code = result
    patch, selected, incomplete = frozen
    if incomplete or uploads_failed:
        code = code or 74
    files = []

    def upload(name, path, data):
        job.put("outputs/" + name, data)
        files.append(
            {
                "name": name,
                "path": path,
                "size": len(data),
                "sha256": hashlib.sha256(data).hexdigest(),
            }
        )

    if patch is None:
        job.complete(code or 74)
        return code or 74
    for item in selected:
        upload(*item)
    upload("changes.patch", "changes.patch", patch)
    receipt = {
        "version": 1,
        "request_id": job.request_id,
        "repo": task["repo"],
        "sha": task["sha"],
        "exit_code": code,
        "process": {"kind": kind, "code": result[1]},
        "files": files,
    }
    if uploads_failed:
        receipt["delivery_incomplete"] = True
    body = encode(receipt)
    require(len(body) <= 16 * 1024)
    job.put("outputs/receipt.json", body)
    job.complete(code)
    return code


def main():
    request_id = validate_context()
    job = Job(request_id)
    task = job.claim()
    temp = Path(os.environ["RUNNER_TEMP"])
    # The Worker allows the same run to reclaim after a lost response. Never run it twice here.
    (temp / ("gh-offload-" + request_id)).touch(exist_ok=False)
    with tempfile.TemporaryDirectory(dir=temp) as home, ExitStack() as opened:
        work = Path(home) / "work"
        env = {
            "PATH": os.environ["PATH"],
            "HOME": home,
            "LANG": "C.UTF-8",
            "CI": "true",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_TERMINAL_PROMPT": "0",
        }
        try:
            sha = os.environ["GITHUB_SHA"]
            overlays = validate_task(task, sha)
            checkout(work, env, sha)
            if "restore_patch" in task:
                restore(task, work, env, sha)
            root = os.open(work, DIRECTORY)
            opened.callback(os.close, root)
            for path, data in overlays.items():
                with regular_file(root, path, create=True) as file:
                    file.write(data)
        except (KeyError, ValueError, TypeError, OSError, subprocess.SubprocessError):
            job.complete(78)
            return 78
        saves = Checkpoints(job, task, root, work, env)
        saves.tick()
        with ThreadPoolExecutor(max_workers=1) as pool:
            uploads = TaskUploads(job, pool)
            result = run_task(task, work, env, saves, uploads)
            frozen = freeze(task, root, work, env)
        return collect(job, task, result, frozen, uploads.finish())


if __name__ == "__main__":
    try:
        result = main()
    except Exception:  # noqa: BLE001
        # Keep transport errors, paths, command arguments and tracebacks off the public runner.
        result = 1
    raise SystemExit(1 if result else 0)
