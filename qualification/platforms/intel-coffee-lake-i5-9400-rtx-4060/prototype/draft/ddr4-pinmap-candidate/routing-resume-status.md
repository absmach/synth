# Canonical 14-layer route status

The selected board is the routed 14-layer MicroATX PCB at `i5_9400_b360_ddr_signal_150_217.kicad_pcb`. The matching Synth source and placement sidecar are `i5_9400_b360_microatx_ddr4_pinmap_candidate.synth` and `.placement.layout.toml`. The current branch was rebased against local `origin/main` with no changes; fetching live `main` was blocked by local SSH configuration permissions and GitHub API access was unavailable.

Eight 10 nF SATA TX coupling capacitors (C76–C83) are defined for SATA0/2/3/4. Connector-side TX pairs and CPU-side TX nets are routed. The final CPU-side route explicitly uses F.Cu and In2.Cu, keeping the In1.Cu ground plane clear. Synth copper follows all connections with zero split nets. Lengths from the current KRT-routed checkpoint:

- SATA0 PCH TX pair skew: 0.233 mm
- SATA2 PCH TX pair skew: 0.266 mm
- SATA3 PCH TX pair skew: 0.258 mm
- SATA4 PCH TX pair skew: 0.280 mm
- SATA connector-side pair skew: approximately 0.018 mm each

These are within the source's 0.5 mm SATA pair-skew limit. Synth validation passed with the Intel platform user registry. IR-to-PCB pad/net parity was exact: 204 components, 476 nets, and 1,607/1,607 endpoints.

Independent full-severity KiCad 10.0.9 DRC for board SHA256 `4c224560ff81f73324e3da9ce95632b1eabb908a11b856b81668b79ed4201ec9` reports 906 violations: 871 errors and 35 warnings. It reports zero unconnected items. The prior routed-board baseline under the same full-severity invocation had 884 violations (859 errors, 25 warnings); this pass added 12 solder-mask errors and 10 silkscreen warnings, associated with the newly placed passives and their silk/edge clearances. The earlier checked-in 25-warning report did not include full-severity errors.

The board is not DRC-clean, fabrication-ready, PSU-safe, or validated as bootable. Remaining review work includes reducing the DRC findings, verifying connector orientation and rear-I/O geometry, auditing standby/startup/power/clock and passive support against component data, refreshing board renders/fabrication outputs, and updating the PR description. Keep the goal open and do not run CI or claim the PR complete before the board audit is finished.
