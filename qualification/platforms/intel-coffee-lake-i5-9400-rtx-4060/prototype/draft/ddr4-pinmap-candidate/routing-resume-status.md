# 14-layer candidate status

The canonical Synth source and KiCad PCB are the 230-component files linked from the parent README. Their current SHA-256 values are recorded in `netlist-parity-14layer.json`; that report matches both files and reports 488 nets, 1,711 endpoints, and no unconnected items.

## Routing / DRC state

The exact-board KiCad DRC report is `final-14layer-drc.json`. It is bound to the current PCB hash and reports 65 errors, 53 warnings, and no unconnected items. The errors include 18 shorts, 21 copper-clearance violations, 14 solder-mask bridges, and 5 hole-clearance violations. Exact Synth-to-PCB parity still passes: 230 components, 488 nets, and 1,711 connected endpoints. The board is not DRC-clean and must not be connected to a power supply.

Targeted KRT batches on `net_363`, `+5V`, RJ45 `net_371`/`net_373`, DDI0 `net_364`/`net_365`, HDMI DDC, DIMM SMBus, and connector-affected nets, `net_286`, `net_320`, and `net_94` reduced DRC errors from 156 to 65 and shorts from 57 to 18. J16 was moved from y=175 to y=168 mm, J17–J19 from x=7.95 to x=3.5 mm, all retained their 270° orientation, and the affected connector nets were incrementally routed. The current exact report has 65 errors, 53 warnings, and 18 shorts with no unconnected items after successful `net_286`, `net_320`, and `net_94` KRT batches. The `+5V` force-reroute required a local neck-down allowance to reach HDMI J14 pin 18; the main rail width remained 0.8 mm. The best checkpoint is now the tracked KiCad board and its hash-bound parity/DRC reports. Earlier trials that added open items or increased errors remain disposable and were not promoted.

## Remaining work

- Continue mapping and rerouting the remaining short clusters in small KRT batches; preserve only batches that reduce errors and leave zero unconnected items, then rerun exact-board KiCad DRC.
- Review and correct J16 and J17–J19 rear-I/O placement against the case opening and mating-face direction.
- Complete the remaining reset, CPU power-stage, PCH clock, PCIe/HDMI/audio support, and decoupling review items.
- Export a Synth schematic and record KiCad ERC; electrical pin maps and power design remain unverified.
- Update the PR with the final board image and evidence only after those results are refreshed.
