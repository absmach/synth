# Prompt

Design a 4-layer BLE environment node for JLCPCB, Class B qualification (#365).

- MCU: nRF52840 in the aQFN-73 package, wired to Nordic's nRF52840 Product
  Specification v1.1 reference circuitry, configuration 3 (VDD from an
  external regulator, both DC/DC converters off, USB on): every VDD ball,
  VDDH and DCCH on one supply, every decoupling pin (DEC1, DEC3, DEC4/DEC6
  tied, DEC5, DECUSB) and VBUS with the reference
  capacitor values, VSS, VSS_PA and the exposed pad to ground, DCC and DEC2
  left open.
- 32 MHz crystal on XC1/XC2 with load capacitors sized from the crystal's CL.
- Every RF, crystal and NP0 decoupling capacitor and every RF inductor names
  an exact MPN: C0G capacitors, high-frequency inductors within +/-5 %.
- RF: ANT through Nordic's reference matching network to a Johanson
  2450AT43F0100 chip antenna, with the antenna's own pi network (one slot
  left unpopulated for tuning). The feed is single-ended, so no balun. Put
  the antenna at the board edge as Johanson's mounting drawing does, with no
  copper past it and ground stopping 1.0 mm short of its land; keep copper
  and vias off every layer round it, and export that keepout as a KiCad rule
  area.
- The feed nets carry a 50 ohm impedance target, not a hand-picked width.
  The width comes from the declared stackup and must be the width the
  exported net class and the routed tracks use.
- USB-C 5 V input with 5.1k CC pull-downs and a low-capacitance ESD array
  on D+/D- and CC1/CC2, USB D+/D-
  to the nRF52840, LP5907-3.3 LDO for the sensor rail and the nRF52840
  supply through a ferrite bead.
- BME280 temperature/humidity/pressure sensor on I2C (P0.06 SDA, P0.08 SCL,
  4.7k pull-ups, address 0x76).
- 5-pin SWD header on SWDIO/SWDCLK with VTref, GND and nRESET (P0.18), plus a
  reset button.

Route with KiCadRoutingTools. Record routing, KiCad DRC (all severities,
including unconnected items and schematic parity), ERC, the 50 ohm
calculation, a per-part datasheet review and fabrication evidence honestly in
the board's `README.md`; do not claim qualification. File any Synth defect that
blocks the board as its own fix.
