# W-SYNTH-DRC-030 — RF ground pad connected through a thermal relief

**Severity:** warning
**Stage:** drc — routed board

## What this means

A part on the board is an RF front end — a balun, LNA, RF switch, RF filter or
antenna, or an antenna matching network — and one of its ground pads joins a
copper pour through a thermal relief instead of solid copper. The RF role is
the placement classifier's kind/id match, not a pin capability: an MCU with an
`rf_feed` pin is sensitive, not an RF front end, so its ground pads are not
judged. The relief's spokes add inductance between the pad and its plane, which
is exactly the connection an RF ground cannot afford: the return current has to
cross the spokes, and the pad's reference floats with the part. The message
names the part, the pad, the net, the pour's layer, the connection in use and
where it came from (`zone default`, `zone default (thru-hole only)` or
`pad override (zone_connect N)`).

The connection is read from the `.kicad_pcb`: the zone's `(connect_pads …)`
default — `(clearance …)` is a relief, `yes` (or `full`) is solid,
`thru_hole_only` is a relief on a through-hole pad and solid on an SMD pad,
`no` is no connection, and a zone with no block takes KiCad's default, a
relief — and the pad's `(zone_connect N)` override (`0` none, `1` relief, `2`
solid, `3` relief for a through-hole pad and solid for an SMD one). KiCad's
file format defines these types in the Zone section:
<https://dev-docs.kicad.org/en/file-formats/sexpr-intro/#_zone>. A pad with no
pour it touches, a pour on a layer the pad is not on, and a pad on a signal net
are not judged. Known gap: a footprint-level `(zone_connect N)` is not read;
only the pad's own override and the zone default are, so a footprint declared
solid can still be judged by its zone's relief default.

The same rule also writes an informational note — not a warning — for a large
exposed pad (declared `footprint_only` by the part) or a large pad on a power
rail that is solid to a pour with a single paste aperture. That pad sinks heat
while it is soldered; the fix is in the stencil, not the copper.

## Minimal reproduction

A balun's ground pad on a relief GND pour:

```
(footprint "RF_Converter:Balun" (layer "F.Cu") (at 10 10)
  (property "Reference" "BAL1" (at 0 -2) (layer "F.SilkS"))
  (pad "4" smd rect (at 0 0) (size 0.8 0.5)
    (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "GND")))
(zone (net 1) (net_name "GND") (layer "F.Cu")
  (connect_pads (clearance 0.15))
  (fill yes)
  (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
  (filled_polygon (layer "F.Cu")
    (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40))))
```

A `(zone_connect 2)` on the pad, or `(connect_pads yes (clearance …))` on the
zone, clears it. A pad that overrides to `(zone_connect 1)` on a solid zone
raises it.

## Suggested fix

Connect the RF ground pads solid:

- per pad, `(zone_connect 2)`;
- per zone, `(connect_pads yes (clearance …))`.

Keep the relief for pads that are hand-soldered or sit on a big pour where
sinking heat is the risk; the two goals conflict only on the same pad.

## Example

```
BAL1 is RF by kind and its pad 4 (GND) joins the GND pour on F.Cu with
a thermal relief from the zone default, which adds inductance to its RF
return; use a solid connection (zone_connect 2)
```

The informational note:

```
U3 pad 7 (GND) is an exposed pad solid to the GND pour on F.Cu with one
paste aperture, and at 9.0 mm2 it sinks heat while it is soldered; split
the paste aperture if the part is reflowed or hand-soldered
```
