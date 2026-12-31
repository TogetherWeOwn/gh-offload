"""Compare a release snapshot save with a direct read of the same TOML fixture."""

import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

FIXTURE_BYTES = 100 * 1024
TRIALS = 7


def manifest():
    content = b"version = 1\nruntime = 'native'\nplatform = 'linux/amd64'\n"
    checks = 0
    while True:
        check = (
            f"\n[[checks]]\nargv = ['synthetic-tool-{checks:04}', '--version']\n"
            f"expect_prefix = 'synthetic-tool 1.90.0 {'x' * 144}'\n"
        ).encode()
        if len(content) + len(check) >= FIXTURE_BYTES:
            break
        content += check
        checks += 1
    return content.ljust(FIXTURE_BYTES, b"#"), checks


def timed(command, env, cwd):
    start = time.perf_counter_ns()
    run = subprocess.run(command, env=env, cwd=cwd, capture_output=True, check=True)
    return run.stdout, (time.perf_counter_ns() - start) / 1e6


def verify(binary, env, cwd, saved, checks):
    revision = saved["snapshot_digest"]
    assert saved["snapshot"]["operation"] == "create"
    assert len(saved["snapshot"]["recipe"]["checks"]) == checks
    stored = Path(env["GH_OFFLOAD_DATA_DIR"]) / "snapshots-v1" / "revisions"
    assert "sha256:" + hashlib.sha256((stored / revision[7:]).read_bytes()).hexdigest() == revision
    shown = subprocess.run(
        [binary, "snapshot", "show", revision, "--json"],
        env=env,
        cwd=cwd,
        capture_output=True,
        check=True,
    )
    assert json.loads(shown.stdout)["snapshot_digest"] == revision


def main():
    binary = Path(sys.argv[1]).resolve(strict=True)
    content, checks = manifest()
    with tempfile.TemporaryDirectory() as temp:
        cwd = Path(temp)
        fixture = cwd / "recipe.toml"
        fixture.write_bytes(content)
        deltas = []
        expected = None
        for trial in range(TRIALS):
            env = {
                "PATH": os.defpath,
                "GH_OFFLOAD_DATA_DIR": str(cwd / f"user-{trial}"),
                "GH_OFFLOAD_GITHUB_TOKEN": "synthetic invalid token",
            }
            baseline = ["cat", fixture]
            save = [binary, "snapshot", "create", "timing", "--from", fixture, "--json"]
            if trial % 2:
                candidate, save_ms = timed(save, env, cwd)
                read, read_ms = timed(baseline, env, cwd)
            else:
                read, read_ms = timed(baseline, env, cwd)
                candidate, save_ms = timed(save, env, cwd)
            assert read == content
            saved = json.loads(candidate)
            verify(binary, env, cwd, saved, checks)
            revision = saved["snapshot_digest"]
            if expected is None:
                expected = revision
            assert revision == expected
            deltas.append(save_ms - read_ms)
            print(f"{trial + 1},{len(read)},{checks},{revision},{read_ms:.3f},{save_ms:.3f},verified")

        median = statistics.median(deltas)
        print(f"Added wall time median {median:.3f} ms, range {min(deltas):.3f} to {max(deltas):.3f} ms over {TRIALS} pairs.")
        if median > 200:
            sys.exit("Snapshot save exceeded the proposed 200 ms review budget.")


if __name__ == "__main__":
    print("trial,bytes,checks,digest,read_ms,save_ms,revision")
    main()
