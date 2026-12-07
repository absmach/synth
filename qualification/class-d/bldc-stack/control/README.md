# BLDC stack: control board (Class D)

Control board of the two-board BLDC stack for SYN-408: an STM32G030K8 controller with six PWM gate-drive outputs, Hall inputs, ADC sensing and an RS-485 port, powered from the 12 V rail through an LMR38010 3.3 V buck. It has six copper layers, 64 x 36 mm on the JLCPCB process. The prompt to reproduce it is in [`PROMPT.md`](PROMPT.md); the cross-board pin mapping that ties it to its partner is `../interboard_mappings.json`.

The board is **not fabricated, not powered and not hardware-tested**. It is routed with `kicad-routing-tools` and the router reports connected, DRC-clean, 0 open nets, 0 blocking violations. It is not qualified: simulation, signal-integrity, thermal, current-capacity and fabrication reviews have not been done.

## Not verified by Synth

- Ten registry parts used across the stack carry no `reviewed_by`: `terminal_block_mkds_2pin`, `irf4905`, `bzt52c15`, `c_electrolytic_470uf_50v`, `bsc030n08ns5`, `ir2101`, `mcp6022_sn`, `lmr38010`, `header_2x10_socket`, `terminal_block_mkds_3pin`. The fab files here were exported with `--allow-unverified-parts`, so they are a preview, not a release.
- The 12 V nets use a dedicated `RAIL12` net class (0.3 mm clearance), set from the voltage-derived rule.
- Placement used `SYNTH_PLACE_REPLACE=1` inside the declared outline.

## Files

| Path | Content |
| ---- | ------- |
| `control.synth` | Source |
| `kicad/` | KiCad project, schematic, PCB, rules |
| `fab/` | `gerbers.zip` (with drill), `bom.csv`, `cpl.csv` |
| `images/` | `top.png`, `bottom.png`, `angled.png`, `schematic.pdf` |
| `models/` | `bldc_control.step` board model |

`SHA256SUMS` lists the hashes of every file here.
