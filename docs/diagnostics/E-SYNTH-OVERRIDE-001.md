# E-SYNTH-OVERRIDE-001 — override names a finding that cannot be overridden

**Severity:** error
**Stage:** validate

An `override` accepts one blocking finding of the board check. Only findings
that are a judgement about how parts sit can be accepted this way:

- `courtyards_overlap`
- `pth_inside_courtyard`
- `npth_inside_courtyard`

A short, an open connection or copper closer than the fabricator can make is
not on the list. That is a board that does not match its schematic or cannot
be built, and no reason makes it right.

One clearance can be accepted: the gap between two pads of the same part,
named as `"J15.A4 J15.B8"`. That gap belongs to the part and no routing
changes it. It is accepted only where it is no smaller than the manufacturer
makes; what it falls short of is then a rule of the design's own, such as a
wider gap asked of a power net. A clearance between two parts, or to a track
or a zone, cannot be overridden, and neither can a pad gap smaller than the
manufacturer's minimum.

One more kind can be accepted: copper of the board that is under a limit
the board states for itself. A board that names no manufacturer is held to
its own `limits` block, and a board imported with copper under a limit of its
own project was built that way (`W-SYNTH-KICAD-110`). Its owner may keep the
limit for what is drawn from here on and accept the copper that is there,
down to a size the override names in place of the parts:

| Finding | Target |
| --- | --- |
| `track_width` | `"min_trace_width <size>"` |
| `via_diameter` | `"min_via_diameter <size>"` |
| `drill_out_of_range` | `"min_drill <size>"` |
| `annular_width` | `"min_annular_ring <size>"` |
| `annular_width` on a PTH pad | `"min_pth_annular_ring <size>"` |

It is refused where the limit is not the board's own to give way on: the
board names a manufacturer, built-in or defined in source, or its `limits`
block does not state that limit, so the default profile's applies. It is
also refused when the target is not the limit of that finding with a size
(`0.2mm`, `8mil`), or the size is not below the stated limit. Copper smaller
than the size named still blocks.

Fix the board. For a warning, use `waive`.

```synth
// rejected: a short is nobody's to accept
override "shorting_items" "U1 C4" "known"
```

```synth
// accepted: the socket's own pads are 0.2 mm apart, the power class asks 0.25 mm
override "clearance" "J15.A4_B9 J15.B8" "the USB-C socket's pad pitch; 0.2 mm is what the part has"
```

Two more findings can be accepted, both about one part's own footprint, as
a solder jumper drawn closed has them. The part's drawn copper touching or
joining its own pads is named by the pad and the part, `"RP1.1 RP1"`, under
`clearance` or `shorting_items`. A track of the net of one of the part's
pads lying bare in the window the part draws in the solder mask is named by
the part and the net, `"RP1 +1V1"`, under `solder_mask_bridge`. Copper of a
track, a zone or another part against that drawn copper, and a net no pad
of the part is on, are faults of the board and cannot be overridden.

```synth
// accepted: RP1 is a jumper drawn closed between its two pads
override "shorting_items" "RP1.2 RP1" "normally closed solder jumper"
override "solder_mask_bridge" "RP1 +1V1" "the jumper's window covers its pad"
```


```synth
// accepted: the board states the limit itself and was built with 0.2 mm vias
limits { min_drill 0.3mm }
override "drill_out_of_range" "min_drill 0.2mm" "the fan-out under U1 was built with 0.2 mm vias"
```

```synth
// rejected: JLCPCB's smallest hole is not the board's to give way on
manufacturer "jlcpcb"
override "drill_out_of_range" "min_drill 0.1mm" "known"
```
