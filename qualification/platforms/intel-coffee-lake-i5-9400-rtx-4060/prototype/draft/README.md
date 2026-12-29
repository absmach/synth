# i5-9400 / B360 MicroATX prototype

The canonical candidate is the single 244 × 244 mm, 14-layer board in [`ddr4-pinmap-candidate/`](ddr4-pinmap-candidate/). It has one LGA1151 processor position, one B360 PCH, two DDR4 UDIMM sockets, a PCIe x16 graphics slot, M.2 NVMe, four SATA ports, ATX/EPS power, rear USB, HDMI, Ethernet, audio, and MicroATX mounting points. The current Synth source and KiCad board each contain 230 components. This is a topology/layout prototype: CPU/PCH pin maps and multiple support circuits remain unverified, and the DIMM contact array does not claim the TE socket's exact mechanical footprint.

The earlier 12-layer board is superseded and is not the canonical design. Stale 8-layer and 12-layer Gerber bundles were removed; no fabrication bundle is presented as current until a fresh export is made from this 14-layer candidate.

## Current 14-layer candidate

- Synth: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.synth`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.synth)
- Placement sidecar: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml)
- Routed KiCad board: [`i5_9400_b360_ddr_signal_150_217.kicad_pcb`](ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb)
- Independent Synth-to-KiCad netlist parity: [`netlist-parity-14layer.json`](ddr4-pinmap-candidate/netlist-parity-14layer.json)
- Independent KiCad DRC report: [`final-14layer-drc.json`](ddr4-pinmap-candidate/final-14layer-drc.json)
- Routing and blocker notes: [`routing-resume-status.md`](ddr4-pinmap-candidate/routing-resume-status.md)

The committed parity report matches the exact current Synth and KiCad file hashes: 230 components, 488 nets, and 1,711 connected endpoints with no missing or extra pads. The current hash-bound KiCad 10.0.9 DRC report contains 94 errors (including 23 shorts, 21 copper-clearance violations, and 21 hole-clearance violations), 42 warnings, and zero unconnected items. Six bounded KRT batches reduced DRC errors from 156 to 94 and shorts from 57 to 23 while preserving pad/net parity. The board is not DRC-clean and must not be connected to a power supply. Parity and connectivity do not establish electrical functionality or signoff. Both SPD buses are connected with distinct 0x50/0x51 straps, and SATA data pairs use pins 2–3 and 5–6 with grounds on 1, 4, and 7. Rear USB3 and audio footprints face the case I/O opening, but their placement still needs review against the shield opening.

### Images

![14-layer board, top 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-top.png)

![14-layer board, bottom 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-bottom.png)

![14-layer board, top copper](ddr4-pinmap-candidate/motherboard-14layer-top-copper.png)

![14-layer board, bottom copper](ddr4-pinmap-candidate/motherboard-14layer-bottom-copper.png)

## Qualification limits

This is a routed topology/layout prototype, not a bootable or manufacturing-qualified motherboard. The CPU, PCH and DIMM footprints and several power blocks are prototype models. The board-level power sequencing and startup design, exact CPU/PCH electrical pin assignments, DDR4 training, high-speed link signal integrity, thermal validation, and full component-level signoff remain unverified. Do not connect this prototype to a power supply.
