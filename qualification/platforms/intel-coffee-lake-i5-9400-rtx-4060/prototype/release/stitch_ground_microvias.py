#!/usr/bin/env python3
"""Tie surface-mount GND pads to the declared 12-layer inner ground planes.

The board uses In1.Cu and In10.Cu as ground planes. A filled/capped HDI
microvia-in-pad connects front-side SMD grounds to In1 and back-side SMD
grounds to In10. Through-hole pads already span the full stack and are skipped.
"""
from __future__ import annotations

import argparse
import math
from pathlib import Path

import pcbnew


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--via-diameter-mm", type=float, default=0.25)
    parser.add_argument("--via-drill-mm", type=float, default=0.10)
    args = parser.parse_args()

    board = pcbnew.LoadBoard(str(args.input))
    gnd = next((net for net in board.GetNetInfo().NetsByName().values()
                if net.GetNetname() == "GND"), None)
    if gnd is None:
        raise SystemExit("board has no GND net")
    existing = {
        (track.GetPosition().x, track.GetPosition().y)
        for track in board.GetTracks()
        if isinstance(track, pcbnew.PCB_VIA) and track.GetNetname() == "GND"
    }

    added: list[str] = []
    skipped: list[str] = []
    for footprint in board.GetFootprints():
        for pad in footprint.Pads():
            if pad.GetNetname() != "GND" or pad.GetAttribute() != pcbnew.PAD_ATTRIB_SMD:
                continue
            size = pad.GetSize()
            if min(pcbnew.ToMM(size.x), pcbnew.ToMM(size.y)) < args.via_diameter_mm:
                skipped.append(f"{footprint.GetReference()}.{pad.GetNumber()}: pad too small")
                continue
            layers = pad.GetLayerSet()
            if layers.Contains(pcbnew.F_Cu):
                pair = (pcbnew.F_Cu, pcbnew.In1_Cu)
            elif layers.Contains(pcbnew.B_Cu):
                pair = (pcbnew.B_Cu, pcbnew.In10_Cu)
            else:
                skipped.append(f"{footprint.GetReference()}.{pad.GetNumber()}: non-outer pad")
                continue
            pos = pad.GetPosition()
            key = (pos.x, pos.y)
            if key in existing:
                skipped.append(f"{footprint.GetReference()}.{pad.GetNumber()}: via already present")
                continue
            # A pre-existing same-net through via centred on a small BGA pad
            # can violate hole-to-hole clearance when the pad is stitched.
            # Replace that redundant via with this surface-to-plane microvia.
            for track in list(board.GetTracks()):
                if not isinstance(track, pcbnew.PCB_VIA) or track.GetNetname() != "GND":
                    continue
                old = track.GetPosition()
                if math.hypot(pcbnew.ToMM(old.x - pos.x), pcbnew.ToMM(old.y - pos.y)) <= 0.06:
                    board.Remove(track)
                    existing.discard((old.x, old.y))
            via = pcbnew.PCB_VIA(board)
            via.SetPosition(pos)
            via.SetWidth(pcbnew.FromMM(args.via_diameter_mm))
            via.SetDrill(pcbnew.FromMM(args.via_drill_mm))
            via.SetViaType(pcbnew.VIATYPE_MICROVIA)
            via.SetLayerPair(*pair)
            via.SetNet(gnd)
            board.Add(via)
            existing.add(key)
            added.append(f"{footprint.GetReference()}.{pad.GetNumber()}:{pcbnew.ToMM(pos.x):.3f},{pcbnew.ToMM(pos.y):.3f}")

    args.output.parent.mkdir(parents=True, exist_ok=True)
    pcbnew.SaveBoard(str(args.output), board)
    print(f"added {len(added)} GND microvias; skipped {len(skipped)} pads")
    for item in added:
        print(f"  {item}")
    for item in skipped:
        print(f"  skipped {item}")


if __name__ == "__main__":
    main()
