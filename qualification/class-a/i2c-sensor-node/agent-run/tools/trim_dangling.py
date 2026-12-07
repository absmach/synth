"""Cut back the track overruns KiCad DRC reports as `track_dangling`.

The router can end a segment past the via it joins: the track overlaps the
via, so the net is connected, but its far end runs on into nothing and KiCad
reports `track_dangling`. For exactly the segments a KiCad DRC report names
under `track_dangling` (matched by uuid), this moves the free end back to the
centre of the same-net via the segment overlaps. A segment that overlaps no
such via is left alone and reported, so nothing is removed and no connection
is broken. Re-run KiCad DRC afterwards: it must show no `track_dangling` and
0 unconnected items.

Usage: python3 trim_dangling.py <board.kicad_pcb> <kicad_drc.json>
(run with KiCad's own python, which provides pcbnew)
"""
import json
import math
import sys

import pcbnew


def distance_to_segment(p, a, b):
    ax, ay, bx, by, px, py = a.x, a.y, b.x, b.y, p.x, p.y
    dx, dy = bx - ax, by - ay
    length2 = dx * dx + dy * dy
    t = 0.0 if length2 == 0 else max(0.0, min(1.0, ((px - ax) * dx + (py - ay) * dy) / length2))
    return math.hypot(px - (ax + t * dx), py - (ay + t * dy))


def end_is_joined(board, track, end):
    me = track.m_Uuid.AsString()
    for other in board.GetTracks():
        if other.m_Uuid.AsString() == me or other.GetNetCode() != track.GetNetCode():
            continue
        if other.GetClass() == "PCB_VIA":
            if other.GetPosition() == end:
                return True
        elif other.IsOnLayer(track.GetLayer()) and end in (other.GetStart(), other.GetEnd()):
            return True
    return False


def main(board_path, drc_path):
    report = json.load(open(drc_path))
    flagged = {
        item["uuid"]
        for violation in report["violations"]
        if violation["type"] == "track_dangling"
        for item in violation["items"]
    }
    board = pcbnew.LoadBoard(board_path)
    vias = [t for t in board.GetTracks() if t.GetClass() == "PCB_VIA"]
    changed = 0
    for track in list(board.GetTracks()):
        if track.m_Uuid.AsString() not in flagged or track.GetClass() != "PCB_TRACK":
            continue
        start, end = track.GetStart(), track.GetEnd()
        free = [e for e in (start, end) if not end_is_joined(board, track, e)]
        overlapped = [
            v for v in vias
            if v.GetNetCode() == track.GetNetCode()
            and distance_to_segment(v.GetPosition(), start, end)
            <= v.GetWidth(track.GetLayer()) / 2 + track.GetWidth() / 2
        ]
        if len(free) != 1 or not overlapped:
            print(f"left {track.GetNetname()} {track.GetLayerName()} "
                  f"({track.m_Uuid.AsString()}): no single free end over a via")
            continue
        loose = free[0]
        via = min(overlapped, key=lambda v: math.hypot(v.GetPosition().x - loose.x,
                                                       v.GetPosition().y - loose.y))
        target = via.GetPosition()
        before = pcbnew.ToMM(track.GetLength())
        if loose == start:
            track.SetStart(target)
        else:
            track.SetEnd(target)
        print(f"cut {track.GetNetname()} {track.GetLayerName()} back to the via at "
              f"({pcbnew.ToMM(target.x):.3f}, {pcbnew.ToMM(target.y):.3f}): "
              f"{before:.3f} -> {pcbnew.ToMM(track.GetLength()):.3f} mm")
        changed += 1
    if changed:
        board.Save(board_path)
    print(f"{changed} overrun(s) cut back")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
