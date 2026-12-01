# Verification report

| Command | Result |
| --- | --- |
| `synth validate din_io.synth` | exit 0, 0 errors |
| `synth place --width 90 --height 36` | fails without the sidecar; automatic top-side placement is too dense |
| `synth export-kicad --allow-incomplete` | schematic/PCB/BOM written; KiCadRoutingTools timeout at 1200 s |
| `synth check --router fastroute --json` | `NOT_READY`: source pass, drc fail, 40 connected / 28 open |
| `synth export-kicad --router fastroute` | same 28 open nets |
| `kicad-cli sch erc` | not run on the final revision |
| `kicad-cli pcb drc` | no complete route to check |
| JLCPCB DFM | not run |
| Fabrication / bring-up | not run |

This package is a draft. It is not release evidence.
