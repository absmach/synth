# E-SYNTH-POUR-001 — pour cannot be placed

**Severity:** error
**Stage:** erc — geometry

## What this means

A `pour` block names something the exporter cannot draw a fill round:

- a net the design does not declare,
- a part in `around` that the design does not declare, or that has no pin on
  the poured net,
- a layer in `layers` that is not a copper layer of this board, or
- a negative `margin`, or
- a polygon outline that crosses itself.

The fill covers the bounding box of the `around` parts' pads on the net, so
every name has to resolve to copper on that net. A polygon must describe one
simple area. Exporting invalid geometry could put the fill in the wrong place,
leave it out, or leave the path it was meant to widen as thin as the router
drew it.

## Minimal reproduction

```synth
board "x" {
  layers 2
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  component R3: resistor "r_generic_0603" value "10k"
  connect R1.p2 -> R2.p1 as "HI"
  connect R2.p2 -> R3.p1 as "LO"
  pour "HI" { around R1, R3 }
}
```

`R3` has no pin on `HI`.

## Suggested fix

Name only parts with a pin on the poured net, and only copper layers the
board has (`F.Cu`, `In1.Cu` … `B.Cu`):

```synth
pour "HI" { around R1, R2 layers "F.Cu" }
```
