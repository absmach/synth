#!/usr/bin/env python3
"""Run: python3 tools/test_freeroute_open_only.py

`--open-only` locks the board's copper and routes what is open. The helper
fan-out that runs before the route must then touch pads on open nets only.
"""

import os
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


def build(path, open_net=True):
    """A ground pour with a connected ground pin between two signal pins
    (fine pitch), a connected far ground pad, a routed signal net, and, with
    `open_net`, a net `OPEN` whose two pads have no copper between them."""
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
    def fanout(self, path, open_only, everywhere=False):
        import freeroute_autoroute as router

        board = pcbnew.LoadBoard(str(path))
        router.lock_copper(board) if open_only else None
        grounds = {zone.GetNetCode() for zone in board.Zones()}
        codes = router.open_net_codes(board) if open_only else None
        before = copper(board)
        old = os.environ.get("SYNTH_GROUND_FANOUT_ALL")
        os.environ["SYNTH_GROUND_FANOUT_ALL"] = "1" if everywhere else "0"
        try:
            with redirect_stdout(StringIO()):
                router.preroute_fanout(board, grounds, router.no_via_classes(str(path)), codes)
        finally:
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


if __name__ == "__main__":
    unittest.main()
