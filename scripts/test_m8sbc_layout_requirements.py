#!/usr/bin/env python3
"""Tests for generated mainboard layout requirements."""

import os
import sys
import tomllib
import unittest

from run_mcp_prompt_qualification import MINI_ITX_HOLES_MM, placement_sidecar_text
from run_m8sbc_mainboard_qualification import (
    mounting_holes_match_mini_itx,
    mounting_holes_placed_near_distinct_corners,
    run_stage,
)
from verify_kicad_parity import plan_bindings


class KiCadParityTests(unittest.TestCase):
    def test_plan_preserves_connected_endpoints_and_assigns_singletons(self):
        endpoints = frozenset({("U1", "2"), ("U2", "5")})
        actual = {"/CPU/CLK": endpoints}
        expected = {
            "{slash}CPU{slash}CLK": endpoints,
            "unconnected-(U1-TEST-Pad3)": frozenset({("U1", "3")}),
        }
        self.assertEqual(
            plan_bindings(actual, expected),
            (
                {"/CPU/CLK": "{slash}CPU{slash}CLK"},
                {"unconnected-(U1-TEST-Pad3)": ("U1", "3")},
            ),
        )

    def test_matching_spelling_cannot_override_a_disconnected_endpoint(self):
        actual = {"/CPU/CLK": frozenset({("U1", "2"), ("U2", "6")})}
        expected = {"{slash}CPU{slash}CLK": frozenset({("U1", "2"), ("U2", "5")})}
        with self.assertRaisesRegex(ValueError, "PCB endpoints differ"):
            plan_bindings(actual, expected)


class QualificationStageTests(unittest.TestCase):
    def test_large_output_does_not_stall_the_child(self):
        result = run_stage(
            [
                sys.executable, "-c",
                "import sys; sys.stderr.write('e' * 131072); print('x' * 131072)",
            ],
            timeout=5,
            env=dict(os.environ),
        )
        self.assertEqual(result["exit_code"], 0)
        self.assertFalse(result["timed_out"])
        self.assertEqual(result["stdout"], "x" * 131072 + "\n")
        self.assertEqual(result["stderr_tail"], "e" * 4000)


class MountingHoleLayoutTests(unittest.TestCase):
    def setUp(self):
        self.parts = [
            {"refdes": refdes, "kind": "mounting_hole"}
            for refdes in ("H1", "H2", "H3", "H4")
        ]
        self.placement = {
            "components": {
                "H1": {"x": 4.5, "y": 6.36},
                "H2": {"x": 158.5, "y": 6.36},
                "H3": {"x": 158.5, "y": 153.36},
                "H4": {"x": 5.5, "y": 153.36},
            }
        }

    def test_four_imported_holes_at_distinct_corners_are_reported(self):
        holes = mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 160, 160)
        self.assertEqual(set(holes), {"H1", "H2", "H3", "H4"})
        self.assertEqual(holes["H1"], {"x_mm": 4.5, "y_mm": 6.36})

    def test_missing_hole_fails(self):
        with self.assertRaisesRegex(ValueError, "missing mounting-hole parts"):
            mounting_holes_placed_near_distinct_corners(self.parts[:-1], self.placement, 160, 160)

    def test_duplicate_corner_fails(self):
        self.placement["components"]["H4"] = {"x": 6.0, "y": 7.0}
        with self.assertRaisesRegex(ValueError, "multiple mounting holes"):
            mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 160, 160)

    def test_hole_outside_corner_zone_fails(self):
        self.placement["components"]["H3"] = {"x": 90.0, "y": 90.0}
        with self.assertRaisesRegex(ValueError, "not near a board corner"):
            mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 160, 160)

    def test_standard_mini_itx_c_f_h_j_positions_are_reported(self):
        self.placement["components"] = {
            "H1": {"x": 6.35, "y": 4.90},
            "H2": {"x": 163.83, "y": 4.90},
            "H4": {"x": 6.35, "y": 136.98},
            "H3": {"x": 163.83, "y": 159.84},
        }
        holes = mounting_holes_match_mini_itx(self.parts, self.placement)
        self.assertEqual(
            {ref: item["mini_itx_mounting_hole"] for ref, item in holes.items()},
            {"H1": "C", "H2": "F", "H4": "H", "H3": "J"},
        )

    def test_nonstandard_mini_itx_hole_position_fails(self):
        self.placement["components"] = {
            ref: {"x": x, "y": y} for ref, (x, y) in MINI_ITX_HOLES_MM.items()
        }
        self.placement["components"]["H4"]["y"] = 153.0
        with self.assertRaisesRegex(ValueError, "Mini-ITX hole H"):
            mounting_holes_match_mini_itx(self.parts, self.placement)

    def test_mini_itx_sidecar_overrides_agent_holes_with_standard_pattern(self):
        ir = {"components": [{"refdes": ref, "kind": "mounting_hole"} for ref in ("H1", "H2", "H3", "H4")]}
        placement = {
            "component_placements": [
                {"id": i, "rotation": "Zero", "layer": "Top", "center": {"x_nm": 50_000_000, "y_nm": 50_000_000}}
                for i in range(4)
            ]
        }
        sidecar = tomllib.loads(placement_sidecar_text(placement, ir, 170.0, 170.0, "mini-itx"))
        self.assertEqual(
            {ref: (entry["x"], entry["y"]) for ref, entry in sidecar["components"].items()},
            MINI_ITX_HOLES_MM,
        )
        self.assertTrue(all(item["source"] == "imported" for item in sidecar["components"].values()))

    def test_mini_itx_rejects_nonstandard_outline(self):
        with self.assertRaisesRegex(ValueError, "Mini-ITX requires"):
            placement_sidecar_text({"component_placements": []}, {"components": []}, 160, 160, "mini-itx")


if __name__ == "__main__":
    unittest.main()
