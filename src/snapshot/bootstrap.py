import hashlib
import json
import os
import re
import signal
import stat
import subprocess
import sys
import tempfile
from contextlib import contextmanager, suppress

def require(ok):
    if not ok:
        raise ValueError()

def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()

@contextmanager
def directory(parts):
    fd = os.open(".", os.O_DIRECTORY)
    try:
        for part in parts:
            require(part not in ("", ".", ".."))
            child = os.open(part, os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            os.close(fd)
            fd = child
        yield fd
    finally:
        os.close(fd)

def verify(item):
    *parent, name = item["path"].split("/")
    with directory(parent) as fd:
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
        with os.fdopen(os.open(name, flags, dir_fd=fd), "rb") as f:
            info = os.fstat(f.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1)
            require(info.st_size == item["bytes"] <= 8388608)
            require(digest(f.read(info.st_size + 1)) == item["digest"])

def run(argv, cwd, timeout, output):
    cancelled = 0
    waiting = False

    def cancel(sig, frame):
        nonlocal cancelled
        cancelled = 128 + sig
        if waiting:
            raise SystemExit(cancelled)

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, cancel)
    with subprocess.Popen(argv, cwd=cwd, start_new_session=True,
                          stdout=output, stderr=subprocess.DEVNULL) as child:
        try:
            waiting = True
            if cancelled:
                raise SystemExit(cancelled)
            require(child.wait(timeout) == 0)
        finally:
            waiting = False
            with suppress(ProcessLookupError):
                os.killpg(child.pid, signal.SIGKILL)
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, signal.SIG_DFL)
    if cancelled:
        raise SystemExit(cancelled)

def check(argv):
    with tempfile.TemporaryFile() as output:
        run(argv, ".", 30, output)
        output.seek(0)
        return output.read(4097)

stage = "recipe"
try:
    expected, raw, *task = sys.argv[1:]
    require(task and task[0] and not task[0].startswith("-"))
    require(digest(raw.encode()) == expected)
    recipe = json.loads(raw)
    require(sys.platform == "linux" and os.uname().machine == "x86_64")
    require(recipe["version"] == 1 and recipe["runtime"] == "native" and recipe["platform"] == "linux/amd64")
    require(recipe["image"] is None and recipe["agent"] is None and recipe["services"] == [])
    stage = "input verification"
    for item in recipe["files"] + recipe["cache_inputs"]:
        verify(item)
    stage = "setup"
    for step in recipe["setup"]:
        parts = [] if step["cwd"] == "." else step["cwd"].split("/")
        with directory(parts) as fd:
            run(step["argv"], f"/proc/self/fd/{fd}", step["timeout_seconds"], subprocess.DEVNULL)
    stage = "tool version"
    for tool in recipe["tools"]:
        line = check([tool["name"], "--version"]).splitlines()[0]
        require(len(line) <= 4096)
        version = next(word for word in line.split() if re.match(rb"v?[0-9]", word))
        require(version == tool["version"].encode())
    stage = "check"
    for item in recipe["checks"]:
        require(check(item["argv"]).startswith(item["expect_prefix"].encode()))
    stage = "task launch"
    # Match the signal defaults of a direct subprocess launch.
    for name in ("SIGPIPE", "SIGXFZ", "SIGXFSZ"):
        if hasattr(signal, name):
            signal.signal(getattr(signal, name), signal.SIG_DFL)
    os.execvp(task[0], task)
except Exception:
    sys.exit("Snapshot failed during " + stage)
