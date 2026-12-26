# i5-9400 / B360 desktop motherboard prototype

This is one 244 mm × 244 mm MicroATX board generated from the Synth design in
the parent directory. The routed release uses a 12-copper-layer HDI stack,
0.10 mm routing clearance, 0.20/0.10 mm laser microvias, and 0.46/0.20 mm
mechanical vias. The component set includes one i5-9400 CPU, B360 PCH, two
DDR4 UDIMM sockets, one PCIe x16 GPU slot, M.2 NVMe, four SATA ports, ATX/EPS
power, rear USB/HDMI/Ethernet/audio, firmware, VRM support, passives, and
MicroATX mounting geometry.

## Files

- The `.kicad_pcb`, `.kicad_pro`, `.kicad_sch`, and library tables are the
  editable release design.
- `../i5_9400_b360_microatx_prototype.synth` is the Synth source; the matching
  placement sidecar is `../placement.toml`.
- `fabrication/gerbers/` contains all 12 copper layers plus mask, paste,
  silkscreen, and outline files. `fabrication/drill/` contains plated,
  non-plated, and HDI blind-via drill files and the drill report.
- `verification-*.json` records KiCad DRC/ERC, Synth CLI diagnostics, and
  Synth-IR-to-PCB netlist parity. `verification-connectivity-independent.txt`
  records the independent copper/refill connectivity check.
- `../images/latest-board-3d-*.png` shows the final board from both sides and
  at an angle; `../images/current-layers/` contains top and bottom copper views.

## Verification

- KRT route plus independent KiCad-refill connectivity check: 432/432 nets
  connected; 1,130/1,130 Synth-connected pads match the routed PCB netlist.
- Independent KiCad ERC: zero violations.
- Independent KiCad DRC: zero errors and zero unconnected items. The 111
  remaining warnings are 73 dangling-via notices, 31 local footprint-library
  notices, three silkscreen-edge notices, two co-located-hole notices, and two
  dangling-track notices.
- Synth CLI validation completes with 159 warnings and one informational
  diagnostic. These include prototype-package, support-circuit, and impedance
  advisories; they are retained in `verification-synth-cli.json`.
- The final PCB is the single authoritative release board; no routing proof is
  taken from another motherboard.

## Prototype limits

The CPU, chipset, memory, and PCIe contact maps/package definitions are
prototype concepts; the CPU contact mapping is explicitly synthetic. This is
a complete routed topology prototype, not an electrically qualified or
manufacturing-ready commercial motherboard. Where usable 3D models are not
available, the render shows the board footprint without a model. Any
hypothetical fabrication flow must use filled-and-capped IPC-4761 Type VII
via-in-pad processing for the dense HDI pads.
