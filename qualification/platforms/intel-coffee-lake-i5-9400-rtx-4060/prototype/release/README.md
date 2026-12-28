# i5-9400 / B360 MicroATX routing prototype

The canonical board is 244 × 244 mm, 12 copper layers, with one i5-9400
socket, one B360 PCH, two DDR4 UDIMM sockets, a PCIe x16 graphics slot, M.2
NVMe, SATA, ATX/EPS inputs, rear USB/HDMI/Ethernet/audio, and MicroATX
mounting locations. The current Synth source defines 36 components and 336
nets, including added decoupling passives.

## Routing checkpoint

`i5_9400_b360_microatx_prototype.kicad_pcb` is the current saved candidate.
It has 36 components, 336 nets and 12 copper layers. Two targeted KRT passes
closed the remaining +12V, VCCSA, CPU_RESETN, VCORE and GND connectivity while
preserving this board's own routed copper. KiCad 10.0.9 DRC after zone refill
reports **0 unconnected items and 0 errors**. It reports 31 warnings: 28 local
footprint-library configuration warnings, 2 silk-edge warnings and 1 remaining
GND track-dangling warning. Two isolated GND stubs were removed and the board
was rechecked.

The routed Synth source and sidecars are `i5_9400_b360_microatx_prototype_routed.synth`,
`i5_9400_b360_microatx_prototype_routed.copper.toml`, and
`i5_9400_b360_microatx_prototype_routed.placement.layout.toml`. The copper
sidecar was refreshed from the connected candidate. The imported prototype
parts are in `user-registry/`. Ground stitching uses 26 0.25/0.10 mm HDI
microvia-in-pad stitches; the Synth source declares the required filled/capped
via-in-pad process.

## Evidence status

- `current-routed-candidate-drc.json`: current KiCad DRC after zone refill
  (0 unconnected items, 0 errors, 31 warnings).
- `current-routed-candidate-routing.json` and
  `current-routed-candidate-connectivity.txt`: targeted route passes and final
  connectivity result.
- ERC, full Synth MCP qualification, netlist-parity and fabrication evidence
  still need to be rerun for this final routed checkpoint.

This is a topology prototype, not a functionally qualified or manufacturing
ready motherboard. CPU, PCH, socket and memory pin maps remain conceptual;
power sequencing, DDR4 support circuits, signal integrity and thermal design
are not signed off. Do not connect it to a PSU.
