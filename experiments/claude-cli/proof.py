#!/usr/bin/env python3
import json
import subprocess
import sys
import tempfile
from pathlib import Path

INVALID_OPTION = "--gh-offload-proof-invalid-option"


def check_auth(scratch, command, invalid_option=False):
    with tempfile.TemporaryDirectory(dir=scratch) as temporary:
        root = Path(temporary)
        home = root / "home"
        work = root / "work"
        home.mkdir()
        work.mkdir()
        args = [*command, "auth", "status", "--json"]
        if invalid_option:
            args.append(INVALID_OPTION)
        try:
            result = subprocess.run(
                args,
                cwd=work,
                env={
                    "HOME": str(home),
                    "PATH": f"{scratch}:/usr/bin:/bin",
                    "TMPDIR": str(root),
                    "DISABLE_AUTOUPDATER": "1",
                    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                    "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB": "1",
                },
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=15,
            )
        except OSError:
            return "launch-failed"
        except subprocess.TimeoutExpired:
            return "timed-out"

    if result.returncode != 1:
        return "unexpected-exit"
    if invalid_option:
        expected = f"error: unknown option '{INVALID_OPTION}'".encode("ascii")
        if not result.stdout and expected in result.stderr.splitlines():
            return "invalid-option-rejected"
        return "unexpected-diagnostic"

    try:
        status = json.loads(result.stdout)
    except (ValueError, RecursionError):
        return "invalid-auth-json"
    if not isinstance(status, dict) or status.get("loggedIn") is not False:
        return "unexpected-login-state"
    if status.get("authMethod") != "none":
        return "unexpected-auth-method"
    if status.get("configDirectory") != str(home / ".claude"):
        return "unexpected-config-directory"
    return "signed-out"


def main(scratch):
    successes = []
    for label, command in (
        ("direct", [scratch / "claude"]),
        ("harness-switch", [scratch / "harness-switch", "claude"]),
    ):
        auth = check_auth(scratch, command)
        invalid = check_auth(scratch, command, invalid_option=True)
        print(f"{label} auth {auth}")
        print(f"{label} invalid-option {invalid}")
        successes.extend((auth == "signed-out", invalid == "invalid-option-rejected"))
    return 0 if all(successes) else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
