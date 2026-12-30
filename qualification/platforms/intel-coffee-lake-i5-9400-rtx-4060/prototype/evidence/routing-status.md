# Desktop motherboard review rework status

## Canonical checkpoint

The single canonical candidate remains the tracked 14-layer Synth source and KiCad board in this directory. The saved source and PCB each have 230 components. The existing parity report records 488 nets and 1,711 connected pin endpoints; this pass verified all 2,224 PCB pad identities, positions, and net assignments remained unchanged from the parity-checked parent checkpoint. The report now binds the current source, board, and DRC artifact by SHA-256.

## Latest KiCad DRC

KiCad 10.0.9 was rerun with zone refill and all track errors on the exact tracked PCB after updating its project footprint libraries. It reports 33 error-severity violations, 53 warnings, and three unconnected GND-zone items. Two error-severity short findings are the `HDMI_DDC_HIGH_SCL` F.Cu track contacting J14 pads 13 and 14, which have no assigned net. The two +3V3 escape segments that were below the declared 0.10 mm minimum are now 0.10 mm. J10 EPS ground pad 2 now uses a solid zone connection; this removed its starved-thermal finding, but the three separate ground-zone unconnected findings remain. The current DRC JSON is `kicad-drc.json`; its hash is recorded in `netlist-parity.json`.

Other errors include 15 clearances, seven hole-clearance findings, six solder-mask bridges, and three courtyard overlaps. The next concrete hotspots are the PCH BD49 escape, Q1/L10 vias, HDMI connector breakout, net_44/net_63 clearances, and the regulator/inductor courtyards. Do not treat routing completion or zero unconnected nets as manufacturing clearance.

## Routing and circuit status

A bounded KRT inspection of `HDMI_DDC_HIGH_SCL` found its existing route crosses unnetted HDMI connector pads 13 and 14. A forced one-net reroute and a manual disposable-copy reroute both failed DRC, so neither was promoted. The tracked board retains its routed geometry apart from the two width corrections, J10 pad zone-connection property, and the J9.14 no-net correction; no trial copper was promoted.

The source already includes named PCH 1.05 V and 1.8 V regulator blocks, DIMM rail/SMBus circuitry, a six-phase VCORE prototype block, RTC crystal, standby/control parts, and three outward-facing audio jacks. The unused ATX −12 V input J9.14 is now explicitly unconnected in the source and board; no copper was routed on that rail. This is not electrical signoff: CPU/PCH contact maps and power-stage implementation, reset behavior, clocking, HDMI/audio support, decoupling, sequencing, and high-speed signal integrity still require authoritative validation. Do not connect the board to a power supply or describe it as bootable or fabrication-ready.

## Remaining work

1. Repair the remaining DRC errors in small verified batches, starting with PCH BD49 and Q1/L10 via clearances; retain only changes that add no shorts or opens.
2. Validate the reset, CPU GT/SA/IO power, PCH clock, PCIe, HDMI, and audio circuits against exact part/platform documentation. Update source and PCB together only where a documented correction is established.
3. Exported the source schematic, mirrored the source's J9.14 no-connect correction into that schematic, and ran KiCad ERC. The project-local footprint table resolves the user libraries; zero ERC errors and two BSS138 library symbol mismatch warnings remain, recorded with source/schematic/report hashes in `erc-evidence.json`. Review the symbol library before claiming ERC clean. Review all DRC warnings and ignored checks.
4. Top, bottom, and angled renders were regenerated from the current accepted PCB; copper views are retained in `images/`. The board still has DRC errors, so these images are visual documentation only. Refresh the PR description and review replies after the electrical/DRC work is complete.
5. Check GitHub CI and push the reviewed commit when network access permits. Current live PR checks could not be queried during this pass because the GitHub API connection failed.
