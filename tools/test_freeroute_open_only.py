#!/usr/bin/env python3
"""Run: python3 tools/test_freeroute_open_only.py

`--open-only` locks the board's copper and routes what is open. The helper
fan-out that runs before the route must then touch pads on open nets only.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

try:
    import pcbnew
except ImportError:  # KiCad's Python bindings are optional on dev machines
    pcbnew = None

sys.path.insert(0, str(Path(__file__).parent))


def mm(value):
    return pcbnew.FromMM(value)


def point(x, y):
    return pcbnew.VECTOR2I(mm(x), mm(y))


def add_pad(board, ref, number, x, y, net, size=(0.4, 0.8)):
    footprint = next((f for f in board.GetFootprints() if f.GetReference() == ref), None)
    if footprint is None:
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(ref)
        footprint.SetPosition(point(x, y))
        board.Add(footprint)
    pad = pcbnew.PAD(footprint)
    pad.SetNumber(number)
    pad.SetShape(pcbnew.PAD_SHAPE_RECT)
    pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
    pad.SetLayerSet(pad.SMDMask())
    pad.SetSize(point(*size))
    pad.SetPosition(point(x, y))
    pad.SetNet(net)
    footprint.Add(pad)


def add_track(board, net, x1, y1, x2, y2):
    track = pcbnew.PCB_TRACK(board)
    track.SetLayer(pcbnew.F_Cu)
    track.SetNet(net)
    track.SetWidth(mm(0.2))
    track.SetStart(point(x1, y1))
    track.SetEnd(point(x2, y2))
    board.Add(track)


def add_ring(board, net, cx, cy, half):
    """Four tracks round (cx, cy): the pad inside has no room for a via beside it."""
    corners = ((cx - half, cy - half), (cx + half, cy - half), (cx + half, cy + half), (cx - half, cy + half))
    for a, b in zip(corners, corners[1:] + corners[:1]):
        add_track(board, net, *a, *b)


def build(path, open_net=True, boxed=False):
    """A ground pour with a connected ground pin between two signal pins
    (fine pitch), a connected far ground pad, a routed signal net, and, with
    `open_net`, a net `OPEN` whose two pads have no copper between them.
    With `boxed`, one pad of each of GND (tied to the pour by a via beside it)
    and OPEN sits inside a ring of SIG tracks: only a via in the pad is left."""
    board = pcbnew.BOARD()
    nets = {}
    for name in ("GND", "SIG", "OPEN"):
        nets[name] = pcbnew.NETINFO_ITEM(board, name)
        board.Add(nets[name])
    for layer in (pcbnew.F_Cu, pcbnew.B_Cu):
        zone = pcbnew.ZONE(board)
        zone.SetLayer(layer)
        zone.SetNet(nets["GND"])
        zone.SetLocalClearance(mm(0.2))
        zone.SetPadConnection(pcbnew.ZONE_CONNECTION_FULL)
        outline = zone.Outline()
        outline.NewOutline()
        for x, y in ((0, 0), (30, 0), (30, 30), (0, 30)):
            outline.Append(mm(x), mm(y))
        board.Add(zone)
    add_pad(board, "U1", "1", 9.4, 10, nets["SIG"])
    add_pad(board, "U1", "2", 10, 10, nets["GND"])
    add_pad(board, "U1", "3", 10.6, 10, nets["SIG"])
    add_pad(board, "C1", "1", 20, 5, nets["GND"], (1, 1))
    for a, b in (((9.4, 10), (9.4, 8)), ((9.4, 8), (10.6, 8)), ((10.6, 8), (10.6, 10))):
        add_track(board, nets["SIG"], *a, *b)
    tie = pcbnew.PCB_VIA(board)
    tie.SetPosition(point(2, 2))
    tie.SetViaType(pcbnew.VIATYPE_THROUGH)
    tie.SetWidth(pcbnew.F_Cu, mm(0.6))
    tie.SetDrill(mm(0.3))
    tie.SetNet(nets["GND"])
    board.Add(tie)
    if open_net:
        add_pad(board, "R1", "1", 20, 20, nets["OPEN"], (1, 1))
        add_pad(board, "R1", "2", 25, 20, nets["OPEN"], (1, 1))
    if boxed:
        # The open-pad fan-out looks for room inside the board outline.
        edge = pcbnew.PCB_SHAPE(board)
        edge.SetShape(pcbnew.SHAPE_T_RECT)
        edge.SetLayer(pcbnew.Edge_Cuts)
        edge.SetStart(point(0, 0))
        edge.SetEnd(point(30, 30))
        board.Add(edge)
        add_pad(board, "C2", "1", 10, 20, nets["GND"], (0.9, 0.9))
        add_ring(board, nets["SIG"], 10, 20, 1.3)
        beside = pcbnew.PCB_VIA(board)
        beside.SetPosition(point(10.75, 20))
        beside.SetViaType(pcbnew.VIATYPE_THROUGH)
        beside.SetWidth(pcbnew.F_Cu, mm(0.3))
        beside.SetDrill(mm(0.2))
        beside.SetNet(nets["GND"])
        board.Add(beside)
        if open_net:
            add_ring(board, nets["SIG"], 20, 20, 1.0)
    pcbnew.SaveBoard(str(path), board)


def build_pour(path, rings, extra=()):
    """A ground pour on both layers with, for each ring (x, y, half), a ground
    pad inside a ring of SIG tracks on F.Cu: its piece of the pour is cut off
    from the net, as nothing ties it to B.Cu. `extra` is more SIG tracks."""
    board = pcbnew.BOARD()
    gnd, sig = pcbnew.NETINFO_ITEM(board, "GND"), pcbnew.NETINFO_ITEM(board, "SIG")
    board.Add(gnd)
    board.Add(sig)
    for layer in (pcbnew.F_Cu, pcbnew.B_Cu):
        zone = pcbnew.ZONE(board)
        zone.SetLayer(layer)
        zone.SetNet(gnd)
        zone.SetLocalClearance(mm(0.2))
        zone.SetPadConnection(pcbnew.ZONE_CONNECTION_FULL)
        outline = zone.Outline()
        outline.NewOutline()
        for x, y in ((0, 0), (40, 0), (40, 40), (0, 40)):
            outline.Append(mm(x), mm(y))
        board.Add(zone)
    for n, (x, y, half) in enumerate(rings, start=1):
        add_pad(board, f"C{n}", "1", x, y, gnd, (0.9, 0.9))
        add_ring(board, sig, x, y, half)
    for a in extra:
        add_track(board, sig, *a[0], *a[1])
    pcbnew.SaveBoard(str(path), board)


def copper(board):
    """Every track, via and zone as (class, uuid, where, layer, net, width)."""
    items = []
    for item in board.GetTracks():
        items.append(
            (
                item.GetClass(),
                item.m_Uuid.AsString(),
                tuple(item.GetStart()) + tuple(item.GetEnd()),
                item.GetLayer(),
                item.GetNetname(),
                item.GetWidth(),
            )
        )
    for zone in board.Zones():
        items.append(("ZONE", zone.m_Uuid.AsString(), (), zone.GetFirstLayer(), zone.GetNetname(), 0))
    return sorted(items)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class OpenOnlyFanout(unittest.TestCase):
    def fanout(self, path, open_only, everywhere=False, small_via=False):
        import freeroute_autoroute as router

        board = pcbnew.LoadBoard(str(path))
        if small_via:
            # The class asks for a via smaller than the helper's: a pad with no
            # room beside it gets one in the pad, where the process fills it.
            default = board.GetAllNetClasses()["Default"]
            default.SetViaDiameter(mm(0.4))
            default.SetViaDrill(mm(0.2))
        router.lock_copper(board) if open_only else None
        grounds = {zone.GetNetCode() for zone in board.Zones()}
        codes = router.open_net_codes(board) if open_only else None
        before = copper(board)
        old = os.environ.get("SYNTH_GROUND_FANOUT_ALL")
        os.environ["SYNTH_GROUND_FANOUT_ALL"] = "1" if everywhere else "0"
        router.use_filled_via_in_pad(small_via)
        try:
            with redirect_stdout(StringIO()):
                router.preroute_fanout(board, grounds, router.no_via_classes(str(path)), codes)
        finally:
            router.use_filled_via_in_pad(False)
            if old is None:
                del os.environ["SYNTH_GROUND_FANOUT_ALL"]
            else:
                os.environ["SYNTH_GROUND_FANOUT_ALL"] = old
        after = copper(board)
        added = [item for item in after if item not in before]
        return board, before, after, added

    def test_the_normal_route_still_lays_the_ground_fanout(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build(path)
            _, _, _, added = self.fanout(path, open_only=False)
            self.assertTrue(any(item[0] == "PCB_VIA" for item in added), added)

    def test_only_the_net_with_an_open_connection_is_named(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build(path)
            board = pcbnew.LoadBoard(str(path))
            names = {board.FindNet(c).GetNetname() for c in router.open_net_codes(board)}
            self.assertEqual(names, {"OPEN"})

    def test_unrelated_copper_is_left_as_it_was(self):
        for everywhere in (False, True):
            with self.subTest(everywhere=everywhere), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "board.kicad_pcb"
                build(path)
                board, before, after, added = self.fanout(path, True, everywhere)
                self.assertEqual(added, [])
                self.assertEqual(before, after)

    def test_nothing_is_laid_when_no_net_is_open(self):
        for everywhere in (False, True):
            with self.subTest(everywhere=everywhere), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "board.kicad_pcb"
                build(path, open_net=False)
                _, before, after, added = self.fanout(path, True, everywhere)
                self.assertEqual((added, before), ([], after))

    def test_pads_are_cut_to_the_open_nets(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build(path)
            board = pcbnew.LoadBoard(str(path))
            codes = router.open_net_codes(board)
            names = {"U1.2", "C1.1", "R1.1"}
            self.assertEqual(router.on_open_nets(board, names, codes), {"R1.1"})
            self.assertEqual(router.on_open_nets(board, names, None), names)
            self.assertEqual(router.on_open_nets(board, names, set()), set())

    def test_a_via_in_pad_goes_to_a_boxed_pad_on_an_open_net_only(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build(path, boxed=True)
            board, _, _, added = self.fanout(path, False, small_via=True)
            near = lambda item, x, y: abs(item[2][0] - mm(x)) < mm(0.1) and abs(item[2][1] - mm(y)) < mm(0.1)
            vias = [item for item in added if item[0] == "PCB_VIA"]
            # Normal mode: both boxed pads get one, so the pads are the test's subject.
            self.assertTrue(any(near((0, 0, v[2][:2]), 10, 20) for v in vias), vias)
            self.assertTrue(any(near((0, 0, v[2][:2]), 20, 20) for v in vias), vias)

            board, before, after, added = self.fanout(path, True, small_via=True)
            self.assertEqual(
                {board.FindNet(c).GetNetname() for c in router.open_net_codes(pcbnew.LoadBoard(str(path)))},
                {"OPEN"},
            )
            vias = [item for item in added if item[0] == "PCB_VIA"]
            self.assertEqual(len(vias), 1, added)
            self.assertEqual(vias[0][4], "OPEN")
            self.assertTrue(near((0, 0, vias[0][2][:2]), 20, 20), vias)
            # The connected ground pad at (10, 20) got nothing.
            self.assertEqual([i for i in after if i not in before and i[4] == "GND"], [])

    def test_the_repair_loop_adds_only_pads_on_open_nets(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build(path, boxed=True)
            board = pcbnew.LoadBoard(str(path))
            grounds = {zone.GetNetCode() for zone in board.Zones()}
            codes = router.open_net_codes(board)
            cut_off = ["C2.1", "R1.1"]
            args = (board, cut_off, ["U1.2"], codes, set(), grounds)
            self.assertEqual(router.reroute_additions(*args, False), {"R1.1"})
            # Every surface ground pad is asked for too, still cut to open nets.
            self.assertEqual(router.reroute_additions(*args, True), {"R1.1"})
            # A pad already done is not added again.
            self.assertEqual(
                router.reroute_additions(board, cut_off, [], codes, {"R1.1"}, grounds, False), set()
            )
            # Normal mode (no open-net cut) keeps everything, ground sweep included.
            normal = router.reroute_additions(board, cut_off, ["U1.2"], None, {"U1.2"}, grounds, True)
            self.assertEqual(normal, {"C2.1", "R1.1", "C1.1", "U1.2"} - {"U1.2"})

    def stitch(self, path, before=None):
        import freeroute_autoroute as router

        with redirect_stdout(StringIO()) as out:
            added, left = router.stitch_floating_pour(str(path), leave_alone=before)
        return added, left, out.getvalue()

    def recorded(self, path):
        import freeroute_autoroute as router

        return router.floating_outlines(pcbnew.LoadBoard(str(path)))

    def test_a_pour_cut_off_before_the_route_gets_no_via_in_open_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_pour(path, [(10, 10, 2.5)])
            before = self.recorded(path)
            self.assertEqual(len(before), 1)
            added, left, out = self.stitch(path)  # normal mode: stitched
            self.assertEqual((len(added), left), (1, 0))
            build_pour(path, [(10, 10, 2.5)])
            added, left, out = self.stitch(path, before)
            self.assertEqual((added, left), ([], 0))
            self.assertIn("left as it was", out)

    def test_a_pour_the_route_cuts_off_is_still_stitched_in_open_only(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_pour(path, [])
            before = self.recorded(path)
            self.assertEqual(before, [])
            build_pour(path, [(10, 10, 2.5)])  # the route's new tracks cut a piece
            added, left, _ = self.stitch(path, before)
            self.assertEqual((len(added), left), (1, 0))

    def test_a_pour_reshaped_by_new_copper_is_still_the_old_defect(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_pour(path, [(10, 10, 2.5)])
            before = self.recorded(path)
            # New track inside the ring: the piece is reshaped, not newly cut.
            build_pour(path, [(10, 10, 2.5)], extra=[((8.5, 8.5), (8.5, 11.5))])
            added, left, _ = self.stitch(path, before)
            self.assertEqual((added, left), ([], 0))

    def test_only_the_new_piece_is_stitched_beside_an_old_one(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_pour(path, [(10, 10, 2.5)])
            before = self.recorded(path)
            build_pour(path, [(10, 10, 2.5), (25, 25, 2.5)])
            added, left, _ = self.stitch(path, before)
            self.assertEqual(left, 0)
            self.assertEqual(len(added), 1)
            x, y = added[0]
            self.assertTrue(22 < x < 28 and 22 < y < 28, added)

    def test_the_postprocess_leaves_a_recorded_pour_alone_in_open_only(self):
        import json
        import subprocess

        script = str(Path(__file__).parent / "freeroute_postprocess.py")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_pour(path, [(10, 10, 2.5)])
            record = Path(tmp) / "before.json"
            record.write_text(json.dumps(self.recorded(path)))
            stitched = {}
            for flag in ((), ("--open-only", "--floating-before", str(record))):
                build_pour(path, [(10, 10, 2.5)])
                run = subprocess.run(
                    [sys.executable, script, str(path), *flag], capture_output=True, text=True
                )
                self.assertEqual(run.returncode, 0, run.stderr[-500:])
                stitched[flag] = json.loads(run.stdout.strip().splitlines()[-1])["stitch_vias"]
        self.assertEqual(list(stitched.values()), [1, 0])

    def test_the_postprocess_ties_no_ground_pad_in_open_only(self):
        import json
        import subprocess

        script = str(Path(__file__).parent / "freeroute_postprocess.py")
        ties = {}
        for flag in ((), ("--open-only",)):
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "board.kicad_pcb"
                build(path)
                run = subprocess.run(
                    [sys.executable, script, str(path), *flag], capture_output=True, text=True
                )
                self.assertEqual(run.returncode, 0, run.stderr[-500:])
                ties[flag] = json.loads(run.stdout.strip().splitlines()[-1])["ground_vias"]
        self.assertGreater(ties[()], 0)
        self.assertEqual(ties[("--open-only",)], 0)


# Stands in for the router. Keeps each DSN it is given. The first run lays
# nothing; the second lays OPEN straight across and moves SIG aside.
STUB_ROUTER = """#!{python}
import shutil, sys
from pathlib import Path

args = sys.argv
dsn, ses = args[args.index("-de") + 1], args[args.index("-do") + 1]
log = Path({log!r})
run = len(list(log.glob("*.dsn")))
shutil.copyfile(dsn, log / f"{{run}}.dsn")


def wire(*points):
    # SES units of 0.1 um, y negated.
    xy = " ".join(f"{{round(x * 10000)}} {{round(-y * 10000)}}" for x, y in points)
    return f"(wire (path F.Cu 2000 {{xy}}))"


nets = ""
if run:
    nets = f"(net OPEN {{wire((13, 10), (17, 10))}})"
    nets += f"(net SIG {{wire((15, 5), (22, 5), (22, 15), (15, 15))}})"
Path(ses).write_text(f"(session s (routes (resolution um 10) (network_out {{nets}})))")
print(f"final score: 1.0 ({{0 if run else 1}} unrouted)")
"""


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class OpenOnlyRepair(unittest.TestCase):
    """The whole `--open-only` run: a track of SIG stands between the two pads
    of OPEN, and the first route leaves them open."""

    def test_a_repair_moves_an_existing_track(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            board = pcbnew.BOARD()
            nets = {}
            for name in ("SIG", "OPEN"):
                nets[name] = pcbnew.NETINFO_ITEM(board, name)
                board.Add(nets[name])
            add_pad(board, "R1", "1", 13, 10, nets["OPEN"], (1, 1))
            add_pad(board, "R2", "1", 17, 10, nets["OPEN"], (1, 1))
            add_pad(board, "R3", "1", 15, 5, nets["SIG"], (1, 1))
            add_pad(board, "R4", "1", 15, 15, nets["SIG"], (1, 1))
            add_track(board, nets["SIG"], 15, 5, 15, 15)
            edge = pcbnew.PCB_SHAPE(board)
            edge.SetShape(pcbnew.SHAPE_T_RECT)
            edge.SetLayer(pcbnew.Edge_Cuts)
            edge.SetStart(point(0, 0))
            edge.SetEnd(point(30, 20))
            board.Add(edge)
            source, routed, report = tmp / "in.kicad_pcb", tmp / "out.kicad_pcb", tmp / "report.json"
            pcbnew.SaveBoard(str(source), board)
            stub = tmp / "router.py"
            stub.write_text(STUB_ROUTER.format(python=sys.executable, log=str(tmp)))
            stub.chmod(0o755)

            run = subprocess.run(
                [sys.executable, str(Path(__file__).with_name("freeroute_autoroute.py")),
                 str(source), str(routed), "--open-only", "--binary", str(stub),
                 "--engine-name", "stub", "--report", str(report)],
                capture_output=True, text=True,
            )
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)

            def sig_wiring(n):
                text = (tmp / f"{n}.dsn").read_text()
                return [line for line in text.splitlines() if "(wire" in line or "(type" in line]

            self.assertTrue((tmp / "1.dsn").exists(), run.stdout)
            # Fixed for the first route, free to be taken up in the repair.
            self.assertIn("(type fix)", "\n".join(sig_wiring(0)))
            self.assertNotIn("(type fix)", "\n".join(sig_wiring(1)))
            self.assertIn("(wire", "\n".join(sig_wiring(1)))
            # The old SIG track is gone, not merged beside the new one.
            ends = sorted(
                (item.GetNetname(), *(tuple(round(v / 1e6, 1) for v in p)
                                      for p in sorted((tuple(item.GetStart()), tuple(item.GetEnd())))))
                for item in pcbnew.LoadBoard(str(routed)).GetTracks()
            )
            self.assertEqual(
                ends,
                [
                    ("OPEN", (13.0, 10.0), (17.0, 10.0)),
                    ("SIG", (15.0, 5.0), (22.0, 5.0)),
                    ("SIG", (15.0, 15.0), (22.0, 15.0)),
                    ("SIG", (22.0, 5.0), (22.0, 15.0)),
                ],
            )

if __name__ == "__main__":
    unittest.main()
