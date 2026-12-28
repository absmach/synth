# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. One signal net and four GND zone links remain open.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items. Its checkpoint is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers and routing from the preserved copper checkpoint closed nine signals.
- Bounded rip-up closed `net_210` and rerouted `net_101`, then closed `net_63` while rerouting `net_245` and `net_24`.
- The latest bounded rip-up closed `net_154` and rerouted `net_257`. Independent KiCad 10 DRC now reports five unconnected items: four GND zone links and `net_55`.
- Current DRC reports 42 warnings: 24 library footprint issues, 8 silk-over-copper, 5 dangling tracks, 4 footprint mismatches, and 1 dangling via. The report is `ddr_signal_150_217_drc.json`.

## Remaining route blockers

`net_55` is the sole open signal. Its CPU socket pad U1.124 cannot take the current 0.30 mm HDI escape because nearby `net_50`, `net_97`, and `net_78` copper blocks all tested via sites. Previous normal-route passes did not rip those nets. Continue with an explicit, bounded blocker rip-up and re-route of the affected nets. The four GND zone links remain on F.Cu and need a later ground-closure pass after signal routing.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 219 prior via-in-pad sites, 208 already filled and capped, and 11 without a Type VII record; the new CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
