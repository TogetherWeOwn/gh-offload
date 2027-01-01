"""Exercise the fixture's shell steps with separate temporary runner directories."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import yaml


WORKFLOW = Path(__file__).with_name("checkpoint.yml")
PAYLOAD = b"gh-offload P0 checkpoint\n"


class CheckpointFixtureTest(unittest.TestCase):
    def setUp(self):
        jobs = yaml.safe_load(WORKFLOW.read_text())["jobs"]
        self.save = {step["name"]: step for step in jobs["save"]["steps"]}
        self.restore = {step["name"]: step for step in jobs["restore"]["steps"]}

    def run_step(self, steps, name, runner, **env):
        return subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", steps[name]["run"]],
            env={
                **os.environ,
                "RUNNER_TEMP": str(runner),
                "GITHUB_OUTPUT": str(runner / "output"),
                "GITHUB_RUN_ID": "42",
                "GITHUB_RUN_ATTEMPT": "1",
                **env,
            },
            cwd=runner,
            capture_output=True,
            text=True,
            check=False,
        )

    def test_admission(self):
        with tempfile.TemporaryDirectory() as directory:
            runner = Path(directory)
            for marker, attempt, expected in [
                ("a" * 32, "1", 0),
                ("a" * 32, "2", 1),
                ("not a marker", "1", 1),
            ]:
                with self.subTest(marker=marker, attempt=attempt):
                    result = self.run_step(
                        self.save, "Validate fixture request", runner,
                        MARKER=marker, GITHUB_RUN_ATTEMPT=attempt,
                    )
                    self.assertEqual(result.returncode, expected, result.stderr)
            self.assertFalse((runner / "p0-checkpoint").exists())

    def test_restore_after_exit_17(self):
        with tempfile.TemporaryDirectory() as saved, tempfile.TemporaryDirectory() as fresh:
            save, restore = Path(saved), Path(fresh)
            result = self.run_step(self.save, "Run synthetic task", save)
            self.assertEqual(result.returncode, 17, result.stderr)
            self.assertEqual((save / "output").read_text(), "exit_code=17\n")
            self.assertIn("run_id=42 attempt=1 task_exit=17", result.stdout)

            result = self.run_step(
                self.restore, "Check restore destination is absent", restore,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            source = save / "p0-checkpoint"
            target = restore / "p0-checkpoint"
            self.assertEqual((source / "payload.txt").read_bytes(), PAYLOAD)
            self.assertEqual((source / "exit-code.txt").read_bytes(), b"17\n")

            verify = "Verify payload and task exit"
            self.assertNotEqual(self.run_step(self.restore, verify, restore).returncode, 0)

            shutil.copytree(source, target)
            result = self.run_step(self.restore, verify, restore)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("run_id=42 attempt=1 restored_task_exit=17", result.stdout)

            for filename in ("payload.txt", "exit-code.txt"):
                with self.subTest(filename=filename):
                    (target / filename).write_bytes(b"corrupt\n")
                    result = self.run_step(self.restore, verify, restore)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertNotIn("restored_task_exit=17", result.stdout)
                    shutil.copyfile(source / filename, target / filename)


if __name__ == "__main__":
    unittest.main()
