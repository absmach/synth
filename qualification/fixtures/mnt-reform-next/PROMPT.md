Design a current modular laptop motherboard for MNT Reform Next using the
documented RCORE RK3588 processor module. The module must provide the RK3588
CPU, its Mali G610 integrated graphics, and 16 GB or 32 GB of LPDDR4. Connect
its 4-lane PCIe 3.0 interface to the mainboard's M.2 NVMe storage slot, retain
the documented eMMC storage on the iCore module variant, and support the
documented one-lane PCIe 2.0 expansion, USB, Gigabit Ethernet, SD, display,
audio, debug UART, and power interfaces. Preserve the 5 V module input and
mainboard battery charging and 5 V/3.3 V power rails. Fit the Reform Next
mechanical assembly and use its mounting and thermal arrangement. The
processor, memory, and integrated GPU are on the documented module; do not
invent desktop CPU, DIMM, or discrete GPU sockets for this modular platform.

This prompt is grounded in the pinned upstream project documentation and
schematics in this fixture. It describes the documented reference platform;
it does not claim that a Synth-generated physical design has passed routing,
ERC/DRC, fabrication, or hardware bring-up.
