# 14-layer candidate status

The canonical Synth source and KiCad PCB are the 230-component files linked from the parent README. Their current SHA-256 values are recorded in `netlist-parity-14layer.json`; that report matches both files and reports 488 nets, 1,711 endpoints, and no unconnected items.

## Routing / DRC state

The exact-board KiCad DRC report is `final-14layer-drc.json`. It currently reports 28 violations at error severity and 54 warnings, plus three unconnected GND-zone findings, for 31 total DRC errors. No short pairs remain. Exact Synth-to-PCB parity passes: 230 components, 488 nets, and 1,711 connected endpoints; exact source/board SHA-256 values are in `netlist-parity-14layer.json`. The board is not DRC-clean and must not be connected to a power supply.

Prior targeted KRT batches reduced DRC errors from 156 to 65 and shorts from 57 to 18, then to 50 errors and 14 shorts. Verified `net_363`, `net_174`, and `net_82` reroutes reduced shorts to five. Rebuilding `net_31` cleared one short and introduced GND-zone connectivity findings; `net_14` cleanup removed its disconnected stub. Rebuilding `net_275` cleared a second short. Rebuilding `net_238` cleared the DIMM SMBus collision. Rebuilding `net_154` cleared its short, and rebuilding `net_68` cleared the final `net_63`/`net_68` through-via short. Exact DRC now reports zero shorts, but three GND-zone findings remain. A separate `net_63` reroute was rejected because it retained the short. Exact parity remained at 230 components / 488 nets / 1,711 connected pads throughout promoted batches. J16 remains at y=168 mm, J17–J19 at x=3.5 mm, and the audio jacks face outward.

## Remaining work

- Clear the three GND zone connectivity findings, then address the remaining copper-clearance, solder-mask, hole-clearance, and mechanical DRC errors without breaking exact parity.
- Review and correct J16 and J17–J19 rear-I/O placement against the case opening and mating-face direction.
- Complete the remaining reset, CPU power-stage, PCH clock, PCIe/HDMI/audio support, and decoupling review items.
- Export a Synth schematic and record KiCad ERC; electrical pin maps and power design remain unverified.
- PR #731's body now shows exact parity, the zero-short DRC result, prototype limits, and the current top/bottom 3D render links; CI is pending on the pushed head.
