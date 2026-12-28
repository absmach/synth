# Canonical 14-layer route status

The selected board is `i5_9400_b360_ddr_signal_150_217.kicad_pcb`; its matching Synth source and placement are `i5_9400_b360_microatx_ddr4_pinmap_candidate.synth` and `.placement.layout.toml`. This board remains a prototype, not a fabrication-ready or PSU-safe design.

## Saved routing update

The latest incremental KRT update widened the shared `+12V` distribution to the requested 0.60 mm over 593.74 mm of its 594.73 mm total routed length. The only local reduction is 0.99 mm of pad-entry neckdown, minimum 0.30 mm. All 23 `+12V` multipoint pads are connected. The routed board SHA256 is `e4601c1a5cdf8757407465f46a536fcbab03dda1ab187cf8467f60f02b7d2178`.

Synth copper analysis of this exact board found 1,607 pads and zero unfollowed copper. Independent KiCad 10.0.9 DRC (`--severity-all --refill-zones`) reports 35 warnings, 0 errors and 0 unconnected items; the machine-readable report is `final-14layer-drc.json`. Remaining warnings are mainly silkscreen clearance/overlap findings. This DRC result does not establish electrical functionality or PSU safety. The 0.30 mm neckdown and the overall current capacity of the shared CPU/VRM input still need a power-design review before calling the rail adequate.

Eight 10 nF SATA TX coupling capacitors (C76–C83) are included for SATA0/2/3/4. The matched CPU-side TX routes use F.Cu and In2.Cu, leaving In1.Cu available as a ground plane. Recorded pair skews are 0.233, 0.266, 0.258 and 0.280 mm, within the source's 0.5 mm limit; connector-side skew is approximately 0.018 mm per pair.

## Rebase and remaining review work

The PR's recorded base is `957c2daafda95e618002537913ab43c0e33c4729`. GitHub currently reports `main` at `516255da7cd84e8223a3db9a9448b3ce3d3801a4`, so the local `origin/main` is stale and a rebase is still required. Fetch over SSH currently fails because this environment cannot resolve `github.com`; do not rebase against the stale ref.

The review work is not complete. Still required: reconcile the DDR candidate with the canonical board, finish and verify power/startup sequencing and all power rails, audit SATA and DIMM signal pin maps, fix the remaining connector/passive issues, refresh renders and fabrication outputs, and update the PR description. Recheck parity and DRC after those edits; no CI completion or fabrication-readiness claim is implied by this checkpoint.
