#!/usr/bin/env python3
"""Post-process a FreeRouting-imported board in a fresh KiCad process."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import pcbnew

from freeroute_autoroute import (
    all_tracks,
    cut_off_pads,
    stitch_floating_pour,
    tie_distant_ground_pads,
    use_board_rules,
    use_filled_via_in_pad,
)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("board")
    parser.add_argument("--allow-via-in-pad", action="store_true")
    parser.add_argument("--filled-via-in-pad", action="store_true")
    parser.add_argument(
        "--open-only",
        action="store_true",
        help="add no tie via on a ground pad the route did not touch",
    )
    parser.add_argument(
        "--floating-before",
        help="JSON of the pour pieces already cut off before the route; with --open-only they get no via",
    )
    parser.add_argument("--report")
    parser.add_argument(
        "--own-gap-mm",
        type=float,
        default=0.0,
        help="clearance the copper added here keeps, when the board's rule file is not beside it",
    )
    args = parser.parse_args()
    use_board_rules(args.board, args.own_gap_mm)
    use_filled_via_in_pad(args.allow_via_in_pad and args.filled_via_in_pad)

    before = (
        json.loads(Path(args.floating_before).read_text())
        if args.open_only and args.floating_before
        else None
    )
    stitched, unresolved = stitch_floating_pour(args.board, args.allow_via_in_pad, before)
    tied, tie_unresolved = ([], 0) if args.open_only else tie_distant_ground_pads(args.board)
    board = pcbnew.LoadBoard(args.board)
    tracks = all_tracks(board)
    segments = sum(1 for track in tracks if track.GetClass().endswith("TRACK"))
    vias = sum(1 for track in tracks if track.GetClass().endswith("VIA"))
    report = {
        "router": "freerouting",
        "imported_segments": segments,
        "imported_vias": vias,
        "stitch_vias": len(stitched),
        "stitch_unresolved": unresolved,
        "ground_vias": len(tied),
        "ground_unresolved": tie_unresolved,
        "cut_off_pads": cut_off_pads(args.board) if unresolved else [],
        "notes": [],
    }
    if args.report:
        Path(args.report).write_text(json.dumps(report, indent=2, sort_keys=True))
    print(json.dumps(report, sort_keys=True), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
