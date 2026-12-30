# 14-layer candidate status

The canonical Synth source and KiCad PCB are the 230-component files linked from the parent README. Their current SHA-256 values are recorded in `netlist-parity-14layer.json`; that report matches both files and reports 488 nets, 1,711 endpoints, and no unconnected items.

## Routing / DRC state

The exact-board KiCad DRC report is `final-14layer-drc.json`. It reports 50 errors, 53 warnings, and no unconnected items. The errors include 14 shorts, 20 copper-clearance violations, 8 solder-mask bridges, 3 hole-clearance violations, 3 courtyard overlaps, 2 starved thermals, and 2 track-width violations. Exact Synth-to-PCB parity passes: 230 components, 488 nets, and 1,711 connected endpoints; exact source/board SHA-256 values are in `netlist-parity-14layer.json`. The board is not DRC-clean and must not be connected to a power supply.

Prior targeted KRT batches reduced DRC errors from 156 to 65 and shorts from 57 to 18. The next accepted local repair removed only the two offending ground-via/trace branches beside J14 pins 9 and 18; refilled-zone DRC dropped to 50 errors and 14 shorts while exact parity stayed at 230 components / 488 nets / 1,711 endpoints with no unconnected items. The current checked-in board and refreshed reports are the accepted checkpoint. Inspection of the saved `/tmp/mb-repair/net363-pass2` trial found KRT connected 2/2 pad pairs in 2.54 seconds, but its DRC report had 181 violations and 47 shorts; that trial was rejected. A bounded KRT attempt at `+5V` stalled during route search, and `net_174` remains blocked by pre-existing copper; those trials were not promoted. J16 remains at y=168 mm, J17–J19 at x=3.5 mm, and the audio jacks face outward.

## Remaining work

- Map the remaining short clusters by DRC object UUID and repair them in small, reversible batches. Use KRT only with a bounded search; preserve only batches that lower errors and leave zero unconnected items, then rerun exact-board KiCad DRC.
- Review and correct J16 and J17–J19 rear-I/O placement against the case opening and mating-face direction.
- Complete the remaining reset, CPU power-stage, PCH clock, PCIe/HDMI/audio support, and decoupling review items.
- Export a Synth schematic and record KiCad ERC; electrical pin maps and power design remain unverified.
- Update the PR with the final board image and evidence only after those results are refreshed.
