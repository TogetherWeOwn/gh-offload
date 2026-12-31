#!/usr/bin/env python3

import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def prove(binary, bwrap):
    with tempfile.TemporaryDirectory(prefix="agy-proof-", dir="/tmp") as directory:
        staged = Path(directory) / "agy"
        shutil.copyfile(binary, staged)
        staged.chmod(0o555)
        staged.parent.chmod(0o755)
        sandbox = [
            "/usr/bin/sudo", "-n", "/usr/bin/timeout", "--kill-after=2s", "15s",
            "/usr/bin/unshare", "--net", bwrap,
            "--unshare-all", "--share-net", "--new-session", "--die-with-parent",
            "--uid", "65534", "--gid", "65534", "--cap-drop", "ALL",
            "--clearenv", "--setenv", "HOME", "/home/probe",
            "--setenv", "LC_ALL", "C", "--setenv", "AGY_CLI_DISABLE_AUTO_UPDATE", "true",
            "--ro-bind", "/usr/lib", "/usr/lib", "--ro-bind", "/usr/lib64", "/usr/lib64",
            "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
            "--dev", "/dev", "--proc", "/proc",
            "--perms", "01777", "--tmpfs", "/home/probe",
            "--perms", "01777", "--tmpfs", "/tmp", "--chdir", "/tmp",
            "--ro-bind", str(staged), "/agy", "--", "/agy",
        ]
        checks = (
            (["--version"], 0, "stdout", rb"\A(?:agy )?1\.6\.7\s*\Z", "version_ready"),
            (
                ["login", "--status"],
                1, "stderr", rb"(?i)not (?:logged|signed) in|no active account", "signed_out",
            ),
            (
                ["--input-format", "stream-json", "--output-format", "stream-json"],
                1, "stderr", rb"(?i)authentication required", "headless_auth_required",
            ),
        )
        for args, exit_code, stream, marker, category in checks:
            result = subprocess.run(
                sandbox + args, stdin=subprocess.DEVNULL, capture_output=True, timeout=20,
            )
            if result.returncode == 124:
                raise subprocess.TimeoutExpired(args, 15)
            if result.returncode != exit_code or not re.search(marker, getattr(result, stream)):
                print("antigravity_" + category + "_check_failed")
                return 1
            print("antigravity_" + category)
    return 0


def main():
    if sys.platform != "linux" or len(sys.argv) not in (2, 3):
        print("antigravity_invalid_invocation")
        return 1
    bwrap = str(Path(sys.argv[2]).absolute()) if len(sys.argv) == 3 else "/usr/bin/bwrap"
    try:
        return prove(sys.argv[1], bwrap)
    except subprocess.TimeoutExpired:
        print("antigravity_probe_timeout")
    except OSError:
        print("antigravity_setup_failed")
    return 1


if __name__ == "__main__":
    sys.exit(main())
