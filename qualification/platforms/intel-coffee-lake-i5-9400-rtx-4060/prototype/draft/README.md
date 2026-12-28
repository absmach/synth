# i5-9400 / B360 MicroATX prototype

The canonical candidate is the single 244 × 244 mm, 14-layer board in [`ddr4-pinmap-candidate/`](ddr4-pinmap-candidate/). It has one LGA1151 processor position, one B360 PCH, two DDR4 UDIMM sockets, a PCIe x16 graphics slot, M.2 NVMe, four SATA ports, ATX/EPS power, rear USB, HDMI, Ethernet, audio, and MicroATX mounting points. The current Synth source defines 196 components, including the DDR power network, pull-ups, decoupling, protection, USB power switches, audio support, standby supply, Super I/O, RTC, and front-panel power switch. The DIMM contacts use the routed project's conceptual pad array mapped to the Micron reference pinout; it does not claim the TE socket's exact mechanical footprint.

The earlier 12-layer board is superseded and is not the canonical design. Stale 8-layer and 12-layer Gerber bundles were removed; no fabrication bundle is presented as current until a fresh export is made from this 14-layer candidate.

## Current 14-layer candidate

- Synth: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.synth`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.synth)
- Placement sidecar: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml)
- Saved routed copper snapshot: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.copper.toml`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.copper.toml) (imported from this same board; 10,324 tracks, 1,990 vias, 12 zones)
- Routed KiCad board: [`i5_9400_b360_ddr_signal_150_217.kicad_pcb`](ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb)
- Routing and DRC reports: [`ddr_signal_150_217_route.json`](ddr4-pinmap-candidate/ddr_signal_150_217_route.json), [`final-14layer-drc.json`](ddr4-pinmap-candidate/final-14layer-drc.json)

The design has 468 nets and 1,591 assigned pin endpoints. Independent IPC-D-356 parity matches all 1,591 Synth pad/net assignments. KiCad 10 with zones refilled reports 0 unconnected items and 0 short or clearance violations; 25 warning-level findings remain: 23 silkscreen placement/edge notices, 1 custom-footprint mismatch, and 1 dangling-track notice. No schematic is supplied, so this report is a PCB DRC, not an ERC. The `+12V` route still contains 0.127 mm tracks, including fan and DDR-regulator input paths, despite the 0.60 mm power-net target; this is an open electrical review item and must not be treated as current-capable. DIMM B bulk capacitors C67 and C69 are connected to the shared CPU/DIMM 1.2 V rail. The SPD slots are strapped to distinct addresses, 0x50 and 0x51, with both SMBus lines connected. SATA data pairs use pins 2–3 and 5–6 with grounds on 1, 4, and 7. The rear USB3 and audio connectors are placed at the rear edge with outward mating faces. Incremental KiCadRoutingTools passes closed the topology on the saved 14-layer board; route completion does not establish electrical signoff.

### Images

![14-layer board, top 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-top.png)

![14-layer board, bottom 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-bottom.png)

![14-layer board, top copper](ddr4-pinmap-candidate/motherboard-14layer-top-copper.png)

![14-layer board, bottom copper](ddr4-pinmap-candidate/motherboard-14layer-bottom-copper.png)

## Qualification limits

This is a routed topology/layout prototype, not a bootable or manufacturing-qualified motherboard. The CPU, PCH and DIMM footprints and several power blocks are prototype models. The board-level power sequencing and startup design, exact CPU/PCH electrical pin assignments, DDR4 training, high-speed link signal integrity, thermal validation, and full component-level signoff remain unverified. Do not connect this prototype to a power supply.
