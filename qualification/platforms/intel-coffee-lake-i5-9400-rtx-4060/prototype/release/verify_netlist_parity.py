#!/usr/bin/env python3
"""Compare Synth's baseline PCB pad/net map to the final routed PCB."""
import json
import sys
import pcbnew

if len(sys.argv) != 3:
    raise SystemExit("usage: verify_netlist_parity.py SYNTH_BASELINE.kicad_pcb ROUTED.kicad_pcb")

def pad_map(path):
    board = pcbnew.LoadBoard(path)
    return {
        (fp.GetReference(), pad.GetNumber()): pad.GetNetname()
        for fp in board.GetFootprints()
        for pad in fp.Pads()
    }

expected = pad_map(sys.argv[1])
actual = pad_map(sys.argv[2])
missing = sorted(set(expected) - set(actual))
added = sorted(set(actual) - set(expected))
mismatched = sorted((key, expected[key], actual[key]) for key in set(expected) & set(actual) if expected[key] != actual[key])
report = {
    "pass": not (missing or added or mismatched),
    "synth_baseline_pad_count": len(expected),
    "routed_pad_count": len(actual),
    "missing_pads": missing,
    "added_pads": added,
    "net_mismatches": [{"ref": k[0], "pad": k[1], "expected": e, "actual": a} for k, e, a in mismatched],
}
print(json.dumps(report, indent=2))
raise SystemExit(0 if report["pass"] else 1)
