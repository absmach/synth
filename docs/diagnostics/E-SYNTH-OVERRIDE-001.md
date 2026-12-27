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
