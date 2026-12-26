#!/usr/bin/env python3
"""Compare Synth IR net endpoints to the final routed KiCad pad/net map."""
import json
import sys
import pcbnew

if len(sys.argv) != 3:
    raise SystemExit("usage: verify_netlist_parity.py SYNTH_IR.json ROUTED.kicad_pcb")

with open(sys.argv[1], encoding="utf-8") as source:
    ir = json.load(source)

expected = {
    (net["name"], ir["components"][endpoint["component"]]["refdes"],
     str(ir["components"][endpoint["component"]]["part"]["pins"][endpoint["pin"]]["number"]))
    for net in ir["nets"]
    for endpoint in net["endpoints"]
}
board = pcbnew.LoadBoard(sys.argv[2])
actual = {
    (pad.GetNetname(), fp.GetReference(), pad.GetNumber())
    for fp in board.GetFootprints()
    for pad in fp.Pads()
    if pad.GetNetname()
}
missing = sorted(expected - actual)
extra = sorted(actual - expected)
report = {
    "pass": not (missing or extra),
    "synth_net_count": len(ir["nets"]),
    "synth_connected_pin_endpoints": len(expected),
    "pcb_connected_pads": len(actual),
    "missing_in_pcb": missing,
    "extra_in_pcb": extra,
}
print(json.dumps(report, indent=2))
raise SystemExit(0 if report["pass"] else 1)
