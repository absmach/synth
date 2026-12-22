#!/usr/bin/env python3
"""Run FreeRouting on a Synth/KiCad board and import its SES result.

The board arrives un-routed, because routing is the only path: clean-netlist
mode therefore always applies, so the SES geometry is produced against the
same board state on both sides of the external router.

The `--report` this writes is the router's own account of what it did. It is
recorded, and the independent checks downstream compare it against the copper
that was actually written, rather than taking it as the answer.
"""

from __future__ import annotations

import argparse
import collections
import contextlib
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
from pathlib import Path

import pcbnew

from import_freerouting_ses_text import MIN_TRACK_MM, thin_track_count


def _top_level_netclass_blocks(text: str) -> list[str]:
    """Extract KiCad's top-level net_class forms without a full S-expression parser."""
    blocks = []
    start = 0
    while True:
        start = text.find("\n\t(net_class", start)
        if start < 0:
            return blocks
        depth = 0
        in_string = False
        escaped = False
        end = len(text)
        for index in range(start + 1, len(text)):
            char = text[index]
            if in_string:
                if escaped:
                    escaped = False
                elif char == "\\":
                    escaped = True
                elif char == '"':
                    in_string = False
            elif char == '"':
                in_string = True
            elif char == "(":
                depth += 1
            elif char == ")":
                depth -= 1
                if depth == 0:
                    end = index + 1
                    break
        blocks.append(text[start:end])
        start = end


def _restore_netclasses(source_path: str, output_path: str) -> None:
    source_text = Path(source_path).read_text()
    output_file = Path(output_path)
    output_text = output_file.read_text()
    if "\n\t(net_class" in output_text:
        return
    blocks = _top_level_netclass_blocks(source_text)
    if not blocks:
        return
    insertion = output_text.find("\n\t(gr_")
    if insertion < 0:
        insertion = output_text.find("\n\t(footprint")
    if insertion < 0:
        raise RuntimeError("could not find a safe insertion point for KiCad netclasses")
    output_file.write_text(
        output_text[:insertion] + "\n".join(blocks) + output_text[insertion:]
    )


def all_tracks(board) -> list:
    """Every track and via on the board, as owned Python objects.

    `GetTracks()` is the documented accessor but it is not usable on every
    KiCad build: its SWIG iterator calls `it.next()`, a name Python 3 removed,
    so on KiCad 10 it raises `AttributeError` before yielding anything.
    Indexing `Tracks()` directly avoids the iterator entirely and works on
    both, so it is tried first and the accessor is only a fallback.
    """
    container = board.Tracks()
    tracks = []
    index = 0
    while True:
        try:
            tracks.append(container[index])
        except IndexError:
            return tracks
        except (TypeError, AttributeError):
            break
        index += 1
    try:
        return list(board.GetTracks())
    except (AttributeError, TypeError):
        return tracks


STITCH_PAD_MM = 0.6
STITCH_DRILL_MM = 0.3
# Room a via needs inside a pour: its radius, the zone thermal gap (0.2) and
# a little extra so a thermal spoke still fits. Tried largest first.
STITCH_ROOMS_MM = (0.7, 0.5, 0.4)
STITCH_SEARCH_MM = 4.0
STITCH_STEP_MM = 0.1
STITCH_ROUNDS = 3
# Gap kept between a stitch via's copper and any other net's copper.
STITCH_CLEARANCE_MM = 0.2
# With via-in-pad approved by an operator on a process that does not fill the
# via, only pads at least this wide both ways hold one: solder wicks down an
# open via, and a big pad can spare it.
STITCH_BIG_PAD_MM = 1.5
# Whether the board's process fills and caps a via drilled in a pad
# (`--filled-via-in-pad`: the board declares the process and its manufacturer
# offers it). Then the pad's size no longer matters beyond holding the via,
# so a 0603 capacitor's ground pad, the pad most often fenced in with no room
# beside it, may hold its own.
_FILLED_VIA_IN_PAD = [False]


def use_filled_via_in_pad(filled: bool) -> None:
    _FILLED_VIA_IN_PAD[0] = bool(filled)


def _in_pad_min_mm() -> float:
    """The narrowest pad that may hold a via of its own net."""
    return STITCH_PAD_MM if _FILLED_VIA_IN_PAD[0] else STITCH_BIG_PAD_MM
# Max error allowed when shrinking a pour piece, in mm.
STITCH_DEFLATE_ERROR_MM = 0.01
# A ground pad on an outer pour is tied to the inner planes only if a via or
# through-hole pad of its net lies this close to the pad's edge, in the same
# pour piece. Farther
# away its return current runs through the pour, which is a long loop for a
# decoupling capacitor or a protection part.
STITCH_TIE_MM = 2.0

_STITCH_STEPS = int(STITCH_SEARCH_MM / STITCH_STEP_MM)
# Grid offsets around a pad, nearest first, so the first legal spot is the
# closest one. Ties break on the offset itself to keep the order fixed.
_STITCH_OFFSETS = sorted(
    (
        (dx, dy)
        for dx in range(-_STITCH_STEPS, _STITCH_STEPS + 1)
        for dy in range(-_STITCH_STEPS, _STITCH_STEPS + 1)
    ),
    key=lambda o: (o[0] ** 2 + o[1] ** 2, o),
)


def _mm(value: float) -> int:
    return pcbnew.FromMM(value)


def _fragments(polys):
    """Each filled piece of a pour as its own polygon (outline plus holes)."""
    for index in range(polys.OutlineCount()):
        piece = pcbnew.SHAPE_POLY_SET()
        piece.AddOutline(polys.COutline(index))
        for hole in range(polys.HoleCount(index)):
            piece.AddHole(polys.CHole(index, hole))
        yield piece


def _is_anchored(piece, tracks, pads, net) -> bool:
    """True if a via or through-hole pad of `net` sits inside `piece`.

    Those reach the inner planes. An SMD pad only touches its own layer, so a
    piece holding nothing else is cut off from the rest of the net.
    """
    for track in tracks:
        if (
            track.GetClass().endswith("VIA")
            and track.GetNetCode() == net
            and piece.PointInside(track.GetPosition())
        ):
            return True
    return any(
        pad.GetNetCode() == net
        and pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH
        and piece.PointInside(pad.GetPosition())
        for pad in pads
    )


def _pads_in_the_way(board) -> list:
    """Every pad new copper has to keep clear of: the ones with copper and the
    bare holes, such as a connector's locating pegs, which have none."""
    return [pad for pad in board.GetPads() if pad.IsOnCopperLayer() or pad.HasHole()]


def _via_fits(tracks, pads, net, point, in_pad=False) -> bool:
    """True if a via at `point` keeps clear of every pad and other nets' tracks.

    Not inside a pad: solder wicks into it, the fab charges extra for
    via-in-pad, and Synth's release gate rejects it unless approved. With
    `in_pad` (that approval) a big pad of the via's own net, such as a QFN
    exposed pad, may hold the via.
    """
    via = pcbnew.SHAPE_CIRCLE(point, _mm(STITCH_PAD_MM / 2))
    clearance = _mm(_own_gap_mm())
    for track in tracks:
        # Never on or against another via, whatever its net: they would be one
        # hole drilled twice.
        if track.GetClass().endswith("VIA") and (
            track.GetPosition() - point
        ).EuclideanNorm() < _mm(STITCH_PAD_MM + _own_gap_mm()):
            return False
        if track.GetNetCode() == net:
            continue
        if track.GetEffectiveShape().Collide(via, clearance):
            return False
    for pad in pads:
        big = min(pad.GetSizeX(), pad.GetSizeY()) >= _mm(_in_pad_min_mm())
        if in_pad and big and pad.GetNetCode() == net:
            continue
        if pad.GetEffectiveShape(pad.GetLayer()).Collide(via, clearance):
            return False
    return True


def _stitch_point(piece, tracks, pads, net, anchor_pads, in_pad=False):
    """The legal via position closest to one of `anchor_pads`, or None."""
    for room in STITCH_ROOMS_MM:
        inner = pcbnew.SHAPE_POLY_SET(piece)
        inner.Deflate(
            _mm(room),
            pcbnew.CORNER_STRATEGY_ROUND_ALL_CORNERS,
            _mm(STITCH_DEFLATE_ERROR_MM),
        )
        if inner.OutlineCount() == 0:
            continue
        for dx, dy in _STITCH_OFFSETS:
            for pad in anchor_pads:
                pos = pad.GetPosition()
                point = pcbnew.VECTOR2I(
                    pos.x + _mm(dx * STITCH_STEP_MM),
                    pos.y + _mm(dy * STITCH_STEP_MM),
                )
                if inner.PointInside(point) and _via_fits(
                    tracks, pads, net, point, in_pad
                ):
                    return point
    return None


def _add_via(board, net, point, size=None):
    """A through via; `size` is (diameter, drill) in KiCad units, else the
    helper's usual one."""
    diameter, drill = size or (_mm(STITCH_PAD_MM), _mm(STITCH_DRILL_MM))
    via = pcbnew.PCB_VIA(board)
    via.SetPosition(point)
    via.SetViaType(pcbnew.VIATYPE_THROUGH)
    via.SetWidth(pcbnew.F_Cu, diameter)
    via.SetDrill(drill)
    via.SetNetCode(net)
    board.Add(via)
    return via


def _floating_pieces(board, tracks, pads):
    """(net, layer name, piece, pads) for each outer pour piece cut off from its net.

    Only a zone's first layer is looked at: Synth writes one zone per layer.
    """
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    # A net poured on an inner layer is reached by any via: a piece holding one
    # is anchored. With only outer pours, a via is a link between an F.Cu and a
    # B.Cu piece, and a piece is joined to its net only if the links lead to
    # the net's main pour (the joined set with the most copper): a ground via
    # that lands on a B.Cu scrap fenced in by other nets ties nothing.
    inner = {
        zone.GetNetCode()
        for zone in board.Zones()
        if zone.GetFirstLayer() not in (pcbnew.F_Cu, pcbnew.B_Cu)
    }
    pieces = []
    for zone in board.Zones():
        layer = zone.GetFirstLayer()
        if layer not in (pcbnew.F_Cu, pcbnew.B_Cu):
            continue
        for piece in _fragments(zone.GetFilledPolysList(layer)):
            pieces.append((zone.GetNetCode(), layer, piece))
    parent = list(range(len(pieces)))

    def find(i):
        while parent[i] != i:
            parent[i] = parent[parent[i]]
            i = parent[i]
        return i

    def holding(net, point, layer=None):
        return [
            i
            for i, (n, l, piece) in enumerate(pieces)
            if n == net and (layer is None or l == layer) and piece.PointInside(point)
        ]

    links = [
        (track.GetNetCode(), [track.GetPosition()], None)
        for track in tracks
        if track.GetClass().endswith("VIA")
    ]
    links += [
        (track.GetNetCode(), [track.GetStart(), track.GetEnd()], track.GetLayer())
        for track in tracks
        if not track.GetClass().endswith("VIA")
    ]
    links += [
        (pad.GetNetCode(), [pad.GetPosition()], None)
        for pad in pads
        if pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH
    ]
    for net, points, layer in links:
        hit = [i for point in points for i in holding(net, point, layer)]
        for i in hit[1:]:
            parent[find(i)] = find(hit[0])
    area = {}
    for i, (net, _layer, piece) in enumerate(pieces):
        area[(net, find(i))] = area.get((net, find(i)), 0.0) + piece.Area()
    main = {}
    for (net, root), size in area.items():
        if size > main.get(net, (None, -1.0))[1]:
            main[net] = (root, size)
    found = []
    for i, (net, layer, piece) in enumerate(pieces):
        on_piece = [
            pad
            for pad in pads
            if pad.GetNetCode() == net
            and pad.IsOnLayer(layer)
            and piece.PointInside(pad.GetPosition())
        ]
        if not on_piece:
            continue
        if net in inner:
            joined = _is_anchored(piece, tracks, pads, net)
        else:
            joined = find(i) == main[net][0]
        if not joined:
            found.append((net, board.GetLayerName(layer), piece, on_piece))
    return found


def floating_outlines(board) -> list[dict]:
    """The pour pieces already cut off from their net, as saveable outlines.

    `--open-only` records these before routing: a piece cut off then is not
    the route's doing, and the stitch leaves it as it was.
    """
    found = _floating_pieces(board, all_tracks(board), _pads_in_the_way(board))
    return [
        {
            "net": board.FindNet(net).GetNetname(),
            "layer": layer,
            "outline": [
                [piece.COutline(0).CPoint(i).x, piece.COutline(0).CPoint(i).y]
                for i in range(piece.COutline(0).PointCount())
            ],
        }
        for net, layer, piece, _pads in found
    ]


def _was_floating(board, net, layer, piece, before) -> bool:
    """True if `piece` overlaps a piece of the same net and layer in `before`.

    The rule is conservative: new copper may reshape a piece that was already
    cut off, and that piece is still the old defect. Only a piece sharing no
    copper with any earlier one is the route's doing.
    """
    name = board.FindNet(net).GetNetname()
    for old in before:
        if old["net"] != name or old["layer"] != layer:
            continue
        shape = pcbnew.SHAPE_POLY_SET()
        shape.NewOutline()
        for x, y in old["outline"]:
            shape.Append(x, y)
        shape.BooleanIntersection(piece)
        if shape.OutlineCount() > 0 and shape.Area() > 0:
            return True
    return False


def _drop_preexisting(board, pieces, before):
    """`pieces` without those that were cut off before the route, which are
    reported as left as they were."""
    if not before:
        return pieces
    kept = []
    for net, layer, piece, anchor_pads in pieces:
        if _was_floating(board, net, layer, piece, before):
            names = ", ".join(
                f"{p.GetParentFootprint().GetReference()}.{p.GetNumber()}"
                for p in anchor_pads
            )
            print(
                f"pour piece on {layer} ({names}) was cut off before the route: left as it was",
                flush=True,
            )
        else:
            kept.append((net, layer, piece, anchor_pads))
    return kept


def stitch_floating_pour(
    board_path: str,
    allow_via_in_pad: bool = False,
    leave_alone: list[dict] | None = None,
) -> tuple[list[tuple[float, float]], int]:
    """Join outer-layer pour pieces that no via ties to the rest of their net.

    The router counts a pad lying on a pour as connected, but KiCad's refill
    cuts the pour wherever other nets cross it, and a piece holding only SMD
    pads then has no route to the rest of the net. Add one via inside each
    such piece. Positions are appended to the board file as text, in the same
    form the exporter writes its own vias. A piece with no legal spot is left
    alone and reported: the fix there is a layout change, or approving
    via-in-pad (`allow_via_in_pad`), which is not this script's call.

    `leave_alone` (`--open-only`) lists the pieces that were cut off before the
    route: they get no via, and are reported, not counted as left cut off.

    Returns the via positions added and the number of pieces left cut off.
    """
    use_board_rules(board_path)
    board = pcbnew.LoadBoard(board_path)
    pads = _pads_in_the_way(board)
    tracks = all_tracks(board)
    added: list[tuple[int, float, float]] = []
    pieces = []
    for _ in range(STITCH_ROUNDS):
        pieces = _floating_pieces(board, tracks, pads)
        pieces = _drop_preexisting(board, pieces, leave_alone)
        added_now = 0
        round_vias = []
        for net, _layer, piece, anchor_pads in pieces:
            # A via added earlier this round may already reach this piece
            # (a through via serves the F.Cu and B.Cu piece at the same spot).
            # A via that was there before does not count: the piece is cut off
            # with it, its other end landing on a scrap of the other layer.
            if any(
                via.GetNetCode() == net and piece.PointInside(via.GetPosition())
                for via in round_vias
            ):
                continue
            point = _stitch_point(piece, tracks, pads, net, anchor_pads)
            if point is None and allow_via_in_pad:
                point = _stitch_point(
                    piece, tracks, pads, net, anchor_pads, in_pad=True
                )
            if point is not None:
                via = _add_via(board, net, point)
                tracks.append(via)
                round_vias.append(via)
                added.append((net, pcbnew.ToMM(point.x), pcbnew.ToMM(point.y)))
                added_now += 1
        if added_now == 0:
            break
    else:
        pieces = _drop_preexisting(
            board, _floating_pieces(board, tracks, pads), leave_alone
        )
    for _net, layer, _piece, anchor_pads in pieces:
        names = ", ".join(
            f"{p.GetParentFootprint().GetReference()}.{p.GetNumber()}"
            for p in anchor_pads
        )
        sys.stderr.write(
            f"warning: pour piece on {layer} still cut off from its net ({names})\n"
        )
    _append_vias(board_path, board, added)
    return [(x, y) for _, x, y in added], len(pieces)


def _near_pad(pad, layer, point, limit) -> bool:
    """True if `point` is within `limit` of the pad's copper edge on `layer`.

    The edge, not the centre: a via cannot sit inside a pad or within the
    clearance of it, so a large pad's centre can be farther from any via than
    its edge is.
    """
    return pad.GetEffectiveShape(layer).Collide(
        pcbnew.SHAPE_CIRCLE(point, 1), limit
    )


def _inside_pad_disc(pads, net, point) -> bool:
    """True if `point` is inside the disc Synth's gate reads a pad of `net` as.

    The connectivity check treats a pad as the disc of its larger half-dimension
    and calls a via of the same net inside it a via-in-pad, which the fab
    charges for (filled and capped vias). A via beside a long pad can sit in
    that disc without touching the pad, so stay out of it.
    """
    for pad in pads:
        if pad.GetNetCode() != net:
            continue
        radius = max(pad.GetSizeX(), pad.GetSizeY()) // 2
        if (pad.GetPosition() - point).EuclideanNorm() <= radius:
            return True
    return False


def _nearest_via_spot(piece, tracks, pads, net, pad, limit):
    """The legal via position nearest to `pad`'s centre, within `limit` of its edge.

    Unlike `_stitch_point`, which prefers the roomiest spot in the whole search
    window, this takes the nearest one whatever its margin: a close spot with
    a little less room beats a roomy one beyond the tie distance.
    """
    inner = pcbnew.SHAPE_POLY_SET(piece)
    inner.Deflate(
        _mm(STITCH_ROOMS_MM[-1]),
        pcbnew.CORNER_STRATEGY_ROUND_ALL_CORNERS,
        _mm(STITCH_DEFLATE_ERROR_MM),
    )
    if inner.OutlineCount() == 0:
        return None
    layer = pad.GetLayer()
    pos = pad.GetPosition()
    for dx, dy in _STITCH_OFFSETS:
        point = pcbnew.VECTOR2I(
            pos.x + _mm(dx * STITCH_STEP_MM), pos.y + _mm(dy * STITCH_STEP_MM)
        )
        if (
            inner.PointInside(point)
            and _near_pad(pad, layer, point, limit)
            and _via_fits(tracks, pads, net, point)
            and not _inside_pad_disc(pads, net, point)
        ):
            return point
    return None


_GROUND_NET = re.compile(r"[ADPS]?GND[A-Z0-9_]*|VSS[A-Z0-9_]*")


def _is_ground_net(name: str) -> bool:
    """True for a net named like ground, ignoring a sheet path such as `/GND`."""
    return _GROUND_NET.fullmatch(name.rsplit("/", 1)[-1].upper()) is not None


def _distant_ground_pads(board, tracks, pads):
    """(net, piece, pad) for each outer SMD pad lying on a ground pour with no
    tie within `STITCH_TIE_MM`, in a fixed order. Pours of other nets are skipped.

    A tie is a via or through-hole pad of the net inside the same pour piece: a
    tie in another piece is not reachable through copper.
    """
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    limit = _mm(STITCH_TIE_MM)
    found = []
    for zone in board.Zones():
        layer = zone.GetFirstLayer()
        if layer not in (pcbnew.F_Cu, pcbnew.B_Cu) or not _is_ground_net(
            zone.GetNetname()
        ):
            continue
        net = zone.GetNetCode()
        for piece in _fragments(zone.GetFilledPolysList(layer)):
            ties = [
                track.GetPosition()
                for track in tracks
                if track.GetClass().endswith("VIA")
                and track.GetNetCode() == net
                and piece.PointInside(track.GetPosition())
            ] + [
                pad.GetPosition()
                for pad in pads
                if pad.GetNetCode() == net
                and pad.GetAttribute() == pcbnew.PAD_ATTRIB_PTH
                and piece.PointInside(pad.GetPosition())
            ]
            for pad in pads:
                if (
                    pad.GetNetCode() == net
                    and pad.GetAttribute() == pcbnew.PAD_ATTRIB_SMD
                    and pad.IsOnLayer(layer)
                    and piece.PointInside(pad.GetPosition())
                    and not any(_near_pad(pad, layer, tie, limit) for tie in ties)
                ):
                    found.append((net, piece, pad))
    found.sort(
        key=lambda item: (
            item[2].GetParentFootprint().GetReference(),
            item[2].GetNumber(),
        )
    )
    return found


def tie_distant_ground_pads(board_path: str) -> tuple[list[tuple[float, float]], int]:
    """Add a via beside each outer ground pad that has no tie within reach.

    `stitch_floating_pour` only rescues pour pieces with no way to the rest of
    the net. A piece tied by one far-off via still leaves its pads with a long
    return path. Each such pad gets a via at the nearest legal spot in its own
    piece, never inside a pad. A pad with no legal spot is left alone and
    reported.

    Returns the via positions added and the number of pads left without a tie.
    """
    board = pcbnew.LoadBoard(board_path)
    pads = _pads_in_the_way(board)
    tracks = all_tracks(board)
    added: list[tuple[int, float, float]] = []
    for _ in range(STITCH_ROUNDS):
        added_now = 0
        for net, piece, pad in _distant_ground_pads(board, tracks, pads):
            # A via added earlier this round may already tie this pad.
            if any(
                track.GetClass().endswith("VIA")
                and track.GetNetCode() == net
                and piece.PointInside(track.GetPosition())
                and _near_pad(pad, pad.GetLayer(), track.GetPosition(), _mm(STITCH_TIE_MM))
                for track in tracks
            ):
                continue
            point = _nearest_via_spot(
                piece, tracks, pads, net, pad, _mm(STITCH_TIE_MM)
            )
            if point is not None:
                tracks.append(_add_via(board, net, point))
                added.append((net, pcbnew.ToMM(point.x), pcbnew.ToMM(point.y)))
                added_now += 1
        if added_now == 0:
            break
    remaining = _distant_ground_pads(board, tracks, pads)
    for _net, _piece, pad in remaining:
        sys.stderr.write(
            f"warning: ground pad {pad.GetParentFootprint().GetReference()}."
            f"{pad.GetNumber()} has no via within {STITCH_TIE_MM} mm and no room "
            "for one\n"
        )
    _append_vias(board_path, board, added)
    return [(x, y) for _, x, y in added], len(remaining)


def _append_vias(board_path: str, board, added) -> None:
    if not added:
        return
    text = Path(board_path).read_text(encoding="utf-8")
    end = text.rstrip().rfind(")")
    if end < 0:
        raise ValueError(f"{board_path} does not look like a KiCad board")
    records = []
    for net, x, y in added:
        name = board.FindNet(net).GetNetname()
        # Synth numbers its nets `(net 26 "GND")`; KiCad 10 itself names them.
        numbered = re.search(rf'\(net (\d+) "{re.escape(name)}"\)', text)
        net_ref = numbered.group(1) if numbered else f'"{name}"'
        key = f"synth-stitch-via/{name}/{x:.4f}/{y:.4f}"
        uid = uuid.uuid5(uuid.NAMESPACE_URL, key)
        records.append(
            f"\t(via\n\t\t(at {x:.4f} {y:.4f})\n\t\t(size {STITCH_PAD_MM})\n"
            f"\t\t(drill {STITCH_DRILL_MM})\n\t\t(layers \"F.Cu\" \"B.Cu\")\n"
            f"\t\t(net {net_ref})\n\t\t(uuid \"{uid}\")\n\t)\n"
        )
    Path(board_path).write_text(
        text[:end] + "".join(records) + text[end:], encoding="utf-8"
    )


# A fault is first repaired where it is: the nets with copper this near the
# faulty pad are taken up and routed again round its way out, with the rest
# of the board's copper left in place.
REPAIRS = int(os.environ.get("SYNTH_ROUTER_REPAIRS", "3"))
RIP_REACH_MM = 2.5
# More faulty pads than this is not a local fault: taking up the nets round
# all of them is most of the board, and the whole-board reroute does that.
REPAIR_MAX_PADS = 8


def fencing_nets(board, pad_names, skip=frozenset()) -> set[str]:
    """The routed nets with copper within `RIP_REACH_MM` of the pads
    `pad_names`, and those pads' own nets: what a local repair takes up.

    Never a poured net (its copper is the pour) nor one of `skip`.
    """
    poured = {zone.GetNetname() for zone in board.Zones()}
    pads = [
        pad for pad in board.GetPads()
        if pad.IsOnCopperLayer() and _pad_name(pad) in pad_names
    ]
    reach = _mm(RIP_REACH_MM)
    nets = {pad.GetNetname() for pad in pads}
    for track in all_tracks(board):
        name = track.GetNetname()
        if name in nets:
            continue
        shape = track.GetEffectiveShape()
        if any(pad.GetEffectiveShape(pad.GetLayer()).Collide(shape, reach) for pad in pads):
            nets.add(name)
    return {name for name in nets if name and name not in poured and name not in skip}


# Side of a square of the grid `_reaching_pads` looks for neighbours in.
REACH_CELL_MM = 2.0


def _reaching_pads(board, skip=frozenset()) -> set[str]:
    """The uuids of the tracks and vias of `board` joined to a pad of their net.

    Traced outward from the pads: copper touching a pad, a via or a track of
    its net on a shared layer. A loop of copper that no pad reaches is not.
    The nets named in `skip` are not traced.
    """
    layers = list(board.GetEnabledLayers().CuStack())
    cell = _mm(REACH_CELL_MM)

    def spans(item):
        kind = item.GetClass()
        if kind == "PAD" or kind.endswith("VIA"):
            return [layer for layer in layers if item.IsOnLayer(layer)]
        return [item.GetLayer()]

    def cells(item, layer):
        box = item.GetBoundingBox()
        for x in range(box.GetLeft() // cell, box.GetRight() // cell + 1):
            for y in range(box.GetTop() // cell, box.GetBottom() // cell + 1):
                yield layer, x, y

    pads_of: dict[str, list] = {}
    for pad in board.GetPads():
        if pad.IsOnCopperLayer() and pad.GetNetname():
            pads_of.setdefault(pad.GetNetname(), []).append(pad)
    items_of: dict[str, list] = {}
    for item in board.GetTracks():
        name = item.GetNetname()
        if name and name not in skip:
            items_of.setdefault(name, []).append(item)
    reached: set[str] = set()
    for name, items in items_of.items():
        # Copper can only touch what shares a grid cell with it.
        grid: dict[tuple, list] = {}
        for item in items:
            uid = item.m_Uuid.AsString()
            for layer in spans(item):
                for key in cells(item, layer):
                    grid.setdefault(key, []).append((uid, item))
        front = list(pads_of.get(name, []))
        while front:
            current = front.pop()
            for layer in spans(current):
                shape = current.GetEffectiveShape(layer)
                for key in cells(current, layer):
                    for uid, other in grid.get(key, ()):
                        if uid not in reached and shape.Collide(other.GetEffectiveShape(layer), 0):
                            reached.add(uid)
                            front.append(other)
    return reached


def keep_copper(board, routed, taken_up) -> list:
    """Copy the copper of `routed` onto `board`, all but the nets `taken_up`
    and what `board` already holds. Returns the items added, for
    `drop_copper`.

    Only copper that reaches a pad of its net is copied: a stray loop of a
    net's copper that no pad reaches is not a connection to keep.

    The router then finds the board routed but for those nets, and routes
    only them.
    """
    def key(item):
        if item.GetClass().endswith("VIA"):
            at = item.GetPosition()
            return ("via", item.GetNetname(), at.x, at.y)
        a, b = item.GetStart(), item.GetEnd()
        return ("track", item.GetNetname(), item.GetLayer(), a.x, a.y, b.x, b.y)

    held = {key(item) for item in all_tracks(board)}
    reached = _reaching_pads(routed, skip=taken_up)
    added = []
    # The board's own list gives each item as what it is: a via read through
    # `all_tracks` is a plain track and has no via type or drill to copy.
    for item in routed.GetTracks():
        name = item.GetNetname()
        net = board.FindNet(name) if name else None
        if net is None or name in taken_up or key(item) in held or item.GetClass().endswith("ARC"):
            continue
        if item.m_Uuid.AsString() not in reached:
            continue
        if item.GetClass().endswith("VIA"):
            copy = pcbnew.PCB_VIA(board)
            copy.SetPosition(item.GetPosition())
            copy.SetViaType(item.GetViaType())
            copy.SetLayerPair(item.TopLayer(), item.BottomLayer())
            copy.SetWidth(pcbnew.F_Cu, item.GetWidth(pcbnew.F_Cu))
            copy.SetDrill(item.GetDrill())
        else:
            copy = pcbnew.PCB_TRACK(board)
            copy.SetStart(item.GetStart())
            copy.SetEnd(item.GetEnd())
            copy.SetWidth(item.GetWidth())
            copy.SetLayer(item.GetLayer())
        copy.SetNet(net)
        board.Add(copy)
        held.add(key(item))
        added.append(copy)
    return added


def drop_copper(board, items) -> None:
    """Take the copper `keep_copper` added off `board` again."""
    for item in items:
        board.Remove(item)
        # As in `strip_copper`: a removed item freed while pads still point
        # at the board's connectivity crashes the next read.
        _DETACHED.append(item)


REROUTES = int(os.environ.get("SYNTH_ROUTER_REROUTES", "3"))
# A slow board is not routed again: one that has used this much time, or half
# of what the caller allows when that is more. A caller that gives a large
# board a long limit means the reroutes to have their share of it.
REROUTE_MAX_SPENT_S = 180
# A second route that takes far longer than the first is not converging.
REROUTE_SLOWDOWN = 2
REROUTE_MIN_TIMEOUT_S = 60
# For a caller that does not say when it stops the run.
DEFAULT_TIME_LIMIT_S = 150
TIME_LIMIT_MARGIN_S = 10
# What FreeRouting narrows a track to where it does not fit.
NECK_RATIO = 0.75
FAN_OUT_WIDTH_MM = 0.2


def reroute_timeout(
    first_route_s: float, finish_s: float, spent_s: float, limit_s: float
) -> float:
    """Seconds another route may take, or 0 when there is no time for one.

    The caller kills the run at `limit_s`, and the finished first result is lost
    with it. So the import after the route has to fit as well, and a route that
    would get less time than the first one needed is not started.
    """
    left_s = limit_s - spent_s - 2 * finish_s - TIME_LIMIT_MARGIN_S
    allowed_s = min(
        max(REROUTE_MIN_TIMEOUT_S, REROUTE_SLOWDOWN * first_route_s), left_s
    )
    if spent_s > max(REROUTE_MAX_SPENT_S, limit_s / 2) or allowed_s < first_route_s:
        return 0
    return max(allowed_s, 0)


def fastroute_thread_caps(threads: int) -> list[str]:
    """FastRoute's own thread settings, held to the run's `--threads`.

    FastRoute takes `-mt` but leaves its autorouter and optimizer on every core
    (21 on a 22-core machine), which ran the CPU to 100 C on a 20-part board.
    Its `--router.*` settings are what it obeys.
    """
    threads = max(1, threads)
    return [
        f"--router.autorouter.max_threads={threads}",
        f"--router.optimizer.max_threads={threads}",
    ]


def unrouted_count(output: str) -> int | None:
    """Connections FreeRouting's last score line leaves open, if it has one."""
    counts = re.findall(r"final score: [^(]*\((\d+) unrouted", output)
    return int(counts[-1]) if counts else None


def unrouted_after(run: subprocess.CompletedProcess) -> int | None:
    """Connections a finished engine run leaves open, read from both streams.

    FreeRouting logs its score lines to stdout and FastRoute to stderr; read from
    stdout alone, a FastRoute run has no count, and a reroute that closed every
    fault is never taken.
    """
    return unrouted_count((run.stdout or "") + "\n" + (run.stderr or ""))


def widen_thin_tracks(dsn_text: str) -> str:
    """The DSN with no track width that falls under the fab's minimum when narrowed.

    Where a track does not fit, FreeRouting narrows a piece of it to 3/4 and
    keeps the clearance for that width; no setting turns this off. A track
    already at the fab's minimum then goes below it. The import widens it back,
    which leaves it too near its neighbour.
    """
    least_um = math.ceil(MIN_TRACK_MM * 1000 / NECK_RATIO)
    return re.sub(
        r"\(width (\d+(?:\.\d+)?)\)",
        lambda match: f"(width {least_um})"
        if float(match[1]) < least_um
        else match[0],
        dsn_text,
    )


def _pad_name(pad) -> str:
    return f"{pad.GetParentFootprint().GetReference()}.{pad.GetNumber()}"


_VOLTAGE_RULE = re.compile(
    r"\(constraint clearance \(min ([\d.]+)mm\)\)\s*"
    r"""\(condition "A\.NetName == '([^']*)'(?: && B\.NetName == '([^']*)')?"""
)
_DSN_NAME = r'(?:"[^"]*"|[^\s()"]+)'
_DSN_CLASS = re.compile(
    rf"[ \t]*\(class ({_DSN_NAME})((?:\s+{_DSN_NAME})*)"
    r"(\s*\(circuit.*?\(clearance )([\d.]+)(\)\s*\)\s*\)[ \t]*\n?)",
    re.S,
)


def rule_clearances(rules: str) -> dict[str, float]:
    """The copper clearance in mm each net needs by the board's `.kicad_dru`.

    Two nets are held apart by the larger of their values, so a rule for a pair
    only raises the net that already needs more.
    """
    found = [(float(mm), a, b) for mm, a, b in _VOLTAGE_RULE.findall(rules)]
    needs: dict[str, float] = {}
    for mm, net, other in found:
        if not other:
            needs[net] = max(mm, needs.get(net, 0))
    # Of two nets that need the same, the one more pair rules name is raised:
    # it is the net the rules are about (a high-voltage rail held off every
    # other), and the other is often the poured net, whose pads the router
    # does not hold its class clearance from.
    named: dict[str, int] = {}
    for _, net, other in found:
        if other:
            named[net] = named.get(net, 0) + 1
            named[other] = named.get(other, 0) + 1
    for mm, net, other in found:
        if other and max(needs.get(net, 0), needs.get(other, 0)) < mm:
            raised = max((net, other), key=lambda name: (needs.get(name, 0), named[name]))
            needs[raised] = mm
    return needs


def board_rule_gap(board_path: str) -> float:
    """The widest copper clearance, in mm, any rule beside the board asks for,
    and never less than `STITCH_CLEARANCE_MM`.

    Copper this helper lays itself (a stitch via, a pin's way out) keeps it
    from every other net: a ground via 0.2 mm from a rail the rules hold
    0.3 mm off ground fails the board that was otherwise whole.
    """
    source = Path(board_path)
    stem = source.name.removesuffix(".kicad_pcb")
    widest = STITCH_CLEARANCE_MM
    for cut in ("", ".fastroute", ".freerouting", ".synth"):
        rules = source.with_name(f"{stem.removesuffix(cut)}.kicad_dru")
        if rules.exists():
            for mm in re.findall(r"\(constraint clearance \(min ([\d.]+)mm\)\)", rules.read_text()):
                widest = max(widest, float(mm))
    return widest


# The clearance this helper's own copper keeps: `board_rule_gap` of the board
# in hand, set by `use_board_rules`.
_OWN_GAP_MM = [0.0]


def use_board_rules(board_path: str, at_least: float = 0.0) -> float:
    """Hold this helper's copper to the rules beside `board_path`, and to
    `at_least`: a board being worked on in a scratch folder has no rule file
    beside it, and the caller passes what the source board's rules ask."""
    _OWN_GAP_MM[0] = max(board_rule_gap(board_path), at_least, _OWN_GAP_MM[0])
    return _OWN_GAP_MM[0]


def _own_gap_mm() -> float:
    return max(_OWN_GAP_MM[0], STITCH_CLEARANCE_MM)


def apply_clearances(dsn_text: str, needs: dict[str, float]) -> str:
    """The DSN with each net of `needs` in a class that keeps its clearance.

    KiCad's DSN export knows the net classes but not the custom rules. The
    router holds two classes apart by the larger of their clearances.
    """
    # A quote in a net name is `?` in a rule.
    patterns = [
        (re.compile(re.escape(name).replace(r"\?", ".")), mm * 1000)
        for name, mm in needs.items()
    ]

    def split(block: re.Match) -> str:
        name, nets, middle, clearance, tail = block.groups()
        members: dict[float, list[str]] = {float(clearance): []}
        for net in re.findall(_DSN_NAME, nets):
            need = max(
                (um for p, um in patterns if p.fullmatch(net.strip('"'))), default=0
            )
            members.setdefault(max(need, float(clearance)), []).append(net)
        if len(members) == 1:
            return block[0]
        return "".join(
            f"    (class {name if um == float(clearance) else _wider_name(name, um)}"
            + "".join(f"\n      {net}" for net in names)
            + f"{middle}{um:g}{tail}"
            for um, names in members.items()
        )

    return _DSN_CLASS.sub(split, dsn_text)


def _wider_name(name: str, um: float) -> str:
    plain = name.strip('"')
    return f'"{plain}_{um:g}um"'


def parse_net_layers(values: list[str]) -> dict[str, tuple[str, ...]]:
    """`NET=L1,L2` arguments as the layers each net may use."""
    pins: dict[str, tuple[str, ...]] = {}
    for value in values:
        net, sep, layers = value.rpartition("=")
        if not sep or not net or not layers:
            raise SystemExit(f"--net-layers expects NET=LAYER[,LAYER...], got {value!r}")
        pins[net] = tuple(layers.split(","))
    return pins


def _dsn_word(name: str) -> str:
    return name if re.fullmatch(r'[^\s()"]+', name) else f'"{name}"'


def apply_layer_pins(dsn_text: str, pins: dict[str, tuple[str, ...]]) -> str:
    """The DSN with each pinned net in a class that may use only its layers.

    KiCad's DSN export carries the net classes but not the design's layer pins
    (`netclass { layers … }`). Specctra says it with `(use_layer …)` in the
    class's circuit; FreeRouting and FastRoute both obey it. A class whose nets
    are pinned to different layers is split, one class per set of layers, so
    no net is held to another net's layers.
    """
    if not pins:
        return dsn_text

    def split(block: re.Match) -> str:
        name, nets, middle, clearance, tail = block.groups()
        groups: dict[tuple[str, ...] | None, list[str]] = {}
        for net in re.findall(_DSN_NAME, nets):
            groups.setdefault(pins.get(net.strip('"')), []).append(net)
        if set(groups) == {None}:
            return block[0]
        out = []
        for index, (layers, members) in enumerate(groups.items()):
            label = name
            if index > 0:
                label = f'"{name.strip(chr(34))}_layers{index}"'
            body = middle
            if layers:
                use = "(use_layer " + " ".join(_dsn_word(layer) for layer in layers) + ")"
                body = re.sub(
                    r"\(circuit(\s*)", lambda m: f"(circuit{m[1]}{use}{m[1]}", body, count=1
                )
            out.append(
                f"    (class {label}"
                + "".join(f"\n      {net}" for net in members)
                + f"{body}{clearance}{tail}"
            )
        return "".join(out)

    return _DSN_CLASS.sub(split, dsn_text)


_DETACHED: list = []


def drop_permissive_rule_areas(board) -> list[str]:
    """Remove the rule areas that keep nothing out, and name them.

    KiCad's Specctra export writes every rule area as a keepout for every net
    on its layers, even one whose own flags allow tracks, vias and pads. Synth
    draws such an area to anchor a design rule (`keepout NAME { allow … }`
    keeps other nets out by a `.kicad_dru` condition), so the export turns
    "only these nets here" into "no net here" and the allowed nets cannot
    reach their own pins. Only the router's copy loses the area: the delivered
    board keeps it, and the rule is checked against the routed copper.
    """
    # A comprehension, not `list(board.Zones())`: on KiCad 10 the latter
    # leaves every later wrapper from this board unusable.
    permissive = [
        zone
        for zone in board.Zones()
        if zone.GetIsRuleArea()
        and not (zone.GetDoNotAllowTracks() or zone.GetDoNotAllowVias() or zone.GetDoNotAllowPads())
    ]
    dropped = []
    for zone in permissive:
        dropped.append(zone.GetZoneName())
        board.Remove(zone)
        # Kept alive: a removed item nobody holds is freed under the board,
        # and every wrapper taken from the board afterwards is corrupt.
        _DETACHED.append(zone)
    return dropped


def lock_copper(board) -> None:
    """Lock every track and via, so the DSN carries them as fixed wiring.

    The router then routes only what the board has open, and its SES holds
    only the new wires. The input board is left as it is: it is the merge base.
    """
    for track in all_tracks(board):
        track.SetLocked(True)


@contextlib.contextmanager
def released_copper(board, names):
    """Unlock the tracks and vias of the nets `names` while the block runs.

    The router then holds them as wiring it may take up and lay again, not as
    fixed wiring, and its SES carries them. Locked again afterwards.
    """
    moved = [item for item in all_tracks(board) if item.GetNetname() in names]
    for item in moved:
        item.SetLocked(False)
    try:
        yield moved
    finally:
        for item in moved:
            item.SetLocked(True)


def open_net_codes(board) -> set[int]:
    """The nets with a connection still open, pours counted as filled.

    A net is open when the copper and pour joined to one of its pads do not
    reach all of its pads. `--open-only` leaves every other net's copper alone.
    """
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    connectivity = board.GetConnectivity()
    connectivity.RecalculateRatsnest()
    pads_of: dict[int, list] = {}
    for pad in board.GetPads():
        if pad.IsOnCopperLayer() and pad.GetNetCode() > 0:
            pads_of.setdefault(pad.GetNetCode(), []).append(pad)
    return {
        code
        for code, pads in pads_of.items()
        if len(pads) > 1
        and sum(1 for item in connectivity.GetConnectedItems(pads[0]) if item.GetClass() == "PAD")
        < len(pads)
    }


def on_open_nets(board, names, open_codes):
    """`names` cut to the pads on `open_codes`; all of them when that is None."""
    if open_codes is None:
        return names
    return {
        _pad_name(pad)
        for pad in board.GetPads()
        if pad.GetNetCode() in open_codes and _pad_name(pad) in names
    }


def reroute_additions(board, cut_off, boxed, open_codes, fan_out, ground_net_codes, everywhere):
    """The pads that get a way out laid before the next route.

    The cut-off and boxed-in pads not yet done, and with `everywhere` every
    surface ground pad too; `open_codes` (`--open-only`) cuts both to the pads
    on open nets.
    """
    added = on_open_nets(board, set(cut_off) | set(boxed), open_codes) - fan_out
    if everywhere:
        added |= {
            _pad_name(pad)
            for pad in board.GetPads()
            if pad.GetNetCode() in ground_net_codes
            and pad.GetAttribute() == pcbnew.PAD_ATTRIB_SMD
        } - fan_out
        added = on_open_nets(board, added, open_codes)
    return added


def preroute_fanout(board, ground_net_codes, no_via, open_codes=None) -> None:
    """Lay the ways out for ground and boxed-in pads before the first route.

    With `open_codes` (`--open-only`), only pads on those nets get any: the
    rest of the board's copper is left as it is.
    """
    # A ground pin in a fine-pitch row gets its stub and via before the
    # engine routes: the engine counts it connected through the pour and
    # runs its neighbours' tracks round it, which leaves its sliver of
    # pour cut off with no room for a via (the fault the reroute below
    # then chases). Laying them first is what a layout engineer does.
    if os.environ.get("SYNTH_GROUND_FANOUT_FIRST", "1") != "0":
        fine = on_open_nets(board, set(fine_pitch_ground_pads(board, ground_net_codes)), open_codes)
        if fine:
            done = fan_out_poured_pads(board, set(fine), inward=True)
            print(
                f"ground vias laid first at {done} of {len(fine)} fine-pitch ground pin(s): "
                + ", ".join(sorted(fine)),
                flush=True,
            )
    # A pad with no room beside it for a via, such as an inner-row ball,
    # has one way out: the small via its net class declares, in the pad.
    # Laid after the first route it lands among tracks already there.
    small = on_open_nets(board, small_via_pads(board, no_via), open_codes)
    if small:
        done = fan_out_poured_pads(board, small, boxed_only=True)
        done += fan_out_open_pads(board, small, no_via, boxed_only=True)
        print(f"vias laid first in {done} boxed-in pad(s)", flush=True)
    # The second way to route a board (`SYNTH_GROUND_FANOUT_ALL=1`): every
    # other surface ground pad gets its via first too, as a layout
    # engineer gives each decoupling capacitor its own. It costs routing
    # room, so it is not how a board is first tried.
    if os.environ.get("SYNTH_GROUND_FANOUT_ALL", "0") == "1":
        fine_set = set(fine_pitch_ground_pads(board, ground_net_codes))
        rest = on_open_nets(
            board,
            {
                _pad_name(pad)
                for pad in board.GetPads()
                if pad.GetNetCode() in ground_net_codes
                and pad.GetAttribute() == pcbnew.PAD_ATTRIB_SMD
                and _pad_name(pad) not in fine_set
            },
            open_codes,
        )
        done = fan_out_poured_pads(board, rest)
        print(f"ground vias laid first at {done} of {len(rest)} other ground pad(s)", flush=True)


def strip_copper(board) -> None:
    """Take every track and via off the board but the poured nets' vias.

    Ground stitching vias are part of the board's plane topology, not the
    router's candidate geometry: they stay in the clean netlist so the planes
    remain joined after import.
    """
    poured = {zone.GetNetCode() for zone in board.Zones()}
    for track in all_tracks(board):
        if track.GetClass() == "PCB_VIA" and track.GetNetCode() in poured:
            continue
        board.Remove(track)
        # Kept alive, as the dropped rule areas are: a removed track nobody
        # holds is freed under the board, and the pads read next come back as
        # corrupt wrappers (a board that arrived with fan-out tracks crashed
        # the helper).
        _DETACHED.append(track)


def keep_out_netless_pad_clearances(board) -> list[str]:
    """Keep the router out of the ring a net-less pad keeps clear, and name the pads.

    KiCad's Specctra export drops a pad's own clearance, so a fiducial asking
    for 0.6 mm is routed past at the board's 0.127 mm and its 2 mm mask
    opening is bridged by the track. A pad with no net cannot carry the rule
    in a DSN class, so its ring becomes a keepout on the router's copy of the
    board: as wide as the larger of the clearance and the mask opening.
    """
    rings = []
    # Taken whole first, as everywhere in this helper: asking a pad for its
    # footprint while the board's pad vector is being walked leaves the rest
    # of the walk unusable on KiCad 10.
    pads = [pad for pad in board.GetPads()]
    for pad in pads:
        clearance = pad.GetLocalClearance() or 0
        if pad.GetNetCode() > 0 or clearance <= 0 or not pad.IsOnCopperLayer():
            continue
        size = pad.GetSize()
        margin = pad.GetLocalSolderMaskMargin() or 0
        copper = [layer for layer in pad.GetLayerSet().Seq() if pcbnew.IsCopperLayer(layer)]
        rings.append(
            (_pad_name(pad).rstrip("."), pad.GetPosition(), max(size.x, size.y) / 2 + max(clearance, margin), copper)
        )
    named = []
    for name, centre, radius, copper in rings:
        layers = pcbnew.LSET()
        for layer in copper:
            layers.AddLayer(layer)
        zone = pcbnew.ZONE(board)
        zone.SetIsRuleArea(True)
        zone.SetLayerSet(layers)
        zone.SetDoNotAllowTracks(True)
        zone.SetDoNotAllowVias(True)
        zone.SetDoNotAllowZoneFills(False)
        zone.SetDoNotAllowPads(False)
        zone.SetDoNotAllowFootprints(False)
        outline = zone.Outline()
        outline.NewOutline()
        for step in range(16):
            angle = 2 * math.pi * step / 16
            # the polygon circumscribes the circle, so no gap is left at a vertex
            reach = radius / math.cos(math.pi / 16)
            outline.Append(
                int(centre.x + reach * math.cos(angle)),
                int(centre.y + reach * math.sin(angle)),
            )
        board.Add(zone)
        named.append(name)
    return named


_AREA_RULE = re.compile(
    r"""\(condition "A\.insideArea\('([^']+)'\)((?: && A\.NetName != '[^']*')+)"\)"""
)


def area_allowed_nets(rules: str) -> dict[str, set[str]]:
    """The nets each rule area lets in, from the board's `.kicad_dru`.

    Synth writes `keepout NAME { allow … }` as a condition that keeps every
    other net out: `A.insideArea('NAME') && A.NetName != 'X' && …`.
    """
    allowed: dict[str, set[str]] = {}
    for name, nets in _AREA_RULE.findall(rules):
        allowed.setdefault(name, set()).update(re.findall(r"!= '([^']*)'", nets))
    return allowed


def isolate_nets(dsn_text: str, nets: set[str]) -> tuple[str, list[str]]:
    """The DSN with `nets` moved to classes of their own, and the other classes.

    Each class keeps its rules; the moved nets go to `<class>_AREA`. Ignoring
    the returned classes then routes only `nets`.
    """
    others: list[str] = []

    def split(block: re.Match) -> str:
        name, members, middle, clearance, tail = block.groups()
        names = re.findall(_DSN_NAME, members)
        moved = [net for net in names if net.strip('"') in nets]
        kept = [net for net in names if net.strip('"') not in nets]
        parts = []
        if kept:
            parts.append((name, kept))
            others.append(name.strip('"'))
        if moved:
            parts.append((f'"{name.strip(chr(34))}_AREA"', moved))
        return "".join(
            f"    (class {label}" + "".join(f"\n      {net}" for net in group) + f"{middle}{clearance}{tail}"
            for label, group in parts
        )

    return _DSN_CLASS.sub(split, dsn_text), others


def export_dsn(
    board,
    dsn: str,
    needs: dict[str, float],
    pins: dict[str, tuple[str, ...]] | None = None,
) -> bool:
    if not pcbnew.ExportSpecctraDSN(board, dsn):
        return False
    path = Path(dsn)
    text = apply_clearances(path.read_text(), needs)
    path.write_text(with_clearance_margin(apply_layer_pins(text, pins or {})))
    return True


# What the router is asked to keep beyond each clearance. It works on its own
# outline of a rounded or turned pad and on a grid; KiCad then measures the
# real copper, and a track laid at exactly the rule comes out a few microns
# inside it.
CLEARANCE_MARGIN_UM = float(os.environ.get("SYNTH_ROUTER_CLEARANCE_MARGIN_UM", "0"))
_DSN_PLAIN_CLEARANCE = re.compile(r"\(clearance (\d+(?:\.\d+)?)\)")


def with_clearance_margin(dsn_text: str, margin_um: float = CLEARANCE_MARGIN_UM) -> str:
    """The DSN with every copper-to-copper clearance `margin_um` wider.

    A typed clearance, such as `(clearance 31.75 (type smd_smd))` between the
    pads of a footprint, is the parts' own geometry and is left as it is.
    """
    return _DSN_PLAIN_CLEARANCE.sub(
        lambda found: f"(clearance {float(found[1]) + margin_um:g})", dsn_text
    )


def crowded_thin_tracks(board_path: str) -> int:
    """How many tracks of an imported board stand too close to another net now
    that the import has widened them to the least the fab makes.

    A repair may lay a track thinner than that; it is a fault only where the
    full width does not fit.
    """
    board = pcbnew.LoadBoard(board_path)
    settings = board.GetDesignSettings()
    tracks = all_tracks(board)
    pads = _pads_in_the_way(board)

    def asked(item) -> int:
        return item.GetNet().GetNetClassSlow().GetClearance() if item.GetNetCode() > 0 else 0

    crowded = 0
    for track in tracks:
        if track.GetClass().endswith("VIA") or track.GetWidth() > _mm(MIN_TRACK_MM):
            continue
        layer = track.GetLayer()
        shape = track.GetEffectiveShape()
        for other in [*tracks, *pads]:
            if other.GetNetCode() == track.GetNetCode() and other.GetNetCode() > 0:
                continue
            if other.HasHole() and other.GetEffectiveHoleShape().Collide(shape, settings.m_HoleClearance):
                crowded += 1
                break
            gap = max(settings.m_MinClearance, asked(track), asked(other))
            if other.IsOnLayer(layer) and other.GetEffectiveShape(layer).Collide(shape, gap):
                crowded += 1
                break
    return crowded


def cut_off_pads(board_path: str) -> list[str]:
    """The pads, as `U2.8`, on a pour piece that is cut off from its net."""
    board = pcbnew.LoadBoard(board_path)
    pads = _pads_in_the_way(board)
    return sorted(
        {
            _pad_name(pad)
            for _net, _layer, _piece, on_piece in _floating_pieces(
                board, all_tracks(board), pads
            )
            for pad in on_piece
        }
    )


def _fan_out_spot(piece, tracks, pads, pad, toward=None, reach=None, gap=None):
    """The nearest spot for a via that a straight track from `pad` reaches,
    no farther than `reach` mm from the pad's edge (`STITCH_TIE_MM` when None).
    The track keeps `gap` mm from other nets (`STITCH_CLEARANCE_MM` when None).

    With `toward` (a point, the part's centre), spots on that side of the pad
    come first: a fenced-in pin of a chip takes its via in under the body,
    inside the pin ring, where no neighbour's track has to pass, instead of
    out in the fan-out its neighbours need.
    """
    net = pad.GetNetCode()
    layer = pad.GetLayer()
    start = pad.GetPosition()
    inner = pcbnew.SHAPE_POLY_SET(piece)
    inner.Deflate(
        _mm(STITCH_ROOMS_MM[-1]),
        pcbnew.CORNER_STRATEGY_ROUND_ALL_CORNERS,
        _mm(STITCH_DEFLATE_ERROR_MM),
    )
    others = [
        item.GetEffectiveShape(layer)
        for item in [*tracks, *pads]
        if item.GetNetCode() != net and item.IsOnLayer(layer)
    ]
    offsets = _STITCH_OFFSETS
    if toward is not None:
        ix, iy = toward.x - start.x, toward.y - start.y
        norm = math.hypot(ix, iy) or 1.0

        def inward(offset):
            dx, dy = offset
            length = math.hypot(dx, dy) or 1.0
            return (dx * ix + dy * iy) / (length * norm) > 0.7

        offsets = [o for o in _STITCH_OFFSETS if inward(o)] + [o for o in _STITCH_OFFSETS if not inward(o)]
    for dx, dy in offsets:
        point = pcbnew.VECTOR2I(
            start.x + _mm(dx * STITCH_STEP_MM), start.y + _mm(dy * STITCH_STEP_MM)
        )
        if (
            not inner.PointInside(point)
            or not _near_pad(pad, layer, point, _mm(reach or STITCH_TIE_MM))
            or _inside_pad_disc(pads, net, point)
            or not _via_fits(tracks, pads, net, point)
        ):
            continue
        stub = pcbnew.SHAPE_SEGMENT(start, point, _mm(FAN_OUT_WIDTH_MM))
        if not any(shape.Collide(stub, _mm(max(gap or 0, 0) or _own_gap_mm())) for shape in others):
            return point
    return None


# Kept over the board's own clearance by a track laid at that clearance, so
# rounding in the fab check never reads it as a breach.
RULE_MARGIN_MM = 0.02


# Pads closer than this, centre to centre, leave no room between them for a
# via with its clearance either side (0.6 mm + 2 x 0.127 mm): a ground pin
# fenced in by such neighbours cannot be reached from the pour once their
# tracks leave. 0.65 mm pitch parts measure 0.65-0.66 after rotation, so
# the limit carries a margin rather than sitting on one package's pitch.
FINE_PITCH_MM = 0.81


def fine_pitch_ground_pads(board, ground_net_codes) -> list[str]:
    """SMD pads on a poured net with a pad of another net within
    `FINE_PITCH_MM`, centre to centre, on two opposite sides: the pins whose
    neighbours' tracks fence their sliver of pour in. A pin at the end of a
    row keeps open pour past its free side and is left to the engine."""
    names = []
    for footprint in board.GetFootprints():
        pads = [pad for pad in footprint.Pads() if pad.IsOnCopperLayer()]
        for pad in pads:
            if pad.GetNetCode() not in ground_net_codes or pad.GetAttribute() != pcbnew.PAD_ATTRIB_SMD:
                continue
            here = pad.GetPosition()
            sides = []
            for other in pads:
                if other is pad or other.GetNetCode() in ground_net_codes:
                    continue
                dx = pcbnew.ToMM(other.GetPosition().x - here.x)
                dy = pcbnew.ToMM(other.GetPosition().y - here.y)
                d = math.hypot(dx, dy)
                if 0 < d <= FINE_PITCH_MM:
                    sides.append((dx / d, dy / d))
            fenced = any(a[0] * b[0] + a[1] * b[1] < -0.7 for i, a in enumerate(sides) for b in sides[i + 1 :])
            if fenced:
                names.append(_pad_name(pad))
    return names


def _in_pad_spot(tracks, pads, pad):
    """The pad's own centre, when the process fills a via there, the via fits
    inside the pad and it keeps clear of everything else; else None."""
    if not _FILLED_VIA_IN_PAD[0] or min(pad.GetSizeX(), pad.GetSizeY()) < _mm(
        STITCH_PAD_MM
    ):
        return None
    point = pad.GetPosition()
    others = [other for other in pads if other is not pad]
    return point if _via_fits(tracks, others, pad.GetNetCode(), point) else None


# Grid for the spot of a via inside a small pad, in mm.
IN_PAD_STEP_MM = 0.01


def _class_via_in_pad(board, tracks, pads, pad):
    """The (point, (diameter, drill)) of the pad's net class via in the pad,
    when the process fills a via there and one fits; else None.

    For a pad too small for the helper's usual via, such as an inner-row ball
    with a pad on every side. Only a class the design gives a smaller via: that
    is the author asking for it. Such a via may be wider than the pad, so each
    neighbour is held to the exact clearance the board's check will ask, and
    the via moves off the pad's centre, never out of the pad, when one side
    has less room than the other (a row of pins beside an exposed pad).
    """
    if not _FILLED_VIA_IN_PAD[0]:
        return None
    net_class = pad.GetNet().GetNetClassSlow()
    diameter, drill = net_class.GetViaDiameter(), net_class.GetViaDrill()
    if not 0 < drill < diameter < _mm(STITCH_PAD_MM):
        return None
    settings = board.GetDesignSettings()
    floor = max(settings.m_MinClearance, net_class.GetClearance())
    # A custom rule wider than the helper's usual gap holds here too.
    if _own_gap_mm() > STITCH_CLEARANCE_MM:
        floor = max(floor, _mm(_own_gap_mm()))
    centre = pad.GetPosition()
    reach = diameter + floor + _mm(1.0)
    own = pad.GetEffectiveShape(pad.GetLayer())
    holes, shapes = [], []
    for item in [*pads, *tracks]:
        if item.m_Uuid == pad.m_Uuid:
            continue
        box = item.GetBoundingBox()
        box.Inflate(reach)
        if not box.Contains(centre):
            continue
        if item.HasHole():
            holes.append(item.GetEffectiveHoleShape())
        if item.GetNetCode() != pad.GetNetCode():
            asked = item.GetNet().GetNetClassSlow().GetClearance() if item.GetNetCode() > 0 else 0
            shapes.append((item.GetEffectiveShape(item.GetLayer()), max(floor, asked)))
    steps = int(pcbnew.ToMM(max(pad.GetSizeX(), pad.GetSizeY())) / 2 / IN_PAD_STEP_MM)
    offsets = sorted(
        ((dx, dy) for dx in range(-steps, steps + 1) for dy in range(-steps, steps + 1)),
        key=lambda o: (o[0] ** 2 + o[1] ** 2, o),
    )
    for dx, dy in offsets:
        point = pcbnew.VECTOR2I(
            centre.x + _mm(dx * IN_PAD_STEP_MM), centre.y + _mm(dy * IN_PAD_STEP_MM)
        )
        if not own.Collide(point, 0):
            continue
        via = pcbnew.SHAPE_CIRCLE(point, diameter // 2)
        hole = pcbnew.SHAPE_CIRCLE(point, drill // 2)
        if any(other.Collide(hole, settings.m_HoleToHoleMin) for other in holes):
            continue
        if any(
            shape.Collide(via, gap) or shape.Collide(hole, settings.m_HoleClearance)
            for shape, gap in shapes
        ):
            continue
        return point, (diameter, drill)
    return None


def _lay_via_in_pad(board, tracks, pads, pad) -> bool:
    """Give `pad` a via of its own in it, where the process allows; adds it to
    `tracks`."""
    point, size = _in_pad_spot(tracks, pads, pad), None
    if point is None:
        found = _class_via_in_pad(board, tracks, pads, pad)
        if found is None:
            return False
        point, size = found
    tracks.append(_add_via(board, pad.GetNetCode(), point, size))
    return True


def fan_out_poured_pads(board, names, inward=False, boxed_only=False) -> int:
    """Give the poured pads `names` a track and a via each before routing.

    The router counts a pad on a pour as connected and may then run tracks all
    round it, which cuts its piece of pour off with no room left for a via.
    Copper laid first keeps the way out open. `boxed_only` leaves alone a pad
    with room for a via beside it. Returns the number of pads done.
    """
    pads = _pads_in_the_way(board)
    tracks = all_tracks(board)
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    done = 0
    for zone in board.Zones():
        layer = zone.GetFirstLayer()
        if layer not in (pcbnew.F_Cu, pcbnew.B_Cu):
            continue
        net = zone.GetNetCode()
        for piece in _fragments(zone.GetFilledPolysList(layer)):
            for pad in pads:
                if (
                    _pad_name(pad) not in names
                    or pad.GetNetCode() != net
                    or pad.GetAttribute() != pcbnew.PAD_ATTRIB_SMD
                    or not pad.IsOnLayer(layer)
                    or not piece.PointInside(pad.GetPosition())
                ):
                    continue
                toward = pad.GetParentFootprint().GetPosition() if inward else None
                point = _fan_out_spot(piece, tracks, pads, pad, toward)
                if point is None:
                    # No room beside the pad: in it, where the process allows.
                    done += _lay_via_in_pad(board, tracks, pads, pad)
                    continue
                if boxed_only:
                    continue
                stub = pcbnew.PCB_TRACK(board)
                stub.SetStart(pad.GetPosition())
                stub.SetEnd(point)
                stub.SetWidth(_mm(FAN_OUT_WIDTH_MM))
                stub.SetLayer(layer)
                stub.SetNetCode(net)
                board.Add(stub)
                tracks += [stub, _add_via(board, net, point)]
                done += 1
    return done


def open_pads(board_path: str) -> list[str]:
    """The SMD pads, as `U2.9`, the router left off their net.

    On each routed net (a poured net is `cut_off_pads`' business) the pads are
    grouped by the copper that joins them. The largest group is the net; a
    pad in a group of one or two beside it is a pin the router boxed in. Of
    a larger group the two pads nearest across the gap are named, one on
    each side.
    """
    board = pcbnew.LoadBoard(board_path)
    poured = {zone.GetNetCode() for zone in board.Zones()}
    pads_of: dict[int, list] = {}
    for pad in board.GetPads():
        if pad.IsOnCopperLayer() and pad.GetNetCode() > 0 and pad.GetNetCode() not in poured:
            pads_of.setdefault(pad.GetNetCode(), []).append(pad)
    copper_of: dict[int, list] = {}
    for track in all_tracks(board):
        copper_of.setdefault(track.GetNetCode(), []).append(track)
    names = []
    for net, pads in pads_of.items():
        if len(pads) < 2:
            continue
        copper = copper_of.get(net, [])
        items = [*pads, *copper]
        parent = list(range(len(items)))

        def find(i):
            while parent[i] != i:
                parent[i] = parent[parent[i]]
                i = parent[i]
            return i

        def touches(item, point, layer):
            """Whether `item` holds copper at `point` on `layer` (None: any)."""
            if item.GetClass() == "PAD":
                on = layer is None or item.IsOnLayer(layer)
            elif item.GetClass().endswith("VIA"):
                on = True
            else:
                on = layer is None or item.GetLayer() == layer
            return on and item.HitTest(point)

        # A track joins what lies under either end; a via what lies under it
        # on any layer.
        for k, piece in enumerate(copper, start=len(pads)):
            if piece.GetClass().endswith("VIA"):
                ends, layer = [piece.GetPosition()], None
            else:
                ends, layer = [piece.GetStart(), piece.GetEnd()], piece.GetLayer()
            for point in ends:
                for m, other in enumerate(items):
                    if m != k and touches(other, point, layer):
                        parent[find(m)] = find(k)
        groups: dict[int, list] = {}
        for m, pad in enumerate(pads):
            groups.setdefault(find(m), []).append(pad)
        if len(groups) < 2:
            continue
        ordered = sorted(groups.values(), key=len, reverse=True)
        for group in ordered[1:]:
            if len(group) <= 2:
                names += [
                    _pad_name(pad)
                    for pad in group
                    if pad.GetAttribute() == pcbnew.PAD_ATTRIB_SMD
                ]
            else:
                # A net left in two halves: the fault is where they come
                # nearest, so the pad on each side of that gap is named.
                def apart(pair):
                    a, b = pair[0].GetPosition(), pair[1].GetPosition()
                    return math.hypot(a.x - b.x, a.y - b.y)

                near, far = min(
                    ((a, b) for a in group for b in ordered[0]), key=apart
                )
                names += [_pad_name(near), _pad_name(far)]
    return sorted(set(names))


def no_via_classes(board_path: str) -> set[str]:
    """Net classes the board's own rules forbid a via on.

    Read from the rule file beside the board (`<board>.kicad_dru`): a switch
    node or a crystal net that must stay on one layer gets no escape via.
    """
    rules = Path(board_path).with_suffix(".kicad_dru")
    try:
        text = rules.read_text(encoding="utf-8")
    except OSError:
        return set()
    return set(
        re.findall(
            r"\(condition \"A\.NetClass == '([^']+)'\"\)\s*\(constraint disallow via\)",
            text,
        )
    )


def small_via_pads(board, no_via=frozenset()) -> set[str]:
    """The surface pads the process may give a via in the pad, on a net whose
    class declares one smaller than the helper's usual via."""
    if not _FILLED_VIA_IN_PAD[0]:
        return set()
    pads = [pad for pad in board.GetPads() if pad.IsOnCopperLayer() and pad.GetNetCode() > 0]
    on_net = collections.Counter(pad.GetNetCode() for pad in pads)
    return {
        _pad_name(pad)
        for pad in pads
        if pad.GetAttribute() == pcbnew.PAD_ATTRIB_SMD
        and on_net[pad.GetNetCode()] > 1
        and pad.GetNetClassName() not in no_via
        and 0 < pad.GetNet().GetNetClassSlow().GetViaDiameter() < _mm(STITCH_PAD_MM)
    }


def fan_out_open_pads(board, names, no_via=frozenset(), boxed_only=False) -> int:
    """Give the routed-net pads `names` a track and a via each before routing.

    A pin the router boxed in with other nets' tracks is given its way out
    first, as a fenced ground pin is: the via lands under the part's body
    when the pin has neighbours either side, and the router then reaches the
    net from the other layer. `boxed_only` leaves alone a pad with room for a
    via beside it. Returns the number of pads done.
    """
    pads = _pads_in_the_way(board)
    tracks = all_tracks(board)
    poured = {zone.GetNetCode() for zone in board.Zones()}
    rule_gap = pcbnew.ToMM(board.GetDesignSettings().m_MinClearance) + RULE_MARGIN_MM
    box = board.GetBoardEdgesBoundingBox()
    area = pcbnew.SHAPE_POLY_SET()
    area.NewOutline()
    for x, y in (
        (box.GetX(), box.GetY()),
        (box.GetRight(), box.GetY()),
        (box.GetRight(), box.GetBottom()),
        (box.GetX(), box.GetBottom()),
    ):
        area.Append(x, y)
    done = 0
    for pad in pads:
        if (
            _pad_name(pad) not in names
            or pad.GetNetCode() <= 0
            or pad.GetNetCode() in poured
            or pad.GetAttribute() != pcbnew.PAD_ATTRIB_SMD
            or pad.GetNetClassName() in no_via
        ):
            continue
        footprint = pad.GetParentFootprint()
        many = sum(1 for _ in footprint.Pads()) > 4
        # Its neighbours' vias may hold the nearest spots, so the track may
        # run on past them: the vias of a pin row are staggered.
        # Past them the track runs between pads at the pin pitch, where only
        # the board's own clearance fits; the usual margin is tried first.
        toward = footprint.GetPosition() if many else None
        point = None
        # A board whose rules ask for more than the usual margin gets no
        # tighter fallback: the rule is the floor.
        gaps = (None, rule_gap) if _own_gap_mm() <= STITCH_CLEARANCE_MM else (None,)
        for gap in gaps:
            point = _fan_out_spot(area, tracks, pads, pad, toward, STITCH_SEARCH_MM, gap)
            if point is not None:
                break
        if point is None:
            done += _lay_via_in_pad(board, tracks, pads, pad)
            continue
        if boxed_only:
            continue
        stub = pcbnew.PCB_TRACK(board)
        stub.SetStart(pad.GetPosition())
        stub.SetEnd(point)
        stub.SetWidth(_mm(FAN_OUT_WIDTH_MM))
        stub.SetLayer(pad.GetLayer())
        stub.SetNetCode(pad.GetNetCode())
        board.Add(stub)
        tracks += [stub, _add_via(board, pad.GetNetCode(), point)]
        done += 1
    return done


def java_version(java: str) -> str | None:
    """First line of the interpreter's version banner, if it answers."""
    try:
        out = subprocess.run(
            [java, "-version"], capture_output=True, text=True, timeout=30
        )
    except (OSError, subprocess.SubprocessError):
        return None
    banner = (out.stderr or out.stdout).strip()
    return banner.splitlines()[0] if banner else None


def main() -> int:
    began = time.monotonic()
    parser = argparse.ArgumentParser()
    parser.add_argument("input_board")
    parser.add_argument("output_board")
    # Two ways to launch the same Specctra engine: FreeRouting's JAR through
    # a JVM, or a FastRoute binary directly. Exactly one must be supplied;
    # requiring --jar made the shared round trip impossible to reuse.
    parser.add_argument("--jar")
    parser.add_argument("--java", default="java")
    parser.add_argument("--binary", help="FastRoute/Oxitrace binary instead of a JAR + Java")
    parser.add_argument(
        "--engine-name",
        help="name recorded in the report for a --binary run (default: fastroute)",
    )
    parser.add_argument(
        "--deterministic",
        action="store_true",
        help="pass --deterministic to the binary (Oxitrace work-limit routing)",
    )
    parser.add_argument("--fastroute-parity", action="store_true")
    parser.add_argument("--fastroute-no-enhancements", action="store_true")
    parser.add_argument("--fastroute-multi-start", type=int)
    # Dense RP2350 boards often improve through the mid-30s before the
    # router's stagnation guard stops.  Keep the default bounded while
    # allowing explicit overrides for more difficult boards.
    parser.add_argument(
        "--copper-to-edge-clearance-um",
        type=int,
        help=(
            "Minimum copper-to-board-edge clearance, in whole micrometres, "
            "from the board's manufacturer profile. KiCad keeps this in a "
            "custom .kicad_dru rule that Specctra DSN export does not carry, "
            "so it has to be handed to the engine separately. FreeRouting "
            "2.5.0+ honours it; older releases accept and ignore it. "
            "Forwarded to Oxitrace as its copper_to_edge_clearance_um "
            "setting; not forwarded to FastRoute, which has no such setting."
        ),
    )
    parser.add_argument(
        "--net-layers",
        action="append",
        default=[],
        metavar="NET=LAYER[,LAYER...]",
        help="pin a net to these copper layers (written as use_layer on its DSN class)",
    )
    parser.add_argument("--passes", type=int, default=40)
    parser.add_argument("--threads", type=int, default=4)
    parser.add_argument(
        "--time-limit-s",
        type=float,
        default=DEFAULT_TIME_LIMIT_S,
        help=(
            "when the caller stops this run, in seconds from its start. Routing "
            "again has to fit in it; the first route is not cut short"
        ),
    )
    parser.add_argument(
        "--ses-output",
        help="copy the FreeRouting SES result to this path before KiCad import",
    )
    # Accepted and ignored: every route is now a clean-netlist route, so the
    # flag no longer selects anything. The adapter still passes it.
    parser.add_argument(
        "--clean-netlist",
        action="store_true",
        help="accepted for compatibility; always applied",
    )
    parser.add_argument(
        "--allow-via-in-pad",
        action="store_true",
        help="let a ground stitch via sit inside a big pad of its own net",
    )
    parser.add_argument(
        "--filled-via-in-pad",
        action="store_true",
        help="the process fills and caps a via in a pad: any pad of the via's "
        "own net that is as wide as the via may hold one",
    )
    parser.add_argument(
        "--open-only",
        action="store_true",
        help="route only the connections the board has open: its tracks and vias go to "
        "the router as fixed wiring and stay in the result",
    )
    parser.add_argument(
        "--no-import",
        action="store_true",
        help="stop after routing and SES export",
    )
    parser.add_argument(
        "--report",
        help="write a JSON record of what the engine reported here",
    )
    parser.add_argument(
        "--no-retain-session",
        dest="retain_session",
        action="store_false",
        default=True,
        help="delete FreeRouting's scratch data directory when finished",
    )
    args = parser.parse_args()
    if bool(args.jar) == bool(args.binary):
        parser.error(
            "supply exactly one of --jar (FreeRouting) or --binary (FastRoute/Oxitrace)"
        )
    engine = (
        (args.engine_name or "fastroute") if args.binary else "freerouting"
    )

    def write_report(**fields: object) -> None:
        """Record the engine's own account of the run.

        Written even on the failure paths below, because "the router ran and
        then failed" and "the router never ran" are different diagnoses and
        the run record has to tell them apart.
        """
        if not args.report:
            return
        Path(args.report).write_text(json.dumps(fields, indent=2, sort_keys=True))

    with tempfile.TemporaryDirectory(prefix="synth-freerouting-") as work:
        dsn = os.path.join(work, "board.dsn")
        ses = os.path.join(work, "board.ses")
        data = os.path.join(work, "freerouting-data")
        os.makedirs(data)

        # The board arrives un-routed, but strip any copper anyway: a stale
        # track would be routed around by the engine and then merged over,
        # and the independent check would be looking at geometry that was
        # never validated as a route.
        #
        # `Tracks()` exposes a SWIG vector whose indexed values can be
        # borrowed wrappers on newer KiCad builds.  Remove owned Python
        # objects from `GetTracks()` instead; this works with KiCad 9/10
        # and avoids the `SwigPyObject.thisown` failure.
        export_board = pcbnew.LoadBoard(args.input_board)
        open_codes = None
        if args.open_only:
            lock_copper(export_board)
            open_codes = open_net_codes(export_board)
            Path(work, "floating-before.json").write_text(
                json.dumps(floating_outlines(export_board))
            )
        else:
            strip_copper(export_board)
        ground_net_codes = {zone.GetNetCode() for zone in export_board.Zones()}
        for name in keep_out_netless_pad_clearances(export_board):
            print(f"{name} keeps its own clearance: sent to the router as a keepout", flush=True)
        source = Path(args.input_board)
        stem = source.name.removesuffix(".kicad_pcb").removesuffix(".synth")
        rules = source.with_name(f"{stem}.kicad_dru")
        rules_text = rules.read_text() if rules.exists() else ""
        needs = rule_clearances(rules_text)
        use_board_rules(args.input_board)
        use_filled_via_in_pad(args.allow_via_in_pad and args.filled_via_in_pad)
        pins = parse_net_layers(args.net_layers)
        for name in drop_permissive_rule_areas(export_board):
            print(f"rule area {name!r} keeps nothing out: not sent to the router", flush=True)
        no_via = no_via_classes(args.input_board)
        preroute_fanout(export_board, ground_net_codes, no_via, open_codes)
        # An area that lets only some nets in is a keepout for every net in the
        # DSN. FastRoute routes it in two stages: the nets it lets in first,
        # with no keepout, then everything with the keepout, starting from
        # that wiring.
        allowed = area_allowed_nets(rules_text)
        gated = (
            [
                zone
                for zone in _DETACHED
                if zone.GetClass() == "ZONE" and zone.GetZoneName() in allowed
            ]
            if engine == "fastroute"
            else []
        )
        two_stage: set[str] = set()
        for zone in gated:
            two_stage |= allowed[zone.GetZoneName()]
        held_dsn = os.path.join(work, "board-held.dsn")
        first_dsn = os.path.join(work, "board-area.dsn")
        first_ses = os.path.join(work, "board-area.ses")

        def staged(command: list[str], widen: bool, timeout: float | None) -> list[str]:
            """`command`, or its second stage once the first has routed.

            Both DSNs are written from the board as it is now, so a route
            again after a ground via was laid sees the via in both stages.
            """
            if not two_stage:
                return command
            for zone in gated:
                export_board.Add(zone)
            try:
                held = export_dsn(export_board, held_dsn, needs, pins)
            finally:
                for zone in gated:
                    export_board.Remove(zone)
            text, others = isolate_nets(Path(dsn).read_text(), two_stage)
            if widen:
                text = widen_thin_tracks(text)
                Path(held_dsn).write_text(widen_thin_tracks(Path(held_dsn).read_text()))
            Path(first_dsn).write_text(text)
            first = [first_dsn if part == dsn else first_ses if part == ses else part for part in command]
            if others:
                first.append("--router.autorouter.ignore_net_classes=" + ",".join(others))
            if os.path.exists(first_ses):
                os.remove(first_ses)
            try:
                stage = subprocess.run(first, capture_output=True, text=True, timeout=timeout)
            except subprocess.TimeoutExpired:
                stage = None
            if not held or stage is None or stage.returncode != 0 or not os.path.exists(first_ses):
                print("the first stage failed: routed in one pass without the area", flush=True)
                return command
            print(
                f"routed {len(two_stage)} net(s) allowed in a rule area first, "
                "then the board with the area kept out",
                flush=True,
            )
            second = [held_dsn if part == dsn else part for part in command]
            return second + [f"--initial-session={first_ses}"]
        print("routing a clean netlist", flush=True)
        # KiCad's SES importer can discard named netclasses. Keep the source
        # settings alive and restore them after import so the routed board is
        # checked with the same Power/RF constraints as the exported board.
        if not export_dsn(export_board, dsn, needs, pins):
            write_report(router=engine, error="dsn_export_failed")
            raise SystemExit("KiCad Specctra DSN export failed")

        if args.binary:
            command = [
                args.binary,
                "-de",
                dsn,
                "-do",
                ses,
                "-mp",
                str(args.passes),
                "-mt",
                str(args.threads),
            ]
            # FastRoute's own algorithm switches. They are absent from the
            # FreeRouting path so a flag for one engine never leaks into the
            # other's command line.
            if args.fastroute_parity:
                command.append("--parity")
            if args.fastroute_no_enhancements:
                command.append("--no-enhancements")
            if args.fastroute_multi_start:
                command.append(f"--multi-start={args.fastroute_multi_start}")
            # The board-edge floor the DSN drops; FastRoute takes it as a
            # router setting, like FreeRouting 2.5+.
            if engine == "fastroute" and args.copper_to_edge_clearance_um:
                command.append(
                    "--router.copper_to_edge_clearance_um="
                    f"{args.copper_to_edge_clearance_um}"
                )
            if engine == "fastroute":
                command.extend(fastroute_thread_caps(args.threads))
                # Where a track does not fit the engine narrows it to 3/4,
                # which takes one at the fab's minimum below it; the import
                # widens it back and it then stands too near its neighbour.
                # FastRoute can be told never to go under the minimum.
                if os.environ.get("SYNTH_ROUTER_NO_NECK", "1") != "0":
                    command.append(
                        f"--router.min_trace_width_um={round(MIN_TRACK_MM * 1000)}"
                    )
                # Limits counted in work done, not in seconds: the same board
                # routes the same on a busy machine as on an idle one.
                if os.environ.get("SYNTH_ROUTER_COUNT_LIMITS", "1") != "0":
                    command.append("--time-limit-mode=count")
            # Oxitrace switches, likewise kept off the FastRoute path: its
            # CLI translates the Freerouting flags above, and takes the
            # board-edge floor as a --set setting rather than an argument.
            if engine == "oxitrace":
                if args.deterministic:
                    command.append("--deterministic")
                if args.copper_to_edge_clearance_um:
                    command.append(
                        "--set"
                    )
                    command.append(
                        "copper_to_edge_clearance_um="
                        f"{args.copper_to_edge_clearance_um}"
                    )
        else:
            command = [
                args.java,
                "-Djava.awt.headless=true",
                "-jar",
                args.jar,
                "-de",
                dsn,
                "-do",
                ses,
                "-mp",
                str(args.passes),
                "-mt",
                str(args.threads),
                "--user_data_path=" + data,
            ]
            # Absent, or zero, leaves the engine's own default in place: a
            # profile that declares no edge clearance is not a licence to
            # route into the outline.
            if args.copper_to_edge_clearance_um:
                command.append(
                    "--router.copper_to_edge_clearance_um="
                    f"{args.copper_to_edge_clearance_um}"
                )
        started = time.monotonic()
        completed = subprocess.run(staged(command, False, None), capture_output=True, text=True)
        first_route_s = time.monotonic() - started
        if completed.returncode != 0:
            write_report(
                router=engine,
                jar=str(args.jar) if args.jar else None,
                java_version=completed.stderr.strip()[:200] or None if args.jar else None,
                exit_code=completed.returncode,
                notes=[f"{engine} exited non-zero"],
            )
            sys.stderr.write(completed.stdout)
            sys.stderr.write(completed.stderr)
            raise SystemExit(completed.returncode)

        if args.ses_output:
            shutil.copyfile(ses, args.ses_output)
            print(f"saved SES result to {args.ses_output}", flush=True)

        # The engine's own account goes to stdout so it lands in the run's
        # session log. A partial route is the case where it matters most: the
        # SES shows what was produced, and this says why the rest was not.
        sys.stdout.write(completed.stdout)
        sys.stderr.write(completed.stderr)

        if not args.retain_session:
            shutil.rmtree(data, ignore_errors=True)

        if args.no_import:
            write_report(
                router=engine,
                jar=str(args.jar) if args.jar else None,
                java_version=java_version(args.java) if args.jar else None,
                passes=args.passes,
                threads=args.threads,
                ses_path=ses,
                imported_segments=None,
                imported_vias=None,
                notes=["ses exported without import"],
            )
            return 0

        # KiCad 10's Python ImportSpecctraSES can segfault on otherwise valid
        # dense SES geometry. Merge the external router's records textually
        # instead; KiCad CLI performs the authoritative refill and DRC after
        # this step. The merger removes all existing top-level segment/via
        # records before adding the SES records, so the original source file
        # remains a suitable merge base even when the DSN was exported from a
        # copper-free duplicate.
        def finish(ses_path: str, output: str, report: str, rerouted=()) -> dict:
            """Import a SES result, stitch its pours and return the report.

            `rerouted`: nets whose own copper the SES lays again, taken off
            the merge base so it is not doubled.
            """
            here = os.path.dirname(__file__)
            merger = os.path.join(here, "import_freerouting_ses_text.py")
            subprocess.run(
                [sys.executable, merger, args.input_board, ses_path, output]
                + (["--keep-existing"] if args.open_only else [])
                + [part for name in sorted(rerouted) for part in ("--drop-net", name)],
                check=True,
            )
            postprocess = [
                sys.executable,
                os.path.join(here, "freeroute_postprocess.py"),
                output,
                "--report",
                report,
                "--own-gap-mm",
                str(board_rule_gap(args.input_board)),
            ]
            if args.open_only:
                postprocess += [
                    "--open-only",
                    "--floating-before",
                    os.path.join(work, "floating-before.json"),
                ]
            if args.allow_via_in_pad:
                postprocess.append("--allow-via-in-pad")
                if args.filled_via_in_pad:
                    postprocess.append("--filled-via-in-pad")
            subprocess.run(postprocess, check=True)
            return json.loads(Path(report).read_text())

        report_path = os.path.join(work, "report.json")
        started = time.monotonic()
        report = finish(ses, args.output_board, report_path)
        finish_s = time.monotonic() - started

        def faults(ses_path: str, stitched: dict) -> tuple[int, list[str]]:
            """The number of tracks that are too thin, and the pads cut off."""
            thin = thin_track_count(Path(ses_path).read_text())
            return thin, stitched.get("cut_off_pads", [])

        # A fault the import cannot repair has its cause taken away and the
        # board is routed again. The new result is taken only when it has fewer
        # faults and leaves no more connections open. Every engine takes this
        # path: FastRoute and Oxitrace read the same DSN, take the same flags and
        # print the same final score line, and a pad their copper fenced in
        # needs the same ground via laid first.
        notes = []
        best = latest = faults(ses, report)
        best_open = unrouted_after(completed)
        # A pin the engine left open is a fault with the same cure as a
        # fenced ground pad: its way out is laid first and the board routed
        # again.
        boxed = open_pads(args.output_board) if best_open else []
        widen, fan_out = False, set()
        # First where the fault is: the nets round each faulty pad are taken
        # up, the pad's way out laid, and only those nets routed again, with
        # every other track left where it was. A whole new route moves
        # everything and trades one fault for another.
        for repair in range(REPAIRS):
            faulty = on_open_nets(export_board, set(best[1]) | set(boxed), open_codes)
            if not faulty or len(faulty) > REPAIR_MAX_PADS:
                break
            repair_timeout_s = reroute_timeout(
                first_route_s, finish_s, time.monotonic() - began, args.time_limit_s
            )
            if not repair_timeout_s:
                break
            routed = pcbnew.LoadBoard(args.output_board)
            taken_up = fencing_nets(routed, faulty, two_stage)
            if not taken_up:
                break
            kept = keep_copper(export_board, routed, taken_up)
            # Under --open-only every track is locked, the taken-up nets'
            # too: unlocked for the export, the router may take them up.
            moving = released_copper(export_board, taken_up) if args.open_only else contextlib.nullcontext()
            fan_out |= faulty
            fan_out_poured_pads(export_board, faulty)
            fan_out_open_pads(export_board, faulty, no_via_classes(args.input_board))
            for zone in gated:
                export_board.Add(zone)
            try:
                with moving:
                    exported = export_dsn(export_board, dsn, needs, pins)
            finally:
                for zone in gated:
                    export_board.Remove(zone)
                drop_copper(export_board, kept)
            if not exported:
                break
            os.remove(ses)
            os.makedirs(data, exist_ok=True)
            # The repair may narrow where the first route might not: only
            # the few nets taken up are laid again, a connection that would
            # not fit at full width is the fault being repaired, and the
            # board's DRC still judges every track the import widens back.
            narrowing = [part for part in command if not part.startswith("--router.min_trace_width_um=")]
            try:
                again = subprocess.run(
                    narrowing, capture_output=True, text=True, timeout=repair_timeout_s
                )
            except subprocess.TimeoutExpired:
                break
            if again.returncode != 0 or not os.path.exists(ses):
                break
            repair_board = os.path.join(work, f"repair-{repair}.kicad_pcb")
            try:
                repair_report = finish(
                    ses, repair_board, report_path, taken_up if args.open_only else ()
                )
            except subprocess.CalledProcessError:
                break
            latest, still_open = faults(ses, repair_report), unrouted_after(again)
            if latest[0]:
                # The import has widened them: only those with no room count.
                latest = crowded_thin_tracks(repair_board), latest[1]
            better = (
                still_open is not None
                and latest[0] + len(latest[1]) + still_open
                < best[0] + len(best[1]) + (best_open or 0)
            )
            notes.append(
                f"repaired at {', '.join(sorted(faulty))} by routing "
                f"{len(taken_up)} net(s) again: {still_open} open (was {best_open}), "
                f"{latest[0] + len(latest[1])} fault(s) (was {best[0] + len(best[1])}), "
                f"{'taken' if better else 'not taken'}"
            )
            print(notes[-1], flush=True)
            if not better:
                latest = best
                break
            best, best_open, report = latest, still_open, repair_report
            shutil.copyfile(repair_board, args.output_board)
            if args.ses_output:
                shutil.copyfile(ses, args.ses_output)
            sys.stdout.write(again.stdout)
            boxed = open_pads(repair_board) if still_open else []
        misses = 0
        ground_everywhere = False
        for attempt in range(REROUTES):
            if not any(best) and not boxed:
                break
            reroute_timeout_s = reroute_timeout(
                first_route_s, finish_s, time.monotonic() - began, args.time_limit_s
            )
            if not reroute_timeout_s:
                notes.append("not routed again: no time left for it")
                print(notes[-1], flush=True)
                break
            # One change at a time: each takes room from the router, and the
            # first is often enough.
            # Many pads cut off at once is the board, not the pads: the engine
            # fenced the ground in all over, and freeing those few fences in
            # others next time. Every surface ground pad gets its via, as a
            # layout engineer gives each decoupling capacitor its own.
            everywhere = (
                len(latest[1]) > REPAIR_MAX_PADS
                and not ground_everywhere
                and os.environ.get("SYNTH_GROUND_EVERYWHERE", "1") != "0"
            )
            ground_everywhere = ground_everywhere or everywhere
            added = reroute_additions(
                export_board, latest[1], boxed, open_codes, fan_out, ground_net_codes, everywhere
            )
            if added:
                fan_out |= added
                fan_out_poured_pads(export_board, added)
                fan_out_open_pads(export_board, added, no_via_classes(args.input_board))
            elif latest[0] and not widen:
                widen = True
            else:
                break
            if not export_dsn(export_board, dsn, needs, pins):
                break
            if widen:
                Path(dsn).write_text(widen_thin_tracks(Path(dsn).read_text()))
            os.remove(ses)
            os.makedirs(data, exist_ok=True)
            try:
                again = subprocess.run(
                    staged(command, widen, reroute_timeout_s),
                    capture_output=True,
                    text=True,
                    timeout=reroute_timeout_s,
                )
            except subprocess.TimeoutExpired:
                notes.append(f"routing again took over {reroute_timeout_s:.0f} s, stopped")
                print(notes[-1], flush=True)
                break
            if again.returncode != 0 or not os.path.exists(ses):
                break
            retry_board = os.path.join(work, f"retry-{attempt}.kicad_pcb")
            try:
                retry_report = finish(ses, retry_board, report_path)
            except subprocess.CalledProcessError:
                notes.append("routed again, but the result could not be imported")
                print(notes[-1], flush=True)
                break
            latest, still_open = faults(ses, retry_report), unrouted_after(again)
            # Taken when it leaves no more connections open and has fewer
            # faults, an open connection counting as one.
            better = (
                still_open is not None
                and (best_open is None or still_open <= best_open)
                and latest[0] + len(latest[1]) + still_open
                < best[0] + len(best[1]) + (best_open or 0)
            )
            boxed = open_pads(retry_board) if still_open else []
            notes.append(
                f"routed again{' from wider tracks' if widen else ''}"
                f"{' with escape vias laid first at ' + ', '.join(sorted(fan_out)) if fan_out else ''}"
                f": {still_open} open (was {best_open}), "
                f"{latest[0] + len(latest[1])} fault(s) (was {best[0] + len(best[1])}), "
                f"{'taken' if better else 'not taken'}"
            )
            print(notes[-1], flush=True)
            # Two in a row that were no better: a third was, once in thirty.
            misses = 0 if better else misses + 1
            if misses >= 2:
                break
            if better:
                best, best_open, report = latest, still_open, retry_report
                shutil.copyfile(retry_board, args.output_board)
                if args.ses_output:
                    shutil.copyfile(ses, args.ses_output)
                sys.stdout.write(again.stdout)
        report["notes"] = [*report.get("notes", []), *notes]
        write_report(**report)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
