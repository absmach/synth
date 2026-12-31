# W-SYNTH-KICAD-110 — the board's own copper breaks a limit its project states

**Severity:** warning
**Stage:** import

The `.kicad_pro` beside the imported board states a design rule, and copper
already on the board is under it. A project that says
`min_through_hole_diameter` 0.3 mm on a board whose vias are drilled 0.2 mm
is the usual case: KiCad reports the difference in DRC and nowhere else, and
the board was built all the same.

The import cannot know which of the two is right, and does not pick. It
writes the limit into the source exactly as the project states it, and
reports, for each limit broken:

- the limit and the KiCad rule it was read from,
- the value stated,
- the smallest value found on the board,
- how many items are below the limit.

The same list is in the import report under `limit_mismatches`. It compares
the smallest via diameter, via and part-hole drill, via and plated-pad
annular rings, and track width with `min_via_diameter`, `min_drill`,
`min_annular_ring`, `min_pth_annular_ring` and `min_trace_width`. PTH ring
measurements use the pad's copper envelope and drill offset; for custom pad
shapes this is a conservative bound. Clearances are not measured on import;
the board check finds those.

Each via and track is judged by the limit that holds where it lies. Inside a
named rule area that a rule of the `.kicad_dru` gives a limit of its own
(imported as an `area` with `limits`), that limit is the one compared: a via
drilled 0.2 mm in an area whose rule allows 0.2 mm breaks nothing, whatever
the board-wide rule says. Copper below an area's own limit is reported the
same way, with the area's name, and listed with `area` set; the line to
change is then the limit in that `area`.

Until the owner settles it, the stated limit holds. The board's copper is
then reported by the board check as below the limit, and a net class that
asks for the smaller size is `E-SYNTH-PROCESS-003`.

## The two ways to settle it

The generated source shows both lines beside each broken limit:

```synth
limits {
  min_drill 0.3mm
  // W-SYNTH-KICAD-110: 853 vias or part holes below it, the smallest 0.2mm.
  // Either change the line above to:  min_drill 0.2mm
  // or keep it and add, after this block:  override "drill_out_of_range" "min_drill 0.2mm" "<why the board is right>"
}
```

**Change the limit** to the value the board uses. The board is then held to
0.2 mm everywhere: its existing copper passes, and the router may use a
0.2 mm hole for new copper. This is the choice when the project's rule was
simply never updated.

```synth
limits {
  min_drill 0.2mm
}
```

**Keep the limit and write an `override`** for the copper that is there. The
limit still holds for everything drawn from here on; the existing copper is
accepted down to the size the override names, and anything smaller still
blocks. A net class that asks for the smaller size has to be raised to the
limit as well, since it describes copper yet to be drawn.

```synth
limits {
  min_drill 0.3mm
}
override "drill_out_of_range" "min_drill 0.2mm" "the fan-out under U1 was built and tested with 0.2 mm vias"
```

The finding each limit produces, which the override names:

| Limit | Finding |
| --- | --- |
| `min_trace_width` | `track_width` |
| `min_via_diameter` | `via_diameter` |
| `min_drill` | `drill_out_of_range` |
| `min_annular_ring` | `annular_width` |
| `min_pth_annular_ring` | `annular_width` |

An override is the owner's deliberate acceptance, written in the source with
its reason. The import never writes one for a broken limit, and no tool or
agent may add one on the owner's behalf; it may propose the line. See
`I-SYNTH-OVERRIDE-003` and `E-SYNTH-OVERRIDE-001`.

## What this does not report

A net class that asks for less than a stated limit while no copper on the
board is that small. Nothing on the board bears the class out, so it is
raised to the limit and reported under `W-SYNTH-KICAD-103`.
