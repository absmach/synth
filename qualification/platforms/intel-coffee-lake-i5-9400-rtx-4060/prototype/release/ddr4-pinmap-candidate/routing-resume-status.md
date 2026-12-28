# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 14 copper layers. All nets are connected in the current KRT and independent KiCad checks.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- The 12-layer incremental route reduced the independent KiCad count to 17 items. Its checkpoint is retained in Git history at `1f9eb3fef`.
- Expanding the same board to 14 copper layers and routing from the preserved copper checkpoint closed nine signals.
- Bounded rip-up closed `net_210` and rerouted `net_101`, then closed `net_63` while rerouting `net_245` and `net_24`.
- The latest bounded rip-up closed `net_154` and rerouted `net_257`. A further bounded rip-up routed `net_55`, restoring the temporarily opened `net_77`. A full-stack GND tap pass connected J2.191 and rerouted its blocker net `net_11` successfully. KRT reports 375/375 GND pads connected; independent KiCad 10 DRC reports zero unconnected items.
- Current DRC reports zero unconnected items and 41 warnings: 24 library footprint issues, 8 silk-over-copper, 4 dangling tracks, 4 footprint mismatches, and 1 dangling via. The report is `ddr_signal_150_217_drc.json`.

## Remaining route blockers

KRT connected all 375 GND pads, including the J2.191 tap, and rerouted `net_11` successfully. Independent KiCad DRC reports zero unconnected items. The strict KRT pass still exits on one via-to-hole measurement of 0.186 mm against the board’s original 0.25 mm floor; the current advanced-fab copper-to-hole floor is 0.15 mm, and KiCad reports no clearance violation. Retain this as a qualification caveat until the floor is explicitly reconciled or that via is rerouted.

## Fabrication caveat

The board uses HDI microvias and has via-in-pad sites. KRT reports 247 via-in-pad sites, 236 stamped/already filled and capped, and 11 without a Type VII record; the CPU socket escapes also require IPC-4761 Type VII filled, capped, and plated construction. The fabrication package must document Type VII for every via-in-pad site. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.

## 2026-12-28 stackup and source checkpoint

The saved board and its editable Synth source now both declare 14 copper layers and a symmetric 1.8 mm stackup. The correction changed only stackup metadata; routed geometry was preserved. Synth CLI validation exits successfully with 176 warnings and one informational diagnostic. A real Synth MCP `synth_validate` call reports compile/design pass and ERC/schematic-readability warnings. The current independent KiCad DRC report has 0 unconnected items and 41 warnings.

`verify_netlist_parity.py` reports exact parity: 449 nets, 1,487 Synth endpoints, and 1,487 PCB pads. Synth copper-sidecar round-trip is still unresolved: authored generic-passive IDs mismatch the imported sidecar IDs (all 10,964 copper items are dropped); the import-matched source preserves connectivity but fails DRC because its imported fabrication rules reject the current advanced-HDI geometry. The verified routed KiCad board remains the saved route checkpoint.
