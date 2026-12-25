# Mini-ITX 486 qualification checkpoints

These boards were generated from the M8SBC-486 fixture through the Synth MCP
qualification runner. Routing started from that generated board. No copper was
copied from another motherboard.

`m8sbc-486-mini-itx-phase2g.kicad_pcb` is the latest saved candidate. The
Mini-ITX outline and four mounting holes are preserved. Its ISA graphics slot
can host one card; a second graphics card is not required.

## Current evidence

- The first KRT pass routed 50 selected nets and connected 183 of 183 selected
  multipoint pads. Whole-board readback then found 139 unrouted nets.
- A subsequent batch routed 11 of 12 selected nets. The one remaining address
  net is partial because U2 pad 59 has no 0.46 mm via escape at the declared
  0.127 mm track and clearance floors.
- The exact hierarchical bus net then routed 8 of 8 pads.
- The next bounded batch routed nine more nets. Current whole-board readback
  finds 116 unrouted nets, one partial address net, and two unrouted AVR/FPGA
  links trapped by existing pads and copper.
- The following batch routed ten more nets. Current whole-board readback finds
  106 unrouted nets and three unresolved nets. The two AVR/FPGA links remain
  blocked. KRT reported a more fragmented GND fill; KiCad DRC still reports no
  errors after refilling the zones.
- The next batch routed ten more nets. Whole-board readback now finds 96
  unrouted nets and the same three unresolved nets. The two U1 ground pads
  flagged for starved thermals (A9 and M17) are solid-connected; they need
  assembly review.
- The four GND zone clearances were reduced from 0.15 mm to the declared
  0.127 mm fabrication clearance. Whole-board readback still finds 85
  unrouted nets, two partial signal nets, and 13 disconnected GND components.
  Ground connectivity remains open work.
- KiCad 10.0.9 ERC reports zero violations with the bundled symbol library.
  The independent netlist comparison matches all 190 connected net groups
  across 335 pad groups, with zero parity findings.
- KiCad DRC reports zero errors and 293 unconnected items. Two silkscreen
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
