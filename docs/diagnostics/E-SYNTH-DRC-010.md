# E-SYNTH-DRC-010 — solder-mask sliver between pad openings

**Severity:** error (blocking)
**Stage:** drc — placed board

## What this means

Two solder-mask openings on the same side of the board are closer than the
manufacturer's minimum web. A thin strip of mask between adjacent openings can
flake or lift during reflow, leaving bare copper beside the pads.

Each opening is the pad's copper grown by the board's
`pad_to_mask_clearance` and the pad's own `solder_mask_margin` (the footprint's
margin plus the pad's). On the JLC profiles the export writes a 0.05 mm
`pad_to_mask_clearance`; the native rule and the exporter read the same figure
from `ManufacturerProfile::pad_to_mask_clearance_nm`. The profile's
`min_solder_mask_opening_nm` is the floor — 0.1 mm for JLCPCB's standard
process. A profile with no published floor (`0`) does not run the rule.

A positive gap under the floor is reported, naming the two pads and the gap.
Openings that meet or overlap are one opening, not a sliver; openings on
opposite sides of the board are not compared. The nets do not matter: same-net
openings stay apart even where the copper under them merges.

Traces carry no solder-mask opening; copper clearance between traces is
`E-SYNTH-DRC-002`. The routed copper is never an input to this rule.

The rule shares its measurement and tolerance with the DFM
`solder_mask_opening` rule (`check_dfm`), which reads the same openings back
from the exported `.kicad_pcb`. The native rule builds them from the placed
footprints and the board mask clearance the export writes.

## Limits

Only pad openings are measured; via tenting/covering is not read (the DFM rule
has the same limit). Custom and trapezoid pads are measured by their
`(size ...)` rectangle in the native rule, where the DFM rule also includes a
custom pad's primitive bounding box or a trapezoid's `rect_delta`. Mask-only
apertures with no copper are skipped with the footprint loader.

## Minimal reproduction

Two 0603 resistors placed so their nearest pad edges are 0.15 mm apart on a
JLC profile: the 0.05 mm expansion on each pad leaves a 0.05 mm mask sliver
under the 0.1 mm floor.

```synth
board "mask" {
  layers 2
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
}
```

## Suggested fix

Move the parts so the nearest mask openings leave at least
`min_solder_mask_opening_nm` of mask between them, or reduce the offending
footprint's `solder_mask_margin` where the part allows it.
