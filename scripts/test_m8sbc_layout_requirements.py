#!/usr/bin/env python3
"""Tests for generated mainboard layout requirements."""

import unittest

from run_m8sbc_mainboard_qualification import mounting_holes_placed_near_distinct_corners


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
        holes = mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 165, 165)
        self.assertEqual(set(holes), {"H1", "H2", "H3", "H4"})
        self.assertEqual(holes["H1"], {"x_mm": 4.5, "y_mm": 6.36})

    def test_missing_hole_fails(self):
        with self.assertRaisesRegex(ValueError, "missing mounting-hole parts"):
            mounting_holes_placed_near_distinct_corners(self.parts[:-1], self.placement, 165, 165)

    def test_duplicate_corner_fails(self):
        self.placement["components"]["H4"] = {"x": 6.0, "y": 7.0}
        with self.assertRaisesRegex(ValueError, "multiple mounting holes"):
            mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 165, 165)

    def test_hole_outside_corner_zone_fails(self):
        self.placement["components"]["H3"] = {"x": 90.0, "y": 90.0}
        with self.assertRaisesRegex(ValueError, "not near a board corner"):
            mounting_holes_placed_near_distinct_corners(self.parts, self.placement, 165, 165)


if __name__ == "__main__":
    unittest.main()
