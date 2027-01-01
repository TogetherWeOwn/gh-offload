#!/usr/bin/env python3
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

PROOF = Path(__file__).with_name("proof.py")
MARKER = "::warning::synthetic-private-output"

FIXTURE = r"""
import json
import os
import sys
from pathlib import Path

args = sys.argv[1:]
if Path(sys.argv[0]).name == "harness-switch":
    if args.pop(0) != "claude":
        sys.exit(9)
if args[:3] != ["auth", "status", "--json"]:
    sys.exit(9)
if "PROOF_PARENT_MARKER" in os.environ or list(Path.cwd().iterdir()):
    sys.exit(9)
config = Path(os.environ["CLAUDE_CONFIG_DIR"])
if set(Path.home().iterdir()) != {config} or list(config.iterdir()):
    sys.exit(9)
if os.environ.get("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB") != "1":
    sys.exit(9)

print(MARKER, file=sys.stderr)
if args[3:]:
    print("error: unknown option '--gh-offload-proof-invalid-option'", file=sys.stderr)
    if MODE == "invalid-option-chatter":
        print(MARKER)
    sys.exit(1)

if MODE == "bad-json":
    print(MARKER)
    sys.exit(1)
if MODE == "empty-output":
    sys.exit(1)
if MODE == "permissions-error":
    print("error: EACCES: " + MARKER, file=sys.stderr)
    sys.exit(1)
if MODE == "managed":
    print("Could not read managed settings: " + MARKER, file=sys.stderr)
    sys.exit(1)
if MODE == "oversized":
    print(MARKER * 1024)
    sys.exit(1)

print(json.dumps({
    "loggedIn": MODE == "unexpected-login",
    "authMethod": "none",
    "configDirectory": str(config),
    "privateField": MARKER,
}))
sys.exit(0 if MODE == "wrong-exit" else 1)
"""


class ProofTest(unittest.TestCase):
    def run_reporter(self, mode, signed_out, invalid_option, returncode):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            if mode != "missing-programs":
                for name in ("claude", "harness-switch"):
                    fixture = root / name
                    fixture.write_text(
                        f"#!/usr/bin/python3\nMODE = {mode!r}\nMARKER = {MARKER!r}\n" + FIXTURE
                    )
                    fixture.chmod(0o700)
            result = subprocess.run(
                [sys.executable, "-I", "-B", PROOF, root],
                env=dict(os.environ, PROOF_PARENT_MARKER=MARKER),
                capture_output=True,
                text=True,
                timeout=10,
            )
        self.assertEqual(result.returncode, returncode)
        self.assertEqual(
            result.stdout.splitlines(),
            [
                f"direct auth {signed_out}",
                f"direct invalid-option {invalid_option}",
                f"harness-switch auth {signed_out}",
                f"harness-switch invalid-option {invalid_option}",
            ],
        )
        self.assertEqual(result.stderr, "")

    def test_signed_out_drops_unknown_json_fields_and_stderr(self):
        self.run_reporter("success", "signed-out", "invalid-option-rejected", 0)

    def test_signed_out_requires_valid_json_and_expected_exit(self):
        for mode, status in (
            ("bad-json", "invalid-auth-json"),
            ("empty-output", "auth-error-without-json"),
            ("permissions-error", "permissions-error"),
            ("managed", "managed-settings-error-read"),
            ("oversized", "oversized-output"),
            ("wrong-exit", "unexpected-exit"),
            ("unexpected-login", "unexpected-login-state"),
        ):
            with self.subTest(mode=mode):
                self.run_reporter(mode, status, "invalid-option-rejected", 1)

    def test_invalid_option_requires_empty_stdout(self):
        self.run_reporter("invalid-option-chatter", "signed-out", "unexpected-diagnostic", 1)

    def test_missing_program_reports_failure_without_its_path(self):
        self.run_reporter("missing-programs", "launch-failed", "launch-failed", 1)


if __name__ == "__main__":
    unittest.main()
