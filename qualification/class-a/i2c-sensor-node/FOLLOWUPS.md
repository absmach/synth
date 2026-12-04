# Open qualification gates

This package is an engineering draft. These gates are still open:

- Independent ERC and DRC review. The current reports are generated, and the
  two ERC warnings and 13 schematic-parity warnings have written dispositions,
  but no reviewer has signed them off.
- Fabrication and DFM review. The Gerbers/BOM/CPL are generated from the
  committed board; no JLCPCB DFM sign-off or fabrication order exists.
- Sourcing review for `R1` and `R2` (0603 5.1 kΩ). Every other assembled part
  has a reviewed MPN/LCSC identity.
- Mechanical and enclosure fit for the 47.78 × 76.10 mm outline.
- Bring-up, USB-C, power, I2C, EEPROM and BME680 functional tests.
- The four local 3D-model fallbacks are nearest stock geometry, not vendor
  geometry for the exact MPN. Replace them if exact vendor STEP files become
  available.
