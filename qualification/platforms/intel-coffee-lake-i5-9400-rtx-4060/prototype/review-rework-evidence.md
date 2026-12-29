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

The branch merge base is current `main` at `516255da7cd84e8223a3db9a9448b3ce3d3801a4`; no rebase is pending. Current pushed head at this evidence update: `cc59563058f346798dc238ddc731b69e4d34eda3`.

## Review-item reconciliation

The current canonical source/board closes the wiring items that can be checked from the prototype data:

- SATA J5–J8 use ground on pins 1, 4, and 7; TX pairs are on 2–3 with source-side coupling capacitors; RX pairs are on 5–6.
- The rear I/O sidecar puts J13, J15, J16, and J17–J19 on the edge with outward-facing rotations.
- CPU and both DIMMs share `DIMM_1V2`. U3 pad 8 is a `VDDQ_SENSE` input, so the prototype VRM cannot be interpreted as a second regulator output in parallel with the DDR buck.
- Both DIMM SPD SMBus lines reach the PCH and both sockets. J1 address straps are low; J2 SA0 is high while SA1/SA2 are low, selecting distinct addresses. The Micron reference contact map is recorded in `draft/ddr4-pinmap-candidate/pinmap-audit.json`.
- The routed board remains parity-clean at 476 nets and 1,608 endpoints, with independent DRC at 0 errors and 0 unconnected items.

The electrical-design items remain open and are not implied to pass by those checks: exact i5-9400/B360 contact maps, proper GT/SA/IO and PCH power stages, rail capacity and decoupling, verified ATX sequencing and supervision, HDMI signal support, complete chipset clocks/startup, DDR training, and high-speed SI. Do not claim a functioning motherboard.

## Still open

The latest top/bottom 3D and copper-layer images are checked in, and the PR description points to them. The remaining board work is electrical: substantiate controller/rail circuits and sequencing, review the 35 DRC warnings and impedance/current findings, and resolve unresolved reviewer threads only after fixes are verified. Keep the board labelled as a prototype and do not connect it to an ATX supply.

The round-trip rule-parity review is confirmed open by a bounded Synth CLI
import/export of the saved KiCad checkpoint. The source project specifies
`min_track_width=0.10 mm`, `min_copper_edge_clearance=0.50 mm`, and
`min_via_diameter=0.20 mm`; the exported project instead uses the implicit
standard profile values `0.127 mm`, `0.30 mm`, and `0.46 mm` respectively.
The export also adds derived project net classes where the source project has
only its `Default` class. Its independent export quality report has 1,431 DRC
errors and 81 warnings. This run did not replace or modify the saved routed
checkpoint. The current round-trip gate overwrites those exported setup and
class differences in its temporary DRC copy, so it does not prove exported
rule parity. A separate, process-aware parity check or an explicit reviewed
import policy is still required before resolving that thread.
