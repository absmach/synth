# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. It is not a completed route.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items: four GND zone links and 13 signals. Its checkpoint is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers, adding HDI CPU socket escapes, and routing from the preserved copper checkpoint closed nine signals. Independent KiCad DRC reported eight unconnected items.
- An evidence-led rip-up of `net_101` opened the path for `net_210`; KRT routed `net_210` and rerouted `net_101` successfully. Independent KiCad 10 DRC now reports seven unconnected items: four GND zone links and three signals (`net_55`, `net_63`, and `net_154`).
- Current DRC reports 44 violations total: 7 unconnected errors and 37 warnings (24 library footprint issues, 8 silk-over-copper, 5 dangling tracks, 4 footprint mismatches, and 3 dangling vias). The report is `ddr_signal_150_217_drc.json`.

## Remaining route blockers

U1 is a custom 315-pad LGA concept at 0.914 mm pitch. Three signal nets remain open. KRT reports static blockers around the CPU escape and DIMM endpoints; `net_55` is blocked by dense copper including `net_50`, `net_97`, and `net_78`. The `net_63` and `net_154` passes also need selective blocker rip-up with the normal retry path enabled. Earlier quick passes with `--max-ripup 0` could not test this; the successful `net_210` pass used bounded rip-up and rerouted `net_101` without breaking other nets.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 219 prior via-in-pad sites, 208 already filled and capped, and 11 without a Type VII record; the new CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
