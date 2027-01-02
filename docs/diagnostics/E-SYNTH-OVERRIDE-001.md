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


Two findings about where a part's own pads are can be accepted. The pads of
a connector at the board edge, closer to it than the manufacturer asks, are
named by the part, `"J1"`, under `copper_edge_clearance`. The solder mask
between two pads, narrower than the manufacturer holds, is named by the two
pads, `"R57.1 R58.1"`, under `solder_mask_bridge`. Copper the edge cuts
through, and a track, a via or a zone in either place, cannot be overridden.

```synth
// accepted: the antenna socket is soldered to the board edge
override "copper_edge_clearance" "P2" "edge-mounted socket, as its maker draws it"
override "solder_mask_bridge" "R57.1 R58.1" "0.04 mm of mask between the USB resistors"
```

A part's own pad closer to the part's own hole without plating than the
manufacturer asks, as the ring a standoff is soldered by, is named by the
part, `"H5"`, under `hole_clearance`. Any other copper near that hole is a
fault of the board.

```synth
// accepted: the standoff's maker draws the ring up to the hole
override "hole_clearance" "H5" "solder ring of the standoff, as its maker draws it"
```

A part of a finished board whose courtyard reaches past the board edge, as a
socket's does, is named by the part under `E-SYNTH-PLACE-002`. The centre of
the part has to be on the board, and the distance of its pads to the edge is
checked as before.

```synth
// accepted: the USB socket opens over the edge
override "E-SYNTH-PLACE-002" "J3" "the socket stands 2 mm past the edge, as on the designer's board"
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
