# i5-9400 / B360 MicroATX routing prototype

The canonical board is 244 × 244 mm, 12 copper layers, with one i5-9400
socket, one B360 PCH, two DDR4 UDIMM sockets, a PCIe x16 graphics slot, M.2
NVMe, SATA, ATX/EPS inputs, rear USB/HDMI/Ethernet/audio, and MicroATX
mounting locations. The current Synth source defines 36 components and 336
nets, including added decoupling passives.

## Routing checkpoint

`i5_9400_b360_microatx_prototype.kicad_pcb` is the best saved candidate.
KiCad 10.0.9, after zone refill, reports 6 unconnected items and 30 warnings:
28 missing local footprint-library configuration warnings and 2 silk-edge
warnings. The remaining open nets are +12V (2), GND (1), VCCSA (1), CPU_RESETN
(1), and VCORE (1). Routing is not complete.

The candidate preserves this board's own routed copper. Its GND inner planes
and 26 0.25/0.10 mm HDI ground microvia-in-pad stitches were checked with
KiCad DRC; the Synth source declares the via-in-pad process requirement. The
reproducible stitch helper is
`stitch_ground_microvias.py`. A targeted KRT pass on the remaining nets did
not reduce the independent KiCad open count; its dangling-via output was
rejected.

The matching Synth checkpoint and sidecars are `i5_9400_b360_microatx_prototype_routed.synth`,
`i5_9400_b360_microatx_prototype_routed.copper.toml`, and
`i5_9400_b360_microatx_prototype_routed.placement.layout.toml`. The imported
prototype parts are in `user-registry/`.
The existing 3D renders and `fabrication-latest.zip` predate this checkpoint
and do not represent the current board.

## Evidence status

- `current-routed-candidate-drc.json`: current KiCad DRC result after zone
  refill (6 unconnected items, 30 warnings).
- `current-routed-candidate-routing.json` and
  `current-routed-candidate-connectivity.txt`: current routing checkpoint and
  remaining opens.
- ERC, full Synth MCP qualification, and netlist-parity evidence have not been
  rerun for this 36-component checkpoint. Older evidence files are marked
  stale until those checks are repeated.

This is a topology prototype, not a functionally qualified or manufacturing
ready motherboard. CPU, PCH, socket and memory pin maps remain conceptual;
power sequencing, DDR4 support circuits, signal integrity and thermal design
are not signed off. Do not connect it to a PSU.
