# MNT Reform Next mainboard and RCORE RK3588 module

This fixture pairs the documented MNT Reform Next mainboard with the RCORE
RK3588 adapter board. It is a current modular laptop-computer platform
fixture for processor-module integration, NVMe storage, power, and external
I/O. The adapter PCB carries a connector for a separate Firefly iCore RK3588
system-on-module; the processor, RAM, integrated GPU, and eMMC are not present
in the checked-in KiCad board source. It is not an ATX/Mini-ITX desktop board
and does not provide a discrete GPU slot.

## Pinned upstream sources

- Mainboard project: [MNT Reform Next](https://source.mnt.re/reform/reform-next)
- Project revision: `9ca0a7289e377ba889578608bddc60b289c135c7`
- Processor module project: [MNT Reform RCORE RK3588 SoM](https://source.mnt.re/reform/mnt-reform-rk3588-som)
- Module revision: `e906cc0c34a907505a8c2a0875071ba9df0693d7`
- Both source projects declare CERN-OHL-S-2.0. The complete license text is
  included here; upstream READMEs are retained alongside the selected KiCad
  board, schematic, project, and BOM files.

## Documented platform roles

- Processor module connector: mainboard `U1`, a 200-contact interface.
- Processor module (external to these PCB sources): Firefly iCore RK3588Q,
  documented with four Cortex-A76 and four Cortex-A55 cores.
- Graphics (external): integrated ARM Mali G610 MP4; no discrete GPU interface
  is represented by this fixture.
- Memory (external): 16 GB or 32 GB LPDDR4 on the Firefly module.
- Storage: four-lane PCIe 3.0 M.2 NVMe on the mainboard; 128 GB or 256 GB
  eMMC is documented on the Firefly module, whose PCB source is not included.
- Expansion and I/O: one-lane PCIe 2.0 routed to the documented mPCIe interface,
  USB 3/2, Gigabit Ethernet, SD, HDMI, display, audio, UART, SPI, I2C, PWM, and
  GPIO through the board and modular port interfaces.
- Power: 5 V module input; mainboard battery charge buck/boost and 5 V/3.3 V
  rails.
- Mechanical: the board is designed for the Reform Next laptop assembly and
  its mounting/cooling arrangement, not a desktop case standard.

## Qualification boundary

The source is an independently designed and assembled upstream mainboard and
adapter. Its existing copper is reference evidence only. An import or graph
round trip does not prove Synth-generated placement, routing, DRC, fabrication
readiness, or hardware operation. The mainboard and adapter are qualified
together only when their 200 contact assignments agree by pin number and signal
function and their imported connected pin groups match independent KiCad
netlists. This does not qualify the separate Firefly processor module or its
CPU, RAM, GPU, or eMMC as a Synth-generated PCB.

The mainboard graph comparison canonicalizes terminal numbering for `R74` and
`R79` only after checking that each is a 0-ohm 0402 resistor in the exported
netlist. These are symmetric links, so swapping their pin 1 and pin 2 labels
does not change board function. All other component pin numbers are compared
exactly; the qualification output retains both raw mismatch counts and the
explicit normalization list.

The fixture files and their upstream hashes are listed in
`SOURCE.SHA256SUMS`.
