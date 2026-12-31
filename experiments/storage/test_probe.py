import contextlib
import io
import json
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import patch

from probe import MemoryClient, offline_report


class ProbeTest(unittest.TestCase):
    def test_default_command_runs_with_network_and_subprocesses_denied(self):
        script = str(Path(__file__).with_name("probe.py"))
        output = io.StringIO()
        with (
            patch.object(sys, "argv", [script]),
            patch("socket.socket", side_effect=AssertionError("network access")),
            patch("socket.getaddrinfo", side_effect=AssertionError("DNS access")),
            patch("subprocess.Popen", side_effect=AssertionError("subprocess launch")),
            contextlib.redirect_stdout(output),
            self.assertRaises(SystemExit) as exit_result,
        ):
            runpy.run_path(script, run_name="__main__")
        self.assertEqual(exit_result.exception.code, 0)
        report = json.loads(output.getvalue())
        self.assertTrue(report["passed"])
        self.assertEqual(report["mode"], "offline")
        self.assertIsNone(report["billing"]["provider_observations"])
        self.assertIsNone(report["billing"]["estimated_cost"])
        rows = report["observations"]
        self.assertEqual(sum(row["attempts"] for row in rows), 13)
        self.assertEqual(sum(row["operation"] == "PUT" for row in rows), 5)
        self.assertEqual(sum(row["offered_body_bytes"] for row in rows), 8_388_647)
        self.assertEqual(sum(row["received_object_bytes"] for row in rows), 12_582_960)
        self.assertEqual([row["status"] for row in rows].count(412), 1)
        self.assertEqual([row["status"] for row in rows].count(404), 1)
        for phase in ("first_restore", "repeat_restore"):
            restored = [row for row in rows if row["phase"] == phase]
            self.assertEqual(len(restored), 3)
            self.assertTrue(all(row["bytes_match"] is True for row in restored))

    def test_negative_observations_cannot_pass(self):
        def disconnected(body):
            raise TimeoutError("synthetic transport error")

        cases = (
            (disconnected, "unobserved", None),
            (lambda body: (403, None), "unexpected_status", 0),
            (lambda body: (404, None), "unexpected_status", 0),
            (lambda body: (200, None), "missing_body", None),
            (lambda body: (200, body[:-1]), "byte_mismatch", 4_194_303),
            (lambda body: (200, bytes([body[0] ^ 1]) + body[1:]), "byte_mismatch", 4_194_304),
        )
        for fault, result, received_bytes in cases:
            with self.subTest(result=result, received_bytes=received_bytes):
                class FaultyClient(MemoryClient):
                    def get(self, key):
                        status, body = super().get(key)
                        if key == "complete/payload":
                            return fault(body)
                        return status, body

                objects = {}
                report = offline_report(lambda: FaultyClient(objects))
                self.assertFalse(report["passed"])
                self.assertIsNone(report["billing"]["estimated_cost"])
                restores = [
                    row for row in report["observations"]
                    if row["key"] == "complete/payload" and row["operation"] == "GET"
                ]
                self.assertEqual(len(restores), 2)
                for row in restores:
                    self.assertEqual(row["result"], result)
                    self.assertEqual(row["received_object_bytes"], received_bytes)

    def test_unconfirmed_save_never_publishes_a_completion_marker(self):
        for failed_key in ("complete/edit", "complete/payload"):
            for lost_reply in (False, True):
                with self.subTest(key=failed_key, lost_reply=lost_reply):
                    writes = []

                    class FaultyClient(MemoryClient):
                        def put_if_absent(self, key, body):
                            writes.append(key)
                            if key != failed_key:
                                return super().put_if_absent(key, body)
                            if lost_reply:
                                super().put_if_absent(key, body)
                                raise TimeoutError("synthetic lost reply")
                            return 503, None

                    objects = {}
                    report = offline_report(lambda: FaultyClient(objects))
                    self.assertFalse(report["passed"])
                    self.assertEqual(failed_key in objects, lost_reply)
                    self.assertEqual(writes[-1], failed_key)
                    self.assertEqual(writes.count(failed_key), 1)
                    self.assertNotIn("complete/marker", writes)
                    self.assertNotIn("complete/marker", objects)
                    last = report["observations"][-1]
                    self.assertEqual(last["key"], failed_key)
                    self.assertEqual(last["result"], "unobserved" if lost_reply else "unexpected_status")

    def test_failed_marker_write_and_denied_partial_read_remain_visible(self):
        class FaultyClient(MemoryClient):
            def put_if_absent(self, key, body):
                if key == "complete/marker":
                    return 503, None
                return super().put_if_absent(key, body)

            def get(self, key):
                if key == "partial/marker":
                    return 403, None
                return super().get(key)

        objects = {}
        report = offline_report(lambda: FaultyClient(objects))
        self.assertFalse(report["passed"])
        mismatches = [
            (row["phase"], row["status"], row["result"])
            for row in report["observations"] if row["result"] != "as_expected"
        ]
        self.assertEqual(mismatches, [
            ("save", 503, "unexpected_status"),
            ("inspect_partial", 403, "unexpected_status"),
            ("first_restore", 404, "unexpected_status"),
            ("repeat_restore", 404, "unexpected_status"),
        ])


if __name__ == "__main__":
    unittest.main()
