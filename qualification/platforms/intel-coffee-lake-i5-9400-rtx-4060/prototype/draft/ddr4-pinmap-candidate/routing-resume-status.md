# Canonical 14-layer route status

The branch is based on its current local `origin/main` (`957c2daafda95e618002537913ab43c0e33c4729`); `git rebase origin/main` was a no-op. A live fetch was blocked by the local SSH config permissions, and GitHub API access was unavailable during this pass.

The sole board candidate is the routed 14-layer MicroATX PCB. Its saved board is `i5_9400_b360_ddr_signal_150_217.kicad_pcb`; its Synth source and placement sidecar are the matching `i5_9400_b360_microatx_ddr4_pinmap_candidate` files. Eight 10 nF SATA TX coupling capacitors (C76–C83) were added to SATA0/2/3/4. KRT closed all four connector-side pairs together, and the CPU-side nets are connected from the LGA/BGA escape to each capacitor. CPU-side pair lengths are not yet matched to the declared 0.5 mm skew: SATA0 7.95 mm, SATA2 7.40 mm, SATA3 0.12 mm, SATA4 13.11 mm.

Synth validation passes with the Intel platform user registry. Synth IR-to-PCB pad/net parity is exact: 204 components, 476 nets, 1,607/1,607 endpoints. `synth copper` reports zero split nets.

Full-severity KiCad 10.0.9 DRC reports 906 violations and zero unconnected items (871 errors, 35 warnings). The pre-change routed board reported 884 (859 errors, 25 warnings) under the same full-severity invocation, so this pass added 12 solder-mask errors and 10 silkscreen warnings. The earlier checked-in 25-warning report did not include full-severity errors. Do not describe this board as DRC-clean, fabrication-ready, PSU-safe, or bootable.

Remaining review work includes routing pair skew within limits, resolving the newly introduced mask/silkscreen findings, validating connector mating/orientation and rear-I/O geometry, auditing standby/startup/power/clock and passives against the source and package data, and then rerunning full DRC, parity, renders, and fabrication outputs. Keep the goal active and do not update CI or claim the PR complete before that audit passes.
