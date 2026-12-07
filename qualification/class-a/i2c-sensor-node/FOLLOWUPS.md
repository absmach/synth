# Open qualification gates

This package is an engineering draft. These gates are still open:

- Independent ERC and DRC review. The current reports are generated, and the
  two ERC warnings and 13 schematic-parity warnings have written dispositions,
  but no reviewer has signed them off.
- Fabrication and DFM review. The Gerbers/BOM/CPL are generated from the
  committed board; no JLCPCB DFM check, independent sign-off or fabrication
  order exists. The review must disposition the USB-C mask slivers, the J2
  via-to-pad clearances and the other findings in
  [`reports/drc_dispositions.md`](reports/drc_dispositions.md).
- Independent component sourcing and lifecycle review. The review recorded in
  `qualification.json` is the PR author's, so the gate stays open.
- Mechanical and enclosure fit for the 44.59 × 90.10 mm outline, checks M1–M6
  in [`reports/bring_up.md`](reports/bring_up.md).
- Bring-up: power paths, SWD, USB-C, UART, I2C, EEPROM and BME680, with the
  pass conditions in [`reports/bring_up.md`](reports/bring_up.md).
- The four local 3D-model fallbacks are nearest stock geometry, not vendor
  geometry for the exact MPN. Replace them if exact vendor STEP files become
  available.
