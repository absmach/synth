# MicroATX reviewer rework evidence

The single canonical desktop candidate is the 14-layer board at
[`draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb`](draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb), with its Synth source and placement sidecar in the same directory. Earlier 12-layer/8-layer layouts and routing checkpoints are removed.

## Current saved-board checks

- Synth source: 196 components, 468 nets, 1,591 assigned endpoints.
- IPC-D-356 source-to-PCB parity: 1,591 expected and 1,591 actual pad/net records; no mismatch.
- Independent KiCad 10.0.9 DRC with zones refilled: 0 unconnected items, 0 errors, 25 warnings. The exact report includes the canonical board SHA-256.
- The 25 warnings are 23 silkscreen notices, one custom B360 footprint mismatch, and one legacy dangling track. There is no schematic, so an ERC result is not claimed.
- A scoped KRT force-reroute of `+12V` at its 0.60 mm declared width did not produce a safe replacement: `U20` pad 2 remained open behind existing DDR power routes, and the candidate refill cut six GND pads. The candidate was discarded and the saved route was retained. Its +12 V copper still has 0.127 mm segments, so the current-capacity issue remains open.
- SATA ports J5–J8 use data pairs on pads 2–3 and 5–6 and grounds on 1, 4, and 7. CPU VDDQ and both DIMM VDDQ connections share the modeled 1.2 V rail; the DIMM SPD bus is connected and the slots have distinct 0x50/0x51 straps.
- Rear USB3 and audio jacks are placed at the rear edge with outward mating faces. The top and bottom images were rendered from the current saved board.
- The source models +5VSB, +3V3SB, PS_ON#, PWR_OK, PCH power-control nets, DDR enable/PGOOD nets, power/reset controls, RTC battery/crystal, and a Super I/O. These are prototype topology connections, not a validated power sequence.

## Qualification limits

The CPU and PCH contact maps, socket mechanics, regulator behavior, sequencing, DDR training, high-speed signal integrity, thermal behavior, and part-level signoff remain conceptual or unverified. Do not connect the board to an ATX supply or treat it as manufacturing-qualified. No fabrication bundle is being presented as current.
