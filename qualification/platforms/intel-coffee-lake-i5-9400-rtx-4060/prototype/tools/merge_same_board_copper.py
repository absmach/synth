#!/usr/bin/env python3
"""Carry forward only unchanged copper from an earlier checkpoint of this board.

This refuses another design's copper: every copied net must have the same
name, exact pad membership, exact pad geometry, and unchanged footprint
placement in both PCB files. Use the KiCad Python from the KRT environment.
"""
from __future__ import annotations

import argparse
import fnmatch
import json
from collections import Counter, defaultdict
from pathlib import Path

import pcbnew


def board_maps(board):
    footprints = {fp.GetReference(): fp for fp in board.GetFootprints()}
    pads = defaultdict(dict)
    for ref, fp in footprints.items():
        for pad in fp.Pads():
            net = pad.GetNetname()
            if not net:
                continue
            pos = pad.GetPosition()
            size = pad.GetSize()
            drill = pad.GetDrillSize()
            pads[net][f"{ref}.{pad.GetNumber()}"] = (
                pos.x, pos.y, size.x, size.y, drill.x, drill.y,
                pad.GetLayerSet().FmtHex(),
            )
    return footprints, pads


def footprint_placement(fp):
    pos = fp.GetPosition()
    return pos.x, pos.y, fp.GetOrientationDegrees()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("source", type=Path, help="earlier routed checkpoint of this board")
    parser.add_argument("target", type=Path, help="fresh PCB exported from the current Synth design")
    parser.add_argument("output", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument(
        "--nets", nargs="+", help="limit copied copper to these net names/patterns"
    )
    args = parser.parse_args()

    source = pcbnew.LoadBoard(str(args.source))
    target = pcbnew.LoadBoard(str(args.target))
    source_fp, source_pads = board_maps(source)
    target_fp, target_pads = board_maps(target)
    moved = {
        ref for ref in source_fp.keys() & target_fp.keys()
        if footprint_placement(source_fp[ref]) != footprint_placement(target_fp[ref])
    }

    kept: set[str] = set()
    skipped = Counter()
    for net in source_pads.keys() | target_pads.keys():
        if net not in source_pads or net not in target_pads:
            skipped["net missing"] += 1
            continue
        if source_pads[net].keys() != target_pads[net].keys():
            skipped["pad membership changed"] += 1
            continue
        if source_pads[net] != target_pads[net]:
            skipped["pad geometry changed"] += 1
            continue
        refs = {pad.split(".", 1)[0] for pad in source_pads[net]}
        if refs & moved:
            skipped["connected footprint moved"] += 1
            continue
        if target.FindNet(net) is None:
            skipped["target net missing"] += 1
            continue
        if args.nets and not any(fnmatch.fnmatchcase(net, pattern) for pattern in args.nets):
            continue
        kept.add(net)

    target_tracks = list(target.GetTracks())
    for item in target_tracks:
        if item.GetNetname() in kept:
            target.Remove(item)

    copied = Counter()
    for item in source.GetTracks():
        net = item.GetNetname()
        if net not in kept:
            continue
        clone = item.Duplicate()
        clone.SetNet(target.FindNet(net))
        target.Add(clone)
        copied[net] += 1

    args.output.parent.mkdir(parents=True, exist_ok=True)
    pcbnew.SaveBoard(str(args.output), target)
    report = {
        "source": str(args.source),
        "target": str(args.target),
        "output": str(args.output),
        "copied_from_same_board_checkpoint_only": True,
        "net_filter": args.nets,
        "source_footprints": len(source_fp),
        "target_footprints": len(target_fp),
        "moved_common_footprints": sorted(moved),
        "eligible_unchanged_nets": len(kept),
        "nets_with_copied_copper": len(copied),
        "copied_track_and_via_items": sum(copied.values()),
        "copied_items_per_net": dict(sorted(copied.items())),
        "skipped_net_reasons": dict(skipped),
        "target_tracks_before": len(target_tracks),
        "target_tracks_after": len(list(target.GetTracks())),
    }
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
