# MicroATX reviewer rework evidence

The single canonical candidate is the 14-layer board at
[`draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb`](draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb), with its Synth source and placement sidecar beside it. The old 12-layer board is superseded. The large imported `.copper.toml` snapshot is removed because it was not rebuilt from the current 204-component source.

## Current checkpoint

- Synth validation, using the platform's `user-registry`: 0 error-level diagnostics and 188 warnings. Warnings still include prototype parts that have not been reviewed, differential-impedance estimates, and current/power concerns.
- Synth-IR-to-KiCad parity on the saved board: 476 nets and 1,608 connected endpoints, with no missing or extra pads (`draft/ddr4-pinmap-candidate/netlist-parity-14layer.json`, hashes recorded).
- Independent KiCad 10.0.9 DRC with zones refilled: 0 errors, 0 unconnected items, 35 warnings. The exact report is `draft/ddr4-pinmap-candidate/final-14layer-drc.json`; no ERC is claimed because there is no schematic.
- Incremental KRT updates connected all 23 `+12V` multipoint pads, widened 593.74 of 594.73 mm to 0.60 mm, and connected `U3.ENABLE` to `PCH_SLP_S3_N` (3/3 pads, five vias, no escalation). A 0.99 mm `+12V` pad-entry section remains 0.30 mm wide. Rail ampacity and the pad neck still need power review; DRC does not prove them safe.
- Source topology includes SATA TX coupling on J5–J8 and the standard SATA 7-pin ground/data assignment. CPU and DIMM VDDQ share the 1.2 V net. The prototype VRM's U3 VDDQ contact is typed as a sense input (not a second rail output) to avoid paralleling it with the separate DDR buck. Both DIMM SPD buses are connected and their straps select distinct 0x50/0x51 addresses. The CPU/PCH maps and DDR electrical timing are still not independently signed off.
- The board includes modeled +5VSB/+3V3SB, PS_ON#, PWR_OK, PCH control, DDR enable/PGOOD, RTC, clock and front-panel nets. Their connection is not evidence of valid startup sequencing.

## Rebase state

GitHub reports `main` at `516255da7cd84e8223a3db9a9448b3ce3d3801a4`, while the PR's recorded base is `957c2daafda95e618002537913ab43c0e33c4729`. The local SSH fetch cannot resolve `github.com`; the local branch has not yet been rebased or pushed.

## Still open

Resolve the 35 DRC warnings, impedance/current and power-sequencing warnings, review the support circuits and real connector geometry, refresh board renders from this exact board, and update the PR description. Keep the board labelled as a prototype and do not connect it to an ATX supply.
