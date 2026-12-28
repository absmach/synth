# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. It is not a completed route.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items: four GND zone links and 13 signals. Its checkpoint is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers and routing from the preserved copper checkpoint closed nine signals. A bounded rip-up then closed `net_210` while successfully rerouting `net_101`.
- The latest bounded rip-up closed `net_63` and rerouted `net_245` and `net_24`. Independent KiCad 10 DRC now reports six unconnected items: four GND zone links and two signals (`net_55`, `net_154`).
- Current DRC reports 43 warnings: 24 library footprint issues, 8 silk-over-copper, 5 dangling tracks, 4 footprint mismatches, and 2 dangling vias. The report is `ddr_signal_150_217_drc.json`.

## Remaining route blockers

U1 is a custom 315-pad LGA concept at 0.914 mm pitch. Two signal nets remain open. `net_55` is blocked by dense CPU escape copper including `net_50`, `net_97`, and `net_78`. `net_154` is blocked around its CPU escape and DIMM endpoint. Bounded KRT rip-up is now confirmed to work: successful retries moved blocker nets and preserved netlist connectivity. Use the same normal retry path for these two remaining signals; quick routing with `--max-ripup 0` cannot test blocker removal.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 219 prior via-in-pad sites, 208 already filled and capped, and 11 without a Type VII record; the new CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
