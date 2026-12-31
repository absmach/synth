#!/usr/bin/env python3
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check_qualification_packages import check_prototype_manifest, placement_problems

PCB = """(kicad_pcb
\t(footprint "R_0603"
\t\t(layer "F.Cu")
\t\t(at 10 20 90)
\t\t(property "Reference" "R1" (at 0 -1.4 0))
\t\t(pad "1" smd rect (at -0.8 0 90) (size 0.8 0.9))
\t)
\t(footprint
\t\t"JST_XH"
\t\t(at 7.15 31.75)
\t\t(property
\t\t\t"Reference"
\t\t\t"J1"
\t\t)
\t)
)
"""


def cpl(*rows):
    header = "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer"
    return "\n".join([header, *rows]) + "\n"


class PlacementFrameTests(unittest.TestCase):
    def test_accepts_the_gerber_frame_and_an_assemblers_offset(self):
        rows = cpl('"R1","1k","R",10.000,-20.000,90,"Top"', "J1,,,8.65,-31.75,180,Top")
        self.assertEqual(placement_problems(rows, PCB), [])

    def test_refuses_the_board_frame(self):
        rows = cpl('"R1","1k","R",10.000,20.000,90,"Top"', "J1,,,7.15,-31.75,0,Top")
        (problem,) = placement_problems(rows, PCB)
        self.assertIn("1 of 2 part(s) more than 2.0 mm", problem)
        self.assertIn("R1", problem)

    def test_refuses_an_excessive_x_offset(self):
        (problem,) = placement_problems(cpl("J1,,,12.23,-31.75,180,Top"), PCB)
        self.assertIn("J1 5.08 mm", problem)

    def test_refuses_an_excessive_y_offset_in_the_gerber_frame(self):
        (problem,) = placement_problems(cpl("J1,,,7.15,-35.50,180,Top"), PCB)
        self.assertIn("J1 3.75 mm", problem)

    def test_refuses_a_part_the_board_does_not_hold(self):
        (problem,) = placement_problems(cpl("R9,,,1,-1,0,Top"), PCB)
        self.assertIn("R9", problem)

    def test_refuses_an_empty_file(self):
        self.assertEqual(
            placement_problems(cpl(), PCB), ["fab/cpl.csv lists no parts"]
        )


class PrototypePackageTests(unittest.TestCase):
    def test_microatx_prototype_is_hash_bound_without_a_fab_bundle(self):
        manifest = (
            Path(__file__).resolve().parents[1]
            / "qualification/platforms/intel-coffee-lake-i5-9400-rtx-4060/prototype/manifest.toml"
        )
        self.assertEqual(check_prototype_manifest(manifest), [])


if __name__ == "__main__":
    unittest.main()
