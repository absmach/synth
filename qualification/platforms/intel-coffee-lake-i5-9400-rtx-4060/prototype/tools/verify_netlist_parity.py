#!/usr/bin/env python3
"""Compare Synth IR net endpoints to the final routed KiCad pad/net map."""
import json
import hashlib
import sys
import pcbnew

if len(sys.argv) != 4:
    raise SystemExit(
        "usage: verify_netlist_parity.py SYNTH_SOURCE.synth SYNTH_IR.json ROUTED.kicad_pcb"
    )

source_path, ir_path, board_path = sys.argv[1:]
with open(ir_path, encoding="utf-8") as source:
    ir = json.load(source)

expected = {
    (net["name"], ir["components"][endpoint["component"]]["refdes"],
     str(ir["components"][endpoint["component"]]["part"]["pins"][endpoint["pin"]]["number"]))
    for net in ir["nets"]
    for endpoint in net["endpoints"]
}
board = pcbnew.LoadBoard(board_path)
actual = {
    (pad.GetNetname(), fp.GetReference(), pad.GetNumber())
    for fp in board.GetFootprints()
    for pad in fp.Pads()
    if pad.GetNetname()
}
missing = sorted(expected - actual)
extra = sorted(actual - expected)
component_count_matches = len(ir["components"]) == len(board.GetFootprints())
report = {
    "pass": component_count_matches and not (missing or extra),
    "synth_component_count": len(ir["components"]),
    "synth_net_count": len(ir["nets"]),
    "synth_connected_pin_endpoints": len(expected),
    "pcb_component_count": len(board.GetFootprints()),
    "pcb_connected_pads": len(actual),
    "source_file": source_path.rsplit("/", 1)[-1],
    "source_sha256": hashlib.sha256(open(source_path, "rb").read()).hexdigest(),
    "board_file": board_path.rsplit("/", 1)[-1],
    "board_sha256": hashlib.sha256(open(board_path, "rb").read()).hexdigest(),
    "component_count_matches": component_count_matches,
    "missing_in_pcb": missing,
    "extra_in_pcb": extra,
}
print(json.dumps(report, indent=2))
raise SystemExit(0 if report["pass"] else 1)
