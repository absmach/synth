# MicroATX routed-board evidence

The retained board is the 175-footprint i5-9400/B360 MicroATX prototype at
[`release/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb`](release/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb).
Its matching Synth source, placement sidecar, KiCad project, final verification
reports, and current 3D/copper renders are beside it. Intermediate routing
snapshots were removed; the latest saved route is the only board checkpoint.

## Verified state

- One i5-9400 socket concept and one B360 PCH, two DDR4 UDIMM sockets with
  added DDR rail support, one PCIe x16 graphics slot, M.2 NVMe, four SATA
  ports, ATX/EPS power, rear USB, HDMI, Gigabit Ethernet, and rear audio.
- The PCB and Synth source describe 14 copper layers in a symmetric 1.8 mm
  stackup.
- Exact netlist parity: 449 Synth nets, 1,487 source endpoints, and 1,487 PCB
  pads, with no missing or extra pad assignments.
- Independent KiCad DRC: zero unconnected items and 41 warnings. The warnings
  are recorded in `release/ddr4-pinmap-candidate/final-14layer-drc.json`.
- Synth MCP validation passes compile and design gates. ERC and schematic
  readability still report warnings; the response is saved as
  `release/ddr4-pinmap-candidate/synth-mcp-14layer.json`.
- The final KRT route is saved in the PCB. Its report retains one via-to-hole
  measurement of 0.186 mm against the board's original 0.25 mm rule. The
  selected advanced-HDI floor is 0.15 mm, but the strict route report still
  records this as a caveat.

## Qualification limits

This is a topology and routing prototype, not a bootable or manufacturing-
qualified motherboard. The authored CPU contact numbering is explicitly not
Intel's LGA1151 land assignment. CPU, PCH, socket, memory, and several power
models/pin maps remain unverified. Synth copper-sidecar re-export does not
preserve this routed board yet, so the saved KiCad board remains the route
artifact; do not describe a fresh Synth route as complete. Power sequencing,
DDR4 training, high-speed signal integrity, thermal design, and actual device
compatibility remain unverified. Do not connect an ATX power supply.

The retained visual files are `motherboard-14layer-3d-top.png`,
`motherboard-14layer-3d-bottom.png`, `motherboard-14layer-top-copper.png`,
and `motherboard-14layer-bottom-copper.png`. No unmatched package solids were
added as 3D placeholders.
