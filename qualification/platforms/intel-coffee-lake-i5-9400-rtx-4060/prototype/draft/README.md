# i5-9400 / B360 MicroATX prototype

The canonical candidate is the single 244 × 244 mm, 14-layer board in [`ddr4-pinmap-candidate/`](ddr4-pinmap-candidate/). It has one LGA1151 processor position, one B360 PCH, two DDR4 UDIMM sockets, a PCIe x16 graphics slot, M.2 NVMe, four SATA ports, ATX/EPS power, rear USB, HDMI, Ethernet, audio, and MicroATX mounting points. The current Synth source defines 204 components, including DDR power, pull-ups, decoupling, protection, USB power switches, audio support, standby supply, Super I/O, RTC, and front-panel controls. The CPU/PCH pin maps and several support circuits remain explicitly unverified prototypes; the DIMM contact array is mapped to the Micron reference pinout but does not claim the TE socket's exact mechanical footprint.

The earlier 12-layer board is superseded and is not the canonical design. Stale 8-layer and 12-layer Gerber bundles were removed; no fabrication bundle is presented as current until a fresh export is made from this 14-layer candidate.

## Current 14-layer candidate

- Synth: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.synth`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.synth)
- Placement sidecar: [`i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml`](ddr4-pinmap-candidate/i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml)
- Routed KiCad board: [`i5_9400_b360_ddr_signal_150_217.kicad_pcb`](ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb)
- Independent Synth-to-KiCad netlist parity: [`netlist-parity-14layer.json`](ddr4-pinmap-candidate/netlist-parity-14layer.json)
- Independent KiCad DRC report: [`final-14layer-drc.json`](ddr4-pinmap-candidate/final-14layer-drc.json)

Synth validation with the platform Tier-2 registry reports zero error-level diagnostics and 188 warnings, including unverified prototype parts and modeled impedance/power concerns. Independent Synth-IR-to-KiCad parity finds 476 nets and 1,608 connected endpoints with no missing or extra pads. Independent KiCad 10.0.9 DRC with zones refilled reports 0 errors, 0 unconnected items, and 35 warnings. These are topology/physical checks, not ERC or electrical signoff. Incremental routing widened `+12V` to 0.60 mm over 593.74 of 594.73 mm; a 0.99 mm pad-entry neck remains at 0.30 mm, and the rail's overall current capacity is still unverified. The CPU VRM enable is tied to `PCH_SLP_S3_N`. CPU and DIMM VDDQ share the 1.2 V net; the prototype VRM's U3 VDDQ contact is now typed as a sense input so it is not modeled as a second regulator output in parallel with the DDR buck. Both SPD buses are connected, with distinct 0x50/0x51 straps. SATA pairs use pins 2–3 and 5–6, with grounds on 1, 4, and 7. Rear USB3 and audio ports are placed at the rear edge with outward mating faces.

### Images

![14-layer board, top 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-top.png)

![14-layer board, bottom 3D view](ddr4-pinmap-candidate/motherboard-14layer-3d-bottom.png)

![14-layer board, top copper](ddr4-pinmap-candidate/motherboard-14layer-top-copper.png)

![14-layer board, bottom copper](ddr4-pinmap-candidate/motherboard-14layer-bottom-copper.png)

## Qualification limits

This is a routed topology/layout prototype, not a bootable or manufacturing-qualified motherboard. The CPU, PCH and DIMM footprints and several power blocks are prototype models. The board-level power sequencing and startup design, exact CPU/PCH electrical pin assignments, DDR4 training, high-speed link signal integrity, thermal validation, and full component-level signoff remain unverified. Do not connect this prototype to a power supply.
