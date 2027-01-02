#!/usr/bin/env python3
"""Run: python3 tools/test_import_freerouting_ses_text.py"""

import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("import_freerouting_ses_text.py")
sys.path.insert(0, str(SCRIPT.parent))
import import_freerouting_ses_text as importer  # noqa: E402

BOARD = '(kicad_pcb\n\t(net 0 "")\n\t(net 1 "A")\n\t(net 2 "B")\n)\n'

ZONE = '(zone (net 0) (layer "F.Cu") (polygon (pts (xy 0 0) (xy 1 0) (xy 1 1))))'

SES = """(session board.ses
  (routes
    (resolution um 10)
    (network_out
      (net A
        (wire (path F.Cu 1270 0 0 100000 0))
        (wire (path F.Cu 1270 0 0 100000 0))
        (via "Via[0-1]_600:300_um" 100000 0)
      )
      (net B
        (wire (path In1.Cu 2420 0 10000 100000 10000))
      )
    )
  )
)
"""


def run_importer(
    directory: Path, name: str, board_text: str = BOARD, extra: tuple[str, ...] = ()
) -> str:
    board = directory / "board.kicad_pcb"
    ses = directory / "board.ses"
    out = directory / name
    board.write_text(board_text)
    ses.write_text(SES)
    subprocess.run(
        [sys.executable, str(SCRIPT), str(board), str(ses), str(out), *extra],
        check=True,
        capture_output=True,
    )
    return out.read_text()


class ViaSize(unittest.TestCase):
    def test_a_via_keeps_the_size_it_was_routed_with(self):
        # Every via but the 0.8 mm one was written as 0.6 mm. A dense board
        # routed with 0.46 mm vias came out with 89 clearance errors.
        for name, size in (
            ("Via[0-5]_460:200_um", ("0.46", "0.2")),
            ("Via[0-1]_600:300_um", ("0.6", "0.3")),
            ("Via[0-1]_800:400_um", ("0.8", "0.4")),
        ):
            self.assertEqual(importer.via_size(name), size)
        with self.assertRaises(SystemExit):
            importer.via_size("Via")


class FractionalCoordinates(unittest.TestCase):
    def test_a_fractional_ses_unit_is_read_rather_than_rejected(self):
        # FreeRouting 2.5.0 and later can place a wire point on half a SES
        # unit. `int()` rejects the literal outright, so the whole session
        # failed to parse and the route was reported as a crash with no copper
        # -- while the engine had in fact routed the board. A unit is 0.1 um,
        # so the fraction is below the precision the importer writes out.
        ses = (
            "(session board.ses\n"
            "  (routes\n"
            "    (resolution um 10)\n"
            "    (network_out\n"
            "      (net A\n"
            "        (wire (path F.Cu 1270 0 0"
            " 80207.500000000000000000000000 -12.5))\n"
            "      )\n"
            "    )\n"
            "  )\n"
            ")\n"
        )
        records = importer.route_records(ses, {"A": 1})
        self.assertEqual(len(records), 1)
        # 80207.5 units at 0.1 um is 8.02075 mm, rounded to the importer's
        # 0.1 um output grid; y is negated on the way into KiCad.
        self.assertIn("8.0207", records[0])
        self.assertIn("0.0013", records[0])

    def test_a_whole_ses_unit_still_reads_exactly(self):
        records = importer.route_records(SES, {"A": 1, "B": 2})
        self.assertTrue(records)
        self.assertTrue(any("10" in record for record in records))


class NameOnlyNets(unittest.TestCase):
    def test_a_board_without_a_numeric_net_table_still_imports(self):
        # A previous textual merge, or a portfolio run whose baseline came
        # from a routed board, names nets on pads directly. The SES names the
        # same nets; the importer must resolve them instead of failing.
        board = (
            '(kicad_pcb\n\t(footprint "X:Y"\n'
            '\t\t(pad "1" smd circle (at 0 0) (size 1 1) (net "A"))\n'
            '\t\t(pad "2" smd circle (at 2 0) (size 1 1) (net "B"))\n\t)\n)\n'
        )
        with tempfile.TemporaryDirectory() as directory:
            text = run_importer(Path(directory), "out.kicad_pcb", board)
        self.assertIn('(net "A")', text)
        self.assertIn('(net "B")', text)


def items(node, name):
    return [x for x in node[1:] if isinstance(x, list) and x and x[0] == name]


class MissingNet(unittest.TestCase):
    def test_an_ses_net_absent_from_the_board_names_the_net(self):
        board = '(kicad_pcb\n\t(net 0 "")\n\t(net 1 "A")\n)\n'
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            board_path = directory / "board.kicad_pcb"
            ses_path = directory / "board.ses"
            out = directory / "out.kicad_pcb"
            board_path.write_text(board)
            ses_path.write_text(SES)
            result = subprocess.run(
                [sys.executable, str(SCRIPT), str(board_path), str(ses_path), str(out)],
                check=False,
                capture_output=True,
                text=True,
            )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("B", result.stderr)
        self.assertIn("not in the board net table", result.stderr)


class DeterministicUuids(unittest.TestCase):
    def test_two_runs_are_byte_identical(self):
        with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
            one = run_importer(Path(first), "a.kicad_pcb")
            two = run_importer(Path(second), "b.kicad_pcb")
        self.assertEqual(one, two)

    def test_every_item_gets_a_distinct_uuid(self):
        with tempfile.TemporaryDirectory() as directory:
            text = run_importer(Path(directory), "a.kicad_pcb")
        uuids = re.findall(r'\(uuid "([^"]+)"\)', text)
        self.assertEqual(len(uuids), 4)
        self.assertEqual(len(set(uuids)), 4)


class InsertionPoint(unittest.TestCase):
    """Imported routes must be children of the board root, not of a footprint."""

    def merge(self, board: str):
        with tempfile.TemporaryDirectory() as directory:
            text = run_importer(Path(directory), "out.kicad_pcb", board)
        return text, importer.parse(text)

    def assert_at_board_level(self, root) -> None:
        self.assertEqual(root[0], "kicad_pcb")
        self.assertEqual(len(items(root, "segment")), 3)
        self.assertEqual(len(items(root, "via")), 1)

    def test_zone_inside_footprint(self):
        board = (
            '(kicad_pcb\n\t(net 0 "")\n\t(net 1 "A")\n\t(net 2 "B")\n'
            '\t(footprint "U1"\n\t\t(layer "F.Cu")\n'
            '\t\t(property "Description" "a ) ( zone")\n'
            f"\t{ZONE}\n\t)\n)\n"
        )
        _text, root = self.merge(board)
        self.assert_at_board_level(root)
        self.assertEqual(len(items(root, "footprint")), 1)
        self.assertEqual(len(items(items(root, "footprint")[0], "zone")), 1)

    def test_top_level_zone(self):
        board = (
            '(kicad_pcb\n\t(net 0 "")\n\t(net 1 "A")\n\t(net 2 "B")\n'
            f"\t{ZONE}\n)\n"
        )
        text, root = self.merge(board)
        self.assert_at_board_level(root)
        order = [x[0] for x in root[1:] if isinstance(x, list)]
        self.assertEqual(order.count("zone"), 1)
        self.assertLess(order.index("segment"), order.index("zone"))
        # The zone keeps its leading tab and no whitespace-only line appears
        # before it; inserting at the zone's "(" drops both.
        lines = text.splitlines()
        zone_line = next(
            index for index, line in enumerate(lines) if line.lstrip().startswith("(zone")
        )
        self.assertTrue(lines[zone_line].startswith("\t(zone"))
        self.assertNotEqual(lines[zone_line - 1].strip(), "")

    def test_no_zone(self):
        _text, root = self.merge(BOARD)
        self.assert_at_board_level(root)


OLD_COPPER = (
    '(kicad_pcb\n\t(net 0 "")\n\t(net 1 "A")\n\t(net 2 "B")\n'
    '\t(segment\n\t\t(start 5 5)\n\t\t(end 6 5)\n\t\t(width 0.2)\n\t\t(layer "F.Cu")\n'
    '\t\t(net 2)\n\t\t(uuid "00000000-0000-0000-0000-000000000001")\n\t)\n'
    '\t(via\n\t\t(at 7 5)\n\t\t(size 0.6)\n\t\t(drill 0.3)\n\t\t(layers "F.Cu" "B.Cu")\n'
    '\t\t(net 2)\n\t\t(uuid "00000000-0000-0000-0000-000000000002")\n\t)\n)\n'
)


class KeepExisting(unittest.TestCase):
    """--keep-existing adds the SES records to the board's own copper."""

    def merged(self, extra):
        with tempfile.TemporaryDirectory() as directory:
            text = run_importer(Path(directory), "out.kicad_pcb", OLD_COPPER, extra)
        return importer.parse(text)

    def test_the_default_replaces_the_boards_copper(self):
        root = self.merged(())
        self.assertEqual(len(items(root, "segment")), 3)
        self.assertEqual(len(items(root, "via")), 1)

    def test_keep_existing_adds_to_the_boards_copper(self):
        root = self.merged(("--keep-existing",))
        self.assertEqual(len(items(root, "segment")), 4)
        self.assertEqual(len(items(root, "via")), 2)

    def test_the_kept_copper_is_unchanged(self):
        root = self.merged(("--keep-existing",))
        kept = [x for x in items(root, "segment") if ["start", "5", "5"] in x]
        self.assertEqual(len(kept), 1)

    def test_drop_net_takes_that_nets_old_copper_off(self):
        # A net routed again has its old copper replaced by the SES wires,
        # not doubled by them; other nets keep theirs.
        root = self.merged(("--keep-existing", "--drop-net", "B"))
        self.assertEqual(len(items(root, "segment")), 3)
        self.assertEqual(len(items(root, "via")), 1)
        self.assertEqual([x for x in items(root, "segment") if ["start", "5", "5"] in x], [])

    def test_drop_net_of_another_net_leaves_the_copper(self):
        root = self.merged(("--keep-existing", "--drop-net", "A"))
        self.assertEqual(len(items(root, "segment")), 4)
        self.assertEqual(len(items(root, "via")), 2)


if __name__ == "__main__":
    unittest.main()
