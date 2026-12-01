# Design notes

- 24 V entry uses a 33 V PTC and an 80 V-capable LMR38010 buck, because a
  24 V rail with a 30 V TVS can exceed a 36 V converter's absolute maximum.
- Five-volt op-amp supply lets the 250 ohm 4-20 mA shunt reach 5 V; a 2:1
  divider protects the 3.3 V ADC. The divider gain error is not calibrated.
- High-side outputs use a P-MOSFET because the issue asks for high-side
  switching. The NPN level shift and 12 V gate zener protect Vgs; there is no
  current-sense diagnostic.
- Digital inputs use a divider plus zener rather than a 24 V-tolerant buffer.
  This is cheap and documented, not an isolated input.
- Components are split across both sides to fit 90 x 36 mm. This requires
  double-sided assembly and a two-side CPL.
