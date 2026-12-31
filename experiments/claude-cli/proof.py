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
        except (OSError, subprocess.TimeoutExpired):
            return False

    if result.returncode != 1:
        return False
    if invalid_option:
        expected = f"error: unknown option '{INVALID_OPTION}'".encode("ascii")
        return not result.stdout and expected in result.stderr.splitlines()

    try:
        status = json.loads(result.stdout)
    except (ValueError, RecursionError):
        return False
    return (
        isinstance(status, dict)
        and status.get("loggedIn") is False
        and status.get("authMethod") == "none"
        and status.get("configDirectory") == str(home / ".claude")
    )


def main(scratch):
    successes = []
    for label, command in (
        ("direct", [scratch / "claude"]),
        ("harness-switch", [scratch / "harness-switch", "claude"]),
    ):
        signed_out = check_auth(scratch, command)
        print(f"{label} " + ("signed-out" if signed_out else "signed-out-check-failed"))
        invalid_option = check_auth(scratch, command, invalid_option=True)
        print(
            f"{label} "
            + ("invalid-option-rejected" if invalid_option else "invalid-option-check-failed")
        )
        successes.extend((signed_out, invalid_option))
    return 0 if all(successes) else 1


if __name__ == "__main__":
    sys.exit(main(Path(sys.argv[1]).resolve()))
