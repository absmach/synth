#!/usr/bin/env python3
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from run_qualification_matrix import (
    preserve_route_debug_artifacts,
    process_tree_rss_bytes,
    run_monitored_command,
    select_rows,
    judge,
)


class ResourceMetricTests(unittest.TestCase):
    def test_samples_current_process_tree_rss(self):
        self.assertGreater(process_tree_rss_bytes(os.getpid()), 0)

    def test_missing_process_has_no_rss_sample(self):
        self.assertIsNone(process_tree_rss_bytes(2**30))

    def test_command_records_runtime_and_peak_tree_rss(self):
        result = run_monitored_command(
            [sys.executable, "-c", "import time; print('ready', flush=True); time.sleep(.2)"],
            3,
            os.environ.copy(),
        )
        self.assertEqual(result["exit"], 0)
        self.assertEqual(result["stdout"], "ready\n")
        self.assertGreater(result["runtime_seconds"], 0)
        self.assertGreater(result["peak_rss_bytes"], 0)

    def test_peak_rss_includes_child_processes(self):
        child = "import time; data = bytearray(12 * 1024 * 1024); time.sleep(.3)"
        parent = (
            "import subprocess, sys; "
            f"subprocess.run([sys.executable, '-c', {child!r}], check=True)"
        )
        result = run_monitored_command([sys.executable, "-c", parent], 3, os.environ.copy())
        self.assertEqual(result["exit"], 0)
        self.assertGreater(result["peak_rss_bytes"], 20 * 1024 * 1024)

    @patch("run_qualification_matrix.process_tree_rss_bytes", return_value=None)
    def test_missing_host_rss_support_is_recorded_without_failing_the_row(self, _rss):
        result = run_monitored_command(
            [sys.executable, "-c", "pass"], 3, os.environ.copy()
        )
        self.assertEqual(result["exit"], 0)
        self.assertIsNone(result["peak_rss_bytes"])
        self.assertEqual(result["peak_rss_status"], "unavailable")
        record = {
            "source_status": "pass",
            "drc_status": "pass",
            "declared_sources": {"verified": True},
            "source_hash_matches": True,
            "exit": 0,
            "runtime_seconds": result["runtime_seconds"],
            "peak_rss_bytes": result["peak_rss_bytes"],
        }
        self.assertEqual(judge({"expect": "pass"}, record), "pass")

    def test_mismatched_source_hash_fails_even_when_release_stages_pass(self):
        record = {
            "source_status": "pass",
            "drc_status": "pass",
            "declared_sources": {"verified": None},
            "source_hash_matches": False,
            "exit": 0,
            "runtime_seconds": 1.0,
        }
        verdict = judge({"expect": "pass"}, record)
        self.assertTrue(verdict.startswith("fail:"))
        self.assertIn("source hash", verdict)

    def test_command_timeout_kills_the_process_group(self):
        child = "import time; time.sleep(5)"
        parent = (
            "import subprocess, sys; "
            f"subprocess.run([sys.executable, '-c', {child!r}], check=True)"
        )
        result = run_monitored_command(
            [sys.executable, "-c", parent],
            0.1,
            os.environ.copy(),
        )
        self.assertIsNone(result["exit"])
        self.assertIn("timed out", result["stderr"])
        self.assertLess(result["runtime_seconds"], 3)


class RowSelectionTests(unittest.TestCase):
    def setUp(self):
        self.boards = [
            {"id": "ordinary"},
            {"id": "dense", "skip_reason": "long route"},
            {"id": "memory", "skip_reason": "long route"},
        ]

    def test_release_matrix_keeps_declared_skips(self):
        runnable, skipped = select_rows(self.boards, None, [], False)
        self.assertEqual([row["id"] for row in runnable], ["ordinary"])
        self.assertEqual([row["id"] for row in skipped], ["dense", "memory"])

    def test_focused_run_executes_only_selected_skipped_rows(self):
        runnable, skipped = select_rows(self.boards, ["memory"], [], True)
        self.assertEqual([row["id"] for row in runnable], ["memory"])
        self.assertEqual(skipped, [])


class RouteDebugArtifactTests(unittest.TestCase):
    def test_preserves_route_session_log(self):
        with tempfile.TemporaryDirectory() as source_dir, tempfile.TemporaryDirectory() as out:
            source = Path(source_dir) / "session.log"
            source.write_text("router rejected the declared under-pad escape\n")
            stages = {
                "drc": {
                    "result": {"artifacts": {"session_log": str(source)}}
                }
            }
            copied = preserve_route_debug_artifacts(stages, Path(out), "carrier")
            self.assertEqual(copied["session_log"], "carrier.session_log.log")
            self.assertIn(
                "rejected the declared under-pad escape",
                (Path(out) / copied["session_log"]).read_text(),
            )


if __name__ == "__main__":
    unittest.main()
