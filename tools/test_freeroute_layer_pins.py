#!/usr/bin/env python3
"""What the Specctra engines are told: layer pins, and only the keepouts that keep out."""

from __future__ import annotations

import re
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
    drop_permissive_rule_areas,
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


if __name__ == "__main__":
    unittest.main()
