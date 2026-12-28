# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. One GND zone link remains open; all signal nets are connected.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items. Its checkpoint is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers and routing from the preserved copper checkpoint closed nine signals.
- Bounded rip-up closed `net_210` and rerouted `net_101`, then closed `net_63` while rerouting `net_245` and `net_24`.
- The latest bounded rip-up closed `net_154` and rerouted `net_257`. A further bounded rip-up routed `net_55`, restoring the temporarily opened `net_77`. A targeted GND plane pass routed most remaining zone links; independent KiCad 10 DRC now reports one unconnected GND zone link near J2.
- Current DRC reports 41 warnings: 24 library footprint issues, 8 silk-over-copper, 4 dangling tracks, 4 footprint mismatches, and 1 dangling via. The report is `ddr_signal_150_217_drc.json`.

## Remaining route blockers

One GND zone-to-zone link remains on F.Cu near J2, between (82.466,49.686) and (82.464,50.114) mm. KRT reports the local escape is boxed in by `net_136` copper; its global finer-grid retry was skipped by the memory guard. Next use a focused `net_136` blocker reroute with the smallest practical layer/grid scope, then verify KiCad DRC. Signal connectivity is complete.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 245 via-in-pad sites, 234 stamped/already filled and capped, and 11 without a Type VII record; the CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
