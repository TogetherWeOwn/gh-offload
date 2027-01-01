#!/usr/bin/env python3
import json
import subprocess
import sys
import tempfile
from pathlib import Path

INVALID_OPTION = "--gh-offload-proof-invalid-option"
OUTPUT_LIMIT = 16 * 1024


def auth_error(diagnostic):
    if not diagnostic:
        return "missing-auth-output"
    diagnostic = diagnostic.lower()
    if b"managed settings" in diagnostic:
        # Only publish fixed categories, never CLI text or paths.
        categories = (
            (b"timeout", "timeout"), (b"timed out", "timeout"),
            (b"invalid", "invalid"), (b"parse", "parse"),
            (b"read", "read"), (b"load", "load"),
            (b"required", "required"), (b"missing", "missing"),
            (b"denied", "denied"), (b"disabled", "disabled"),
            (b"policy", "policy"), (b"login", "login"),
            (b"allowed", "allowed"), (b"organization", "organization"),
            (b"proxy", "proxy"), (b"network", "network"),
            (b"platform", "platform"), (b"sandbox", "sandbox"),
            (b"permission", "permission"), (b"root", "root"),
            (b"configuration", "configuration"), (b"directory", "directory"),
            (b"environment", "environment"), (b"oauth", "oauth"),
        )
        return "managed-settings-error" + "".join(
            "-" + label for word, label in categories if word in diagnostic
        )
    for parts, status in (
        ((b"permission denied", b"eacces", b"operation not permitted", b"eperm"), "permissions-error"),
        ((b"no such file", b"enoent", b"not a directory"), "filesystem-error"),
        ((b"network", b"enotfound", b"eai_again", b"connection refused"), "network-error"),
        ((b"force login",), "forced-login-error"),
        ((b"gateway",), "gateway-error"),
        ((b"not logged in", b"not signed in"), "signed-out-diagnostic-without-json"),
    ):
        if any(part in diagnostic for part in parts):
            return status
    return "auth-error-without-json"


def check_auth(scratch, command, invalid_option=False):
    with tempfile.TemporaryDirectory(dir=scratch) as temporary:
        root = Path(temporary)
        home = root / "home"
        config = home / ".claude"
        work = root / "work"
        config.mkdir(parents=True)
        work.mkdir()
        args = [*command, "auth", "status", "--json"]
        if invalid_option:
            args.append(INVALID_OPTION)
        # A regular file lets the CLI finish its write before exiting.
        with tempfile.TemporaryFile(dir=root) as stdout, tempfile.TemporaryFile(dir=root) as stderr:
            try:
                result = subprocess.run(
                    args,
                    cwd=work,
                    env={
                        "HOME": str(home),
                        "CLAUDE_CONFIG_DIR": str(config),
                        "PATH": f"{scratch}:/usr/bin:/bin",
                        "TMPDIR": str(root),
                        "DISABLE_AUTOUPDATER": "1",
                        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
                        "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB": "1",
                    },
                    stdin=subprocess.DEVNULL,
                    stdout=stdout,
                    stderr=stderr,
                    timeout=15,
                )
            except OSError:
                return "launch-failed"
            except subprocess.TimeoutExpired:
                return "timed-out"
            stdout.seek(0)
            stderr.seek(0)
            output = stdout.read(OUTPUT_LIMIT + 1)
            diagnostic = stderr.read(OUTPUT_LIMIT + 1)

    if result.returncode != 1:
        return "unexpected-exit"
    if max(len(output), len(diagnostic)) > OUTPUT_LIMIT:
        return "oversized-output"
    if invalid_option:
        expected = f"error: unknown option '{INVALID_OPTION}'".encode("ascii")
        if not output and expected in diagnostic.splitlines():
            return "invalid-option-rejected"
        return "unexpected-diagnostic"

    if not output:
        return auth_error(diagnostic)
    try:
        status = json.loads(output)
    except (ValueError, RecursionError):
        return "invalid-auth-json"
    if not isinstance(status, dict) or status.get("loggedIn") is not False:
        return "unexpected-login-state"
    if status.get("authMethod") != "none":
        return "unexpected-auth-method"
    if status.get("configDirectory") != str(config):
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
