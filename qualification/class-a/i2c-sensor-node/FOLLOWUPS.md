# Open qualification gates

This package is an engineering draft. These gates are still open:

- Independent ERC and DRC review. The current reports are generated, and the
  two ERC warnings and 13 schematic-parity warnings have written dispositions,
  but no reviewer has signed them off.
- Fabrication and DFM review. The Gerbers/BOM/CPL are generated from the
  committed board; no JLCPCB DFM sign-off or fabrication order exists.
- Mechanical and enclosure fit for the 44.59 × 90.10 mm outline.
- Bring-up, USB-C, power, I2C, EEPROM and BME680 functional tests.
- The four local 3D-model fallbacks are nearest stock geometry, not vendor
  geometry for the exact MPN. Replace them if exact vendor STEP files become
  available.
