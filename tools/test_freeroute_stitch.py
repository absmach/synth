#!/usr/bin/env python3
"""Run: python3 tools/test_freeroute_stitch.py

A signal track cuts a ground pour in two. The half holding only an SMD ground
pad has no way to the rest of the net until `stitch_floating_pour` adds a via.
"""

import sys
import tempfile
import unittest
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


def build_board(path, boxed_pad=False, boxed_pad_mm=1.8):
    board = pcbnew.BOARD()
    gnd = pcbnew.NETINFO_ITEM(board, "GND")
    sig = pcbnew.NETINFO_ITEM(board, "SIG")
    board.Add(gnd)
    board.Add(sig)

    for layer in (pcbnew.F_Cu, pcbnew.B_Cu):
        zone = pcbnew.ZONE(board)
        zone.SetLayer(layer)
        zone.SetNet(gnd)
        zone.SetLocalClearance(mm(0.2))
        # As Synth exports it: `connect_pads yes`, a solid join.
        zone.SetPadConnection(pcbnew.ZONE_CONNECTION_FULL)
        outline = zone.Outline()
        outline.NewOutline()
        for x, y in ((0, 0), (20, 0), (20, 20), (0, 20)):
            outline.Append(mm(x), mm(y))
        board.Add(zone)

    wall = pcbnew.PCB_TRACK(board)
    wall.SetLayer(pcbnew.F_Cu)
    wall.SetNet(sig)
    wall.SetWidth(mm(0.5))
    wall.SetStart(point(10, -1))
    wall.SetEnd(point(10, 21))
    board.Add(wall)

    if boxed_pad:
        # A closed 2.1 mm box of pour filled almost edge to edge by a 1.8 mm pad
        # (like a QFN exposed pad): no room beside it for a via.
        for (x1, y1), (x2, y2) in (
            ((10, 8.5), (13, 8.5)),
            ((10, 11.5), (13, 11.5)),
            ((10, 8.5), (10, 11.5)),
            ((13, 8.5), (13, 11.5)),
        ):
            box = pcbnew.PCB_TRACK(board)
            box.SetLayer(pcbnew.F_Cu)
            box.SetNet(sig)
            box.SetWidth(mm(0.5))
            box.SetStart(point(x1, y1))
            box.SetEnd(point(x2, y2))
            board.Add(box)

    # Left of the wall: an SMD ground pad and a via down to the B.Cu plane.
    # Right of the wall: an SMD ground pad and nothing else.
    for ref, x in (("L1", 4), ("R1", 11.5 if boxed_pad else 16)):
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(ref)
        footprint.SetPosition(point(x, 10))
        pad = pcbnew.PAD(footprint)
        pad.SetNumber("1")
        pad.SetShape(pcbnew.PAD_SHAPE_RECT)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        pad.SetLayerSet(pad.SMDMask())
        pad.SetSize(
            point(boxed_pad_mm, boxed_pad_mm)
            if boxed_pad and ref == "R1"
            else point(1, 1)
        )
        pad.SetPosition(point(x, 10))
        pad.SetNet(gnd)
        footprint.Add(pad)
        board.Add(footprint)

    anchor = pcbnew.PCB_VIA(board)
    anchor.SetPosition(point(4, 14))
    anchor.SetViaType(pcbnew.VIATYPE_THROUGH)
    anchor.SetWidth(pcbnew.F_Cu, mm(0.6))
    anchor.SetDrill(mm(0.3))
    anchor.SetNet(gnd)
    board.Add(anchor)

    pcbnew.SaveBoard(str(path), board)


def build_open_board(
    path, boxed=False, corridor=False, far_size=1.0, far_back=False, pour_net="GND"
):
    """A solid 30 mm ground pour on both layers, one via at (2, 2), and SMD
    ground pads at (3, 2) (1 mm from the via) and (22, 20) (far from any tie).
    With `boxed` the far pad is walled in by signal tracks, 1.5 mm across inside: no room for a via.
    `pour_net` names the net the pour, the pads and the via are on."""
    board = pcbnew.BOARD()
    gnd = pcbnew.NETINFO_ITEM(board, pour_net)
    sig = pcbnew.NETINFO_ITEM(board, "SIG")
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
        for x, y in ((0, 0), (30, 0), (30, 30), (0, 30)):
            outline.Append(mm(x), mm(y))
        board.Add(zone)
    if boxed:
        for (x1, y1), (x2, y2) in (
            ((21, 19), (23, 19)),
            ((21, 21), (23, 21)),
            ((21, 19), (21, 21)),
            ((23, 19), (23, 21)),
        ):
            wall = pcbnew.PCB_TRACK(board)
            wall.SetLayer(pcbnew.F_Cu)
            wall.SetNet(sig)
            wall.SetWidth(mm(0.5))
            wall.SetStart(point(x1, y1))
            wall.SetEnd(point(x2, y2))
            board.Add(wall)
    if corridor:
        # Walls 2.2 mm apart, 6 mm long: the pour between them is 1.3 mm wide
        # once the clearance is taken off, so a via fits there only with a small
        # margin, and the open pour past the walls is 3 mm from the pad.
        for x in (20.9, 23.1):
            wall = pcbnew.PCB_TRACK(board)
            wall.SetLayer(pcbnew.F_Cu)
            wall.SetNet(sig)
            wall.SetWidth(mm(0.5))
            wall.SetStart(point(x, 17))
            wall.SetEnd(point(x, 23))
            board.Add(wall)
    for ref, x, y in (("C1", 3, 2), ("C2", 22, 20)):
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(ref)
        footprint.SetPosition(point(x, y))
        pad = pcbnew.PAD(footprint)
        pad.SetNumber("2")
        pad.SetShape(pcbnew.PAD_SHAPE_RECT)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        back = far_back and ref == "C2"
        layers = pcbnew.LSET()
        if back:
            for layer in (pcbnew.B_Cu, pcbnew.B_Mask, pcbnew.B_Paste):
                layers.AddLayer(layer)
        pad.SetLayerSet(layers if back else pad.SMDMask())
        width, height = (
            (far_size if isinstance(far_size, tuple) else (far_size, far_size))
            if ref == "C2"
            else (1, 1)
        )
        pad.SetSize(point(width, height))
        pad.SetPosition(point(x, y))
        pad.SetNet(gnd)
        footprint.Add(pad)
        board.Add(footprint)
    tie = pcbnew.PCB_VIA(board)
    tie.SetPosition(point(2, 2))
    tie.SetViaType(pcbnew.VIATYPE_THROUGH)
    tie.SetWidth(pcbnew.F_Cu, mm(0.6))
    tie.SetDrill(mm(0.3))
    tie.SetNet(gnd)
    board.Add(tie)
    pcbnew.SaveBoard(str(path), board)


def unconnected(path):
    board = pcbnew.LoadBoard(str(path))
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    connectivity = board.GetConnectivity()
    connectivity.RecalculateRatsnest()
    return connectivity.GetUnconnectedCount(True)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class RerouteTime(unittest.TestCase):
    def test_another_route_and_its_import_fit_in_the_callers_limit(self):
        from freeroute_autoroute import reroute_timeout

        # Plenty of time: twice the first route, and at least a minute.
        self.assertEqual(reroute_timeout(50, 5, 60, 1200), 100)
        self.assertEqual(reroute_timeout(10, 5, 20, 1200), 60)
        # 110 s of 300 s went into the first route: 220 s more would be killed.
        self.assertEqual(reroute_timeout(110, 5, 120, 300), 160)
        # Less time left than the first route took, or a slow board: one
        # past three minutes and past half of what the caller allows.
        self.assertEqual(reroute_timeout(70, 5, 80, 150), 0)
        self.assertEqual(reroute_timeout(170, 5, 181, 300), 0)
        self.assertEqual(reroute_timeout(170, 5, 601, 1200), 0)
        # A large board under a long limit is routed again.
        self.assertEqual(reroute_timeout(170, 5, 181, 1200), 340)
        self.assertEqual(reroute_timeout(1, 5, 149, 150), 0)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class OpenPads(unittest.TestCase):
    def build(self, path, joined):
        """Three SMD pads of net SIG in a row, 4 mm apart; a track joins the
        first two, and the third too when `joined`."""
        board = pcbnew.BOARD()
        sig = pcbnew.NETINFO_ITEM(board, "SIG")
        board.Add(sig)
        for ref, x in (("A1", 2), ("A2", 6), ("A3", 10)):
            footprint = pcbnew.FOOTPRINT(board)
            footprint.SetReference(ref)
            footprint.SetPosition(point(x, 5))
            pad = pcbnew.PAD(footprint)
            pad.SetNumber("1")
            pad.SetShape(pcbnew.PAD_SHAPE_RECT)
            pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
            pad.SetLayerSet(pad.SMDMask())
            pad.SetSize(point(1, 1))
            pad.SetPosition(point(x, 5))
            pad.SetNet(sig)
            footprint.Add(pad)
            board.Add(footprint)
        for x1, x2 in ((2, 6), (6, 10))[: 2 if joined else 1]:
            track = pcbnew.PCB_TRACK(board)
            track.SetLayer(pcbnew.F_Cu)
            track.SetNet(sig)
            track.SetWidth(mm(0.2))
            track.SetStart(point(x1, 5))
            track.SetEnd(point(x2, 5))
            board.Add(track)
        edge = pcbnew.PCB_SHAPE(board)
        edge.SetShape(pcbnew.SHAPE_T_RECT)
        edge.SetLayer(pcbnew.Edge_Cuts)
        edge.SetStart(point(0, 0))
        edge.SetEnd(point(12, 10))
        board.Add(edge)
        pcbnew.SaveBoard(str(path), board)

    def test_a_pad_the_router_left_off_its_net_is_named(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            self.build(path, joined=False)
            self.assertEqual(router.open_pads(str(path)), ["A3.1"])
            self.build(path, joined=True)
            self.assertEqual(router.open_pads(str(path)), [])

    def test_an_open_pad_gets_its_way_out_before_the_next_route(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            self.build(path, joined=False)
            board = pcbnew.LoadBoard(str(path))
            self.assertEqual(router.fan_out_open_pads(board, {"A3.1"}), 1)
            vias = [t for t in router.all_tracks(board) if t.GetClass().endswith("VIA")]
            self.assertEqual(len(vias), 1)
            self.assertEqual(vias[0].GetNetname(), "SIG")
            # Clear of the pad it serves, and tied to it by a track.
            at = vias[0].GetPosition()
            self.assertGreater(abs(at.x - mm(10)) + abs(at.y - mm(5)), mm(0.5))


class BoardRuleGap(unittest.TestCase):
    def test_the_helpers_own_copper_keeps_the_widest_clearance_the_rules_ask(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "buck.fastroute.kicad_pcb"
            self.assertEqual(router.board_rule_gap(str(board)), router.STITCH_CLEARANCE_MM)
            (Path(tmp) / "buck.kicad_dru").write_text(
                "(version 1)\n"
                "(rule \"voltage GND to PG clearance outer\"\n  (layer outer)\n"
                "  (constraint clearance (min 0.3mm))\n"
                "  (condition \"A.NetName == 'GND' && B.NetName == 'PG'\"))\n"
                "(rule \"voltage GND clearance outer\"\n  (layer outer)\n"
                "  (constraint clearance (min 0.15mm))\n"
                "  (condition \"A.NetName == 'GND' && B.NetName != 'PG'\"))\n",
                encoding="utf-8",
            )
            self.assertEqual(router.board_rule_gap(str(board)), 0.3)
            self.assertEqual(router.use_board_rules(str(board)), 0.3)
            self.assertEqual(router._own_gap_mm(), 0.3)
            router._OWN_GAP_MM[0] = 0.0
            # A scratch copy has no rule file beside it: the caller says.
            scratch = Path(tmp) / "work" / "retry-0.kicad_pcb"
            self.assertEqual(router.use_board_rules(str(scratch), 0.3), 0.3)
            router._OWN_GAP_MM[0] = 0.0

    def test_of_two_nets_a_pair_rule_names_the_one_more_rules_are_about_is_raised(self):
        import freeroute_autoroute as router

        rules = "".join(
            f"(rule \"voltage {a} to {b}\"\n  (constraint clearance (min 0.3mm))\n"
            f"  (condition \"A.NetName == '{a}' && B.NetName == '{b}'\"))\n"
            for a, b in (("+3V3", "PG"), ("GND", "PG"), ("PG", "VIN"))
        )
        self.assertEqual(router.rule_clearances(rules), {"PG": 0.3})


class NoViaClasses(unittest.TestCase):
    def test_a_class_the_rules_keep_on_one_layer_is_read_from_the_rule_file(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            board = Path(tmp) / "board.kicad_pcb"
            self.assertEqual(router.no_via_classes(str(board)), set())
            board.with_suffix(".kicad_dru").write_text(
                "(version 1)\n"
                "(rule \"netclass BUCK_SW stays off B.Cu\"\n  (layer \"B.Cu\")\n"
                "  (condition \"A.NetClass == 'BUCK_SW'\")\n  (constraint disallow track))\n"
                "(rule \"netclass BUCK_SW changes no layer\"\n"
                "  (condition \"A.NetClass == 'BUCK_SW'\")\n  (constraint disallow via))\n",
                encoding="utf-8",
            )
            self.assertEqual(router.no_via_classes(str(board)), {"BUCK_SW"})


class ClearanceMargin(unittest.TestCase):
    def test_the_router_is_asked_for_a_little_more_than_the_rule(self):
        import freeroute_autoroute as router

        dsn = "(rule\n (width 200)\n (clearance 127)\n (clearance 31.75 (type smd_smd))\n)\n(clearance 300)"
        out = router.with_clearance_margin(dsn, 5.0)
        self.assertIn("(clearance 132)", out)
        self.assertIn("(clearance 305)", out)
        # Between a footprint's own pads nothing is asked that the part lacks.
        self.assertIn("(clearance 31.75 (type smd_smd))", out)
        self.assertIn("(width 200)", out)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class LocalRepair(unittest.TestCase):
    def board(self, routed):
        """Pads of nets A, B and FAR in a row; with `routed`, a track of B
        passes 1 mm from A's pad, FAR's runs from its pad to a via 3 mm below it."""
        board = pcbnew.BOARD()
        nets = {}
        for name in ("A", "B", "FAR"):
            nets[name] = pcbnew.NETINFO_ITEM(board, name)
            board.Add(nets[name])
        for ref, name, x in (("P1", "A", 5), ("P2", "B", 9), ("P3", "FAR", 30)):
            footprint = pcbnew.FOOTPRINT(board)
            footprint.SetReference(ref)
            footprint.SetPosition(point(x, 5))
            pad = pcbnew.PAD(footprint)
            pad.SetNumber("1")
            pad.SetShape(pcbnew.PAD_SHAPE_RECT)
            pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
            pad.SetLayerSet(pad.SMDMask())
            pad.SetSize(point(1, 1))
            pad.SetPosition(point(x, 5))
            pad.SetNet(nets[name])
            footprint.Add(pad)
            board.Add(footprint)
        if routed:
            for name, (x1, y1, x2, y2) in (("B", (3, 6.5, 9, 6.5)), ("FAR", (30, 5, 30, 8))):
                track = pcbnew.PCB_TRACK(board)
                track.SetLayer(pcbnew.F_Cu)
                track.SetNet(nets[name])
                track.SetWidth(mm(0.2))
                track.SetStart(point(x1, y1))
                track.SetEnd(point(x2, y2))
                board.Add(track)
            via = pcbnew.PCB_VIA(board)
            via.SetPosition(point(30, 8))
            via.SetViaType(pcbnew.VIATYPE_THROUGH)
            via.SetWidth(pcbnew.F_Cu, mm(0.6))
            via.SetDrill(mm(0.3))
            via.SetNet(nets["FAR"])
            board.Add(via)
        return board

    def test_the_nets_beside_a_faulty_pad_are_taken_up_and_the_rest_kept(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "routed.kicad_pcb"
            pcbnew.SaveBoard(str(path), self.board(routed=True))
            routed = pcbnew.LoadBoard(str(path))
            taken_up = router.fencing_nets(routed, {"P1.1"})
            self.assertEqual(taken_up, {"A", "B"})
            self.assertEqual(router.fencing_nets(routed, {"P1.1"}, skip={"B"}), {"A"})

            bare = self.board(routed=False)
            kept = router.keep_copper(bare, routed, taken_up)
            names = sorted((item.GetClass(), item.GetNetname()) for item in kept)
            self.assertEqual(names, [("PCB_TRACK", "FAR"), ("PCB_VIA", "FAR")])
            via = next(item for item in kept if item.GetClass() == "PCB_VIA")
            self.assertEqual(via.GetDrill(), mm(0.3))
            # Copying again adds nothing; dropping leaves the board bare.
            self.assertEqual(router.keep_copper(bare, routed, taken_up), [])
            router.drop_copper(bare, kept)
            self.assertEqual(len(list(bare.GetTracks())), 0)

    def test_a_loop_of_the_same_net_that_reaches_no_pad_is_not_kept(self):
        import freeroute_autoroute as router

        routed = self.board(routed=True)
        for name, (x1, y1, x2, y2) in (
            ("FAR", (20, 20, 24, 20)),
            ("FAR", (24, 20, 24, 24)),
            ("FAR", (24, 24, 20, 24)),
            ("FAR", (20, 24, 20, 20)),
        ):
            track = pcbnew.PCB_TRACK(routed)
            track.SetLayer(pcbnew.F_Cu)
            track.SetNet(routed.FindNet(name))
            track.SetWidth(mm(0.2))
            track.SetStart(point(x1, y1))
            track.SetEnd(point(x2, y2))
            routed.Add(track)
        kept = router.keep_copper(self.board(routed=False), routed, {"A", "B"})
        spots = {(item.GetStart().x, item.GetStart().y) for item in kept if item.GetClass() == "PCB_TRACK"}
        self.assertNotIn((point(20, 20).x, point(20, 20).y), spots)
        self.assertEqual(sorted(item.GetClass() for item in kept), ["PCB_TRACK", "PCB_VIA"])

    def test_release_copper_unlocks_only_the_named_nets_and_locks_back(self):
        import freeroute_autoroute as router

        board = self.board(routed=True)
        router.lock_copper(board)
        with router.released_copper(board, {"B"}):
            states = {item.GetNetname(): item.IsLocked() for item in router.all_tracks(board)}
            self.assertFalse(states["B"])
            self.assertTrue(states["FAR"])
        self.assertTrue(all(item.IsLocked() for item in router.all_tracks(board)))


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class ReachingPads(unittest.TestCase):
    def board(self, nets=("A",)):
        board = pcbnew.BOARD()
        for name in nets:
            board.Add(pcbnew.NETINFO_ITEM(board, name))
        return board

    def pad(self, board, net, x, y):
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(f"P{len(board.GetFootprints()) + 1}")
        footprint.SetPosition(point(x, y))
        pad = pcbnew.PAD(footprint)
        pad.SetNumber("1")
        pad.SetShape(pcbnew.PAD_SHAPE_RECT)
        pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        pad.SetLayerSet(pad.SMDMask())
        pad.SetSize(point(1, 1))
        pad.SetPosition(point(x, y))
        pad.SetNet(board.FindNet(net))
        footprint.Add(pad)
        board.Add(footprint)

    def track(self, board, net, start, end, layer=None, width=0.2):
        track = pcbnew.PCB_TRACK(board)
        track.SetLayer(pcbnew.F_Cu if layer is None else layer)
        track.SetNet(board.FindNet(net))
        track.SetWidth(mm(width))
        track.SetStart(point(*start))
        track.SetEnd(point(*end))
        board.Add(track)
        return track.m_Uuid.AsString()

    def via(self, board, net, at):
        via = pcbnew.PCB_VIA(board)
        via.SetPosition(point(*at))
        via.SetViaType(pcbnew.VIATYPE_THROUGH)
        via.SetWidth(pcbnew.F_Cu, mm(0.6))
        via.SetDrill(mm(0.3))
        via.SetNet(board.FindNet(net))
        board.Add(via)
        return via.m_Uuid.AsString()

    def test_copper_is_traced_through_joins_vias_and_layers_but_not_across_them(self):
        import freeroute_autoroute as router

        board = self.board()
        self.pad(board, "A", 5, 5)
        joined = {
            self.track(board, "A", (5, 5), (25, 5)),
            self.track(board, "A", (15, 5), (15, 12)),  # T onto the middle
            self.track(board, "A", (10, 3), (10, 7)),  # crosses mid-segment
            self.track(board, "A", (20, 5.19), (23, 8)),  # edges overlap only
            self.via(board, "A", (25, 5)),
            self.track(board, "A", (25, 5), (25, 20), pcbnew.B_Cu),
        }
        apart = {
            self.track(board, "A", (5, 9), (12, 9)),  # near, not touching
            self.track(board, "A", (12, 5), (12, 8), pcbnew.B_Cu),  # no via
        }
        for start, end in (((30, 30), (34, 30)), ((34, 30), (34, 34)),
                           ((34, 34), (30, 34)), ((30, 34), (30, 30))):
            apart.add(self.track(board, "A", start, end))
        reached = router._reaching_pads(board)
        self.assertEqual(reached, joined)
        self.assertFalse(reached & apart)

    def test_a_through_hole_pad_is_reached_on_every_layer(self):
        import freeroute_autoroute as router

        board = self.board()
        self.pad(board, "A", 5, 5)
        pad = board.GetPads()[0]
        pad.SetAttribute(pcbnew.PAD_ATTRIB_PTH)
        pad.SetLayerSet(pad.PTHMask())
        pad.SetDrillSize(point(0.5, 0.5))
        back = self.track(board, "A", (5, 5), (9, 5), pcbnew.B_Cu)
        self.assertEqual(router._reaching_pads(board), {back})

    def test_nets_that_will_not_be_copied_are_not_traced(self):
        import freeroute_autoroute as router

        board = self.board(("A", "GND"))
        self.pad(board, "A", 5, 5)
        self.pad(board, "GND", 5, 9)
        kept = self.track(board, "A", (5, 5), (9, 5))
        self.track(board, "GND", (5, 9), (9, 9))
        self.assertEqual(router._reaching_pads(board, skip={"GND"}), {kept})

    def test_a_large_net_is_traced_in_seconds(self):
        import time

        import freeroute_autoroute as router

        board = self.board()
        chain = set()
        for row in range(30):
            y = 2 + row * 2
            self.pad(board, "A", 2, y)
            for i in range(200):
                chain.add(self.track(board, "A", (2 + i * 0.5, y), (2.5 + i * 0.5, y)))
        began = time.monotonic()
        reached = router._reaching_pads(board)
        self.assertLess(time.monotonic() - began, 5)
        self.assertEqual(reached, chain)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class StaggeredEscape(unittest.TestCase):
    def test_an_open_pin_steps_past_the_via_of_the_pin_beside_it(self):
        """Five pins at 0.5 mm pitch; the pin beside the open one already has
        its via in under the body, where the open pin's own would go."""
        import freeroute_autoroute as router

        board = pcbnew.BOARD()
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference("U1")
        footprint.SetPosition(point(5, 5))
        nets = []
        for index, y in enumerate((4.0, 4.5, 5.0, 5.5, 6.0)):
            net = pcbnew.NETINFO_ITEM(board, f"N{index}")
            board.Add(net)
            nets.append(net)
            pad = pcbnew.PAD(footprint)
            pad.SetNumber(str(index + 1))
            pad.SetShape(pcbnew.PAD_SHAPE_RECT)
            pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
            pad.SetLayerSet(pad.SMDMask())
            pad.SetSize(point(1.475, 0.3))
            pad.SetPosition(point(10, y))
            pad.SetNet(net)
            footprint.Add(pad)
        board.Add(footprint)
        # A part seated against the pin row closes the way out.
        seated = pcbnew.FOOTPRINT(board)
        seated.SetReference("R1")
        seated.SetPosition(point(12.5, 5))
        wall = pcbnew.PAD(seated)
        wall.SetNumber("1")
        wall.SetShape(pcbnew.PAD_SHAPE_RECT)
        wall.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
        wall.SetLayerSet(wall.SMDMask())
        wall.SetSize(point(2.5, 9))
        wall.SetPosition(point(12.5, 5))
        wall.SetNet(nets[0])
        seated.Add(wall)
        board.Add(seated)
        beside = pcbnew.PCB_VIA(board)
        beside.SetPosition(point(8.7, 5.5))
        beside.SetWidth(pcbnew.F_Cu, mm(0.6))
        beside.SetDrill(mm(0.3))
        beside.SetNet(nets[3])
        board.Add(beside)
        edge = pcbnew.PCB_SHAPE(board)
        edge.SetShape(pcbnew.SHAPE_T_RECT)
        edge.SetLayer(pcbnew.Edge_Cuts)
        edge.SetStart(point(0, 0))
        edge.SetEnd(point(14, 10))
        board.Add(edge)

        self.assertEqual(router.fan_out_open_pads(board, {"U1.3"}), 1)
        laid = [
            t for t in router.all_tracks(board)
            if t.GetClass().endswith("VIA") and t.GetNetname() == "N2"
        ]
        self.assertEqual(len(laid), 1)
        apart = (laid[0].GetPosition() - beside.GetPosition()).EuclideanNorm()
        self.assertGreaterEqual(apart, mm(0.6 + 0.2))
        self.assertLess(laid[0].GetPosition().x, mm(10))


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class StripCopper(unittest.TestCase):
    def test_pads_read_after_stripping_tracks_are_whole(self):
        # Run in a child: the freed tracks crashed the interpreter outright.
        import subprocess

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path)
            board = pcbnew.LoadBoard(str(path))
            sig = board.FindNet("SIG")
            for i in range(40):
                track = pcbnew.PCB_TRACK(board)
                track.SetLayer(pcbnew.B_Cu)
                track.SetNet(sig)
                track.SetWidth(mm(0.2))
                track.SetStart(point(1 + i * 0.4, 18))
                track.SetEnd(point(1 + i * 0.4, 19))
                board.Add(track)
            pcbnew.SaveBoard(str(path), board)
            script = (
                "import sys, pcbnew\n"
                f"sys.path.insert(0, {str(Path(__file__).parent)!r})\n"
                "import freeroute_autoroute as router\n"
                f"board = pcbnew.LoadBoard({str(path)!r})\n"
                "router.strip_copper(board)\n"
                "router.keep_out_netless_pad_clearances(board)\n"
                "print(len(router.all_tracks(board)), sorted(p.GetNumber() for p in board.GetPads()))\n"
            )
            run = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr[-500:])
            # The ground via stays; the 40 signal tracks and the wall go.
            self.assertIn("1 ['1', '1']", run.stdout)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class StitchFloatingPour(unittest.TestCase):
    def test_cut_off_ground_piece_gets_one_via(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path)
            self.assertGreater(unconnected(path), 0)

            added, unresolved = router.stitch_floating_pour(str(path))

            self.assertEqual(len(added), 1)
            self.assertEqual(unresolved, 0)
            self.assertGreater(added[0][0], 10)  # inside the right-hand piece
            self.assertEqual(unconnected(path), 0)

    def test_a_via_onto_a_cut_off_scrap_of_the_other_layer_ties_nothing(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path)
            # Wall the B.Cu pour off along the same line, and give the right
            # F.Cu piece a via: it lands on the right B.Cu piece, which is cut
            # off too, so R1 still has no way to the net's main pour.
            board = pcbnew.LoadBoard(str(path))
            gnd = board.FindNet("GND")
            sig = board.FindNet("SIG")
            wall = pcbnew.PCB_TRACK(board)
            wall.SetLayer(pcbnew.B_Cu)
            wall.SetNet(sig)
            wall.SetWidth(mm(0.5))
            wall.SetStart(point(10, -1))
            wall.SetEnd(point(10, 21))
            board.Add(wall)
            via = pcbnew.PCB_VIA(board)
            via.SetPosition(point(16, 14))
            via.SetViaType(pcbnew.VIATYPE_THROUGH)
            via.SetWidth(pcbnew.F_Cu, mm(0.6))
            via.SetDrill(mm(0.3))
            via.SetNet(gnd)
            board.Add(via)
            pcbnew.SaveBoard(str(path), board)

            self.assertEqual(router.cut_off_pads(str(path)), ["R1.1"])

    def test_big_pad_takes_the_via_only_when_approved(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path, boxed_pad=True)

            self.assertEqual(router.stitch_floating_pour(str(path)), ([], 1))
            self.assertGreater(unconnected(path), 0)

            added, unresolved = router.stitch_floating_pour(
                str(path), allow_via_in_pad=True
            )

            self.assertEqual(len(added), 1)
            self.assertEqual(unresolved, 0)
            self.assertEqual(unconnected(path), 0)

    def test_a_small_pad_takes_the_via_only_when_the_process_fills_it(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            # A capacitor-sized ground pad in the same box: no room beside it,
            # and the pad is narrower than an open via may sit in.
            build_board(path, boxed_pad=True, boxed_pad_mm=0.9)

            self.assertEqual(
                router.stitch_floating_pour(str(path), allow_via_in_pad=True),
                ([], 1),
            )
            router.use_filled_via_in_pad(True)
            try:
                # Filled, but not approved for this board: still nothing.
                self.assertEqual(router.stitch_floating_pour(str(path)), ([], 1))
                added, unresolved = router.stitch_floating_pour(
                    str(path), allow_via_in_pad=True
                )
            finally:
                router.use_filled_via_in_pad(False)

            self.assertEqual(len(added), 1)
            self.assertEqual(unresolved, 0)
            self.assertEqual(unconnected(path), 0)

    def test_an_escape_via_sits_in_its_pad_only_when_the_process_fills_it(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path, boxed_pad=True, boxed_pad_mm=0.9)
            board = pcbnew.LoadBoard(str(path))
            pads = list(board.GetPads())
            tracks = router.all_tracks(board)
            pad = next(
                p for p in pads if p.GetParentFootprint().GetReference() == "R1"
            )

            self.assertIsNone(router._in_pad_spot(tracks, pads, pad))
            router.use_filled_via_in_pad(True)
            try:
                self.assertEqual(
                    router._in_pad_spot(tracks, pads, pad), pad.GetPosition()
                )
                # A pad narrower than the via holds none, filled or not.
                pad.SetSize(point(0.5, 0.9))
                self.assertIsNone(router._in_pad_spot(tracks, pads, pad))
            finally:
                router.use_filled_via_in_pad(False)

    def test_same_input_gives_the_same_bytes(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source.kicad_pcb"
            build_board(source)  # pcbnew gives new items random ids: build once
            outputs = []
            for name in ("a", "b"):
                path = Path(tmp) / f"{name}.kicad_pcb"
                path.write_bytes(source.read_bytes())
                router.stitch_floating_pour(str(path))
                outputs.append(path.read_bytes())
            self.assertEqual(outputs[0], outputs[1])

    def test_a_via_keeps_clear_of_a_bare_hole(self):
        """A locating peg's hole has no copper, and is in the way all the same."""
        import freeroute_autoroute as router

        board = pcbnew.CreateEmptyBoard()
        footprint = pcbnew.FOOTPRINT(board)
        board.Add(footprint)
        peg = pcbnew.PAD(footprint)
        peg.SetAttribute(pcbnew.PAD_ATTRIB_NPTH)
        peg.SetLayerSet(pcbnew.PAD.UnplatedHoleMask())
        peg.SetSize(point(0.65, 0.65))
        peg.SetDrillSize(point(0.65, 0.65))
        peg.SetPosition(point(5, 5))
        footprint.Add(peg)
        pads = router._pads_in_the_way(board)
        self.assertFalse(router._via_fits([], pads, 1, point(5.1, 5.1)))
        self.assertTrue(router._via_fits([], pads, 1, point(7, 5)))

    def test_a_thin_track_is_a_fault_only_where_its_full_width_does_not_fit(self):
        import freeroute_autoroute as router

        def crowded(gap_mm):
            board = pcbnew.CreateEmptyBoard()
            board.GetDesignSettings().m_MinClearance = pcbnew.FromMM(0.127)
            board.GetAllNetClasses()["Default"].SetClearance(pcbnew.FromMM(0.127))
            # Two tracks as the import leaves them, the first one widened.
            for i, (y, width) in enumerate(
                [(5.0, router.MIN_TRACK_MM), (5.0 + router.MIN_TRACK_MM / 2 + gap_mm + 0.1, 0.2)]
            ):
                net = pcbnew.NETINFO_ITEM(board, f"N{i}")
                board.Add(net)
                track = pcbnew.PCB_TRACK(board)
                track.SetStart(point(5, y))
                track.SetEnd(point(8, y))
                track.SetWidth(pcbnew.FromMM(width))
                track.SetLayer(pcbnew.F_Cu)
                track.SetNet(net)
                board.Add(track)
            with tempfile.TemporaryDirectory() as work:
                path = str(Path(work) / "b.kicad_pcb")
                board.Save(path)
                return router.crowded_thin_tracks(path)

        self.assertEqual(crowded(0.2), 0)
        self.assertEqual(crowded(0.05), 1)

    def test_a_ball_takes_the_smaller_via_its_net_class_asks_for(self):
        import freeroute_autoroute as router

        def ball(via_mm, pitch_mm=0.5, filled=True, below_mm=0.0, hole_mm=None):
            """The vias given to the middle of a 3 x 3 grid of 0.25 mm pads."""
            board = pcbnew.CreateEmptyBoard()
            board.GetDesignSettings().m_MinClearance = pcbnew.FromMM(0.127)
            default = board.GetAllNetClasses()["Default"]
            default.SetClearance(pcbnew.FromMM(0.127))
            default.SetViaDiameter(pcbnew.FromMM(via_mm))
            default.SetViaDrill(pcbnew.FromMM(0.2))
            footprint = pcbnew.FOOTPRINT(board)
            footprint.SetReference("U1")
            board.Add(footprint)
            for i in range(9):
                net = pcbnew.NETINFO_ITEM(board, f"N{i}")
                board.Add(net)
                pad = pcbnew.PAD(footprint)
                pad.SetNumber(str(i))
                pad.SetAttribute(pcbnew.PAD_ATTRIB_SMD)
                pad.SetShape(pcbnew.F_Cu, pcbnew.PAD_SHAPE_RECTANGLE)
                layers = pcbnew.LSET()
                layers.AddLayer(pcbnew.F_Cu)
                pad.SetLayerSet(layers)
                pad.SetSize(point(0.25, 0.25))
                y = 5 + pitch_mm * (i // 3) - (below_mm if i == 7 else 0)
                pad.SetPosition(point(5 + pitch_mm * (i % 3), y))
                pad.SetNet(net)
                footprint.Add(pad)
            pad = next(p for p in board.GetPads() if p.GetNumber() == "4")
            if hole_mm:
                # A via of the same net this far off: only its hole counts.
                router._add_via(board, pad.GetNetCode(), point(5.5 + hole_mm, 5.5), (
                    pcbnew.FromMM(0.46), pcbnew.FromMM(0.2)))
            router.use_filled_via_in_pad(filled)
            try:
                laid = router._lay_via_in_pad(
                    board, router.all_tracks(board), list(board.GetPads()), pad
                )
            finally:
                router.use_filled_via_in_pad(False)
            vias = [t for t in board.GetTracks() if t.GetClass() == "PCB_VIA"]
            self.assertEqual(int(laid) + bool(hole_mm), len(vias))
            return [
                (
                    pcbnew.ToMM(v.GetPosition().x),
                    pcbnew.ToMM(v.GetPosition().y),
                    pcbnew.ToMM(v.GetWidth(pcbnew.F_Cu)),
                    pcbnew.ToMM(v.GetDrill()),
                )
                for v in vias
            ]

        self.assertEqual(ball(0.46), [(5.5, 5.5, 0.46, 0.2)])
        # One neighbour 0.01 mm nearer: the via moves as far the other way.
        self.assertEqual(ball(0.46, below_mm=0.02), [(5.5, 5.49, 0.46, 0.2)])
        self.assertEqual(len(ball(0.46, hole_mm=0.2)), 1, "two holes run together")
        self.assertEqual(ball(0.46, filled=False), [], "an open via in a pad")
        self.assertEqual(ball(0.5), [], "0.125 mm to the next pad, 0.127 asked")
        self.assertEqual(ball(0.46, pitch_mm=0.48), [], "a tighter pitch")

    def test_numbered_nets_are_written_the_way_synth_numbers_them(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_board(path)
            # Synth's exporter writes `(net 7 "GND")`; KiCad 10 writes names.
            text = path.read_text().replace(
                '\t(footprint', '\t(net 7 "GND")\n\t(footprint', 1
            )
            path.write_text(text)

            router.stitch_floating_pour(str(path))

            self.assertIn("(net 7)", path.read_text())


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class TieDistantGroundPads(unittest.TestCase):
    """A ground pad on the pour is not tied to the planes unless a via is near:
    the return current then runs through the pour. Every outer ground pad with
    no tie within `STITCH_TIE_MM` gets a via beside it."""

    def test_a_far_pad_gets_a_via_and_a_near_pad_does_not(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path)

            added, unresolved = router.tie_distant_ground_pads(str(path))

            self.assertEqual(len(added), 1)
            self.assertEqual(unresolved, 0)
            x, y = added[0]
            # Outside the 1 mm pad (and its clearance), within 2 mm of its edge.
            edge = max(abs(x - 22), abs(y - 20)) - 0.5
            self.assertGreaterEqual(edge, 0.2 + 0.3 - 1e-6)
            self.assertLessEqual(edge, 2.0)

    def test_ground_nets_by_any_common_name_are_tied(self):
        import freeroute_autoroute as router

        for name in ("GND", "AGND", "DGND", "GNDA", "/GND", "VSS"):
            with self.subTest(net=name), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "board.kicad_pcb"
                build_open_board(path, pour_net=name)
                added, _ = router.tie_distant_ground_pads(str(path))
                self.assertEqual(len(added), 1)

    def test_a_power_or_signal_pour_is_left_alone(self):
        import freeroute_autoroute as router

        for name in ("VBUS", "+3V3", "VCC", "SIG", "RXD1"):
            with self.subTest(net=name), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "board.kicad_pcb"
                build_open_board(path, pour_net=name)
                before = path.read_bytes()
                self.assertEqual(router.tie_distant_ground_pads(str(path)), ([], 0))
                self.assertEqual(path.read_bytes(), before)

    def test_a_second_run_adds_nothing(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path)
            router.tie_distant_ground_pads(str(path))
            self.assertEqual(router.tie_distant_ground_pads(str(path)), ([], 0))

    def test_a_pad_with_no_room_is_reported_not_forced(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path, boxed=True)
            added, unresolved = router.tie_distant_ground_pads(str(path))
            self.assertEqual(added, [])
            self.assertEqual(unresolved, 1)

    def test_same_input_gives_the_same_bytes(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "source.kicad_pcb"
            build_open_board(source)
            outputs = []
            for name in ("a", "b"):
                path = Path(tmp) / f"{name}.kicad_pcb"
                path.write_bytes(source.read_bytes())
                router.tie_distant_ground_pads(str(path))
                outputs.append(path.read_bytes())
            self.assertEqual(outputs[0], outputs[1])

    def test_a_via_is_never_put_on_top_of_another(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path)
            board = pcbnew.LoadBoard(str(path))
            net = board.GetNetcodeFromNetname("GND")
            tracks = router.all_tracks(board)
            pads = [pad for pad in board.GetPads() if pad.IsOnCopperLayer()]
            # The tie at (2, 2) is a ground via: a new via at the same spot,
            # or touching it, must be refused.
            self.assertFalse(router._via_fits(tracks, pads, net, point(2, 2)))
            self.assertFalse(router._via_fits(tracks, pads, net, point(2.4, 2)))
            self.assertTrue(router._via_fits(tracks, pads, net, point(8, 8)))

    def test_a_via_farther_than_the_tie_distance_does_not_count(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path)
            old = router.STITCH_TIE_MM
            router.STITCH_TIE_MM = 0.4  # a via needs 0.5 mm from a pad's edge
            try:
                added, unresolved = router.tie_distant_ground_pads(str(path))
            finally:
                router.STITCH_TIE_MM = old
            self.assertEqual(added, [])
            self.assertEqual(unresolved, 2)

    def test_a_near_spot_with_little_margin_beats_a_far_one_with_more(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path, corridor=True)
            added, unresolved = router.tie_distant_ground_pads(str(path))
            self.assertEqual(unresolved, 0)
            self.assertEqual(len(added), 1)
            x, y = added[0]
            self.assertLessEqual(((x - 22) ** 2 + (y - 20) ** 2) ** 0.5, 2.0)

    def test_a_pad_on_the_back_layer_is_tied_too(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path, far_back=True)
            added, unresolved = router.tie_distant_ground_pads(str(path))
            self.assertEqual((len(added), unresolved), (1, 0))

    def test_a_large_pad_is_tied_by_a_via_at_its_edge(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path, far_size=3.4)
            # No via fits within 2 mm of the pad's centre, but one fits beside
            # its edge, which is what counts.
            added, unresolved = router.tie_distant_ground_pads(str(path))
            self.assertEqual((len(added), unresolved), (1, 0))
            x, y = added[0]
            self.assertGreaterEqual(max(abs(x - 22), abs(y - 20)) - 1.7, 0.5 - 1e-6)
            # A second run sees the pad as tied.
            self.assertEqual(router.tie_distant_ground_pads(str(path)), ([], 0))

    def test_a_via_stays_out_of_the_disc_the_gate_reads_a_long_pad_as(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            # A 2.0 x 0.6 mm pad. Synth's connectivity check treats a pad as the
            # disc of its larger half-dimension (1.0 mm here), and calls a via of
            # the same net inside it a via-in-pad, which costs a filled and
            # capped via at the fab. A via beside the pad but inside that disc
            # would be reported as one.
            build_open_board(path, far_size=(2.0, 0.6))
            added, unresolved = router.tie_distant_ground_pads(str(path))
            self.assertEqual((len(added), unresolved), (1, 0))
            x, y = added[0]
            self.assertGreater(((x - 22) ** 2 + (y - 20) ** 2) ** 0.5, 1.0)


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class RouteAgain(unittest.TestCase):
    """What is changed before a board with a fault is routed a second time."""

    def test_a_pad_boxed_in_by_tracks_is_named(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path, boxed=True)
            self.assertEqual(router.cut_off_pads(str(path)), ["C2.2"])
            build_open_board(path)
            self.assertEqual(router.cut_off_pads(str(path)), [])

    def test_only_the_named_pad_gets_a_track_and_a_via(self):
        import freeroute_autoroute as router

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "board.kicad_pcb"
            build_open_board(path)
            board = pcbnew.LoadBoard(str(path))
            before = len(router.all_tracks(board))

            self.assertEqual(router.fan_out_poured_pads(board, {"C2.2"}), 1)

            new = router.all_tracks(board)
            self.assertEqual(len(new), before + 2)
            stub = next(t for t in new if t.GetClass() == "PCB_TRACK")
            self.assertEqual(stub.GetStart(), point(22, 20))
            self.assertIn(
                stub.GetEnd(), [t.GetPosition() for t in new if t is not stub]
            )
            self.assertEqual(stub.GetNetname(), "GND")

    def test_a_track_narrowed_to_three_quarters_stays_at_the_minimum(self):
        import freeroute_autoroute as router

        dsn = "(rule (width 127)) (rule (width 169.5)) (rule (width 500))"
        wider = router.widen_thin_tracks(dsn)
        self.assertEqual(wider, "(rule (width 170)) (rule (width 170)) (rule (width 500))")
        self.assertGreaterEqual(170 * router.NECK_RATIO, 127)

    def test_the_thin_tracks_and_the_open_count_are_read(self):
        import freeroute_autoroute as router

        ses = "(wire (path F.Cu 1270 0 0 5 5)) (wire (path B.Cu 952 0 0 5 5))"
        self.assertEqual(router.thin_track_count(ses), 1)
        self.assertEqual(router.thin_track_count("(routes)"), 0)
        log = "final score: 9.00 (3 unrouted and 0 violations)\nfinal score: 9.50 (1 unrouted and 0"
        self.assertEqual(router.unrouted_count(log), 1)
        self.assertIsNone(router.unrouted_count(""))

    def test_the_open_count_is_read_from_either_stream(self):
        import subprocess

        import freeroute_autoroute as router

        line = "INFO  Auto-routing stage completed: final score: 1000.00 (0 unrouted and 0 violations)."
        # FastRoute logs to stderr, FreeRouting to stdout: both give a count.
        fastroute = subprocess.CompletedProcess([], 0, stdout="", stderr=line)
        freerouting = subprocess.CompletedProcess([], 0, stdout=line, stderr="")
        self.assertEqual(router.unrouted_after(fastroute), 0)
        self.assertEqual(router.unrouted_after(freerouting), 0)
        self.assertIsNone(router.unrouted_after(subprocess.CompletedProcess([], 0, None, None)))
    def test_fastroute_is_held_to_the_runs_thread_count(self):
        import freeroute_autoroute as router

        self.assertEqual(
            router.fastroute_thread_caps(4),
            ["--router.autorouter.max_threads=4", "--router.optimizer.max_threads=4"],
        )
        self.assertIn("--router.optimizer.max_threads=1", router.fastroute_thread_caps(0))



RULES = """(version 1)
(rule "manufacturer copper to hole"
  (constraint hole_clearance (min 0.2mm)))
(rule "voltage VBAT clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == 'VBAT' && B.NetName != 'GND' && B.NetName != 'VBAT'"))
(rule "voltage GND to VBAT clearance outer"
  (layer outer)
  (constraint clearance (min 0.3mm))
  (condition "A.NetName == 'GND' && B.NetName == 'VBAT'"))
(rule "voltage GND to HV clearance outer"
  (layer outer)
  (constraint clearance (min 0.6mm))
  (condition "A.NetName == 'GND' && B.NetName == 'HV?A'"))
(rule "voltage HV clearance outer"
  (layer outer)
  (constraint clearance (min 0.5mm))
  (condition "A.NetName == 'HV?A' && B.NetName != 'GND'"))
"""

DSN = """    (class PWR GND VBAT "HV'A"
      (circuit
        (use_via "Via[0-1]_600:300_um")
      )
      (rule
        (width 500)
        (clearance 200)
      )
    )
    (class "Net-(U1)" SDA
      (circuit
        (use_via "Via[0-1]_600:300_um")
      )
      (rule
        (width 127)
        (clearance 127)
      )
    )
"""


@unittest.skipIf(pcbnew is None, "pcbnew not available")
class VoltageClearance(unittest.TestCase):
    """KiCad's DSN leaves the custom rules out, so the router has to be told."""

    def test_a_pair_rule_raises_only_the_net_that_needs_more(self):
        import freeroute_autoroute as router

        self.assertEqual(router.rule_clearances(RULES), {"VBAT": 0.3, "HV?A": 0.6})
        self.assertEqual(router.rule_clearances("(version 1)"), {})

    def test_each_net_gets_a_class_with_its_clearance(self):
        import freeroute_autoroute as router

        out = router.apply_clearances(DSN, router.rule_clearances(RULES))
        found = {
            block[1]: (block[2].split(), float(block[4]))
            for block in router._DSN_CLASS.finditer(out)
        }
        self.assertEqual(
            found,
            {
                "PWR": (["GND"], 200),
                '"PWR_300um"': (["VBAT"], 300),
                '"PWR_600um"': (["\"HV'A\""], 600),
                '"Net-(U1)"': (["SDA"], 127),
            },
        )
        self.assertEqual(out.count("("), out.count(")"))
        self.assertEqual(out.count("(width 500)"), 3)
        self.assertEqual(router.apply_clearances(DSN, {}), DSN)


if __name__ == "__main__":
    unittest.main()
