# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved routing checkpoint. It contains 175 footprints on 12 copper layers. It is not a completed route.

## Measured progress

- The pushed starting board had 58 KiCad unconnected items.
- Routed `net_5` and `net_24` and resumed the DDR signal batches using KiCadRoutingTools with 0.127 mm tracks, 0.46 mm vias, 0.20 mm drills, 0.10 mm clearance, and the 12-layer stack.
- The current board has 35 KiCad unconnected items: 19 GND zone links and 16 signal/other nets (`net_31`, `net_44`, `net_55`, `net_63`, `net_68`, `net_82`, `net_140`, `net_151`, `net_154`, `net_162`, `net_174`, `net_207`, `net_210`, `net_211`, `net_215`, and `net_292`).
- Independent KiCad 10 DRC reports 46 warnings and 35 unconnected-item errors. The updated report is `ddr_signal_150_217_drc.json`.
- The most recent batch (`net_180` through `net_189`) routed 10/10 by KRT. The whole-board unconnected count fell from 43 to 35 after that batch.

## Remaining route blockers

U1 is a custom 315-pad LGA concept at 0.914 mm pitch. Multiple outstanding nets have no U1 escape stub; KRT reports their pads boxed by existing copper and static pad geometry. Examples include `net_63` at U1.132, `net_68` at U1.137, `net_82` at U1.151, and `net_174` at U1.243. A smaller 0.41 mm dogbone via still could not place at those locations. Under-pad escape is disallowed by the board's declared escape policy. The 12-layer, 0.05 mm-grid retry and targeted rip-up runs did not free these pads.

The remaining GND links need a dedicated plane/zone connectivity pass after signal routing. Do not treat filled copper zones alone as proof of GND continuity.

## Fabrication caveat

The routing step reported 219 vias in pad or paste openings. 208 were already filled and capped in the input; 11 are not recorded as Type VII. The fabrication package must state IPC-4761 Type VII filled, capped, and plated for all via-in-pad sites, or those sites must be redesigned. Do not call this ready to fabricate.

## Files to resume from

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`; do not use the `all_nets_connected_checkpoint`, which KiCad DRC previously found invalid. The net-by-net KRT report from the last successful batch is `resume-ddr-bus-180-189-v046.json`.
