# W-SYNTH-KICAD-109 — a copper zone could not be represented as a pour

**Severity:** warning  
**Stage:** import

The board has a copper zone that Synth cannot reproduce completely with a
`pour` statement. The import report names the zone and layer and explains what
was preserved or left out. This can happen when the zone has no net, its net is
not declared in the imported source, it has cutouts or curved edges, or its
outline is missing, empty, or entirely outside the board.

Synth imports supported outer outlines as polygon pours. A cutout is not
represented, curved edges become straight segments, and a zone with no
representable net or usable outline is omitted. Review the report against the
KiCad board before relying on the imported design; edit the source or keep the
unrepresented zone in KiCad when its exact shape or connectivity matters.

## Minimal reproduction

```json
{
  "code": "W-SYNTH-KICAD-109",
  "stage": "import",
  "subject": "zone",
  "detail": "the zone on In2.Cu has 1 cutout(s), which a `pour` cannot express; its outer outline was imported and the pour fills the cutouts"
}
```

## Suggested fix

Read the matching entry in `<out>/<board>.import-report.json`, then decide
whether the approximation is acceptable for this board. Preserve zones whose
cutouts, curves, or net assignment are essential in KiCad until Synth can
represent them directly.
