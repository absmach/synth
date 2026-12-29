# 14-layer candidate status

The canonical Synth source and KiCad PCB are the 230-component files linked from the parent README. Their current SHA-256 values are recorded in `netlist-parity-14layer.json`; that report matches both files and reports 488 nets, 1,711 endpoints, and no unconnected items.

## Routing / DRC state

The exact-board KiCad DRC report is `final-14layer-drc.json`. It is bound to the current PCB hash and reports 156 errors, 42 warnings, and no unconnected items. The 156 errors include 57 shorts, 38 copper-clearance violations, and 24 hole-clearance violations. The parity pass does not imply electrical isolation: the board is not DRC-clean and must not be connected to a power supply.

A bounded KRT retry on `net_363` did not produce a clean repair. The CPU/HDMI escape is blocked by existing ground copper near J14; the trial output added violations and was not promoted. Do not use that trial as board evidence. Keep the committed routed board as the baseline and repair only after the shorting copper can be removed and the affected nets rerouted under DRC observation.

## Remaining work

- Remove the shorts and other copper violations, then rerun KiCad DRC on the exact saved board.
- Review and correct J16 and J17–J19 rear-I/O placement against the case opening and mating-face direction.
- Complete the remaining reset, CPU power-stage, PCH clock, PCIe/HDMI/audio support, and decoupling review items.
- Export a Synth schematic and record KiCad ERC; electrical pin maps and power design remain unverified.
- Update the PR with the final board image and evidence only after those results are refreshed.
