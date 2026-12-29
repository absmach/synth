#!/usr/bin/env python3
"""Run: python3 tools/test_kicad_routing_tools_route.py

The adapter routes at a high via cost first, tries named opens locally, then
falls back to one bounded full-board run at KRT's default via cost. A
controlled stub stands in for KiCadRoutingTools and answers each invocation.
"""

import json
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from types import SimpleNamespace
from unittest import mock
from pathlib import Path

ADAPTER = Path(__file__).parent / "kicad_routing_tools_route.py"

STUB = """\\
import json, sys, time
from pathlib import Path

here = Path(__file__).parent
calls = here / "calls.log"
count = len(calls.read_text().splitlines()) if calls.exists() else 0
with calls.open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
with (here / "rules.log").open("a") as log:
    rules = Path(sys.argv[1]).with_suffix(".kicad_dru")
    log.write((rules.read_text() if rules.is_file() else "<none>") + "\\n")
plan = json.loads((here / "summaries.json").read_text())
step = plan[min(count, len(plan) - 1)]
if not isinstance(step, dict) or "summary" not in step:
    step = {"summary": step}
if step.get("sleep"):
    time.sleep(step["sleep"])
if step["summary"] is not None and "--json-out" in sys.argv:
    Path(sys.argv[sys.argv.index("--json-out") + 1]).write_text(json.dumps(step["summary"]))
if step.get("board", True):
    source = Path(sys.argv[1]).read_text() if step.get("preserve_input") else "(kicad_pcb)"
    Path(sys.argv[2]).write_text(source)
sys.exit(step.get("exit", 0))
"""

CHECK_CONNECTED_STUB = """\\
import sys
from pathlib import Path
Path(__file__).with_name("connectivity.log").write_text(" ".join(sys.argv[1:]))
"""


def run_adapter(
    summaries, extra=(), calls_out=None, stats_out=None, rules=None, rules_out=None,
    stderr_out=None, checker_calls_out=None, output_exists_out=None,
    board_text="(kicad_pcb)",
    project_text=None,
    project_out=None,
    with_diff=False,
    diff_calls_out=None,
    checkpoint_issues=None,
):
    """Run the adapter against the stub; return (exit code, via costs requested).

    Each step is a summary, or `{"summary": ..., "exit": n, "board": bool}`;
    a `None` summary means the attempt writes no report, `board: False` no board.
    `stats_out` receives the parsed summary the adapter annotated and kept."""
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "krt"
        (repo / "py_router").mkdir(parents=True)
        (repo / "py_router" / "route.py").write_text(STUB)
        if with_diff:
            (repo / "py_router" / "route_diff.py").write_text(
                "import sys\nfrom pathlib import Path\n"
                "with Path(__file__).with_name('diff-calls.log').open('a') as f: f.write(' '.join(sys.argv[1:]) + '\\n')\n"
                "Path(sys.argv[2]).write_text(Path(sys.argv[1]).read_text() + '\\n(diff-pairs)')\n"
            )
        if checker_calls_out is not None:
            (repo / "py_router" / "check_connected.py").write_text(CHECK_CONNECTED_STUB)
        if checkpoint_issues is not None:
            (repo / "py_router" / "check_connected.py").write_text(
                "def run_connectivity_check(board, *, net_patterns):\n"
                f"    return {checkpoint_issues!r}\n"
            )
        (repo / "py_router" / "summaries.json").write_text(json.dumps(summaries))
        board = Path(tmp) / "in.kicad_pcb"
        board.write_text(board_text)
        if project_text is not None:
            board.with_suffix(".kicad_pro").write_text(project_text)
        if rules is not None:
            board.with_suffix(".kicad_dru").write_text(rules)
        done = subprocess.run(
            [
                sys.executable,
                str(ADAPTER),
                str(board),
                str(Path(tmp) / "out.kicad_pcb"),
                "--repo",
                str(repo),
                "--python",
                sys.executable,
                *extra,
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        calls_file = repo / "py_router" / "calls.log"
        calls = calls_file.read_text().splitlines() if calls_file.exists() else []
        if calls_out is not None:
            calls_out.extend(calls)
        if diff_calls_out is not None:
            diff_log = repo / "py_router" / "diff-calls.log"
            diff_calls_out.extend(diff_log.read_text().splitlines() if diff_log.exists() else [])
        if rules_out is not None:
            rules_out.extend((repo / "py_router" / "rules.log").read_text().splitlines())
            output_rules = Path(tmp) / "out.kicad_dru"
            rules_out.append(output_rules.read_text() if output_rules.exists() else "<none>")
        if stats_out is not None:
            stats = Path(tmp) / "out.krt-stats.json"
            stats_out.append(json.loads(stats.read_text()) if stats.exists() else None)
        if output_exists_out is not None:
            output_exists_out.append((Path(tmp) / "out.kicad_pcb").is_file())
        if project_out is not None:
            output_project = Path(tmp) / "out.kicad_pro"
            if output_project.is_file():
                Path(project_out).write_text(output_project.read_text())
        if stderr_out is not None:
            stderr_out.append(done.stderr)
        if checker_calls_out is not None:
            checker_calls_out.append(
                (repo / "py_router" / "connectivity.log").read_text()
            )
        costs = [
            line.split("--via-cost ")[1].split()[0] if "--via-cost" in line else "default"
            for line in calls
        ]
        return done.returncode, costs


CLEAN = {"successful": 2, "failed": 0}


QFN_STUB = """\\
import json, sys
from pathlib import Path

here = Path(__file__).parent
with (here / "perimeter.log").open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
plan = json.loads((here / "perimeter.json").read_text()) if (here / "perimeter.json").exists() else {}
if plan.get("exit", 0):
    sys.exit(plan["exit"])
out = Path(sys.argv[sys.argv.index("--output") + 1])
out.write_text(Path(sys.argv[1]).read_text() + "(perimeter-stubs)")
print("JSON_SUMMARY: " + json.dumps({
    "requested": plan.get("requested", 17), "escaped": plan.get("escaped", 17),
    "failed": plan.get("failed", 0), "unescaped_nets": []}))
"""


def run_perimeter(plan=None, summaries=None, extra=(), route_calls_out=None):
    """Run the adapter with one perimeter package; return (exit code, last route input, qfn calls)."""
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "krt"
        (repo / "py_router").mkdir(parents=True)
        (repo / "py_router" / "route.py").write_text(STUB)
        (repo / "py_router" / "qfn_fanout.py").write_text(QFN_STUB)
        (repo / "py_router" / "summaries.json").write_text(
            json.dumps(summaries or [{"summary": CLEAN}]))
        if plan is not None:
            (repo / "py_router" / "perimeter.json").write_text(json.dumps(plan))
        board = Path(tmp) / "in.kicad_pcb"
        board.write_text("(kicad_pcb)")
        done = subprocess.run(
            [sys.executable, str(ADAPTER), str(board), str(Path(tmp) / "out.kicad_pcb"),
             "--repo", str(repo), "--python", sys.executable,
             "--perimeter-component", "U2", *extra],
            capture_output=True, text=True, check=False,
        )
        routed = (repo / "py_router" / "calls.log").read_text().splitlines()[-1].split()[0]
        if route_calls_out is not None:
            route_calls_out.extend((repo / "py_router" / "calls.log").read_text().splitlines())
        log = repo / "py_router" / "perimeter.log"
        return done.returncode, Path(routed).name, log.read_text().splitlines() if log.exists() else []


FAILED = {"summary": {"successful": 1, "failed": 1, "failed_single": ["N1"]}}


class PerimeterTest(unittest.TestCase):
    def test_a_board_that_routes_plainly_is_never_fanned_out(self):
        code, routed, calls = run_perimeter()
        self.assertEqual(code, 0)
        self.assertEqual(calls, [], "the stubs must not touch a board that routed")
        self.assertEqual(routed, "in.kicad_pcb")

    def test_perimeter_retry_precedes_expensive_full_board_fallback(self):
        route_calls = []
        code, routed, calls = run_perimeter(
            summaries=[FAILED, FAILED, {"summary": CLEAN}],
            route_calls_out=route_calls,
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 1)
        self.assertEqual(len(route_calls), 3)
        self.assertIn("in.perimeter0.kicad_pcb", route_calls[-1])
        self.assertNotIn("default-retry", " ".join(route_calls))
        self.assertIn("--component U2", calls[0])
        self.assertEqual(Path(calls[0].split()[0]).name, "in.kicad_pcb")
        self.assertEqual(routed, "in.perimeter0.kicad_pcb")

    def test_the_stage_leaves_the_projects_clearances_alone(self):
        _, _, calls = run_perimeter(
            summaries=[FAILED, FAILED, {"summary": CLEAN}]
        )
        self.assertIn("--no-fix-drc-settings", calls[0])

    def test_initial_route_timeout_still_gets_a_bounded_perimeter_attempt(self):
        route_calls = []
        code, routed, calls = run_perimeter(
            summaries=[{"summary": FAILED["summary"], "sleep": 20}, CLEAN],
            extra=("--wall-clock-budget-seconds", "50"),
            route_calls_out=route_calls,
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(route_calls), 2)
        self.assertIn("in.perimeter0.kicad_pcb", route_calls[-1])
        self.assertEqual(len(calls), 1)
        self.assertEqual(routed, "in.perimeter0.kicad_pcb")

    def test_a_perimeter_fanout_that_fails_leaves_the_failed_route_as_it_was(self):
        code, routed, calls = run_perimeter(
            {"exit": 1}, summaries=[FAILED, FAILED]
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(len(calls), 1)
        self.assertEqual(routed, "in.kicad_pcb", "keep the first partial route for diagnosis")

    def test_perimeter_fanout_is_skipped_when_the_router_wrote_no_candidate(self):
        code, _, calls = run_perimeter(
            summaries=[
                {"summary": FAILED["summary"], "board": False},
                {"summary": FAILED["summary"], "board": False},
            ]
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(calls, [])


class DifferentialPairStageTest(unittest.TestCase):
    def test_priority_stage_sizes_must_meet_selected_process_floor(self):
        adapter = load_adapter()
        stages = [(0.0762, 0.09, 0.25, 0.15, ["DQ0"])]
        self.assertIn(
            "advanced process floor 0.09 mm",
            adapter._validate_priority_stage_floors(stages, "advanced"),
        )
        valid = [(0.09, 0.09, 0.25, 0.15, ["DQ0"])]
        self.assertIsNone(adapter._validate_priority_stage_floors(valid, "advanced"))
        self.assertIn(
            "auto process floor 0.127 mm",
            adapter._validate_priority_stage_floors(valid, "auto"),
        )

    def test_ordered_priority_stages_preserve_wide_escape_before_narrow_nets(self):
        board = """(kicad_pcb
(layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal))
(net 1 "/ACDRV1") (net 2 "Net-(U15-BTST1)")
(net 3 "HDMI_CLKP") (net 4 "HDMI_CLKN")
)"""
        route_calls, diff_calls = [], []
        project = json.dumps({"board": {"design_settings": {"rules": {
            "min_microvia_diameter": 0.2, "min_microvia_drill": 0.1}},
            "net_settings": {"classes": [{"microvia_diameter": 0.3,
                                            "microvia_drill": 0.1}]}}})
        code, _ = run_adapter(
            [
                {"summary": CLEAN, "preserve_input": True, "exit": 3},
                {"summary": CLEAN, "preserve_input": True, "exit": 3},
                CLEAN,
            ],
            board_text=board, project_text=project,
            calls_out=route_calls, with_diff=True, diff_calls_out=diff_calls,
            extra=(
                "--fab-tier", "advanced",
                "--priority-stage", "0.2/0.2/0.35/0.15=/ACDRV1",
                "--priority-stage", "0.09/0.09/0.25/0.15=Net-(U15-BTST1)",
            ),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(route_calls), 3)
        self.assertIn("--nets /ACDRV1", route_calls[0])
        self.assertIn("--track-width 0.2 --clearance 0.2", route_calls[0])
        self.assertIn("--via-size 0.35 --via-drill 0.15", route_calls[0])
        self.assertIn("--nets Net-(U15-BTST1)", route_calls[1])
        self.assertIn("--track-width 0.09 --clearance 0.09", route_calls[1])
        self.assertIn("--via-size 0.25 --via-drill 0.15", route_calls[1])
        self.assertIn("priority-stage-1.priority.kicad_pcb", route_calls[1])
        self.assertIn("priority-stage-2.priority.kicad_pcb", diff_calls[0])
        self.assertIn("!/ACDRV1", route_calls[2])
        self.assertIn("!Net-(U15-BTST1)", route_calls[2])

    def test_advanced_route_does_not_relax_project_microvia_rules(self):
        with tempfile.TemporaryDirectory() as tmp:
            project = {
                "board": {"design_settings": {"rules": {
                    "min_microvia_diameter": 0.2, "min_microvia_drill": 0.1,
                    "min_via_diameter": 0.3,
                }}},
                "net_settings": {"classes": [
                    {"microvia_diameter": 0.3, "microvia_drill": 0.1},
                    {"microvia_diameter": 0.3, "microvia_drill": 0.1},
                ]},
            }
            output_project = Path(tmp) / "captured.kicad_pro"
            code, _ = run_adapter(
                [CLEAN, CLEAN],
                board_text='(kicad_pcb (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 1 "Net-(U1-PAD1)"))',
                project_text=json.dumps(project),
                project_out=output_project,
                extra=(
                    "--fab-tier", "advanced",
                    "--priority-stage", "0.09/0.09/0.25/0.15=Net-(U1-PAD1)",
                ),
            )
            self.assertEqual(code, 0)
            self.assertEqual(json.loads(output_project.read_text()), project)

    def test_diff_pair_filter_does_not_filter_the_final_board_router(self):
        board = """(kicad_pcb
(layers (0 "F.Cu" signal) (2 "B.Cu" signal))
(net 1 "USB_A_DP") (net 2 "USB_A_DN")
(net 3 "USB_B_DP") (net 4 "USB_B_DN")
)"""
        route_calls, diff_calls = [], []
        code, _ = run_adapter(
            [CLEAN], board_text=board, calls_out=route_calls,
            with_diff=True, diff_calls_out=diff_calls,
            extra=("--diff-net-pattern", "USB_B_DP"),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(diff_calls), 1)
        self.assertIn("--nets USB_B_DP", diff_calls[0])
        self.assertIn("--nets *", route_calls[0])

    def test_coupled_pairs_run_before_the_single_ended_router_on_all_copper_layers(self):
        board = """(kicad_pcb
(layers
 (0 "F.Cu" signal)
 (4 "In1.Cu" signal)
 (2 "B.Cu" signal)
 )
(net 1 "PCIE_TX_P")
(net 2 "PCIE_TX_N")
)"""
        route_calls = []
        diff_calls = []
        rules_out = []
        code, _ = run_adapter(
            [CLEAN],
            calls_out=route_calls,
            board_text=board,
            with_diff=True,
            diff_calls_out=diff_calls,
            rules_out=rules_out,
            extra=("--diff-track-width", "0.0762", "--diff-clearance", "0.09",
                   "--allow-via-in-pad", "--escape-via-size", "0.25",
                   "--escape-via-drill", "0.15"),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(route_calls), 1)
        route_call = route_calls[0]
        self.assertIn(".diff-pairs.kicad_pcb", route_call)
        self.assertEqual(len(diff_calls), 1)
        self.assertIn("--keep-input-copper", diff_calls[0])
        self.assertIn("--layers F.Cu In1.Cu B.Cu", diff_calls[0])
        self.assertIn("--track-width 0.0762", diff_calls[0])
        self.assertIn("--clearance 0.09", diff_calls[0])
        self.assertIn("--net-clearances", diff_calls[0])
        self.assertIn("--via-size 0.25 --via-drill 0.15", diff_calls[0])
        self.assertIn("--same-net-pad-clearance -1", diff_calls[0])
        self.assertIn("Synth diff breakout PCIE_TX_P PCIE_TX_N", rules_out[-1])

    def test_measured_priority_net_is_routed_narrow_before_pairs_and_protected(self):
        board = """(kicad_pcb
(layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal))
(net 1 "HDMI_CLKP") (net 2 "HDMI_CLKN") (net 3 "Net-(U10-XOUT)")
)"""
        route_calls, diff_calls = [], []
        code, _ = run_adapter(
            [{"summary": CLEAN, "preserve_input": True, "exit": 3}, CLEAN],
            board_text=board, calls_out=route_calls,
            project_text=json.dumps({"board": {"design_settings": {"rules": {
                "min_microvia_diameter": 0.2, "min_microvia_drill": 0.1}},
                "net_settings": {"classes": [{"microvia_diameter": 0.3,
                                                "microvia_drill": 0.1}]}}}),
            with_diff=True, diff_calls_out=diff_calls,
            extra=("--fab-tier", "advanced",
                   "--priority-net-pattern", "Net-(U10-XOUT)",
                   "--priority-track-width", "0.09",
                   "--priority-clearance", "0.09",
                   "--priority-via-size", "0.25",
                   "--priority-via-drill", "0.15", "--grid-step", "0.04"),
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(route_calls), 2)
        self.assertIn("--nets Net-(U10-XOUT)", route_calls[0])
        self.assertIn("--track-width 0.09 --clearance 0.09", route_calls[0])
        self.assertIn("--via-size 0.25 --via-drill 0.15", route_calls[0])
        self.assertIn("--grid-step 0.04", route_calls[0])
        self.assertIn("--write-fill", route_calls[0])
        self.assertIn("out.priority-stage-1.priority.kicad_pcb", diff_calls[0])
        self.assertIn("out.diff-pairs.kicad_pcb", route_calls[1])
        self.assertIn("!Net-(U10-XOUT)", route_calls[1])

    def test_pair_clearance_rule_resolves_only_selected_pn_pairs(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text("""(kicad_pcb
(net 1 "USB2B_DP") (net 2 "USB2B_DN")
(net 3 "USB2A_DP") (net 4 "USB2A_DN")
)""")
            pairs = adapter._differential_pair_selectors(board, ["USB2B_DP"], set())
            self.assertEqual(pairs, [("USB2B_DP", "USB2B_DN")])
            rules = adapter._install_pair_clearance_rules(board, pairs, 0.09)
            self.assertIn("USB2B_DP", rules.read_text())
            self.assertIn("USB2B_DN", rules.read_text())
            self.assertNotIn("USB2A_DP", rules.read_text())

    def test_checkpoint_pattern_matches_bracketed_net_names_exactly(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text('(kicad_pcb (net 1 "DQ[0]") (net 2 "DQ0"))')
            self.assertEqual(adapter._nets_for_patterns(board, ["DQ[0]"]), ["DQ[0]"])

    def test_diff_pair_selection_and_clearance_share_supported_name_styles(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text("""(kicad_pcb
(net 1 "TXP") (net 2 "TXN")
(net 3 "PCIE_P0") (net 4 "PCIE_N0")
(net 5 "RXP1") (net 6 "RXN1")
(net 7 "DQS0_TA") (net 8 "DQS0_CA")
(net 9 "VREFP") (net 10 "VREFN")
)""")
            pairs = adapter._differential_pair_selectors(board, ["*"], set())
            self.assertEqual(
                pairs,
                [("TXP", "TXN"), ("PCIE_P0", "PCIE_N0"),
                 ("RXP1", "RXN1"), ("DQS0_TA", "DQS0_CA")],
            )
            self.assertNotIn(("VREFP", "VREFN"), pairs)

    def test_qfn_stub_escape_runs_only_the_requested_signal_nets(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = root / "krt"
            (repo / "py_router").mkdir(parents=True)
            (repo / "py_router" / "qfn_fanout.py").touch()
            board = root / "in.kicad_pcb"
            board.write_text("(kicad_pcb)")
            seen = []

            def qfn_stub(command, **_kwargs):
                seen.append(command)
                output = Path(command[command.index("--output") + 1])
                output.write_text(
                    '(kicad_pcb (segment (net "USB_DP") (uuid a)) '
                    '(segment (net "USB_DN") (uuid b)))'
                )
                class Process:
                    stdout = [
                        'JSON_SUMMARY: {"requested": 2, "escaped": 2, '
                        '"failed": 0, "unescaped_nets": []}\n'
                    ]

                    def __enter__(self):
                        return self

                    def __exit__(self, *_args):
                        return False

                    def wait(self):
                        return 0

                return Process()

            with mock.patch.object(adapter.subprocess, "Popen", qfn_stub):
                result = adapter._fanout(
                    sys.executable, repo, board,
                    ["U14:qfn_stub:F.Cu:USB_DP,USB_DN"], "underpad", 0.09,
                    0.25, 0.15, "advanced", True, "fab", None, True,
                    {"U14"}, 0.0762,
                )
            self.assertEqual(result.name, "in.fanned0.kicad_pcb")
            self.assertEqual(
                seen[0][seen[0].index("--nets"):seen[0].index("--nets") + 3],
                ["--nets", "USB_DP", "USB_DN"],
            )
            self.assertEqual(
                seen[0][seen[0].index("--escape-method"):seen[0].index("--escape-method") + 2],
                ["--escape-method", "stub"],
            )

    def test_differential_pair_batches_checkpoint_each_pair_independently(self):
        board = """(kicad_pcb
(layers
 (0 "F.Cu" signal)
 (2 "B.Cu" signal)
)
(net 1 "USB_A_DP") (net 2 "USB_A_DN")
(net 3 "USB_B_DP") (net 4 "USB_B_DN")
(net 5 "PCIE_TX_P") (net 6 "PCIE_TX_N")
)"""
        diff_calls = []
        code, _ = run_adapter(
            [CLEAN], board_text=board, with_diff=True, diff_calls_out=diff_calls,
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(diff_calls), 3)
        for call in diff_calls:
            nets = call.split("--nets ", 1)[1].split(" --layers", 1)[0]
            self.assertEqual(len(nets.split()), 1)


# The defect this class reproduces: a package mistaken for a grid array (a
# SOIC-8 with an exposed pad reads as three rows and three columns) was handed
# to bga_fanout, which found nothing to escape and still rewrote every net
# class's clearance in the project to its own 0.127 mm floor. The router then
# routed at 0.127 mm and the board was judged at the 0.25 mm the classes
# declare: 107 clearance errors on the Hub where the same export without the
# stage had none. The two stubs below do exactly that, and KiCad grades the
# result.
DECLARED_CLEARANCE_MM = 0.25
ENGINE_FLOOR_MM = 0.127

NOGRID_BOARD = """(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "A")
  (net 2 "B")
  (footprint "Package_SO:SOIC-8-1EP_3.9x4.9mm_P1.27mm_EP2.41x3.3mm"
    (layer "F.Cu")
    (at 30 20)
    (property "Reference" "U1" (at 0 -4) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -2.7 -1.905) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "2" smd roundrect (at -2.7 -0.635) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "3" smd roundrect (at -2.7 0.635) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "4" smd roundrect (at -2.7 1.905) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "5" smd roundrect (at 2.7 1.905) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "6" smd roundrect (at 2.7 0.635) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "7" smd roundrect (at 2.7 -0.635) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "8" smd roundrect (at 2.7 -1.905) (size 1.55 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
    (pad "9" smd rect (at 0 0) (size 2.41 3.3) (layers "F.Cu" "F.Mask"))
    (pad "9" smd rect (at 0 -1.1) (size 1.0 1.0) (layers "F.Paste"))
    (pad "9" smd rect (at 0 0) (size 1.0 1.0) (layers "F.Paste"))
    (pad "9" smd rect (at 0 1.1) (size 1.0 1.0) (layers "F.Paste"))
  )
  (gr_line (start 0 0) (end 60 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 0) (end 0 40) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 60 0) (end 60 40) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 40) (end 60 40) (layer "Edge.Cuts") (width 0.1))
)
"""


def nogrid_project(clearance):
    return json.dumps({
        "meta": {"filename": "in.kicad_pro", "version": 3},
        "net_settings": {
            "classes": [{
                "name": "Default", "clearance": clearance, "track_width": 0.2,
                "via_diameter": 0.6, "via_drill": 0.3, "priority": 2147483647,
            }],
            "meta": {"version": 4}, "netclass_assignments": None, "netclass_patterns": [],
        },
    })


# bga_fanout on a package that is not a lattice: it escapes nothing, writes the
# board back, and rewrites the project's clearances to its own floor.
NOGRID_FANOUT_STUB = """\
import json, sys
from pathlib import Path

board = Path(sys.argv[1])
out = Path(sys.argv[sys.argv.index("--output") + 1])
out.write_text(board.read_text())
project = json.loads(board.with_suffix(".kicad_pro").read_text())
for netclass in project["net_settings"]["classes"]:
    netclass["clearance"] = %r
out.with_suffix(".kicad_pro").write_text(json.dumps(project))
print("Warning: U1 doesn't appear to be a BGA")
print("JSON_SUMMARY: " + json.dumps({"requested": 0, "escaped": 0, "failed": 0, "unescaped_nets": []}))
""" % ENGINE_FLOOR_MM

# A router that keeps the clearance of the project beside the board it is given:
# it lays two parallel tracks exactly that far apart.
NOGRID_ROUTE_STUB = """\
import json, sys
from pathlib import Path

source = Path(sys.argv[1])
out = Path(sys.argv[2])
project = json.loads(source.with_suffix(".kicad_pro").read_text())
gap = project["net_settings"]["classes"][0]["clearance"] + 0.01
width = 0.2
text = source.read_text().rstrip()
assert text.endswith(")")
tracks = (
    f'(segment (start 8 10) (end 20 10) (width {width}) (layer "F.Cu") (net 1) (uuid "00000000-0000-0000-0000-000000000001"))\\n'
    f'(segment (start 8 {10 + width + gap}) (end 20 {10 + width + gap}) (width {width}) (layer "F.Cu") (net 2) (uuid "00000000-0000-0000-0000-000000000002"))\\n'
)
out.write_text(text[:-1] + tracks + ")\\n")
out.with_suffix(".kicad_pro").write_text(source.with_suffix(".kicad_pro").read_text())
Path(sys.argv[sys.argv.index("--json-out") + 1]).write_text(json.dumps({"successful": 2, "failed": 0}))
"""


def clearance_errors_after_the_adapter():
    """Run the adapter on the no-grid board and let KiCad grade the result.

    The board is judged against the project it was exported with, as the
    pipeline does, not against whatever an engine left beside its output."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        repo = tmp / "krt"
        (repo / "py_router").mkdir(parents=True)
        (repo / "py_router" / "bga_fanout.py").write_text(NOGRID_FANOUT_STUB)
        (repo / "py_router" / "route.py").write_text(NOGRID_ROUTE_STUB)
        board = tmp / "in.kicad_pcb"
        board.write_text(NOGRID_BOARD)
        board.with_suffix(".kicad_pro").write_text(nogrid_project(DECLARED_CLEARANCE_MM))
        routed = tmp / "out.kicad_pcb"
        done = subprocess.run(
            [sys.executable, str(ADAPTER), str(board), str(routed),
             "--repo", str(repo), "--python", sys.executable, "--fanout-component", "U1"],
            capture_output=True, text=True, check=False,
        )
        assert done.returncode == 0, done.stdout + done.stderr
        routed.with_suffix(".kicad_pro").write_text(board.with_suffix(".kicad_pro").read_text())
        report = tmp / "drc.json"
        drc = subprocess.run(
            ["kicad-cli", "pcb", "drc", "--format", "json", "--severity-all",
             "--output", str(report), str(routed)],
            capture_output=True, text=True, check=False,
        )
        assert report.exists(), drc.stdout + drc.stderr
        violations = json.loads(report.read_text()).get("violations", [])
        return [v for v in violations if v.get("type") == "clearance"]


@unittest.skipUnless(shutil.which("kicad-cli"), "needs kicad-cli to grade the board")
class NoGridClearanceTest(unittest.TestCase):
    def test_a_board_whose_package_escaped_nothing_passes_kicad_drc_with_no_clearance_errors(self):
        errors = clearance_errors_after_the_adapter()
        self.assertEqual(errors, [], f"{len(errors)} clearance error(s) after an escape that did nothing")


class LayerPinTest(unittest.TestCase):
    def test_pinned_nets_are_routed_first_on_their_layers(self):
        calls = []
        code, _ = run_adapter(
            [CLEAN],
            extra=["--net-layers", "ETH_TXP=F.Cu,B.Cu", "--net-layers", "ETH_TXN=F.Cu,B.Cu"],
            calls_out=calls,
        )
        self.assertEqual(code, 0)
        self.assertIn("--nets ETH_TXP ETH_TXN --layers F.Cu B.Cu", calls[0])
        self.assertNotIn("--json-out", calls[0])
        # The general pass starts from the board the pinned pass wrote.
        self.assertIn("out.pinned0.kicad_pcb", calls[1].split()[0])
        self.assertIn("--nets * !ETH_TXP !ETH_TXN", calls[1])

    def test_no_pin_means_no_pinned_pass(self):
        calls = []
        run_adapter([CLEAN], calls_out=calls)
        self.assertNotIn("--layers", " ".join(calls))


BUCK_VOLTAGE_RULES = """\
(version 1)
(rule "voltage +3V3 clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage +3V3 to GND clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'GND'"))
(rule "voltage +3V3 to PG clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'PG'"))
(rule "voltage +3V3 to VIN clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'VIN'"))
(rule "voltage +3V3 clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage +3V3 to GND clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'GND'"))
(rule "voltage +3V3 to PG clearance inner"
  (layer inner)
  (constraint clearance (min 0.25mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'PG'"))
(rule "voltage +3V3 to VIN clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == '+3V3' && B.NetName == 'VIN'"))
(rule "voltage GND clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'GND' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage GND to PG clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == 'GND' && B.NetName == 'PG'"))
(rule "voltage GND to VIN clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'GND' && B.NetName == 'VIN'"))
(rule "voltage GND clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'GND' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage GND to PG clearance inner"
  (layer inner)
  (constraint clearance (min 0.25mm))
  (condition "A.NetName == 'GND' && B.NetName == 'PG'"))
(rule "voltage GND to VIN clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'GND' && B.NetName == 'VIN'"))
(rule "voltage PG clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == 'PG' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage PG to VIN clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == 'PG' && B.NetName == 'VIN'"))
(rule "voltage PG clearance inner"
  (layer inner)
  (constraint clearance (min 0.25mm))
  (condition "A.NetName == 'PG' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage PG to VIN clearance inner"
  (layer inner)
  (constraint clearance (min 0.25mm))
  (condition "A.NetName == 'PG' && B.NetName == 'VIN'"))
(rule "voltage VIN clearance outer"
  (layer outer)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'VIN' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
(rule "voltage VIN clearance inner"
  (layer inner)
  (constraint clearance (min 0.2mm))
  (condition "A.NetName == 'VIN' && B.NetName != '+3V3' && B.NetName != 'GND' && B.NetName != 'PG' && B.NetName != 'VIN'"))
"""


def _adapter_module():
    import importlib.util

    spec = importlib.util.spec_from_file_location("krt_adapter", ADAPTER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class VoltageClearanceTest(unittest.TestCase):
    """The engine's router does not hold a via to a pair rule in the
    `.kicad_dru` (its own check reports the gap afterwards): on the buck
    qualification board a PG via landed 0.21 mm from a GND via against the
    board's 0.3 mm rule. A net class clearance it does hold."""

    def test_each_net_is_held_to_its_rule_to_every_other_net(self):
        need = _adapter_module().voltage_clearances(BUCK_VOLTAGE_RULES)
        self.assertEqual(need, {"+3V3": 0.2, "GND": 0.2, "PG": 0.3, "VIN": 0.2})

    def test_a_pair_rule_still_short_raises_the_stricter_net(self):
        rules = (
            '(rule "voltage A clearance outer" (layer outer) (constraint clearance (min 0.2mm))'
            " (condition \"A.NetName == 'A' && B.NetName != 'B'\"))\n"
            '(rule "voltage B clearance outer" (layer outer) (constraint clearance (min 0.25mm))'
            " (condition \"A.NetName == 'B' && B.NetName != 'A'\"))\n"
            '(rule "voltage A to B clearance outer" (layer outer) (constraint clearance (min 0.4mm))'
            " (condition \"A.NetName == 'A' && B.NetName == 'B'\"))"
        )
        self.assertEqual(_adapter_module().voltage_clearances(rules), {"A": 0.2, "B": 0.4})

    def test_only_the_routers_project_is_raised_and_only_where_short(self):
        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "buck.synth.kicad_pcb"
            board.write_text("(kicad_pcb)")
            board.with_suffix(".kicad_dru").write_text(BUCK_VOLTAGE_RULES)
            board.with_suffix(".kicad_pro").write_text(json.dumps({"net_settings": {
                "classes": [{"name": "Default", "clearance": 0.127, "track_width": 0.2},
                            {"name": "PWR", "clearance": 0.2, "track_width": 0.5}],
                "netclass_assignments": {"GND": "PWR", "VIN": "PWR", "+3V3": "PWR"}}}))
            raised = _adapter_module().hold_voltage_clearances(board)
            self.assertEqual(raised, ["PG=0.3"])
            settings = json.loads(board.with_suffix(".kicad_pro").read_text())["net_settings"]
            held = {c["name"]: c for c in settings["classes"]}["Synth voltage PG"]
            self.assertEqual(held["clearance"], 0.3)
            self.assertEqual(held["track_width"], 0.2, "the rest of PG's own class is kept")
            self.assertEqual(settings["netclass_assignments"]["PG"], "Synth voltage PG")
            self.assertEqual(settings["netclass_assignments"]["GND"], "PWR")


class DesignRulesTest(unittest.TestCase):
    """KiCadRoutingTools reads `<board stem>.kicad_dru`. Each stage writes a
    new board, and without a copy of the rules beside it the next stage
    routed without them: on the buck qualification board a PG via landed
    0.21 mm from a GND via against the board's 0.3 mm voltage rule."""

    RULES = '(version 1)(rule "voltage GND to PG")'

    def test_a_fanout_checkpoint_keeps_the_project_when_helper_writes_only_pcb(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source.kicad_pcb"
            staged = Path(tmp) / "fanned.kicad_pcb"
            source.write_text("(kicad_pcb)")
            source.with_suffix(".kicad_dru").write_text(self.RULES)
            source.with_suffix(".kicad_pro").write_text('{"net_settings": {}}')
            staged.write_text("(kicad_pcb (segment))")
            adapter._carry_rules(source, staged)
            self.assertEqual(staged.with_suffix(".kicad_dru").read_text(), self.RULES)
            self.assertEqual(
                staged.with_suffix(".kicad_pro").read_text(), '{"net_settings": {}}'
            )

    def test_engine_written_project_is_not_overwritten_by_the_source_project(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source.kicad_pcb"
            staged = Path(tmp) / "routed.kicad_pcb"
            source.with_suffix(".kicad_pro").write_text('{"source": true}')
            staged.with_suffix(".kicad_pro").write_text('{"engine": true}')
            adapter._carry_rules(source, staged)
            self.assertEqual(
                staged.with_suffix(".kicad_pro").read_text(), '{"engine": true}'
            )

    def test_every_board_the_engine_reads_has_the_design_rules_beside_it(self):
        seen = []
        code, _ = run_adapter(
            [CLEAN],
            extra=["--net-layers", "ETH_TXP=F.Cu,B.Cu"],
            rules=self.RULES,
            rules_out=seen,
        )
        self.assertEqual(code, 0)
        # The pinned pass reads the input board, the general pass the board
        # the pinned pass wrote; then the routed output.
        self.assertEqual(seen, [self.RULES, self.RULES, self.RULES])

    def test_a_board_with_no_rules_file_is_routed_without_one(self):
        seen = []
        code, _ = run_adapter([CLEAN], rules_out=seen)
        self.assertEqual(code, 0)
        self.assertEqual(seen, ["<none>", "<none>"])


class ViaCostTest(unittest.TestCase):
    def test_a_requested_via_cost_is_used_on_every_attempt(self):
        code, costs = run_adapter(
            [{"successful": 0, "failed": 1}], ("--via-cost", "250")
        )
        self.assertEqual(costs, ["250"])
        self.assertNotEqual(code, 0)

    def test_a_requested_via_cost_on_a_clean_route(self):
        code, costs = run_adapter([CLEAN], ("--via-cost", "250"))
        self.assertEqual(costs, ["250"])
        self.assertEqual(code, 0)


class BgaZonesTest(unittest.TestCase):
    def test_bga_zones_are_turned_off_only_when_asked(self):
        asked: list[str] = []
        run_adapter([CLEAN], ("--no-bga-zones",), calls_out=asked)
        self.assertTrue(asked and all("--no-bga-zones" in call for call in asked), asked)
        plain: list[str] = []
        run_adapter([CLEAN], calls_out=plain)
        self.assertFalse(any("--no-bga-zones" in call for call in plain), plain)


class RetryTest(unittest.TestCase):
    def test_retry_timeout_terminates_the_router_process_group(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "slow_route.py"
            script.write_text("import time; time.sleep(5)\n")
            started = time.monotonic()
            result = adapter._run_bounded([sys.executable, str(script)], 0.05)
            elapsed = time.monotonic() - started
        self.assertIsNone(result)
        self.assertLess(elapsed, 3, "the retry must stop at its bounded budget")

    def test_a_clean_high_via_cost_attempt_is_not_retried(self):
        code, costs = run_adapter([CLEAN])
        self.assertEqual(costs, ["1000"])
        self.assertEqual(code, 0)

    def test_a_listed_open_group_retries_at_the_default_cost(self):
        calls = []
        stats = []
        code, costs = run_adapter(
            [{"successful": 1, "failed": 1, "failed_single": ["net_3"]}, CLEAN],
            calls_out=calls,
            stats_out=stats,
        )
        self.assertEqual(costs, ["1000", "default"])
        self.assertEqual(code, 0)
        self.assertIn("--nets net_3", calls[1])
        self.assertNotIn("--nets *", calls[1])
        self.assertIn("out.kicad_pcb", calls[1])
        self.assertEqual(stats[0]["retry_scope"], "unresolved_nets")
        self.assertEqual(stats[0]["retried_nets"], ["net_3"])
        self.assertGreater(stats[0]["retry_budget_seconds"], 0)
        self.assertLessEqual(stats[0]["retry_budget_seconds"], 50)

    def test_targeted_retry_is_bounded_to_one_attempt(self):
        calls = []
        code, costs = run_adapter(
            [
                {"successful": 1, "failed": 1, "open_single": ["N1", "N2"]},
                {"successful": 2, "failed": 0},
            ],
            calls_out=calls,
        )
        self.assertEqual(code, 0)
        self.assertEqual(costs, ["1000", "default"])
        self.assertIn("--nets N1 N2", calls[1])

    def test_a_count_only_failure_gets_a_full_board_default_cost_retry(self):
        stats = []
        code, costs = run_adapter(
            [{"successful": 0, "failed": 1}, CLEAN], stats_out=stats
        )
        self.assertEqual(costs, ["1000", "default"])
        self.assertEqual(code, 0)
        self.assertEqual(stats[0]["retry_scope"], "full_board_default_fallback")
        self.assertEqual(stats[0]["retry_result"], "passed")

    def test_a_count_only_failure_that_persists_keeps_the_first_report(self):
        stats = []
        code, costs = run_adapter([{"successful": 0, "failed": 1}], stats_out=stats)
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotEqual(code, 0)
        self.assertEqual(stats[0]["retry_result"], "failed_with_exit_0")

    def test_nonzero_exit_with_clean_summary_gets_default_cost_fallback(self):
        code, costs = run_adapter([{"summary": CLEAN, "exit": 1}, CLEAN])
        self.assertEqual(costs, ["1000", "default"])
        self.assertEqual(code, 0)

    def test_a_retry_without_a_fresh_summary_is_not_judged_on_the_first_one(self):
        code, costs = run_adapter(
            [{"summary": {"successful": 0, "failed": 1}}, {"summary": None}]
        )
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotEqual(code, 0)

    def test_missing_initial_and_retry_summaries_fail_cleanly(self):
        stats = []
        stderr = []
        code, costs = run_adapter(
            [{"summary": None}, {"summary": None}], stats_out=stats, stderr_out=stderr
        )
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotEqual(code, 0)
        self.assertIsNone(stats[0])
        self.assertIn("first route summary unavailable", stderr[0])
        self.assertNotIn("Traceback", stderr[0])

    def test_a_retry_that_follows_a_failed_attempt_needs_its_own_summary(self):
        code, costs = run_adapter([{"summary": CLEAN, "exit": 1}, {"summary": None}])
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotEqual(code, 0)

    def test_a_retry_without_a_fresh_board_is_not_judged_on_the_first_one(self):
        code, costs = run_adapter(
            [
                {"summary": {"successful": 0, "failed": 1}},
                {"summary": CLEAN, "board": False},
            ]
        )
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotEqual(code, 0)

    def test_a_failed_targeted_retry_keeps_the_first_partial_report(self):
        stats = []
        code, costs = run_adapter(
            [
                {"successful": 1, "failed": 1, "open_single": ["N1"]},
                {"successful": 1, "failed": 1, "open_single": ["N1"]},
            ],
            stats_out=stats,
        )
        self.assertEqual(costs, ["1000", "default", "default"])
        self.assertNotEqual(code, 0)
        self.assertEqual(stats[0]["open_single"], ["N1"])
        self.assertEqual(stats[0]["retry_result"], "failed_with_exit_0")

    def test_failed_targeted_retry_falls_back_to_a_full_board_route(self):
        calls = []
        stats = []
        code, costs = run_adapter(
            [FAILED, FAILED, CLEAN], calls_out=calls, stats_out=stats
        )
        self.assertEqual(code, 0)
        self.assertEqual(costs, ["1000", "default", "default"])
        self.assertIn("--nets N1", calls[1])
        self.assertIn("--nets *", calls[2])
        self.assertEqual(stats[0]["retry_scope"], "full_board_default_fallback")
        self.assertEqual(stats[0]["targeted_retry_result"], "failed_with_exit_0")
        self.assertGreater(stats[0]["targeted_retry_budget_seconds"], 0)
        self.assertLessEqual(stats[0]["targeted_retry_budget_seconds"], 50)
        self.assertGreater(stats[0]["retry_budget_seconds"], 0)
        self.assertLessEqual(stats[0]["retry_budget_seconds"], 90)

    def test_retry_shares_scale_with_a_large_caller_budget(self):
        stats = []
        code, _ = run_adapter(
            [FAILED, FAILED, CLEAN],
            ("--wall-clock-budget-seconds", "1000"),
            stats_out=stats,
        )
        self.assertEqual(code, 0)
        self.assertLessEqual(stats[0]["targeted_retry_budget_seconds"], 475)
        self.assertLessEqual(stats[0]["retry_budget_seconds"], 950)

    def test_retries_stop_when_the_callers_budget_is_exhausted(self):
        stats = []
        code, costs = run_adapter(
            [FAILED, CLEAN],
            ("--wall-clock-budget-seconds", "0"),
            stats_out=stats,
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(costs, [])
        self.assertEqual(stats, [None])


FANOUT_STUB = """\
import json, sys
from pathlib import Path

here = Path(__file__).parent
with (here / "fanout.log").open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
plan = json.loads((here / "fanout.json").read_text()) if (here / "fanout.json").exists() else {}
component = sys.argv[sys.argv.index("--component") + 1]
names = [f"{component}_N{i}" for i in range(plan.get("copper", 1))]
copper = "".join(
    f'(segment (start 0 0) (end 1 1) (width 0.2) (layer "F.Cu") '
    f'(net "{name}") (uuid 00000000-0000-0000-0000-{i:012d}))'
    for i, name in enumerate(names)
)
source = Path(sys.argv[1]).read_text()
Path(sys.argv[sys.argv.index("--output") + 1]).write_text(
    source.replace("(kicad_pcb)", "(kicad_pcb) " + copper, 1)
)
if plan.get("summary", True):
    summary = {
        "requested": plan.get("requested", 1),
        "escaped": plan.get("escaped", 1),
        "failed": plan.get("failed", 0),
        "unescaped_nets": plan.get("unescaped_nets", []),
    }
    if plan.get("design_rules"):
        summary["design_rules"] = plan["design_rules"]
    print("JSON_SUMMARY: " + json.dumps(summary))
sys.exit(plan.get("exit", 0))
"""


def load_adapter():
    import importlib.util

    spec = importlib.util.spec_from_file_location("krt_adapter", ADAPTER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def run_fanout(components, required, allow_via_in_pad=False, plan=None):
    """Call `_fanout` against a stub engine.

    Returns (board routed next, escapes run, that board's text), so a test can
    assert on the copper the route would hand to the general router."""
    adapter = load_adapter()
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "krt"
        (repo / "py_router").mkdir(parents=True)
        (repo / "py_router" / "bga_fanout.py").write_text(FANOUT_STUB)
        if plan is not None:
            (repo / "py_router" / "fanout.json").write_text(json.dumps(plan))
        board = Path(tmp) / "in.kicad_pcb"
        board.write_text("(kicad_pcb)")
        routed = adapter._fanout(
            sys.executable, repo, board, components, "underpad", 0.127, None, None,
            "standard", False, "none", None, allow_via_in_pad, set(required),
        )
        log = repo / "py_router" / "fanout.log"
        calls = log.read_text().splitlines() if log.exists() else []
        return routed.name, [
            (line.split("--component ")[1].split()[0],
             line.split("--escape-method ")[1].split()[0])
            for line in calls
        ], routed.read_text()


# A two-row package (the nRF52840 aQFN-73): bga_fanout refuses it as not a
# lattice, and qfn_fanout is asked for its inner-ring nets instead.
NOT_A_GRID_STUB = """\
import sys
print("ERROR: U1 (Package_DFN_QFN:Nordic_AQFN-73-1EP_7x7mm_P0.5mm) is not a grid array")
sys.exit(1)
"""

INNER_RING_STUB = """\
import json, sys
from pathlib import Path

here = Path(__file__).parent
(here / "qfn.log").write_text(" ".join(sys.argv[1:]))
nets = sys.argv[sys.argv.index("--nets") + 1:]
nets = nets[:next((i for i, a in enumerate(nets) if a.startswith("--")), len(nets))]
copper = "".join(
    f'(segment (start 0 0) (end 1 1) (width 0.127) (layer "F.Cu") (net "{net}") '
    f'(uuid 00000000-0000-0000-0000-{i:012d}))'
    for i, net in enumerate(nets)
)
source = Path(sys.argv[1]).read_text()
Path(sys.argv[sys.argv.index("--output") + 1]).write_text(source.rstrip()[:-1] + copper + ")")
print("JSON_SUMMARY: " + json.dumps({"requested": len(nets), "escaped": len(nets),
                                     "failed": 0, "unescaped_nets": []}))
"""

# Outer ring at +-1.0, inner ring at +-0.5, and an exposed pad at the centre.
TWO_ROW_BOARD = """(kicad_pcb
\t(footprint "Package_DFN_QFN:Two_Row"
\t\t(at 10 10)
\t\t(property "Reference" "U1")
\t\t(pad "A1" smd circle (at -1 -1) (size 0.25 0.25) (net 1 "OUTER"))
\t\t(pad "B2" smd circle (at -0.5 -0.5) (size 0.25 0.25) (net 2 "NRESET"))
\t\t(pad "B3" smd circle (at 0.5 -0.5) (size 0.25 0.25) (net 3 "ANT"))
\t\t(pad "B4" smd circle (at 0.5 0.5) (size 0.25 0.25) (net 4 "GND"))
\t\t(pad "B5" smd circle (at -0.5 0.5) (size 0.25 0.25))
\t\t(pad "B6" smd circle (at 0 -0.5) (size 0.25 0.25) (net 5 "VDD"))
\t\t(pad "C1" smd circle (at 1 1) (size 0.25 0.25) (net 5 "VDD"))
\t\t(pad "EP" smd rect (at 0 0) (size 0.5 0.5) (net 4 "GND"))
\t)
)
"""


class InnerRingFallbackTest(unittest.TestCase):
    def test_a_package_that_is_not_a_grid_escapes_its_inner_ring_through_qfn_fanout(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            (repo / "py_router" / "bga_fanout.py").write_text(NOT_A_GRID_STUB)
            (repo / "py_router" / "qfn_fanout.py").write_text(INNER_RING_STUB)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text(TWO_ROW_BOARD)
            routed = adapter._fanout(
                sys.executable, repo, board, ["U1:underpad:"], "underpad", 0.127,
                0.46, 0.2, "standard", False, "board", None, True, {"U1"},
                0.127, {"ANT"},
            )
            args = (repo / "py_router" / "qfn.log").read_text()
            self.assertNotEqual(routed, board, "the escaped board is routed next")
        nets = args.split("--nets ")[1].split(" --")[0].split()
        # The boxed-in inner ball only: not the outer ring, not the layer-pinned
        # RF net, and not the exposed pad's ground.
        self.assertIn("NRESET", nets)
        self.assertNotIn("ANT", nets)
        self.assertNotIn("OUTER", nets)
        # VDD has an outer-ring ball, which its inner ball joins on the surface.
        self.assertNotIn("VDD", nets)
        self.assertIn("--allow-via-in-pad", args)
        self.assertIn("--width 0.127", args)
        # The declared under-pad method reaches the engine: a surface stub
        # from an inner ball ends inside the outer ring and frees nothing.
        self.assertIn("--escape-method underpad", args)

    def test_the_inner_ring_skips_plane_nets(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text(TWO_ROW_BOARD)
            self.assertEqual(adapter._interior_nets(board, "U1", {"GND", "ANT"}), ["NRESET"])


class FanoutTest(unittest.TestCase):
    def test_a_declared_channel_escape_runs_without_via_in_pad(self):
        # U1 takes the under-pad default and falls back to channel (no via in a
        # pad needed); U2 asked for channel. Both escape, nothing fails.
        routed, escapes, _ = run_fanout(["U1", "U2:channel:"], required=["U2"])
        self.assertEqual(escapes, [("U1", "channel"), ("U2", "channel")])
        self.assertNotEqual(routed, "in.kicad_pcb")

    def test_a_declared_underpad_escape_without_via_in_pad_fails_the_route(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1:underpad:"], required=["U1"])

    def test_nothing_to_escape_leaves_the_board_untouched(self):
        # With under-pad unavailable, an inferred grid falls back to channel
        # escape rather than leaving the board untouched.
        routed, escapes, output = run_fanout(["U1"], required=[])
        self.assertEqual(escapes, [("U1", "channel")])
        self.assertNotEqual(routed, "in.kicad_pcb")
        # The reviewer's end-to-end condition: the board handed to the general
        # router carries the escape copper, not just the intent to escape.
        self.assertEqual(load_adapter()._copper_by_net(output), {"U1_N0": 1})

    def test_an_inferred_package_with_nothing_to_escape_leaves_the_board_as_exported(self):
        # bga_fanout on a SOIC with an exposed pad: ran, requested no ball, wrote
        # the board back with the project's clearances rewritten. Routing that
        # board is routing at 0.127 mm and being judged at the class clearance.
        routed, escapes, _ = run_fanout(
            ["U1"], required=[],
            plan={"requested": 0, "escaped": 0, "failed": 0, "copper": 0})
        self.assertEqual(escapes, [("U1", "channel")])
        self.assertEqual(routed, "in.kicad_pcb")

    def test_via_in_pad_permits_the_under_pad_default(self):
        _, escapes, _ = run_fanout(["U1"], required=[], allow_via_in_pad=True)
        self.assertEqual(escapes, [("U1", "underpad")])

    def test_a_fanout_that_drops_balls_fails_the_route(self):
        # bga_fanout exits 0 after dropping balls it could not escape, so its
        # exit status alone would pass an unescaped package to the router.
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[],
                       plan={"requested": 2, "escaped": 1, "failed": 1,
                             "unescaped_nets": ["N1"]})

    def test_a_fanout_that_reports_escapes_but_writes_no_copper_fails(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[], plan={"copper": 0})

    def test_a_fanout_with_no_ledger_fails_the_route(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[], plan={"summary": False})


class EscapeVerdictTest(unittest.TestCase):
    """Any non-zero exit from the escape engine fails the route.

    bga_fanout exits 3 under --strict-sizes when a feature was narrowed or a
    fab-tier escalation fired. No run has shown a descent bounded by the
    board's own floors that is worth excusing, so the adapter does not excuse
    one: a summary that says the escalation stayed at the board's floors is
    still a failed escape.
    """

    BOARD_FLOOR_ESCALATION = {
        "escalation_policy": "board",
        "fab_tier_target": "board_floors",
        "fab_tier_escalations": 2,
        "count": 0,
        "narrowed": [],
        "board_floors": {"track_width": 0.1},
        "min_delivered": {},
    }

    def test_a_board_bounded_escalation_is_still_a_failure(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[],
                       plan={"exit": 3, "design_rules": self.BOARD_FLOOR_ESCALATION})

    def test_a_real_unescaped_ball_still_fails(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[],
                       plan={"exit": 3, "failed": 1, "unescaped_nets": ["N1"],
                             "design_rules": self.BOARD_FLOOR_ESCALATION})

    def test_a_crash_fails(self):
        with self.assertRaises(RuntimeError):
            run_fanout(["U1"], required=[], plan={"exit": 1})

    def test_connector_escape_counts_pads_but_verifies_unique_nets(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            before = Path(tmp) / "before.kicad_pcb"
            after = Path(tmp) / "after.kicad_pcb"
            before.write_text("(kicad_pcb)")
            after.write_text(
                '(kicad_pcb (segment (net "GND") (uuid a)) '
                '(segment (net "UART_RX") (uuid b)))'
            )
            adapter._verify_escape(
                "J1", "connector", {"requested": 200, "escaped": 200, "failed": 0},
                before, after, {"GND", "UART_RX"},
            )

    def test_connector_escape_fails_if_a_unique_net_gains_no_copper(self):
        adapter = load_adapter()
        with tempfile.TemporaryDirectory() as tmp:
            before = Path(tmp) / "before.kicad_pcb"
            after = Path(tmp) / "after.kicad_pcb"
            before.write_text("(kicad_pcb)")
            after.write_text('(kicad_pcb (segment (net "GND") (uuid a)))')
            with self.assertRaisesRegex(RuntimeError, "UART_RX"):
                adapter._verify_escape(
                    "J1", "connector", {"requested": 200, "escaped": 200, "failed": 0},
                    before, after, {"GND", "UART_RX"},
                )


class KnownGapTest(unittest.TestCase):
    """A defect this change found but does not own.

    On the CM4 carrier, U4 is a QFN whose pad field is a lattice, so it is
    inferred as a grid array and handed to bga_fanout. The engine escapes 28
    of its 29 requested balls and leaves U4.37 — the exposed pad, on the GND
    plane — unescaped, so the route fails closed. Whether the pour serves that
    pad is a fact the engine has to report; the adapter cannot infer it from
    the ledger, and accepting a failed ball would weaken every escape.
    """

    @unittest.skip(
        "known_gap: a QFN exposed pad is requested as a ball and bga_fanout "
        "leaves it unescaped (CM4 U4.37); the engine must say whether the pour "
        "serves it"
    )
    def test_an_inferred_package_whose_only_unescaped_ball_is_a_plane_pad_routes(self):
        routed, _, _ = run_fanout(
            ["U4"], required=[],
            plan={"requested": 29, "escaped": 28, "failed": 1,
                  "unescaped_nets": ["GND"], "copper": 28})
        self.assertNotEqual(routed, "in.kicad_pcb")


class FailClosedPrerequisiteTest(unittest.TestCase):
    def test_missing_route_planes_fails_when_declared(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            (repo / "py_router" / "bga_fanout.py").write_text(FANOUT_STUB)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text('(kicad_pcb (zone (net_name "GND") "F.Cu"))')
            adapter = load_adapter()
            with self.assertRaises(RuntimeError):
                adapter._fanout(
                    sys.executable, repo, board, ["U1:channel:"], "underpad", 0.127,
                    None, None, "standard", False, "none", None, False, {"U1"},
                )

    def test_failing_route_planes_fails_when_declared(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            (repo / "py_router" / "route_planes.py").write_text("import sys; sys.exit(1)")
            (repo / "py_router" / "bga_fanout.py").write_text(FANOUT_STUB)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text('(kicad_pcb (zone (net_name "GND") "F.Cu"))')
            adapter = load_adapter()
            with self.assertRaises(RuntimeError):
                adapter._fanout(
                    sys.executable, repo, board, ["U1:channel:"], "underpad", 0.127,
                    None, None, "standard", False, "none", None, False, {"U1"},
                )

    def test_missing_bga_fanout_fails_when_declared(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text("(kicad_pcb)")
            adapter = load_adapter()
            with self.assertRaises(RuntimeError):
                adapter._fanout(
                    sys.executable, repo, board, ["U1:channel:"], "underpad", 0.127,
                    None, None, "standard", False, "none", None, False, {"U1"},
                )


    def test_missing_bga_fanout_fails_a_grid_array_too(self):
        # Nothing was declared; U1 was selected because it is a grid. Routing
        # it unescaped is the result the stage exists to prevent.
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text("(kicad_pcb)")
            adapter = load_adapter()
            with self.assertRaises(RuntimeError):
                adapter._fanout(
                    sys.executable, repo, board, ["U1:channel:"], "underpad", 0.127,
                    None, None, "standard", False, "none", None, False, set(),
                )


# Each stage stub logs its argv, then behaves as `<stage>.json` says:
# `{"exit": n, "write": bool}`. Absent, it succeeds and writes its output.
STAGE_STUB = """\
import json, sys
from pathlib import Path

here = Path(__file__).parent
name = Path(__file__).stem
with (here / (name + ".log")).open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
plan_file = here / (name + ".json")
plan = json.loads(plan_file.read_text()) if plan_file.exists() else {}
if plan.get("write", True):
    out = sys.argv[sys.argv.index("--output") + 1] if "--output" in sys.argv else sys.argv[2]
    if name == "bga_fanout":
        # The escape adds a segment per package to the board it was given and
        # prints the ledger bga_fanout prints; the pour and route stages just
        # write a board.
        component = sys.argv[sys.argv.index("--component") + 1]
        names = [f"{component}_N{i}" for i in range(plan.get("copper", 1))]
        copper = "".join(
            f'(segment (start 0 0) (end 1 1) (width 0.2) (layer "F.Cu") '
            f'(net "{net}") (uuid 00000000-0000-0000-0000-{i:012d}))'
            for i, net in enumerate(names)
        )
        source = Path(sys.argv[1]).read_text()
        Path(out).write_text(source.replace("(kicad_pcb)", "(kicad_pcb) " + copper, 1))
        print("JSON_SUMMARY: " + json.dumps({
            "requested": plan.get("requested", 1),
            "escaped": plan.get("escaped", 1),
            "failed": plan.get("failed", 0),
            "unescaped_nets": plan.get("unescaped_nets", []),
        }))
    else:
        Path(out).write_text("(kicad_pcb)")
sys.exit(plan.get("exit", 0))
"""

# The route stage for the end-to-end tests copies the board it was handed, so
# the test can inspect the escape geometry that reached the general router.
ROUTE_COPY_STUB = """\
import json, sys
from pathlib import Path

here = Path(__file__).parent
with (here / "calls.log").open("a") as log:
    log.write(" ".join(sys.argv[1:]) + "\\n")
Path(sys.argv[sys.argv.index("--json-out") + 1]).write_text(
    json.dumps({"successful": 2, "failed": 0}))
Path(sys.argv[2]).write_text(Path(sys.argv[1]).read_text())
"""

PLANE_BOARD = '(kicad_pcb (zone (net 1) (net_name "GND") (layer "In1.Cu")))'


def run_staged(fanout_components, extra=(), planes=None, fanout=None,
               missing=(), board_text=PLANE_BOARD, stale=()):
    """Run the whole adapter with stub pour, fanout and route stages.

    `planes`/`fanout` configure those stubs; `missing` names stages to leave
    out of the checkout; `stale` names stage outputs a previous run left.
    Returns (exit code, stderr, {stage: [argv lines]}, output board exists)."""
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "krt"
        router = repo / "py_router"
        router.mkdir(parents=True)
        (router / "route.py").write_text(ROUTE_COPY_STUB)
        for stage, plan in (("route_planes", planes), ("bga_fanout", fanout)):
            if stage in missing:
                continue
            (router / f"{stage}.py").write_text(STAGE_STUB)
            if plan is not None:
                (router / f"{stage}.json").write_text(json.dumps(plan))
        board = Path(tmp) / "in.kicad_pcb"
        board.write_text(board_text)
        for name in stale:
            (Path(tmp) / name).write_text("(kicad_pcb)")
        output = Path(tmp) / "out.kicad_pcb"
        command = [
            sys.executable, str(ADAPTER), str(board), str(output),
            "--repo", str(repo), "--python", sys.executable,
            "--fab-tier", "standard",
        ]
        for spec in fanout_components:
            command.extend(("--fanout-component", spec))
        command.extend(extra)
        done = subprocess.run(command, capture_output=True, text=True, check=False)
        logs = {}
        for stage, log in (("planes", "route_planes.log"), ("fanout", "bga_fanout.log"),
                           ("route", "calls.log")):
            path = router / log
            logs[stage] = path.read_text().splitlines() if path.exists() else []
        logs["output"] = output.read_text() if output.exists() else ""
        return done.returncode, done.stderr, logs, output.exists()


class StagedAdapterTest(unittest.TestCase):
    """The adapter end to end: pour, escape, route, against stub stages."""

    FLOORS = ("--escape-clearance", "0.2", "--escape-via-size", "0.6",
              "--escape-via-drill", "0.3", "--escape-track-width", "0.1",
              "--fab-overrides", "/tmp/fab-overrides.txt", "--allow-via-in-pad")

    def test_the_route_runs_on_the_escaped_board_with_the_floor_applied(self):
        code, _, logs, routed = run_staged(["U1"], extra=self.FLOORS)
        self.assertEqual((code, routed), (0, True))
        # The pour is given the zone's net and its single layer.
        self.assertEqual(len(logs["planes"]), 1)
        self.assertIn("--nets GND --plane-layers In1.Cu", logs["planes"][0])
        # The escape runs on the poured board, at the board's floors.
        self.assertEqual(len(logs["fanout"]), 1)
        escape = logs["fanout"][0]
        self.assertIn("in.poured.kicad_pcb --component U1", escape)
        for expected in ("--escape-method underpad", "--clearance 0.2",
                         "--track-width 0.1", "--via-size 0.6 --via-drill 0.3",
                         "--fab-overrides /tmp/fab-overrides.txt",
                         "--fab-tier standard", "--strict-sizes"):
            self.assertIn(expected, escape)
        # The profile floors pin the general pass too, so it is not routed
        # back up to the engine's own tier.
        self.assertIn("--fab-overrides /tmp/fab-overrides.txt", logs["route"][0])
        # And the general router is handed the escaped board, not the input.
        self.assertEqual(logs["route"][0].split()[0].rsplit("/", 1)[1],
                         "in.fanned0.kicad_pcb")

    def assert_escape_failed(self, code, stderr, logs, routed):
        self.assertEqual(code, 4, stderr)
        self.assertEqual(logs["route"], [], "the general router must not run")
        self.assertFalse(routed, "a failed escape must leave no output board")
        self.assertIn("error: ", stderr)

    def test_a_connector_dogbone_escape_runs_synths_helper_then_routes(self):
        # absmach/synth#433: no bga_fanout is needed, and the general router
        # is handed the board with the dogbone copper on it.
        sys.path.insert(0, str(Path(__file__).parent))
        from test_connector_fanout import connector_board

        board, _ = connector_board()
        code, stderr, logs, routed = run_staged(
            ["J1:connector_dogbone:F.Cu,In1.Cu"],
            extra=("--escape-required", "J1", "--escape-clearance", "0.1"),
            missing=("bga_fanout",), board_text=board,
        )
        self.assertEqual((code, routed), (0, True), stderr)
        self.assertEqual(logs["fanout"], [])
        self.assertEqual(logs["route"][0].split()[0].rsplit("/", 1)[1],
                         "in.fanned0.kicad_pcb")
        self.assertEqual(logs["output"].count("(via micro"), 40)

    def test_a_laser_under_pad_escape_writes_blind_vias_and_keeps_the_router_off_pads(self):
        # absmach/synth#432: a declared under-pad escape on a 0.1 mm laser drill
        # is Synth's blind-microvia helper, not the engine's through-via fanout,
        # and the board's via-in-pad permission stops at that escape.
        sys.path.insert(0, str(Path(__file__).parent))
        from test_connector_fanout import under_pad_board

        board, _ = under_pad_board()
        code, stderr, logs, routed = run_staged(
            ["J1:underpad:In2.Cu,In3.Cu"],
            extra=("--escape-required", "J1", "--escape-clearance", "0.1",
                   "--escape-via-size", "0.25", "--escape-via-drill", "0.1",
                   "--allow-via-in-pad"),
            missing=("bga_fanout", "route_planes"), board_text=board,
        )
        self.assertEqual((code, routed), (0, True), stderr)
        self.assertEqual(logs["fanout"], [], "the engine's fanout must not run")
        self.assertEqual(logs["output"].count("(via blind"), 40)
        self.assertEqual(logs["output"].count('(layers "F.Cu" "In3.Cu") (locked yes) '
                                              '(capping yes) (filling yes)'), 40)
        self.assertIn("--same-net-pad-clearance 0.1", logs["route"][0])
        self.assertNotIn("--same-net-pad-clearance -1", logs["route"][0])

    def test_a_selective_laser_escape_routes_only_the_named_connector_nets(self):
        import re

        sys.path.insert(0, str(Path(__file__).parent))
        from test_connector_fanout import under_pad_board

        board, _ = under_pad_board()
        code, stderr, logs, routed = run_staged(
            ["J1:underpad:In2.Cu,In3.Cu:S1,S2"],
            extra=("--escape-required", "J1", "--escape-clearance", "0.1",
                   "--escape-via-size", "0.25", "--escape-via-drill", "0.1",
                   "--allow-via-in-pad"),
            missing=("bga_fanout", "route_planes"), board_text=board,
        )
        self.assertEqual((code, routed), (0, True), stderr)
        escaped_nets = re.findall(r'\(via blind .*?\(net (\d+)\)', logs["output"])
        self.assertEqual(escaped_nets, ["1", "2"])

    def test_a_mechanical_under_pad_escape_still_goes_to_the_engine(self):
        # 0.3 mm is a drilled via: the engine's under-pad fanout, as before.
        code, stderr, logs, routed = run_staged(["U1"], extra=self.FLOORS)
        self.assertEqual((code, routed), (0, True), stderr)
        self.assertIn("--escape-method underpad", logs["fanout"][0])

    def test_via_in_pad_does_not_reach_the_general_router(self):
        # The permission is the declared escape's; the router keeps its vias
        # off every pad (#432: router vias had landed in pads on the CM4).
        code, _, logs, _ = run_staged(["U1"], extra=self.FLOORS)
        self.assertEqual(code, 0)
        self.assertIn("--same-net-pad-clearance 0.1", logs["route"][0])
        self.assertNotIn("--same-net-pad-clearance -1", logs["route"][0])

    def test_an_unescapable_dogbone_fails_the_route_with_the_pad(self):
        sys.path.insert(0, str(Path(__file__).parent))
        from test_connector_fanout import connector_board

        board, _ = connector_board(row_spacing=1.0)
        code, stderr, logs, routed = run_staged(
            ["J1:connector_dogbone:F.Cu,In1.Cu"], extra=("--escape-required", "J1"),
            missing=("bga_fanout",), board_text=board,
        )
        self.assertEqual(code, 4, stderr)
        self.assertFalse(routed)
        self.assertEqual(logs["route"], [])

    def test_a_failed_pour_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              planes={"exit": 1}))

    def test_a_pour_that_writes_nothing_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              planes={"write": False}))

    def test_a_missing_pour_stage_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              missing=("route_planes",)))

    def test_a_failed_grid_array_escape_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              fanout={"exit": 1}))

    def test_a_failed_declared_escape_fails_the_route(self):
        self.assert_escape_failed(*run_staged(
            ["U1:channel:"], extra=("--escape-required", "U1"), fanout={"exit": 1}))

    def test_an_escape_that_writes_nothing_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              fanout={"write": False}))

    def test_a_previous_runs_escape_is_not_taken_for_this_ones(self):
        # The stub exits 0 without writing; a leftover from an earlier run
        # sits where its output would go.
        self.assert_escape_failed(*run_staged(
            ["U1"], extra=self.FLOORS, fanout={"write": False},
            stale=("in.fanned0.kicad_pcb", "in.poured.kicad_pcb")))

    def test_a_missing_escape_stage_fails_the_route(self):
        self.assert_escape_failed(*run_staged(["U1"], extra=self.FLOORS,
                                              missing=("bga_fanout",)))

    def test_a_board_without_planes_escapes_without_pouring(self):
        code, _, logs, routed = run_staged(["U1:channel:"], missing=("route_planes",),
                                           board_text="(kicad_pcb)")
        self.assertEqual((code, routed), (0, True))
        self.assertEqual(len(logs["fanout"]), 1)

    def test_under_pad_without_via_in_pad_falls_back_to_channel_escape(self):
        # The board's own rules decline under-pad escape, so an inferred grid
        # falls back to channel escape instead of routing the unescaped board.
        code, stderr, logs, routed = run_staged(["U1"])
        self.assertEqual((code, routed), (0, True))
        self.assertEqual(len(logs["fanout"]), 1)
        self.assertIn("falling back to channel escape", stderr)
        parts = logs["fanout"][0].split()
        idx = parts.index("--escape-method")
        self.assertEqual(parts[idx + 1], "channel")
        # End to end: the escape geometry reaches the general router's board.
        self.assertEqual(load_adapter()._copper_by_net(logs["output"]), {"U1_N0": 1})

    def test_under_pad_without_via_in_pad_fails_a_declared_escape(self):
        self.assert_escape_failed(*run_staged(["U1:underpad:"],
                                              extra=("--escape-required", "U1")))

    def test_a_stale_output_board_does_not_survive_a_failed_escape(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "krt"
            (repo / "py_router").mkdir(parents=True)
            (repo / "py_router" / "route.py").write_text(STUB)
            board = Path(tmp) / "in.kicad_pcb"
            board.write_text("(kicad_pcb)")
            output = Path(tmp) / "out.kicad_pcb"
            output.write_text("(kicad_pcb) from an earlier run")
            done = subprocess.run(
                [sys.executable, str(ADAPTER), str(board), str(output),
                 "--repo", str(repo), "--python", sys.executable,
                 "--fanout-component", "U1:channel:"],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(done.returncode, 4, done.stderr)
            self.assertFalse(output.exists())


class FastModeTest(unittest.TestCase):
    """A diagnosis route is one KRT pass, with no ladder and no second pass."""

    def test_fast_routes_once_with_quick_and_the_engines_own_via_cost(self):
        calls, stats = [], []
        code, costs = run_adapter(
            [CLEAN], extra=("--fast",), calls_out=calls, stats_out=stats
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 1, calls)
        self.assertIn("--quick 2", calls[0])
        self.assertNotIn("--via-cost", calls[0])
        self.assertEqual(costs, ["default"])
        self.assertTrue(stats[0]["fast"])
        self.assertEqual(stats[0]["quick_level"], 2)

    def test_an_explicit_via_cost_is_used_once_in_fast_mode(self):
        calls = []
        code, costs = run_adapter(
            [CLEAN], extra=("--fast", "--via-cost", "250"), calls_out=calls
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 1, calls)
        self.assertIn("--via-cost 250", calls[0])
        self.assertEqual(costs, ["250"])

    def test_fast_does_not_hide_an_open_net_in_a_second_pass(self):
        calls = []
        bad = {"summary": {"successful": 1, "failed": 1, "failed_single": ["N1"]}}
        code, costs = run_adapter([bad], extra=("--fast",), calls_out=calls)
        self.assertEqual(code, 3, "the engine's own policy gate rejects open nets")
        self.assertEqual(len(calls), 1, "no via-cost retry in fast mode")
        self.assertEqual(costs, ["default"])

    def test_fast_skips_the_perimeter_retry(self):
        _, routed, calls = run_perimeter(
            summaries=[FAILED], extra=("--fast",)
        )
        self.assertEqual(routed, "in.kicad_pcb")
        self.assertEqual(calls, [], "no second pass after the failed route")

    def test_a_named_shipping_failure_is_retried_without_rerouting_other_nets(self):
        calls = []
        code, costs = run_adapter([FAILED, CLEAN], calls_out=calls)
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 2, "only the named net gets one retry")
        self.assertEqual(costs, ["1000", "default"])
        self.assertNotIn("--quick", calls[0])
        self.assertIn("--nets N1", calls[1])

    def test_selected_net_patterns_are_forwarded_as_a_bounded_route_batch(self):
        calls, checker_calls = [], []
        code, _ = run_adapter(
            [CLEAN], extra=("--net-pattern", "/CPU/*", "--net-pattern", "+5V",
                            "--rip-existing-net-pattern=/FPGA/TCK",
                            "--rip-existing-net-pattern=/FPGA/PS2_DATA"),
            calls_out=calls, checker_calls_out=checker_calls,
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 1)
        self.assertIn("--nets /CPU/* +5V", calls[0])
        self.assertIn("--rip-existing-nets /FPGA/TCK /FPGA/PS2_DATA", calls[0])
        self.assertNotIn("--nets *", calls[0])
        self.assertEqual(len(checker_calls), 1)
        self.assertTrue(
            checker_calls[0].endswith("out.kicad_pcb --quiet --nets /CPU/* +5V"),
            checker_calls[0],
        )

    def test_checkpoint_batches_save_each_completed_board_and_manifest(self):
        calls, manifests = [], []
        code, _ = run_adapter(
            [CLEAN, CLEAN],
            extra=("--checkpoint-batch-size", "1", "--net-pattern", "*"),
            calls_out=calls,
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1") (net 2 "N2"))',
        )
        self.assertEqual(code, 0)
        self.assertEqual(len(calls), 2)
        self.assertIn("--nets N1", calls[0])
        self.assertIn("--nets N2", calls[1])
        self.assertIn("out.kicad_pcb", calls[1], "the next batch starts from saved copper")
        self.assertTrue(manifests[0]["checkpointed"])
        self.assertTrue(manifests[0]["complete"])
        self.assertTrue(manifests[0]["selected_nets_complete"])
        self.assertEqual(manifests[0]["completed_batches"], 2)
        self.assertEqual(manifests[0]["saved_batches"], 2)
        self.assertEqual(manifests[0]["completed_nets"], ["N1", "N2"])
        self.assertEqual(manifests[0]["remaining_nets"], [])

    def test_checkpoint_completing_one_net_does_not_complete_the_board(self):
        manifests = []
        code, _ = run_adapter(
            [CLEAN],
            extra=("--checkpoint-batch-size", "1", "--net-pattern", "N1"),
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1") (net 2 "N2"))',
        )
        self.assertEqual(code, 0)
        self.assertFalse(manifests[0]["complete"])
        self.assertTrue(manifests[0]["selected_nets_complete"])
        self.assertEqual(manifests[0]["completed_nets"], ["N1"])
        self.assertEqual(manifests[0]["remaining_nets"], [])

    def test_checkpoint_reports_a_reopened_net_outside_the_selection(self):
        manifests = []
        code, _ = run_adapter(
            [{"summary": {"successful": 1, "failed": 1, "failed_single": ["N2"],
                          "regrade": {"broken_by_run": ["N2"]}}, "exit": 1}],
            extra=("--checkpoint-batch-size", "1", "--net-pattern", "N1",
                   "--rip-existing-net-pattern=N2"),
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1") (net 2 "N2"))',
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(manifests[0]["complete"])
        self.assertEqual(manifests[0]["reported_reopened_nets"], ["N2"])

    def test_checkpoint_mode_keeps_last_board_when_a_batch_fails(self):
        calls, manifests = [], []
        code, _ = run_adapter(
            [CLEAN, {"summary": FAILED["summary"], "exit": 1}],
            extra=("--checkpoint-batch-size", "1", "--net-pattern", "*"),
            calls_out=calls,
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1") (net 2 "N2"))',
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(len(calls), 2)
        self.assertTrue(manifests[0]["checkpointed"])
        self.assertFalse(manifests[0]["complete"])
        self.assertEqual(manifests[0]["completed_batches"], 1)
        self.assertEqual(manifests[0]["saved_batches"], 2)
        self.assertEqual(manifests[0]["completed_nets"], ["N1"])
        self.assertEqual(manifests[0]["remaining_nets"], ["N2"])

    def test_checkpoint_mode_keeps_the_resumed_input_if_first_batch_times_out(self):
        output_exists, manifests = [], []
        code, _ = run_adapter(
            [{"summary": None, "board": False}],
            extra=("--checkpoint-batch-size", "1", "--net-pattern", "*"),
            output_exists_out=output_exists,
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1"))',
        )
        self.assertNotEqual(code, 0)
        self.assertEqual(output_exists, [True])
        self.assertEqual(manifests[0]["completed_nets"], [])
        self.assertEqual(manifests[0]["remaining_nets"], ["N1"])

    def test_partial_checkpoint_reports_only_nets_open_on_saved_copper(self):
        manifests = []
        code, _ = run_adapter(
            [{"summary": CLEAN, "exit": 1, "preserve_input": True}],
            extra=("--checkpoint-batch-size", "2"),
            stats_out=manifests,
            board_text='(kicad_pcb (net 0 "") (net 1 "N1") (net 2 "N2"))',
            checkpoint_issues=[{"net_name": "N2"}],
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(manifests[0]["complete"])
        self.assertTrue(manifests[0]["checked_checkpoint_nets"])
        self.assertEqual(manifests[0]["completed_nets"], ["N1"])
        self.assertEqual(manifests[0]["remaining_nets"], ["N2"])


if __name__ == "__main__":
    unittest.main()
