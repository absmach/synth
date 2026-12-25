# Mini-ITX 486 qualification checkpoints

These boards were generated from the M8SBC-486 fixture through the Synth MCP
qualification runner. Routing started from that generated board. No copper was
copied from another motherboard.

`m8sbc-486-mini-itx-phase2b.kicad_pcb` is the latest saved candidate. The
Mini-ITX outline and four mounting holes are preserved. Its ISA graphics slot
can host one card; a second graphics card is not required.

## Current evidence

- The first KRT pass routed 50 selected nets and connected 183 of 183 selected
  multipoint pads. Whole-board readback then found 139 unrouted nets.
- A subsequent batch routed 11 of 12 selected nets. The one remaining address
  net is partial because U2 pad 59 has no 0.46 mm via escape at the declared
  0.127 mm track and clearance floors.
- The exact hierarchical bus net then routed 8 of 8 pads. Current whole-board
  readback finds 126 unrouted nets and the one partial address net.
- KiCad 10.0.9 ERC reports zero violations with the bundled symbol library.
  The independent netlist comparison matches all 190 connected net groups
  across 335 pad groups, with zero parity findings.
- KiCad DRC reports zero errors and 499 unconnected items. Two silkscreen
  warnings remain. The remaining open copper blocks fabrication output.

The `.kicad_pcb`, `.kicad_pro`, `.kicad_sch`, `.kicad_sym`, `.kicad_dru`, and
library tables are kept with the checkpoints so KiCad uses the generated
design rules and local libraries. The route geometry is 0.127 mm tracks and
clearance with 0.46/0.20 mm vias, advanced tier, and escalation off. JSON
records beside the boards retain the Synth MCP, KRT, ERC, DRC, and parity
results.

This is not a completed motherboard qualification. The selected fallback is
Intel 486 PGA-168; it does not provide PCIe, NVMe, or SATA, and board routing
is still incomplete. Keep each later route result in this directory before
starting another pass.
