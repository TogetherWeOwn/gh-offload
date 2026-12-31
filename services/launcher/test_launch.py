"""Offline launcher checks. Only the HTTPS transport is replaced."""

import base64
import hashlib
import http.client
import json
import os
import runpy
import select
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

LAUNCHER = Path(__file__).resolve().with_name("launch.py")
ID = "09af" * 8
PREFIX = f"/v1/jobs/{ID}/"
REPO = "example/project"
MARKER = "SYNTHETIC_PRIVATE_DETAIL"


def encoded(data):
    return base64.b64encode(data).decode()


def entry(name, path, data):
    return {
        "name": name,
        "path": path,
        "size": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
    }


class OfflineConnection:
    def __init__(self, host, port=None, timeout=None):
        self.host = host
        assert timeout and timeout > 0

    def request(self, method, path, body=None, headers=None):
        with open("../calls", "a") as calls:
            calls.write(json.dumps([self.host, method, path, headers, encoded(body or b"")]) + "\n")
        if self.host == "oidc.invalid":
            self.status, self.response = 200, {"value": "synthetic-job-token"}
            return
        assert self.host == "storage.invalid" and path.startswith(PREFIX)
        route = path.removeprefix(PREFIX)
        if route.startswith("events/") and responses.get("event_delay"):
            time.sleep(responses["event_delay"])
        if route == "events/2" and responses.get("slow_failure"):
            assert json.loads(body)["data"] == "checkpoint_failed"
            Path(responses["slow_failure"]).touch()
            time.sleep(4)
        if route == responses.get("inflight"):
            time.sleep(4)
        if route == responses.get("after_alarm"):
            assert select.select([alarm_read], [], [], 3)[0]
            assert os.read(alarm_read, 1) == bytes([signal.SIGALRM])
            time.sleep(0.001)
        if route == responses.get("slow_ack"):
            # Confirm the direct process already exited before delaying the upload.
            result = os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOWAIT)
            assert result.si_status == responses.get("ack_exit", 17)
            time.sleep(1.2)
        if route == responses.get("delay_on"):
            before = time.monotonic
            time.monotonic = lambda: before() + 180
        if responses.get(route):
            self.status, self.response = responses[route].pop(0)
            if self.status == 0:
                raise ConnectionResetError(MARKER)
        elif route == "claim":
            self.status, self.response = 200, {"input": task}
        elif route == "complete":
            self.status, self.response = 200, {"state": json.loads(body)["state"]}
        else:
            self.status, self.response = 200, {"stored": True}

    def getresponse(self):
        return self

    def read(self, size):
        return json.dumps(self.response).encode()[:size]

    def close(self):
        pass


class LauncherTest(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        self.repo = self.root / "source"
        self.repo.mkdir()
        (self.repo / "tracked").write_bytes(b"base\n")
        (self.repo / "link").symlink_to("tracked")
        (self.repo / "dirlink").symlink_to(".")
        self.git("init", "--quiet", "--template=")
        self.git("add", ".")
        self.git(
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "Synthetic work base",
        )
        self.sha = self.git("rev-parse", "HEAD").decode().strip()
        (self.repo / "untracked").write_text("outside")
        self.env = {
            "PATH": os.defpath,
            "GITHUB_WORKSPACE": str(self.repo),
            "RUNNER_TEMP": str(self.root),
            "GITHUB_EVENT_NAME": "workflow_dispatch",
            "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_SERVER_URL": "https://github.com",
            "RUNNER_ENVIRONMENT": "github-hosted",
            "RUNNER_OS": "Linux",
            "GITHUB_REF": "refs/heads/main",
            "GITHUB_WORKFLOW_REF": REPO
            + "/.github/workflows/gh-offload-private.yml@refs/heads/main",
            "GITHUB_REPOSITORY": REPO,
            "GITHUB_SHA": self.sha,
            "GITHUB_WORKFLOW_SHA": self.sha,
            "GH_OFFLOAD_REQUEST_ID": ID,
            "GH_OFFLOAD_STORAGE_URL": "https://storage.invalid/",
            "ACTIONS_ID_TOKEN_REQUEST_URL": "https://oidc.invalid/id?api-version=1",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN": "synthetic-request-token",
            "GITHUB_TOKEN": MARKER,
            "GITHUB_STEP_SUMMARY": str(self.root / "summary"),
            "GITHUB_OUTPUT": str(self.root / "output"),
        }
        self.task = {
            "version": 1,
            "repo": REPO,
            "sha": self.sha,
            "argv": ["true"],
            "files": [],
            "outputs": [],
            "timeout_seconds": 900,
        }

    def git(self, *args, data=None):
        return subprocess.check_output(
            ["git", *args],
            cwd=self.repo,
            input=data,
            env={"PATH": os.defpath, "GIT_CONFIG_NOSYSTEM": "1"},
        )

    def launch(self, *, responses=None, success=False, repeat=False):
        if not repeat:
            self.env["RUNNER_TEMP"] = tempfile.mkdtemp(dir=self.root)
        calls = self.root / "calls"
        calls.write_text("")
        child = subprocess.run(
            [sys.executable, "-I", "-B", __file__, "--offline-fixture"],
            cwd=self.repo,
            env=self.env,
            input=json.dumps([self.task, responses or {}]).encode(),
            capture_output=True,
            timeout=10,
            check=False,
        )
        self.assertEqual((child.stdout, child.stderr), (b"", b""))
        self.assertEqual(child.returncode, 0 if success else 1)
        self.assertFalse((self.root / "summary").exists())
        self.assertFalse((self.root / "output").exists())
        self.calls = []
        self.outputs = {}
        self.events = []
        self.completed = None
        self.oidc = 0
        for line in calls.read_text().splitlines():
            host, method, path, headers, encoded_body = json.loads(line)
            body = base64.b64decode(encoded_body)
            if host == "oidc.invalid":
                self.oidc += 1
                self.assertEqual(method, "GET")
                self.assertEqual(
                    parse_qs(urlsplit(path).query),
                    {"api-version": ["1"], "audience": ["gh-offload-storage"]},
                )
                self.assertEqual(headers["Authorization"], "Bearer synthetic-request-token")
                continue
            self.assertEqual(host, "storage.invalid")
            self.assertNotIn(MARKER, path)
            self.assertEqual(headers["Authorization"], "Bearer synthetic-job-token")
            self.assertTrue(path.startswith(PREFIX))
            route = path.removeprefix(PREFIX)
            self.calls.append(route)
            self.assertEqual(method, "POST" if route in ("claim", "complete") else "PUT")
            if route == "claim":
                self.assertEqual(body, b"")
            elif route.startswith("events/"):
                self.assertEqual(route, f"events/{len(self.events) + 1}")
                self.assertLessEqual(len(body), 256 * 1024)
                self.events.append(json.loads(body))
            elif route.startswith("outputs/"):
                self.assertEqual(headers["Content-Type"], "application/octet-stream")
                if route == "outputs/receipt.json":
                    self.assertLessEqual(len(body), 16 * 1024)
                self.outputs[route.removeprefix("outputs/")] = body
            elif route == "complete":
                self.completed = json.loads(body)
            else:
                self.fail("unexpected Worker request")

    def test_private_input_literal_argv_streams_and_receipt(self):
        data = (MARKER + "\n").encode()
        literal = "$(echo wrong); * " + MARKER
        self.task.update(
            files=[{"path": "nested/in", "data": encoded(data)}],
            argv=[
                "python3",
                "-c",
                """
import os, pathlib, sys
assert not any(k.startswith(('GITHUB_', 'GH_', 'ACTIONS_', 'RUNNER_')) for k in os.environ)
assert not pathlib.Path('untracked').exists()
assert sys.stdin.read() == ''
pathlib.Path('report').write_bytes(pathlib.Path('nested/in').read_bytes() + b'\\0')
print(sys.argv[1])
print('::error::' + sys.argv[1], file=sys.stderr)
""",
                literal,
            ],
            outputs=["report"],
        )
        self.launch(success=True, responses={"claim": [[409, {"error": "binding_conflict"}]]})
        self.assertEqual(self.oidc, 1)
        self.assertEqual(self.calls[:2], ["claim", "claim"])
        self.assertCountEqual(
            self.events,
            [
                {"stream": "stdout", "data": literal + "\n"},
                {"stream": "stderr", "data": "::error::" + literal + "\n"},
            ],
        )
        self.assertEqual(self.calls[-2:], ["outputs/receipt.json", "complete"])
        self.assertEqual(self.completed, {"state": "succeeded", "exit_code": 0})
        self.assertEqual(self.outputs["file-1"], data + b"\0")
        self.assertEqual(self.outputs["changes.patch"], b"")
        self.assertEqual(
            json.loads(self.outputs["receipt.json"]),
            {
                "version": 1,
                "request_id": ID,
                "repo": REPO,
                "sha": self.sha,
                "exit_code": 0,
                "process": {"kind": "exited", "code": 0},
                "files": [
                    entry("file-1", "report", data + b"\0"),
                    entry("changes.patch", "changes.patch", b""),
                ],
            },
        )
        self.assertFalse((self.repo / "nested").exists())

    def test_exit_127_and_signal_are_distinct_from_start_failure(self):
        for command, kind, expected in [("exit 127", "exited", 127), ("kill -TERM $$", "signaled", 143)]:
            with self.subTest(kind=kind):
                self.task["argv"] = ["sh", "-c", command]
                self.launch()
                receipt = json.loads(self.outputs["receipt.json"])
                self.assertEqual(receipt["process"], {"kind": kind, "code": expected})

    def test_failed_task_preserves_binary_patch_and_remaining_outputs(self):
        self.task.update(
            files=[{"path": "tracked", "data": encoded(b"overlay\0")}],
            argv=[
                "python3",
                "-c",
                """
import pathlib, subprocess
tracked = pathlib.Path('tracked')
assert tracked.read_bytes() == b'overlay\\0'
subprocess.check_call(['git', 'add', 'tracked'])
with tracked.open('ab') as f:
    f.write(b'edit')
raise SystemExit(9)
""",
            ],
            outputs=["missing", "tracked"],
        )
        self.launch()
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 9})
        patch = self.outputs["changes.patch"]
        self.assertEqual((self.repo / "tracked").read_bytes(), b"base\n")
        self.git("apply", "--binary", "-", data=patch)
        self.assertEqual((self.repo / "tracked").read_bytes(), b"overlay\0edit")
        self.assertEqual(self.outputs["file-2"], b"overlay\0edit")
        self.assertNotIn("file-1", self.outputs)
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["exit_code"], 9)
        self.assertEqual(
            receipt["files"],
            [
                entry("file-2", "tracked", b"overlay\0edit"),
                entry("changes.patch", "changes.patch", patch),
            ],
        )

    def test_late_event_ack_does_not_replace_exit_or_drop_remaining_output(self):
        self.task.update(
            timeout_seconds=1,
            argv=["sh", "-c", "printf first; printf second >&2; exit 17"],
        )
        self.launch(responses={"slow_ack": "events/1"})
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 17})
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["process"], {"kind": "exited", "code": 17})
        self.assertCountEqual(
            self.events,
            [{"stream": "stdout", "data": "first"}, {"stream": "stderr", "data": "second"}],
        )

    def test_lost_last_event_marks_delivery_incomplete_after_successful_exit(self):
        self.task.update(timeout_seconds=1, argv=["sh", "-c", "echo only"])
        self.launch(responses={"event_delay": 1.4, "events/1": [[503, {}]]})
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 74})
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["process"], {"kind": "exited", "code": 0})
        self.assertTrue(receipt["delivery_incomplete"])
        self.assertEqual(self.events[-1], {"stream": "system", "data": "output_incomplete"})

    def test_response_arriving_in_the_same_wait_as_timeout(self):
        for action, process, delivery in [("exit 0", 0, 74), ("exec sleep 8", 124, 124)]:
            with self.subTest(action=action):
                self.task.update(timeout_seconds=1, argv=["sh", "-c", "echo ready; " + action])
                self.launch(responses={"after_alarm": "events/1", "events/1": [[503, {}]]})
                self.assertEqual(self.completed, {"state": "failed", "exit_code": delivery})
                receipt = json.loads(self.outputs["receipt.json"])
                self.assertEqual(receipt["process"]["code"], process)
                self.assertTrue(receipt["delivery_incomplete"])
                self.assertIn({"stream": "system", "data": "output_incomplete"}, self.events)

    def test_late_checkpoint_failure_is_reported_without_replacing_exit(self):
        self.task.update(
            timeout_seconds=1, outputs=["tracked"],
            argv=["sh", "-c", "printf state > tracked; echo ready; sleep 0.3; exit 17"],
        )
        key = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        self.launch(responses={"delay_on": "events/1", "slow_ack": key, key: [[503, {}]]})
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 17})
        self.assertEqual(self.outputs["file-1"], b"state")
        self.assertEqual(self.events[-1], {"stream": "system", "data": "checkpoint_failed"})
        self.assertTrue(json.loads(self.outputs["receipt.json"])["delivery_incomplete"])

    def test_checkpoint_error_after_successful_command_before_alarm(self):
        self.task.update(
            timeout_seconds=6, outputs=["tracked"],
            argv=["sh", "-c", "printf state > tracked; echo ready; sleep 0.3; exit 0"],
        )
        key = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        self.launch(responses={
            "delay_on": "events/1", "slow_ack": key, "ack_exit": 0, key: [[503, {}]],
        })
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 74})
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["process"], {"kind": "exited", "code": 0})
        self.assertTrue(receipt["delivery_incomplete"])
        self.assertIn({"stream": "system", "data": "checkpoint_failed"}, self.events)

    def test_timeout_keeps_checkpoint_while_large_child_closes_pipes(self):
        for close in (False, True):
            with self.subTest(close=close):
                self.task.update(
                    timeout_seconds=1,
                    argv=["python3", "-c", f"""
import os, pathlib, signal
data = bytearray(128 * 1024 * 1024)
pathlib.Path("tracked").write_text("before timeout")
if {close}:
    os.close(1)
    os.close(2)
signal.pause()
"""],
                )
                self.launch()
                receipt = json.loads(self.outputs["receipt.json"])
                self.assertEqual(receipt["process"], {"kind": "timed_out", "code": 124})
                self.assertIn(b"before timeout", self.outputs["changes.patch"])

    def test_detached_writer_cannot_hold_an_exited_child_open(self):
        self.task.update(
            timeout_seconds=1,
            argv=["python3", "-c", """
import subprocess
subprocess.Popen(["sleep", "5"], start_new_session=True)
raise SystemExit(17)
"""],
        )
        self.launch()
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["process"], {"kind": "exited", "code": 17})
        self.assertEqual(self.events, [{"stream": "system", "data": "output_incomplete"}])

    def test_delayed_uploads_cannot_extend_drain_for_active_detached_writer(self):
        writer = """
import os, time
for _ in range(300):
    try:
        os.write(1, b"x")
    except BrokenPipeError:
        break
    time.sleep(0.02)
else:
    os.write(1, b"late")
"""
        self.task.update(
            timeout_seconds=1,
            argv=["python3", "-c", f"""
import subprocess
subprocess.Popen(["python3", "-c", {writer!r}], start_new_session=True)
raise SystemExit(17)
"""],
        )
        self.launch(responses={"event_delay": 0.125})
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 17})
        self.assertEqual(self.events[-1], {"stream": "system", "data": "output_incomplete"})
        self.assertNotIn("late", "".join(event["data"] for event in self.events))
        self.assertIn("receipt.json", self.outputs)

    def test_handle_termination_and_timeout_before_checkpointing(self):
        for signal_number, code in ((15, 143), (2, 130), (0, 124)):
            with self.subTest(signal=signal_number):
                self.task.update(
                    timeout_seconds=1,
                    argv=[
                        "python3",
                        "-c",
                        f"""
import os, pathlib, signal
pathlib.Path("tracked").write_text("interrupted\\n")
os.kill(os.getppid(), {signal_number})
signal.pause()
""",
                    ],
                )
                self.launch()
                self.assertEqual(self.completed, {"state": "failed", "exit_code": code})
                self.assertIn(b"+interrupted", self.outputs["changes.patch"])
                receipt = json.loads(self.outputs["receipt.json"])
                self.assertEqual(receipt["exit_code"], code)
                self.assertEqual(receipt["process"]["kind"], "interrupted" if signal_number else "timed_out")

    def test_oversized_and_split_utf8_events(self):
        self.task["argv"] = [
            "python3",
            "-c",
            """
import os
os.write(1, b'\\0' * 300000)
os.write(1, b'\\xe2')
os.write(1, b'\\x82\\xac\\xff')
os.write(2, b'x' * 100000)
""",
        ]
        self.launch(success=True)
        self.assertEqual(
            "".join(e["data"] for e in self.events if e["stream"] == "stdout"),
            "\0" * 300000 + "€\ufffd",
        )
        self.assertEqual(
            "".join(e["data"] for e in self.events if e["stream"] == "stderr"), "x" * 100000
        )

    def test_debug_reruns_and_invalid_context_do_not_get_tokens(self):
        original = self.env.copy()
        for name, value in [
            ("GITHUB_RUN_ATTEMPT", "2"),
            ("GITHUB_EVENT_NAME", "push"),
            ("RUNNER_DEBUG", "1"),
            ("ACTIONS_STEP_DEBUG", "true"),
            ("ACTIONS_RUNNER_DEBUG", "true"),
            ("RUNNER_ENVIRONMENT", "self-hosted"),
            ("RUNNER_OS", "Windows"),
            ("GITHUB_WORKFLOW_SHA", "0" * 40),
            ("GITHUB_WORKFLOW_REF", "bad"),
            ("GH_OFFLOAD_REQUEST_ID", ID.upper()),
            ("GH_OFFLOAD_REQUEST_ID", "../" + MARKER),
            ("GH_OFFLOAD_STORAGE_URL", "http://storage.invalid"),
            ("GH_OFFLOAD_STORAGE_URL", "https://user@storage.invalid"),
            ("ACTIONS_ID_TOKEN_REQUEST_URL", "http://oidc.invalid"),
        ]:
            with self.subTest(name=name):
                self.env = {**original, name: value}
                self.launch()
                self.assertEqual((self.oidc, self.calls), (0, []))

    def test_claim_rejected_or_expired(self):
        for status, error in [
            (403, "forbidden"),
            (409, "not_running"),
            (410, "expired"),
            (503, "service_unavailable"),
            (302, MARKER),
        ]:
            with self.subTest(status=status):
                self.launch(responses={"claim": [[status, {"error": error}]]})
                self.assertEqual(self.calls, ["claim"])
                self.assertIsNone(self.completed)

    def test_slow_command_refreshes_oidc_without_reclaiming(self):
        self.task["argv"] = ["echo", MARKER]
        self.launch(success=True, responses={"delay_on": "events/1"})
        self.assertEqual(self.oidc, 2)
        self.assertEqual(self.calls.count("claim"), 1)
        self.assertEqual(self.completed, {"state": "succeeded", "exit_code": 0})

    def test_checkpoints_reuse_unchanged_files_and_publish_the_manifest_last(self):
        self.task.update(
            argv=["python3", "-c", """
from pathlib import Path
import time
Path("tracked").write_text("milestone")
print("updated", flush=True)
time.sleep(0.5)
"""],
            outputs=["tracked", "nested/in"],
            files=[{"path": "nested/in", "data": encoded(b"input")}],
        )
        self.launch(success=True, responses={"delay_on": "events/1"})
        names = [name for name in self.outputs if name.startswith("save-")]
        self.assertEqual(len(names), 2)
        for generation, name in enumerate(names, 1):
            raw = self.outputs[name]
            self.assertEqual(name, f"save-{generation:02}-" + hashlib.sha256(raw).hexdigest())
            manifest = json.loads(raw)
            self.assertEqual(manifest["generation"], generation)
            self.assertEqual(manifest["request_id"], ID)
            self.assertEqual(manifest["repo"], REPO)
            self.assertEqual(manifest["sha"], self.sha)
            for item in manifest["files"]:
                key = "blob-" + item["sha256"]
                self.assertEqual(self.calls.count("outputs/" + key), 1)
                self.assertLess(self.calls.index("outputs/" + key), self.calls.index("outputs/" + name))
                data = self.outputs[key]
                self.assertEqual(hashlib.sha256(data).hexdigest(), item["sha256"])
                if item["name"] == "file-1":
                    self.assertEqual(data, b"base\n" if generation == 1 else b"milestone")

    def test_restore_binary_patch_on_clean_checkout_before_task(self):
        self.task["argv"] = ["python3", "-c", "open('tracked', 'wb').write(bytes([0, 255]))"]
        self.launch(success=True)
        patch = self.outputs["changes.patch"]
        self.task.update(restore_patch=encoded(patch),
                         argv=["python3", "-c", "assert open('tracked','rb').read()==bytes([0,255])"])
        self.launch(success=True)
        self.assertEqual(self.outputs["changes.patch"], patch)
        self.assertEqual((self.repo / "tracked").read_bytes(), b"base\n")
        for value in (encoded(b"invalid"), "=", 1):
            self.task["restore_patch"] = value
            self.launch()
            self.assertEqual(self.completed["exit_code"], 78)
            self.assertEqual(self.calls, ["claim", "complete"])

    def test_lost_periodic_upload_preserves_baseline_and_final_collection(self):
        self.task.update(
            argv=["sh", "-c", "printf state > tracked; echo ready; exec sleep 6"],
            outputs=["tracked"],
        )
        key = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        self.launch(responses={"delay_on": "events/1", key: [[503, {}]]})
        self.assertEqual(self.events[-1], {"stream": "system", "data": "checkpoint_failed"})
        self.assertEqual(self.completed["exit_code"], 137)
        self.assertEqual(self.outputs["file-1"], b"state")
        self.assertIn(b"+state", self.outputs["changes.patch"])
        self.assertEqual([key[:7] for key in self.outputs if key.startswith("save-")], ["save-01"])

    def test_excessive_diff_or_selected_output_stops_work_at_the_save(self):
        for tracked in [False, True]:
            with self.subTest(tracked=tracked):
                marker = self.root / "continued"
                self.task.update(
                    argv=["python3", "-c", f"""
from pathlib import Path
import sys, time
if {tracked}:
    Path('tracked').write_bytes(b'x' * (64 * 1024 * 1024 + 1))
else:
    Path('tracked').write_text('edit')
    with open('large', 'wb') as file:
        file.truncate(64 * 1024 * 1024)
print('ready', flush=True)
time.sleep(4)
Path(sys.argv[1]).touch()
""", str(marker)],
                    outputs=[] if tracked else ["large"],
                )
                self.launch(responses={"delay_on": "events/1"})
                self.assertFalse(marker.exists())
                self.assertEqual(self.completed["exit_code"], 137)
                self.assertEqual(self.events[-1]["data"], "checkpoint_failed")
                self.assertFalse(any(key.startswith("save-02-") for key in self.outputs))

    def test_failed_save_and_event_still_drain_and_collect(self):
        self.task.update(
            argv=["python3", "-c", """
from pathlib import Path
import subprocess, time
subprocess.Popen(["sh", "-c", "sleep 4; echo late"], start_new_session=True)
Path("tracked").write_text("state")
print("updated", flush=True)
time.sleep(6)
"""],
            outputs=["tracked"],
        )
        key = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        self.launch(responses={"delay_on": "events/1", key: [[503, {}]], "events/2": [[503, {}]]})
        self.assertEqual(self.completed["exit_code"], 137)
        self.assertEqual(self.events[-1]["data"], "output_incomplete")
        self.assertNotIn("late", "".join(event["data"] for event in self.events))
        self.assertEqual(self.outputs["file-1"], b"state")
        self.assertIn("receipt.json", self.outputs)

    def test_slow_save_failure_report_cannot_change_final_files_or_streams(self):
        stopped = self.root / "stopped"
        writer = """
import sys, time
from pathlib import Path
for _ in range(500):
    if Path(sys.argv[1]).exists():
        time.sleep(3)
        Path("tracked").write_text("post-stop")
        print("late", flush=True)
        break
    time.sleep(0.01)
"""
        self.task.update(
            timeout_seconds=12,
            argv=["python3", "-c", """
import subprocess, sys, time
from pathlib import Path
Path("tracked").write_text("state")
subprocess.Popen(["python3", "-c", *sys.argv[1:]], start_new_session=True)
print("updated", flush=True)
time.sleep(10)
""", writer, str(stopped)],
            outputs=["tracked"],
        )
        key = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        self.launch(responses={
            "delay_on": "events/1", key: [[503, {}]], "events/2": [[503, {}]],
            "slow_failure": str(stopped),
        })
        self.assertTrue(stopped.exists())
        self.assertEqual(self.completed["exit_code"], 137)
        self.assertEqual(self.outputs["file-1"], b"state")
        self.assertIn(b"+state", self.outputs["changes.patch"])
        self.assertNotIn(b"post-stop", self.outputs["changes.patch"])
        self.assertEqual([event["data"] for event in self.events],
                         ["updated\n", "checkpoint_failed", "output_incomplete"])

    def test_timeout_freezes_results_during_an_inflight_write(self):
        writer = """
import os, sys, time
from pathlib import Path
for _ in range(600):
    if os.getppid() != int(sys.argv[1]):
        time.sleep(2.4)
        Path("tracked").write_text("post-stop")
        print("late", flush=True)
        break
    time.sleep(0.01)
"""
        self.task.update(
            timeout_seconds=1,
            argv=["python3", "-c", """
import os, subprocess, sys, time
from pathlib import Path
Path("tracked").write_text("state")
subprocess.Popen(["python3", "-c", sys.argv[1], str(os.getpid())], start_new_session=True)
print("ready", flush=True)
time.sleep(8)
""", writer],
            outputs=["tracked"],
        )
        blob = "outputs/blob-" + hashlib.sha256(b"state").hexdigest()
        for route, status in [(blob, 503), (blob, 200), ("events/1", 200)]:
            with self.subTest(route=route, status=status):
                self.launch(responses={
                    "delay_on": "events/1", "inflight": route, route: [[status, {"stored": True}]],
                })
                self.assertIn(route, self.calls)
                self.assertEqual(self.completed["exit_code"], 124)
                self.assertEqual(self.outputs["file-1"], b"state")
                self.assertIn(b"+state", self.outputs["changes.patch"])
                self.assertNotIn(b"post-stop", self.outputs["changes.patch"])
                self.assertNotIn("late", [event["data"].strip() for event in self.events])
                self.assertEqual(self.events[-1]["data"], "output_incomplete")

    def test_baseline_failure_prevents_execution(self):
        marker = self.root / "started"
        self.task["argv"] = ["touch", str(marker)]
        key = "outputs/blob-" + hashlib.sha256(b"").hexdigest()
        self.launch(responses={key: [[503, {}]]})
        self.assertFalse(marker.exists())
        self.assertIsNone(self.completed)
        self.assertFalse(any(name.startswith("save-") for name in self.outputs))

    def test_owner_binding_timeout_never_executes(self):
        self.launch(
            responses={"delay_on": "claim", "claim": [[409, {"error": "binding_conflict"}]]}
        )
        self.assertEqual(self.calls, ["claim"])
        self.assertIsNone(self.completed)

    def test_patch_counts_towards_output_budget(self):
        self.task.update(
            argv=[
                "python3",
                "-c",
                """
open('tracked', 'w').write('a private edit')
open('large', 'wb').truncate(64 * 1024 * 1024)
""",
            ],
            outputs=["large"],
        )
        self.launch()
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 74})
        self.assertEqual({k for k in self.outputs if not k.startswith(("blob-", "save-"))}, {"changes.patch", "receipt.json"})
        self.assertIn(b"+a private edit", self.outputs["changes.patch"])

    def test_exact_checkout_and_task_must_agree(self):
        self.env["GITHUB_SHA"] = self.env["GITHUB_WORKFLOW_SHA"] = self.task["sha"] = "0" * 40
        self.launch()
        self.assertEqual(self.calls, ["claim", "complete"])
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 78})

    def test_missing_executable_keeps_checkpoint_private(self):
        self.task.update(argv=[MARKER], files=[{"path": "tracked", "data": encoded(b"changed")}])
        self.launch()
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 127})
        self.assertIn(b"+changed", self.outputs["changes.patch"])
        receipt = json.loads(self.outputs["receipt.json"])
        self.assertEqual(receipt["exit_code"], 127)
        self.assertEqual(receipt["process"], {"kind": "start_failed", "code": 127})

    def test_reclaim_does_not_repeat_the_command(self):
        counted = self.root / "counted"
        self.task["argv"] = [
            "python3",
            "-c",
            "import sys; open(sys.argv[1],'a').write('x')",
            str(counted),
        ]
        self.launch(responses={"outputs/receipt.json": [[0, {}]]})
        self.assertIsNone(self.completed)
        self.launch(repeat=True)
        self.assertEqual(self.calls, ["claim"])
        self.assertEqual(counted.read_text(), "x")

    def test_storage_error_stops_running_child_and_aborts_completion(self):
        pid = self.root / "pid"
        self.task["argv"] = [
            "python3",
            "-c",
            """
import os, signal, sys, pathlib
pathlib.Path(sys.argv[1]).write_text(str(os.getpid()))
print(sys.argv[2], flush=True)
signal.pause()
""",
            str(pid),
            MARKER,
        ]
        for status in (0, 410, 503, 200):
            with self.subTest(status=status):
                self.launch(responses={"events/1": [[status, {"error": MARKER}]]})
                self.assertEqual(self.calls[0], "claim")
                self.assertTrue(self.calls[1].startswith("outputs/blob-"))
                self.assertTrue(self.calls[2].startswith("outputs/save-01-"))
                self.assertEqual(self.calls[3:], ["events/1"])
                self.assertIsNone(self.completed)
                with self.assertRaises(ProcessLookupError):
                    os.kill(int(pid.read_text()), 0)

    def test_interrupted_upload_never_reports_success(self):
        self.task["outputs"] = ["tracked"]
        for path in ["outputs/file-1", "outputs/changes.patch", "outputs/receipt.json"]:
            with self.subTest(path=path):
                self.launch(responses={path: [[0, {}]]})
                self.assertEqual(self.calls[-1], path)
                self.assertIsNone(self.completed)

    def test_bad_input_never_starts(self):
        original = self.task.copy()
        bad = [
            {"version": True},
            {"extra": 0},
            {"repo": "other/repo"},
            {"sha": "a" * 40},
            {"timeout_seconds": True},
            {"timeout_seconds": 901},
            {"timeout_seconds": 0},
            {"argv": []},
            {"argv": [""]},
            {"argv": ["true", 1]},
            {"argv": ["true", "\0"]},
            {"files": [{"path": "tracked", "data": "AA"}]},
            {"files": [{"path": "tracked", "data": "AB=="}]},
            {"files": [{"path": "tracked", "data": "AA==", "extra": 1}]},
            {"files": [{"path": "tracked", "data": ""}] * 2},
            {"files": [{"path": str(i), "data": ""} for i in range(9)]},
            {"outputs": ["changes.patch"]},
            {"outputs": ["receipt.json"]},
            {"outputs": ["REceipt.json/detail"]},
            {"outputs": ["Changes.Patch/other"]},
            {"outputs": ["hidden/.config"]},
            {"outputs": ["a" * 241]},
            {"outputs": ["public/credentials.json"]},
            {"outputs": ["a", "A"]},
            {"outputs": ["con.txt"]},
            {"outputs": ["a."]},
            {"outputs": ["A/B", "a"]},
            {"outputs": ["a", "a"]},
            {"outputs": ["a", "a/b"]},
            {"outputs": [str(i) for i in range(9)]},
        ]
        for path in (
            "../escape",
            "/absolute",
            "a//b",
            "a/./b",
            "a/../b",
            "bad\\path",
            ".git/config",
            "a/.Git/config",
            ".GitHub/Workflows/x.yml",
            ".env",
            "Receipt.JSON",
            "changes.Patch/subdir",
            "a" * 241,
            "link",
            "dirlink/tracked",
        ):
            bad.append({"files": [{"path": path, "data": encoded(MARKER.encode())}]})
        for overrides in bad:
            with self.subTest(overrides=overrides):
                self.task = {**original, **overrides}
                self.launch()
                self.assertEqual(self.calls, ["claim", "complete"])
                self.assertEqual(self.completed, {"state": "failed", "exit_code": 78})
        self.assertEqual((self.repo / "tracked").read_bytes(), b"base\n")

    def test_missing_linked_special_and_oversized_outputs_fail_safely(self):
        self.task.update(
            argv=[
                "python3",
                "-c",
                """
import os
os.link('tracked', 'hardlink')
os.mkfifo('pipe')
open('big','wb').truncate(64 * 1024 * 1024 + 1)
""",
            ],
            outputs=["link", "dirlink/tracked", "hardlink", "pipe", "missing", "big"],
        )
        self.launch()
        self.assertEqual(self.completed, {"state": "failed", "exit_code": 74})
        self.assertEqual({k for k in self.outputs if not k.startswith(("blob-", "save-"))}, {"changes.patch", "receipt.json"})


if __name__ == "__main__":
    if sys.argv[1:] == ["--offline-fixture"]:
        task, responses = json.load(sys.stdin)
        if responses.get("after_alarm"):
            alarm_read, alarm_write = os.pipe()
            os.set_blocking(alarm_write, False)
            signal.set_wakeup_fd(alarm_write)
        http.client.HTTPSConnection = OfflineConnection
        runpy.run_path(str(LAUNCHER), run_name="__main__")
    else:
        unittest.main()
