# i5-9400 / B360 desktop motherboard prototype

This is a single 244 mm × 244 mm MicroATX prototype generated from the Synth
design in the parent directory. It uses an eight-copper-layer stackup and has
CPU and chipset footprints, two DDR4 UDIMM sockets, one PCIe x16 graphics slot,
M.2 NVMe, four SATA ports, ATX and EPS power, CPU fan, USB/front-panel headers,
clock and SPI firmware parts, VRM parts, and four mounting holes at standard
MicroATX B, C, F, and M positions.

## Files

- `i5_9400_b360_microatx_prototype.kicad_pcb` and matching project/schematic
  files: editable KiCad design.
- `fab/`: eight copper Gerbers, solder mask/paste/silkscreen/outline Gerbers,
  plated and non-plated drill files, drill maps/report, and component BOM.
- `verification-*.json`: independent KiCad ERC/DRC, Synth audit, and pad/net
  parity results.
- `verify_netlist_parity.py`: compares each `(reference, pad)` net assignment
  in the Synth-exported baseline with the routed PCB.
- The current routed-board image is in `../images/latest-board.png`.

## Verification

- Synth/KRT connectivity check: 336/336 nets connected; zero open nets.
- Independent KiCad ERC: zero violations.
- Independent KiCad DRC: zero errors, zero unconnected items, and ten
  `silk_over_copper` warnings (silkscreen clipped by solder mask).
- Pad/net parity: pass, 1,307 pads compared, no missing/added pads or net
  assignment changes.
- Actual local Synth MCP stdio `synth_validate`: `READY`, zero errors, 112
  warnings. The MCP result summary is in `verification-synth-mcp.json`; CLI
  diagnostics are in `verification-synth-validate.json`.
- Synth audit: routed state, 5,371 segments and 1,393 vias. It reports 27
  differential-pair skew errors against the source's 2 mm maximum, plus
  159 crosstalk and 1,281 return-via-coverage warnings. This board is
  therefore not high-speed SI qualified; the skew findings are retained in
  the audit rather than waived.

## Prototype limits

The CPU, chipset, UDIMM, and PCIe connector packages and contact maps are
agent-authored concepts where the exact package/contact mapping was not
available. The source BOM marks these as `PROTOTYPE`. They are useful to test
Synth's complex-board generation and routing workflow, but are not validated
against Intel or memory/PCIe vendor land-pattern specifications. The fab files
are generated for review only. CPU/socket via-in-pad features require filled
and capped microvias (IPC-4761 Type VII) in any hypothetical fabrication flow.

The latest image is a KiCad 2D view with front copper, silkscreen, mask, and
outline visible; it shows the routed topology and conceptual package geometry.
