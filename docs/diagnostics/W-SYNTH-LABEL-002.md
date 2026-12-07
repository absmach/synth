# W-SYNTH-LABEL-002 — net name label placed off clearance

**Severity:** warning
**Stage:** export (kicad)

## What this means

Every net the exporter draws as a wire carries a global label with the net's
name, so the schematic and the PCB agree on it. The label goes on the longest
segment that has a spot clear of junctions, same-net branch endpoints, pin
numbers and other nets' wires. When no segment has one, the label moves to the
nearest point on the 1.27 mm connection grid that is not on another net's wire.

That anchor is on the net's own wire, so the connection is correct. The boxed
flag, though, is drawn across a foreign wire, and on the page it can read as
that net's label. The exporter warns so the reviewer knows where to look.

## Suggested fix

Give the net a clearer run of wire (move a part or reroute the crossing wire),
or move the label by hand after export. If every point is on a foreign wire the
exporter raises `W-SYNTH-LABEL-001` instead.
