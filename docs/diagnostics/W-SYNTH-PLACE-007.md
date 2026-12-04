# W-SYNTH-PLACE-007 — placement moved a hard sidecar entry

**Severity:** warning
**Stage:** export — placement

## What this means

A part pinned with `priority = "hard"` in `<design>.placement.layout.toml` is
not at the footprint origin the sidecar gives it. Legalisation moves a pinned
part when its courtyard at the requested origin collides with another
courtyard, including another hard pin, or would leave the board. The part is
moved to the nearest legal slot, and this warning names each moved part with
the origin it asked for and the one it got.

A hard pin usually encodes a mechanical constraint: a mounting hole, a
connector at an enclosure cut-out. A moved one may no longer meet it, even
when DRC passes. The sidecar has two pins that cannot both hold, so resolve
the conflict there.

Only absolute entries are checked. A `relative_to` entry follows its anchor.

## Minimal reproduction

`board.synth`:

```synth
board "b" {
  layers 2
  component H1: mounting_hole "mounting_hole_m2_5_clearance"
  component R1: resistor "r_generic_0603" value "10k"
}
```

`board.placement.layout.toml`, with both parts pinned to the same origin:

```toml
schema_version = 2

[components.H1]
x = 3.0
y = 10.0
priority = "hard"

[components.R1]
x = 3.0
y = 10.0
priority = "hard"
```

## Suggested fix

Move one of the named parts in the sidecar so the two courtyards no longer
overlap, or make the less important entry `priority = "soft"`. Check the
footprint origin, not the courtyard centre: sidecar `x`/`y` are footprint
origins, and a footprint whose origin is off its body (a connector, a USB
receptacle) collides further from the coordinate than its centre suggests.
