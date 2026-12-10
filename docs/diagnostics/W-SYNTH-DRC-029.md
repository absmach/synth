# W-SYNTH-DRC-029 — signal trace crosses a gap in its reference plane

**Severity:** warning
**Stage:** drc — routed board

## What this means

A signal's return current flows in the copper plane under it. When the routed
trace runs where that plane has no copper — across a split between two pours,
through a slot, past a cluster of antipads, or over the edge of the pour — the
return has to go around the gap, and the loop it opens radiates and distorts
the edge.

The rule reads the copper KiCad actually poured (`filled_polygon`) on the plane
layers beside each routed signal, and probes along the trace. It reports only
traces whose net the return-path rules treat as critical or medium
(`return_path_critical_net_names`, `return_path_medium_net_names`): a ground
trace is the return path itself, and a supply rail has no edge to interrupt.
A signal routed *on* a declared plane layer is not judged against its
neighbour: its own layer is the reference, and a pour cut by routing belongs to
the layer it was routed on.

What counts as a gap:

- at least 0.30 mm of the trace with no reference copper under it. A shorter
  run is the pour's clearance around a via or pad, not a split; the antipad
  clips traced on the corpus measured 0.15-0.18 mm, so a 0.20 mm run is quiet;
- the trace's whole width uncovered at that point, not just its centre line —
  a pour clearance that clips one edge of the trace does not break the return
  path;
- not a run that ends on the trace's own via or pad. The return current leaves
  the plane there by design; `W-SYNTH-DRC-016` covers the missing return via.

Only layers the board declares as planes (`(layers (4 "In1.Cu" power) …)`) are
measured. A 2-layer board, or a board whose signals have no plane beside them,
is skipped with a note: the CLI logs it at info level and the MCP tool result
carries it in `signal_integrity_notes`. There is no plane to keep. A pour that
declares a plane but has never been refilled has no copper to measure and is
reported as **not measured**, never as a pass. A poured plane-layer zone whose
net is neither ground nor a rail inferred from the design is not a reference
plane; the rule notes it rather than treating the layer as measured.

At most one warning is reported per net (or per differential pair) per layer,
for its worst run, so a dense board does not flood.

## Minimal reproduction

A 4-layer board with a split GND pour on `In1.Cu` and a signal crossing it on
`F.Cu`:

```
(zone (net 2) (net_name "GND") (layer "In1.Cu")
  (fill yes)
  (polygon (pts (xy 0 0) (xy 40 0) (xy 40 40) (xy 0 40)))
  (filled_polygon (layer "In1.Cu")
    (pts (xy 0 0) (xy 9.8 0) (xy 9.8 40) (xy 0 40)))
  (filled_polygon (layer "In1.Cu")
    (pts (xy 10.2 0) (xy 40 0) (xy 40 40) (xy 10.2 40))))
(segment (start 5 10) (end 15 10) (width 0.15) (layer "F.Cu") (net 1))
```

## Suggested fix

Route the trace around the split, or move the split so it does not pass under
a fast signal. Where the trace must cross, cross it at a right angle in one
short step and keep a stitching capacitor or a return via near the crossing.
A slow net (`netclass` with `edge_rate slow`) under the split is not reported:
the declaration says its edge does not need the plane.

## Example

```
net `SIG` on F.Cu runs 0.40 mm at (10.00, 10.00) mm with no GND copper on
In1.Cu under it, so its return current has to go around the gap
```

A pour that was never refilled:

```
the GND pour on In1.Cu has no fill, so the reference under the traces beside
it was not measured; refill the zones (KiCad `B`, or `kicad-cli pcb drc
--refill-zones`) and rerun
```
