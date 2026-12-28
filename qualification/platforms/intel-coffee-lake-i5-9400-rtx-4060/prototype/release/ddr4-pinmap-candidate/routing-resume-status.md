# Routing resume status

The strongest candidate with acceptable KiCad DRC is `i5_9400_b360_ddr_signal_150_217.kicad_pcb`. It has 175 footprints and a 12-layer stackup. Keep this file as the routing base; do not resume from the later `all_nets_connected_checkpoint`.

## Evidence

- Independent KRT connectivity on the candidate found 47 issues: 41 two-pad opens and 6 partial nets. The detailed list is in `connectivity-latest-audit.txt`.
- KiCad 10 DRC on the same candidate found 0 errors and 47 warnings. It reported 58 unconnected items. The report is `ddr_signal_150_217_drc.json`.
- The failed `all_nets_connected_checkpoint` has 175 footprints and 12 layers and passes the KRT connectivity-only checker, but KiCad DRC reports 1,467 violations, including 199 shorting-item errors, 199 track-crossing errors, and 499 clearance errors. It is not a valid replacement.

## Current blockers

Most open two-pad nets connect U1 to the memory connector J2. Four more connect U1 to J1. The remaining partial nets are GND, net_292, net_5, net_24, net_31, and net_55.

`net_5` is blocked at U1.74. BGA fanout reports that net_237 copper overlaps the In1.Cu escape landing and net_70 is 0.07 mm away. A 0.2 mm via does not fit. The next routing attempt should first relocate the net_237/net_70 escape copper, then add a legal U1.74 dogbone, then route net_5. Preserve the current checkpoint while testing that change.

The selected-net KRT passes did not improve this checkpoint. A 6 GiB KRT run failed during final reconciliation for lack of 315 MiB; do not increase the memory cap without checking available memory first. A bounded FastRoute pass was started with two threads but produced no candidate or report before it was stopped; no FastRoute output was adopted.

Diagnostic checkpoints from those failed passes were removed to limit disk growth. The original 175-footprint candidate and its DRC/connectivity evidence remain in this directory.
