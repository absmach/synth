# Canonical 14-layer route status

The selected board is `i5_9400_b360_ddr_signal_150_217.kicad_pcb`; its matching Synth source and placement are `i5_9400_b360_microatx_ddr4_pinmap_candidate.synth` and `.placement.layout.toml`. This board remains a prototype, not a fabrication-ready or PSU-safe design.

## Saved routing update

The latest incremental KRT updates widened the shared `+12V` distribution to the requested 0.60 mm over 593.74 mm of its 594.73 mm total routed length, then connected the CPU VRM controller's `U3.ENABLE` pad to `PCH_SLP_S3_N`. That one-net pass connected 3/3 pads using five vias and no escalation. The only local `+12V` reduction is 0.99 mm of pad-entry neckdown, minimum 0.30 mm. The current routed board SHA256 is `40ea8d7e9c9b5f234f9ee8aaafaefbfd20fe2b926b51d60ca0b92523c600be8a`.

Independent Synth-IR-to-KiCad pad/net parity on this board passes: 476 nets, 1,608 connected endpoints, no missing or extra pads. The hash-pinned report is `netlist-parity-14layer.json`. Independent KiCad 10.0.9 DRC (`--severity-all --refill-zones`) reports 35 warnings, 0 errors and 0 unconnected items; the machine-readable report is `final-14layer-drc.json`. The warning set is unchanged from the prior checkpoint and is mainly silkscreen clearance/overlap. This DRC result does not establish electrical functionality or PSU safety. The 0.30 mm `+12V` neckdown and the rail's current capacity still need a power-design review.

Eight 10 nF SATA TX coupling capacitors (C76–C83) are included for SATA0/2/3/4. The matched CPU-side TX routes use F.Cu and In2.Cu, leaving In1.Cu available as a ground plane. Recorded pair skews are 0.233, 0.266, 0.258 and 0.280 mm, within the source's 0.5 mm limit; connector-side skew is approximately 0.018 mm per pair. CPU and DIMM VDDQ remain on the same 1.2 V rail; U3's prototype VDDQ contact is sense-only so the separate U20 DDR buck is the only modeled regulator output on that shared rail.

## Rebase and remaining review work

The PR's recorded base is `957c2daafda95e618002537913ab43c0e33c4729`. GitHub currently reports `main` at `516255da7cd84e8223a3db9a9448b3ce3d3801a4`, so the local `origin/main` is stale and a rebase is still required. Fetch over SSH currently fails because this environment cannot resolve `github.com`; do not rebase against the stale ref.

The review work is not complete. Still required: finish and verify startup sequencing and the GT/SA/I/O/chipset power rails, audit the remaining DDR signal mapping and required passive support, resolve the remaining component/connector review items, and update the PR description. The top/bottom 3D and copper images now correspond to this board. No ERC or fabrication-readiness claim is made because there is no schematic and the power design remains unverified.
