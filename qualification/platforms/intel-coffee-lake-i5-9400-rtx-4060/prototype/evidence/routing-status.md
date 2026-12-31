# Desktop motherboard review rework status

## Canonical checkpoint

The single canonical candidate remains the tracked 14-layer Synth source and KiCad board in this directory. The saved source and PCB each have 230 components. The parity report records 487 nets and 1,710 connected pin endpoints; this pass verified all 2,224 PCB pad identities, positions, and net assignments remained unchanged from the parity-checked parent checkpoint. The report binds the current source, board, and DRC artifact by SHA-256.

## Latest KiCad DRC

KiCad 10.0.9 was rerun with zone refill and all track errors on the exact tracked PCB after updating its project footprint libraries. It reports 16 error-severity violations, 53 warnings, and three unconnected GND-zone items. Bounded KRT reroutes of `HDMI_DDC_HIGH_SCL` and `PCH_PWROK` cleared both HDMI shorts and the PCH_PWROK clearance/mask findings. Bounded reroutes of `PCH_RTCX2` and `PCH_SLP_S3_N` removed five clearance, hole-clearance, and solder-mask findings in total; DRC errors fell from 22 to 16 with no added warnings, shorts, or unconnected items. The two +3V3 escape segments that were below the declared 0.10 mm minimum are now 0.10 mm. J10 EPS ground pad 2 now uses a solid zone connection; this removed its starved-thermal finding, but the three separate ground-zone unconnected findings remain. The current DRC JSON is `kicad-drc.json`; its hash is recorded in `netlist-parity.json`.

Other errors include seven clearances, five hole-clearance findings, one solder-mask bridge, and three courtyard overlaps. The remaining concrete hotspots are the Q1 via, net_44/net_63 clearances, J14 via clearance, U24/+3V3 clearance, and regulator/inductor courtyards. Do not treat routing completion or zero unconnected nets as manufacturing clearance.

## Routing and circuit status

A bounded KRT inspection of `HDMI_DDC_HIGH_SCL` found its existing route crosses unnetted HDMI connector pads 13 and 14. A forced one-net reroute and a manual disposable-copy reroute both failed DRC, so neither was promoted. The tracked board retains its routed geometry apart from the two width corrections, J10 pad zone-connection property, and the J9.14 no-net correction; no trial copper was promoted.

The source already includes named PCH 1.05 V and 1.8 V regulator blocks, DIMM rail/SMBus circuitry, a six-phase VCORE prototype block, RTC crystal, standby/control parts, and three outward-facing audio jacks. The unused ATX −12 V input J9.14 is now explicitly unconnected in the source and board; no copper was routed on that rail. This is not electrical signoff: CPU/PCH contact maps and power-stage implementation, reset behavior, clocking, HDMI/audio support, decoupling, sequencing, and high-speed signal integrity still require authoritative validation. Do not connect the board to a power supply or describe it as bootable or fabrication-ready.

## Remaining work

1. Repair the remaining DRC errors in small verified batches, starting with PCH BD49 and Q1/L10 via clearances; retain only changes that add no shorts or opens.
2. Validate the reset, CPU GT/SA/IO power, PCH clock, PCIe, HDMI, and audio circuits against exact part/platform documentation. Update source and PCB together only where a documented correction is established.
3. Exported the source schematic, mirrored the source's J9.14 no-connect correction into that schematic, and ran KiCad ERC. The project-local footprint table resolves the user libraries; zero ERC errors and two BSS138 library symbol mismatch warnings remain, recorded with source/schematic/report hashes in `erc-evidence.json`. Review the symbol library before claiming ERC clean. Review all DRC warnings and ignored checks.
4. Top, bottom, and angled renders were regenerated from the current accepted PCB; copper views are retained in `images/`. The board still has DRC errors, so these images are visual documentation only. Refresh the PR description and review replies after the electrical/DRC work is complete.
5. Check GitHub CI and push the reviewed commit when network access permits. Current live PR checks could not be queried during this pass because the GitHub API connection failed.
