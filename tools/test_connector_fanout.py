# SPDX-License-Identifier: Apache-2.0
"""Tests for the connector-dogbone escape (absmach/synth#433).

The fixture is a DF40-like connector: 2 x 20 pads at 0.4 mm pitch, 0.2 x 0.7
mm pads, rows 3.08 mm apart, every pad on its own net, on a six-layer board.
The clearances are re-derived here from the board the helper wrote, in board
coordinates, not taken from the helper's own check.
"""

from __future__ import annotations

import math
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HELPER = Path(__file__).with_name("connector_fanout.py")


STACK = """\t(layers
\t\t(0 "F.Cu" signal)
\t\t(4 "In1.Cu" signal)
\t\t(6 "In2.Cu" signal)
\t\t(8 "In3.Cu" signal)
\t\t(10 "In4.Cu" signal)
\t\t(2 "B.Cu" signal)
\t\t(25 "Edge.Cuts" user)
\t)"""


def connector_board(row_spacing: float = 3.08, angle: float = 90.0,
                    at: tuple[float, float] = (50.0, 40.0), extra: str = "",
                    stack: str = STACK) -> tuple[str, list[dict]]:
    """A board with one connector J1, plus `extra` board items; returns the
    text and J1's pads, absolute."""
    nets = ["\t(net 0 \"\")"]
    pads = []
    lines = []
    number = 1
    for row, y in ((0, -row_spacing / 2), (1, row_spacing / 2)):
        for i in range(20):
            x = (i - 9.5) * 0.4
            net = number
            nets.append(f'\t(net {net} "S{net}")')
            lines.append(
                f'\t\t(pad "{number}" smd rect (at {x:.4f} {y:.4f} {angle}) (size 0.2 0.7) '
                f'(layers "F.Cu" "F.Paste" "F.Mask") (net {net} "S{net}") (uuid "p{number}"))'
            )
            a = math.radians(angle)
            pads.append({
                "name": str(number), "net": net,
                "x": at[0] + x * math.cos(a) + y * math.sin(a),
                "y": at[1] - x * math.sin(a) + y * math.cos(a),
                # A 90 degree footprint turns the 0.2 x 0.7 pad on its side.
                "w": 0.7 if round(angle / 90) % 2 else 0.2,
                "h": 0.2 if round(angle / 90) % 2 else 0.7,
            })
            number += 1
    nets.append('\t(net 999 "OTHER")')
    text = "(kicad_pcb (version 20240108) (generator \"test\")\n" + stack + "\n" + "\n".join(nets) + (
        f'\n\t(footprint "Conn:DF40" (layer "F.Cu") (uuid "fp") (at {at[0]} {at[1]} {angle})\n'
        '\t\t(property "Reference" "J1" (at 0 -3 0) (layer "F.SilkS") (uuid "r"))\n'
        + "\n".join(lines) + "\n\t)\n" + extra + "\n)\n"
    )
    return text, pads


def run(board: str, *extra: str, layers: tuple[str, ...] | None = None
        ) -> tuple[subprocess.CompletedProcess, str | None]:
    with tempfile.TemporaryDirectory() as tmp:
        src = Path(tmp) / "in.kicad_pcb"
        out = Path(tmp) / "out.kicad_pcb"
        src.write_text(board)
        command = [sys.executable, str(HELPER), str(src), "--component", "J1",
                   "--output", str(out)]
        if layers is not None:
            command.extend(("--layers", *layers))
        command.extend(extra)
        done = subprocess.run(
            command,
            capture_output=True, text=True, check=False,
        )
        return done, out.read_text() if out.is_file() else None


def vias(text: str) -> list[dict]:
    out = []
    for m in re.finditer(r'\(via (\w+) \(at ([-\d.]+) ([-\d.]+)\) \(size ([\d.]+)\) '
                         r'\(drill ([\d.]+)\) \(layers "([^"]+)" "([^"]+)"\) \(net (\d+)\)', text):
        out.append({"kind": m.group(1), "x": float(m.group(2)), "y": float(m.group(3)),
                    "size": float(m.group(4)), "drill": float(m.group(5)),
                    "layers": (m.group(6), m.group(7)), "net": int(m.group(8))})
    return out


def stubs(text: str) -> list[dict]:
    out = []
    for m in re.finditer(r'\(segment \(start ([-\d.]+) ([-\d.]+)\) \(end ([-\d.]+) ([-\d.]+)\) '
                         r'\(width ([\d.]+)\) \(layer "([^"]+)"\) \(net (\d+)\)', text):
        out.append({"a": (float(m.group(1)), float(m.group(2))),
                    "b": (float(m.group(3)), float(m.group(4))),
                    "width": float(m.group(5)), "layer": m.group(6), "net": int(m.group(7))})
    return out


def point_rect(px, py, pad) -> float:
    dx = max(abs(px - pad["x"]) - pad["w"] / 2, 0.0)
    dy = max(abs(py - pad["y"]) - pad["h"] / 2, 0.0)
    return math.hypot(dx, dy)


def point_segment(p, a, b) -> float:
    dx, dy = b[0] - a[0], b[1] - a[1]
    t = max(0.0, min(1.0, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy or 1)))
    return math.hypot(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)


class DogboneTest(unittest.TestCase):
    def setUp(self):
        self.board, self.pads = connector_board()
        self.done, self.out = run(self.board)
        self.assertEqual(self.done.returncode, 0, self.done.stderr)
        self.vias = vias(self.out)
        self.stubs = stubs(self.out)

    def test_every_signal_pad_is_escaped_with_a_microvia_and_a_stub(self):
        self.assertEqual(len(self.vias), 40)
        self.assertEqual(len(self.stubs), 40)
        self.assertEqual({v["net"] for v in self.vias}, {p["net"] for p in self.pads})
        for via in self.vias:
            self.assertEqual((via["size"], via["drill"]), (0.25, 0.1))
            # A laser microvia spans one layer pair: F.Cu to the layer under it.
            self.assertEqual(via["kind"], "micro")
            self.assertEqual(via["layers"], ("F.Cu", "In1.Cu"))
        for stub in self.stubs:
            self.assertEqual((stub["width"], stub["layer"]), (0.15, "F.Cu"))
        self.assertIn('"escaped": 40', self.done.stdout)
        self.assertIn('"failed": 0', self.done.stdout)

    def test_no_via_drill_intersects_an_smd_pad(self):
        for via in self.vias:
            for pad in self.pads:
                self.assertGreater(point_rect(via["x"], via["y"], pad), via["drill"] / 2,
                                   f"via of net {via['net']} drills pad {pad['name']}")

    def test_clearances_between_nets_are_at_least_a_tenth_of_a_millimetre(self):
        floor = 0.1 - 1e-6
        for via in self.vias:
            r = via["size"] / 2
            for pad in self.pads:
                if pad["net"] != via["net"]:
                    self.assertGreaterEqual(point_rect(via["x"], via["y"], pad) - r, floor)
            for other in self.vias:
                if other["net"] != via["net"]:
                    gap = math.dist((via["x"], via["y"]), (other["x"], other["y"])) - 2 * r
                    self.assertGreaterEqual(gap, floor)
            for stub in self.stubs:
                if stub["net"] != via["net"]:
                    gap = point_segment((via["x"], via["y"]), stub["a"], stub["b"]) - r - stub["width"] / 2
                    self.assertGreaterEqual(gap, floor, f"via {via['net']} to stub {stub['net']}")

    def test_vias_sit_in_the_channel_between_the_rows(self):
        # At 90 degrees the rows run along y, at x = 50 -+ 1.54.
        for via in self.vias:
            self.assertGreater(via["x"], 50 - 1.54 + 0.35)
            self.assertLess(via["x"], 50 + 1.54 - 0.35)

    def test_the_grid_is_staggered(self):
        depths = {round(abs(via["x"] - 50.0), 3) for via in self.vias}
        self.assertEqual(len(depths), 2, depths)


def other_part(x: float, y: float, kind: str = "smd", size: float = 0.3) -> str:
    """A one-pad footprint R9 of net OTHER at board (x, y)."""
    layers = '"*.Cu"' if kind != "smd" else '"F.Cu" "F.Mask"'
    drill = f" (drill {size})" if kind != "smd" else ""
    net = ' (net 999 "OTHER")' if kind != "np_thru_hole" else ""
    return (f'\t(footprint "Test:Pad" (layer "F.Cu") (uuid "o") (at {x} {y} 0)\n'
            '\t\t(property "Reference" "R9" (at 0 0 0) (layer "F.SilkS") (uuid "o9"))\n'
            f'\t\t(pad "1" {kind} rect (at 0 0 0) (size {size} {size}){drill} (layers {layers}){net} (uuid "op"))\n'
            '\t)')


class BoardClearanceTest(unittest.TestCase):
    """The vias and stubs keep their clearance to the rest of the board, not
    only to the connector's own pads (absmach/synth#524 review)."""

    def assert_blocked(self, extra: str, what: str):
        board, _ = connector_board(extra=extra)
        done, out = run(board)
        self.assertEqual(done.returncode, 4, done.stdout)
        self.assertIsNone(out, "no board is written for a failed escape")
        self.assertRegex(done.stderr, rf"cannot escape J1 pad \d+: (via|stub) [\d.]+ mm from {what}")

    def test_a_neighbouring_part_pad_in_the_channel_blocks_the_escape(self):
        # The inner via line sits at x = 49.385 at 90 degrees.
        self.assert_blocked(other_part(49.6, 40.0), r"pad R9\.1")

    def test_a_hole_in_the_channel_blocks_the_escape(self):
        self.assert_blocked(other_part(49.6, 38.0, kind="np_thru_hole", size=0.5), "hole R9")

    def test_a_plated_hole_blocks_the_escape_on_every_layer(self):
        self.assert_blocked(other_part(49.6, 38.0, kind="thru_hole", size=0.4), r"pad R9\.1")

    def test_a_track_of_another_net_blocks_the_escape(self):
        track = ('\t(segment (start 49.385 30) (end 49.385 50) (width 0.15) (layer "F.Cu") '
                 '(net 999) (uuid "t"))')
        self.assert_blocked(track, "track")

    def test_a_track_on_an_untouched_layer_does_not_block(self):
        track = ('\t(segment (start 49.385 30) (end 49.385 50) (width 0.15) (layer "In3.Cu") '
                 '(net 999) (uuid "t"))')
        board, _ = connector_board(extra=track)
        done, _ = run(board)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_the_board_edge_blocks_the_escape(self):
        # The last pads end at y = 43.9; an edge 0.2 mm past them leaves the
        # end vias inside the 0.3 mm copper-to-edge clearance.
        edge = '\t(gr_rect (start 30 30) (end 70 44.1) (layer "Edge.Cuts") (uuid "e"))'
        self.assert_blocked(edge, "board edge")

    def test_a_clear_board_outline_does_not_block(self):
        edge = '\t(gr_rect (start 30 30) (end 70 50) (layer "Edge.Cuts") (uuid "e"))'
        board, _ = connector_board(extra=edge)
        done, _ = run(board)
        self.assertEqual(done.returncode, 0, done.stderr)


class LayerTest(unittest.TestCase):
    def test_layers_without_the_adjacent_one_fail_instead_of_writing_a_blind_via(self):
        board, _ = connector_board()
        done, out = run(board, layers=("F.Cu", "In2.Cu", "In3.Cu"))
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("a microvia from F.Cu reaches In1.Cu", done.stderr)

    def test_a_bottom_connector_lands_on_the_last_inner_layer(self):
        board, _ = connector_board()
        board = board.replace('"F.Cu" "F.Paste" "F.Mask"', '"B.Cu" "B.Paste" "B.Mask"')
        done, out = run(board, layers=("B.Cu", "In4.Cu"))
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual({v["layers"] for v in vias(out)}, {("B.Cu", "In4.Cu")})


class FailureTest(unittest.TestCase):
    def test_an_unescapable_connector_fails_with_the_pad_name(self):
        # Rows 1.0 mm apart leave a 0.3 mm channel: no via fits.
        board, _ = connector_board(row_spacing=1.0)
        done, out = run(board)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out, "no board is written for a failed escape")
        self.assertRegex(done.stderr, r"cannot escape J1 pad \d+")
        self.assertRegex(done.stdout, r'"failed": [1-9]')

    def test_a_missing_component_fails(self):
        board, _ = connector_board()
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "in.kicad_pcb"
            src.write_text(board)
            done = subprocess.run(
                [sys.executable, str(HELPER), str(src), "--component", "J9",
                 "--output", str(Path(tmp) / "o.kicad_pcb")],
                capture_output=True, text=True, check=False)
        self.assertEqual(done.returncode, 4)
        self.assertIn("no footprint J9", done.stderr)


# --- under-pad blind microvia escape (absmach/synth#432) ----------------------

STACK8 = """\t(layers
\t\t(0 "F.Cu" signal)
\t\t(4 "In1.Cu" power)
\t\t(6 "In2.Cu" signal)
\t\t(8 "In3.Cu" signal)
\t\t(10 "In4.Cu" power)
\t\t(12 "In5.Cu" signal)
\t\t(14 "In6.Cu" signal)
\t\t(2 "B.Cu" signal)
\t\t(25 "Edge.Cuts" user)
\t)"""


def stackup(thicknesses: list[float]) -> str:
    """A board `(setup (stackup ...))` with the given dielectric thicknesses
    between the eight copper layers, top to bottom."""
    names = ["F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "In5.Cu", "In6.Cu", "B.Cu"]
    out = []
    for i, name in enumerate(names):
        out.append(f'\t\t\t(layer "{name}" (type "copper") (thickness 0.035))')
        if i < len(thicknesses):
            out.append(f'\t\t\t(layer "dielectric {i + 1}" (type "prepreg") '
                       f'(thickness {thicknesses[i]}) (material "FR4") (epsilon_r 4.1))')
    return "\t(setup\n\t\t(stackup\n" + "\n".join(out) + "\n\t\t)\n\t)"


HDI = [0.1, 0.1, 0.1, 0.72, 0.1, 0.1, 0.1]


def under_pad_board(thicknesses: list[float] | None = None,
                    extra: str = "") -> tuple[str, list[dict]]:
    return connector_board(stack=STACK8 + "\n" + stackup(thicknesses or HDI), extra=extra)


def blind_vias(text: str) -> list[dict]:
    out = []
    for m in re.finditer(r"\(via blind ([^\n]*)\)", text):
        body = m.group(1)
        at = re.search(r"\(at ([-\d.]+) ([-\d.]+)\)", body)
        layers = re.search(r'\(layers "([^"]+)" "([^"]+)"\)', body)
        out.append({
            "x": float(at.group(1)), "y": float(at.group(2)),
            "size": float(re.search(r"\(size ([\d.]+)\)", body).group(1)),
            "drill": float(re.search(r"\(drill ([\d.]+)\)", body).group(1)),
            "layers": (layers.group(1), layers.group(2)),
            "net": int(re.search(r"\(net (\d+)\)", body).group(1)),
            "filled": "(filling yes)" in body, "capped": "(capping yes)" in body,
            "locked": "(locked yes)" in body,
        })
    return out


UNDER_PAD = ("--under-pad",)
ESCAPE_LAYERS = ("In2.Cu", "In3.Cu")


class UnderPadTest(unittest.TestCase):
    def setUp(self):
        self.board, self.pads = under_pad_board()
        self.done, self.out = run(self.board, *UNDER_PAD, layers=ESCAPE_LAYERS)

    def test_every_pad_gets_one_blind_via_at_its_centre(self):
        self.assertEqual(self.done.returncode, 0, self.done.stderr)
        got = blind_vias(self.out)
        self.assertEqual(len(got), len(self.pads))
        for pad in self.pads:
            mine = [v for v in got if v["net"] == pad["net"]]
            self.assertEqual(len(mine), 1, f"pad {pad['name']}")
            self.assertAlmostEqual(mine[0]["x"], pad["x"], places=3)
            self.assertAlmostEqual(mine[0]["y"], pad["y"], places=3)

    def test_selected_nets_escape_without_ignoring_other_connector_pads(self):
        done, out = run(self.board, *UNDER_PAD, "--nets", "S1", "S2",
                        layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 0, done.stderr)
        got = blind_vias(out)
        self.assertEqual({v["net"] for v in got}, {1, 2})
        self.assertEqual(len(got), 2)
        self.assertIn('"requested": 2, "escaped": 2', done.stdout)

    def test_selected_net_must_exist_on_the_connector(self):
        done, out = run(self.board, *UNDER_PAD, "--nets", "NOT_ON_J1",
                        layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("has no pads on requested net(s): NOT_ON_J1", done.stderr)

    def test_the_via_is_a_filled_capped_locked_microvia_to_the_deepest_declared_layer(self):
        for via in blind_vias(self.out):
            self.assertEqual(via["layers"], ("F.Cu", "In3.Cu"))
            self.assertEqual((via["size"], via["drill"]), (0.25, 0.1))
            self.assertTrue(via["filled"] and via["capped"] and via["locked"], via)

    def test_no_stub_and_no_through_via_is_written(self):
        self.assertEqual(stubs(self.out), [])
        self.assertNotRegex(self.out, r"\(via \(at")
        self.assertNotIn("(via micro", self.out)

    def test_different_net_vias_and_pads_keep_the_clearance(self):
        got = blind_vias(self.out)
        for via in got:
            r = via["size"] / 2
            for pad in self.pads:
                if pad["net"] != via["net"]:
                    self.assertGreaterEqual(point_rect(via["x"], via["y"], pad) - r, 0.1 - 1e-6)
            for other in got:
                if other["net"] != via["net"]:
                    gap = math.dist((via["x"], via["y"]), (other["x"], other["y"])) - 2 * r
                    self.assertGreaterEqual(gap, 0.1 - 1e-6)

    def test_the_summary_counts_every_net(self):
        self.assertIn('"escaped": 40', self.done.stdout)
        self.assertIn('"failed": 0', self.done.stdout)

    def test_double_sided_pads_use_their_own_nearest_inner_layers(self):
        board, _ = under_pad_board()
        pad_layer = 0

        def alternate_pad_face(match):
            nonlocal pad_layer
            pad_layer += 1
            face = "B.Cu" if pad_layer % 2 == 0 else "F.Cu"
            return f'(layers "{face}" "F.Paste" "F.Mask")'

        board = re.sub(r'\(layers "F\.Cu" "F\.Paste" "F\.Mask"\)',
                       alternate_pad_face, board)
        done, out = run(board, *UNDER_PAD, layers=("In1.Cu", "In6.Cu"))
        self.assertEqual(done.returncode, 0, done.stderr)
        got = blind_vias(out)
        self.assertEqual(len(got), 40)
        self.assertEqual(sum(v["layers"] == ("F.Cu", "In1.Cu") for v in got), 20)
        self.assertEqual(sum(v["layers"] == ("B.Cu", "In6.Cu") for v in got), 20)

    def test_default_under_pad_landing_uses_nearest_inner_layer_on_each_face(self):
        board, _ = under_pad_board()
        pad_layer = 0

        def alternate_pad_face(match):
            nonlocal pad_layer
            pad_layer += 1
            face = "B.Cu" if pad_layer % 2 == 0 else "F.Cu"
            return f'(layers "{face}" "F.Paste" "F.Mask")'

        board = re.sub(r'\(layers "F\.Cu" "F\.Paste" "F\.Mask"\)',
                       alternate_pad_face, board)
        done, out = run(board, *UNDER_PAD)
        self.assertEqual(done.returncode, 0, done.stderr)
        got = blind_vias(out)
        self.assertEqual(len(got), 40)
        self.assertEqual(sum(v["layers"] == ("F.Cu", "In1.Cu") for v in got), 20)
        self.assertEqual(sum(v["layers"] == ("B.Cu", "In6.Cu") for v in got), 20)


def zone(net: str, layer: str) -> str:
    return (f'\t(zone\n\t\t(net "{net}")\n\t\t(layer "{layer}")\n\t\t(uuid "z-{net}")\n'
            '\t\t(polygon (pts (xy 0 0) (xy 100 0) (xy 100 80) (xy 0 80)))\n\t)')


class UnderPadPourTest(unittest.TestCase):
    """The CM4 board's first 8-layer route stopped here: the helper put a
    via in every GND pad and counted pads, the routing helper counted nets."""

    def test_a_pad_poured_on_its_own_layer_gets_no_via(self):
        board, pads = under_pad_board(extra=zone("S1", "F.Cu") + "\n" + zone("S2", "In1.Cu"))
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 0, done.stderr)
        nets = {v["net"] for v in blind_vias(out)}
        self.assertNotIn(1, nets, "S1 is poured on F.Cu, the pad's layer")
        self.assertIn(2, nets, "S2's pour is on In1.Cu, not the pad's layer")
        self.assertEqual(len(blind_vias(out)), len(pads) - 1)
        self.assertIn('"escaped": 39', done.stdout)
        self.assertIn("no via: S1", done.stdout)

    def test_an_unconnected_pad_gets_no_via(self):
        board, pads = under_pad_board()
        # Pad 3 becomes a no-connect: KiCad writes it as net 0, "".
        board = board.replace('(net 3 "S3")', '(net 0 "")')
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertNotIn(0, {v["net"] for v in blind_vias(out)})
        self.assertEqual(len(blind_vias(out)), len(pads) - 1)
        self.assertIn('"escaped": 39', done.stdout)


class UnderPadRefusalTest(unittest.TestCase):
    def test_a_dielectric_thicker_than_the_drill_is_refused(self):
        # In1-In2 at 0.2 mm: a 0.1 mm laser step through it is 2:1.
        board, _ = under_pad_board([0.1, 0.2, 0.1, 0.72, 0.1, 0.2, 0.1])
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("In1.Cu-In2.Cu is 0.200 mm thick", done.stderr)

    def test_a_dielectric_below_the_target_is_not_judged(self):
        # The core under In3 is thick, and the via never crosses it.
        board, _ = under_pad_board([0.1, 0.1, 0.1, 1.2, 0.1, 0.1, 0.1])
        done, _ = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_thick_top_dielectric_is_refused(self):
        # F.Cu-In1.Cu is the first child of `(stackup`; it was once skipped by
        # the parser, so a 2:1 top step passed unchecked.
        board, _ = under_pad_board([0.2, 0.1, 0.1, 0.72, 0.1, 0.1, 0.1])
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("F.Cu-In1.Cu is 0.200 mm thick", done.stderr)

    def test_a_board_without_a_stackup_is_refused(self):
        # absmach/synth#574 review: with no stackup there is no dielectric
        # thickness to hold the 1:1 laser limit against, so the escape must
        # fail closed instead of writing an unchecked blind via.
        board, _ = connector_board(stack=STACK8)
        self.assertNotIn("(stackup", board)
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("declares no stackup", done.stderr)

    def test_a_stackup_missing_a_crossed_dielectric_is_refused(self):
        # Only the first dielectric is declared: In1-In2 is crossed but has
        # no thickness, so it cannot be checked either.
        board, _ = under_pad_board([0.1])
        done, out = run(board, *UNDER_PAD, layers=ESCAPE_LAYERS)
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("no dielectric between In1.Cu and In2.Cu", done.stderr)

    def test_no_inner_layer_declared_is_refused(self):
        board, _ = under_pad_board()
        done, out = run(board, *UNDER_PAD, layers=("F.Cu", "B.Cu"))
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertIn("none of the escape's layers", done.stderr)

    def test_a_foreign_track_on_a_layer_the_via_crosses_fails_the_pad(self):
        # A track on In2 -- crossed by the via, not one of its ends -- running
        # past pad 5's centre.
        _, pads = under_pad_board()
        pad = pads[4]
        track = (f'\t(segment (start {pad["x"] - 0.05:.4f} {pad["y"] - 1:.4f}) '
                 f'(end {pad["x"] - 0.05:.4f} {pad["y"] + 1:.4f}) (width 0.1) '
                 '(layer "In2.Cu") (net 999) (uuid "t"))')
        board, _ = under_pad_board(extra=track)
        done, out = run(board, *UNDER_PAD, layers=("In3.Cu",))
        self.assertEqual(done.returncode, 4)
        self.assertIsNone(out)
        self.assertRegex(done.stderr, rf"pad {pad['name']}: via [\d.]+ mm from track")

    def test_the_dogbone_is_unchanged_without_the_flag(self):
        board, _ = connector_board()
        done, out = run(board)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(blind_vias(out), [])
        self.assertTrue(vias(out))


if __name__ == "__main__":
    unittest.main()
