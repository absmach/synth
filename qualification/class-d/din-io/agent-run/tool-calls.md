# Tool calls

- `synth validate din_io.synth` - parse and lower; fixed undefined refdes, net-name and switch pull-up errors until exit 0.
- `synth place ... --width 90 --height 36` - automatic top-side placement failed at J8; the board is too dense for the placer without the placement sidecar.
- Iterative sidecar generation - packed 34 parts on top and 100 on the bottom; exported the un-routed PCB and checked courtyard collisions.
- `synth export-kicad ... --allow-incomplete` - wrote schematic, PCB and BOM; KiCadRoutingTools timed out at 1200 s.
- `SYNTH_CHECK_STAGE_BUDGET_SECS=1800 synth check ... --router fastroute --json` - source pass, DRC fail: 40 connected, 28 open.
- `synth export-kicad ... --router fastroute` - same 28 open nets; no release route.
