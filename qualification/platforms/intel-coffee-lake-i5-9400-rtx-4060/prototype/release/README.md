# i5-9400 / B360 MicroATX routing prototype

The single canonical PCB is 244 × 244 mm and has 12 copper layers. It is
generated from the parent Synth source and has one i5-9400 CPU footprint,
one B360 PCH footprint, two DDR4 UDIMM sockets, one PCIe x16 GPU slot, M.2
NVMe, four SATA ports, ATX/EPS inputs, rear USB/HDMI/Ethernet/audio and
MicroATX mounting locations. The rear connectors face outward from one edge.

## Current evidence

- `final-independent-connectivity.log`: 430/430 routed nets connected,
  confirmed against KiCad's zone refill.
- `verification-netlist-parity.json`: 1,138/1,138 connected Synth endpoints
  match the PCB, with no missing or extra endpoints.
- `verification-kicad-drc.json`: KiCad 10.0.9 reports 0 violations and 0
  unconnected items after zone refill. Five DRC check families are explicitly
  ignored by the saved project configuration.
- `verification-kicad-erc.json`: KiCad 10.0.9 reports 0 violations. Four ERC
  check families are explicitly ignored by the saved project configuration.
- `verification-synth-mcp.json`: Synth MCP 0.1.8 validates the current source
  with 0 errors and 168 warnings; its support-circuit knowledge check reports
  0 missing circuits. The warnings still include unverified parts and
  impedance checks and are not a functional signoff.
- Current KiCad 3D views are `../images/latest-board-3d-top.png`,
  `../images/latest-board-3d-bottom.png` and
  `../images/latest-board-3d-angled.png`. All 12 copper-layer PNG renders are
  in `../images/current-layers/`; the direct F.Cu/B.Cu views are also copied
  to `latest-board-top-layer.png` and `latest-board-bottom-layer.png`.

## Files

- `i5_9400_b360_microatx_prototype.kicad_pcb` and `.kicad_pro` are the
  canonical editable board and project settings.
- `i5_9400_b360_microatx_prototype.kicad_sch` is the schematic artifact.
- `../i5_9400_b360_microatx_prototype.synth` is the authoritative Synth
  source; placement is in `../placement.toml`.
- `fabrication-latest.zip` is the Gerber and drill bundle regenerated from
  this canonical PCB on 2026-12-27. It includes all 12 copper layers, mask,
  paste, silkscreen, outline, plated and non-plated drills, and the
  front-to-In1 blind-via drill file.

## Limits

This is a routed topology prototype, not a functionally qualified or
manufacturing-ready motherboard. CPU, PCH, socket and memory package/pin maps
are not fully verified against the exact parts. The DIMM 1.2 V rail has no
regulator source; DDR4 VPP/VTT/reference support and ATX standby/startup/reset
control are incomplete. Synth still reports high-speed skew advisories. DRC
and ERC passing do not prove boot, memory timing, signal integrity, power
integrity or thermal performance. Do not connect this board to a PSU.

Use only the canonical board for routing evidence; no other motherboard's
copper is used.
