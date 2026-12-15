#!/usr/bin/env python3
"""What the Specctra engines are told: layer pins, and only the keepouts that keep out."""

from __future__ import annotations

import re
import subprocess
import sys
import types
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
try:
    import pcbnew

    HAVE_PCBNEW = True
except ImportError:  # the text functions need no KiCad
    pcbnew = sys.modules["pcbnew"] = types.ModuleType("pcbnew")
    HAVE_PCBNEW = False

from freeroute_autoroute import (
    apply_clearances,
    apply_layer_pins,
    area_allowed_nets,
    drop_permissive_rule_areas,
    isolate_nets,
    keep_out_netless_pad_clearances,
    parse_net_layers,
)

# Two classes as KiCad 10's Specctra export writes them.
DSN = """  (network
    (class XTAL XIN XOUT
      (circuit
        (use_via "Via[0-3]_460:200_um")
      )
      (rule
        (width 200)
        (clearance 127)
      )
    )
    (class SIG_SLOW BOOT0 CC1 "NET(1)"
      (circuit
        (use_via "Via[0-3]_460:200_um")
      )
      (rule
        (width 200)
        (clearance 127)
      )
    )
  )
"""


class LayerPinsTest(unittest.TestCase):
    def test_a_pinned_class_may_use_only_its_layers(self):
        out = apply_layer_pins(DSN, {"XIN": ("F.Cu",), "XOUT": ("F.Cu",)})
        xtal = out[out.index("(class XTAL") : out.index("(class SIG_SLOW")]
        self.assertIn("(use_layer F.Cu)", xtal)
        self.assertLess(xtal.index("(use_layer"), xtal.index("(use_via"))
        self.assertNotIn("use_layer", out[out.index("(class SIG_SLOW") :])

    def test_a_class_with_nets_on_different_layers_is_split(self):
        out = apply_layer_pins(
            DSN, {"BOOT0": ("F.Cu", "B.Cu"), "NET(1)": ("F.Cu", "In2.Cu", "B.Cu")}
        )
        self.assertEqual(len(re.findall(r'\(class "?SIG_SLOW', out)), 3, out)
        first = out[out.index("(class SIG_SLOW\n") :]
        self.assertIn("BOOT0", first[: first.index("(use_layer F.Cu B.Cu)")])
        unpinned = out[out.index('(class "SIG_SLOW_layers1"') :]
        self.assertIn("CC1", unpinned[: unpinned.index("(rule")])
        self.assertNotIn("use_layer", unpinned[: unpinned.index("(rule")])
        last = out[out.index('(class "SIG_SLOW_layers2"') :]
        self.assertIn('"NET(1)"', last)
        self.assertIn("(use_layer F.Cu In2.Cu B.Cu)", last)
        # Every net is still in exactly one class, with its own rule.
        for net in ("BOOT0", "CC1", '"NET(1)"'):
            self.assertEqual(out.count(f"\n      {net}\n"), 1, net)
        self.assertEqual(out.count("(width 200)"), 4)

    def test_no_pins_leaves_the_dsn_alone(self):
        self.assertEqual(apply_layer_pins(DSN, {}), DSN)
        self.assertEqual(apply_layer_pins(DSN, {"OTHER": ("F.Cu",)}), DSN)

    def test_pins_compose_with_a_clearance_split(self):
        wider = apply_clearances(DSN, {"CC1": 0.3})
        out = apply_layer_pins(wider, {"CC1": ("B.Cu",)})
        cc1 = out[out.index("CC1") - 40 :]
        self.assertIn("(use_layer B.Cu)", cc1[: cc1.index("(clearance")])
        self.assertIn("(clearance 300)", cc1)

    def test_the_nets_an_area_lets_in(self):
        rules = """(rule "keepout hot_buck keepout other nets' tracks"
  (constraint disallow track)
  (condition "A.insideArea('hot_buck keepout') && A.NetName != 'VIN' && A.NetName != 'SW'"))
(rule "keepout hot_buck keepout other nets' vias"
  (constraint disallow via)
  (condition "A.insideArea('hot_buck keepout') && A.NetName != 'VIN' && A.NetName != 'SW'"))
(rule "netclass PWR stays off In1.Cu"
  (layer "In1.Cu")
  (condition "A.NetClass == 'PWR'")
  (constraint disallow track via))
"""
        self.assertEqual(area_allowed_nets(rules), {"hot_buck keepout": {"VIN", "SW"}})
        self.assertEqual(area_allowed_nets(""), {})

    def test_isolated_nets_get_classes_of_their_own(self):
        out, others = isolate_nets(DSN, {"XIN", "CC1"})
        self.assertEqual(others, ["XTAL", "SIG_SLOW"])
        area = out[out.index('(class "XTAL_AREA"') :]
        self.assertIn("XIN", area[: area.index("(circuit")])
        self.assertNotIn("XOUT", area[: area.index("(circuit")])
        sig = out[out.index('(class "SIG_SLOW_AREA"') :]
        self.assertIn("CC1", sig[: sig.index("(circuit")])
        # every net still in exactly one class, every class with its rule
        for net in ("XIN", "XOUT", "BOOT0", "CC1", '"NET(1)"'):
            self.assertEqual(out.count(f"\n      {net}\n"), 1, net)
        self.assertEqual(out.count("(width 200)"), 4)

    def test_net_layer_arguments(self):
        self.assertEqual(
            parse_net_layers(["XIN=F.Cu", "A=B=F.Cu,B.Cu"]),
            {"XIN": ("F.Cu",), "A=B": ("F.Cu", "B.Cu")},
        )
        with self.assertRaises(SystemExit):
            parse_net_layers(["XIN"])


@unittest.skipUnless(HAVE_PCBNEW, "pcbnew not available")
class RuleAreaTest(unittest.TestCase):
    @staticmethod
    def _area(board, name, *, tracks):
        zone = pcbnew.ZONE(board)
        zone.SetIsRuleArea(True)
        zone.SetZoneName(name)
        zone.SetLayer(pcbnew.F_Cu)
        zone.SetDoNotAllowTracks(tracks)
        zone.SetDoNotAllowVias(tracks)
        zone.SetDoNotAllowPads(False)
        zone.SetDoNotAllowZoneFills(tracks)
        outline = zone.Outline()
        outline.NewOutline()
        for x, y in ((0, 0), (5, 0), (5, 5), (0, 5)):
            outline.Append(pcbnew.FromMM(x), pcbnew.FromMM(y))
        board.Add(zone)

    def test_an_area_that_only_anchors_a_rule_is_not_a_keepout(self):
        board = pcbnew.BOARD()
        self._area(board, "H1 screw head", tracks=True)
        self._area(board, "hot_buck keepout", tracks=False)
        self.assertEqual(drop_permissive_rule_areas(board), ["hot_buck keepout"])
        self.assertEqual([z.GetZoneName() for z in board.Zones()], ["H1 screw head"])


@unittest.skipUnless(HAVE_PCBNEW, "pcbnew not available")
class NetlessPadClearanceTest(unittest.TestCase):
    @staticmethod
    def _fiducial(board, ref, clearance_mm, margin_mm, net=None):
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(ref)
        footprint.SetPosition(pcbnew.VECTOR2I(pcbnew.FromMM(10), pcbnew.FromMM(10)))
        board.Add(footprint)
        pad = pcbnew.PAD(footprint)
        pad.SetNumber("1")
        pad.SetShape(pcbnew.PAD_SHAPE_CIRCLE)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        layers = pcbnew.LSET()
        layers.AddLayer(pcbnew.F_Cu)
        layers.AddLayer(pcbnew.F_Mask)
        pad.SetLayerSet(layers)
        pad.SetSize(pcbnew.VECTOR2I(pcbnew.FromMM(1), pcbnew.FromMM(1)))
        pad.SetPosition(footprint.GetPosition())
        if clearance_mm:
            pad.SetLocalClearance(pcbnew.FromMM(clearance_mm))
        pad.SetLocalSolderMaskMargin(pcbnew.FromMM(margin_mm))
        footprint.Add(pad)
        if net:
            item = pcbnew.NETINFO_ITEM(board, net)
            board.Add(item)
            pad.SetNet(item)

    def test_a_fiducial_keeps_its_ring_clear_of_the_router(self):
        board = pcbnew.BOARD()
        self._fiducial(board, "FID2", 0.6, 0.5)
        self._fiducial(board, "TP1", 0.6, 0.0, net="VIN")  # a net's pad keeps its own rules
        self._fiducial(board, "FID3", None, 0.5)  # no clearance of its own
        self.assertEqual(keep_out_netless_pad_clearances(board), ["FID2.1"])
        (zone,) = list(board.Zones())
        self.assertTrue(zone.GetIsRuleArea() and zone.GetDoNotAllowTracks())
        self.assertEqual([board.GetLayerName(l) for l in zone.GetLayerSet().Seq()], ["F.Cu"])
        box = zone.GetBoundingBox()
        # 0.5 mm pad radius + the larger of 0.6 mm clearance and 0.5 mm mask margin
        self.assertGreaterEqual(pcbnew.ToMM(box.GetWidth()) / 2, 1.1)
        self.assertLess(pcbnew.ToMM(box.GetWidth()) / 2, 1.15)

    def test_both_steps_run_on_a_loaded_board(self):
        # The order main uses, on a board loaded from disk as the helper's is.
        # Dropping a rule area used to free it under the board: the next pad
        # read crashed Python (SIGSEGV) on this board. A child process turns
        # that crash into a failure instead of killing the test run.
        board = (
            Path(__file__).parent.parent
            / "qualification/class-c/multirail-compute-node/kicad/multirail_compute_node.kicad_pcb"
        )
        code = (
            "import gc, sys; sys.path.insert(0, sys.argv[1]);"
            "import pcbnew, freeroute_autoroute as fa;"
            "b = pcbnew.LoadBoard(sys.argv[2]);"
            "print(fa.drop_permissive_rule_areas(b)); gc.collect();"
            "print(sorted({type(p).__name__ for p in b.GetPads()}));"
            "print(fa.keep_out_netless_pad_clearances(b))"
        )
        run = subprocess.run(
            [sys.executable, "-c", code, str(Path(__file__).parent), str(board)],
            capture_output=True,
            text=True,
            timeout=120,
        )
        self.assertEqual(run.returncode, 0, run.stderr[-2000:])
        lines = [line for line in run.stdout.splitlines() if line.startswith("[")]
        self.assertEqual(lines[0], "['hot_buck keepout']")
        self.assertEqual(lines[1], "['PAD']")
        self.assertIn("FID2", lines[2])

if __name__ == "__main__":
    unittest.main()
