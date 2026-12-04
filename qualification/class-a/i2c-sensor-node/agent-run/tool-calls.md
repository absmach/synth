# Run record

The exact MCP request and its output hashes are in
`agent-run/mcp-final-export/export-1.trace.json`. This is the shorter command
record.

1. `synth validate i2c_sensor_node.synth` with
   `SYNTH_USER_REGISTRY_DIR=user-registry` — no errors.
2. `synth export-kicad` iterations with the KiCadRoutingTools checkout
   (`v0.24.2`, `ebc832a`) and `/usr/bin/python3`. The source was first tried at
   two layers; the USB-C 0.5 mm row and the TSSOP-20 cannot escape on two
   signal layers. The board was changed to four layers and the two dense
   packages were given `escape { off }`, so the general router handles them.
3. Placement iterations: the JST input and USB-C were pinned to the left edge,
   the UART JST to the right edge and the GPIO header to the top edge. The
   final auto-placement/compaction is 47.78 × 76.10 mm.
4. `synth validate` again — no errors. `D15` was migrated from the obsolete
   `led_green_0603` to `ltst_c190kgkt`; `U4.V3` is modelled as a passive tap at
   3.3 V.
5. `agent-run/tools/mcp_export.py` exported through `synth mcp --stdio` and
   `synth_export` into `export/`; the trace is `export-1.trace.json`.
6. `models/patch_models.py` made every 3D model path portable and reported
   87/87 resolvable.
7. `agent-run/tools/patch_v3_pin.py` changed the committed KiCad CH340C V3 pin
   type to passive so ERC does not compare it with the AMS1117 output.
8. `kicad-cli pcb drc` with `reports/fp-lib-table` and the KiCad symbol/
   footprint libraries: 0 violations, 0 unconnected.
9. `kicad-cli sch erc`: 0 errors, 2 warnings, dispositioned in
   `reports/erc_dispositions.md`.
10. `agent-run/tools/fab_package.sh` generated `fab/gerbers.zip`, `fab/bom.csv`
    (87 orderable rows) and `fab/cpl.csv` (74 placements).
11. `reports/bom_reconciliation.csv` maps all 87 BOM rows to CPL placements or
    to the 13 mechanical parts.
12. `kicad-cli pcb render` produced `images/top.png`, `images/bottom.png` and
    `images/angled.png`; `kicad-cli sch export pdf` produced
    `images/schematic.pdf`; `kicad-cli pcb export step` produced
    `models/i2c_sensor_node.step`.
