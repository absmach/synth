# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. It is not a completed route.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items: four GND zone links and 13 signal nets (`net_31`, `net_44`, `net_55`, `net_63`, `net_68`, `net_82`, `net_140`, `net_151`, `net_154`, `net_162`, `net_174`, `net_210`, and `net_211`). The 17-item report is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers, adding HDI CPU socket escapes, and routing from the preserved copper checkpoint closed nine of those signals. Independent KiCad 10 DRC on the current board reports eight unconnected items: four GND zone links and four signals (`net_55`, `net_63`, `net_154`, `net_210`).
- Current DRC reports 45 violations total: 8 unconnected errors and 37 warnings (24 library footprint issues, 8 silk-over-copper, 5 dangling tracks, 4 footprint mismatches, and 4 dangling vias). The report is `ddr_signal_150_217_drc.json`.
- Follow-up focused routes did not close the remaining four signals. The 14-layer checkpoint is the best measured result so far and is preserved as the canonical board.

## Remaining route blockers

U1 is a custom 315-pad LGA concept at 0.914 mm pitch. The remaining CPU-linked signals are constrained by dense existing copper and static blockers. The 14-layer route successfully closed `net_31`, `net_44`, `net_68`, `net_82`, `net_140`, `net_151`, `net_162`, `net_174`, and `net_211`. `net_55`, `net_63`, `net_154`, and `net_210` remain open. KRT identified `net_50`, `net_97`, `net_245`, `net_192`, and DIMM rail copper among the blocking geometry. It also reports four dangling vias on the failed nets, which need removal or completion before final DRC.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 219 prior via-in-pad sites, 208 already filled and capped, and 11 without a Type VII record; the new CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
