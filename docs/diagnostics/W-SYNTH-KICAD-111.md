# W-SYNTH-KICAD-111 — via holes closer to copper than the default manufacturer allows

**Severity:** warning
**Stage:** import

The board has tracks, pads or vias of another net closer to a via's hole than
the default manufacturer's limit, and its KiCad project states no
`min_hole_clearance`. Older projects never do: KiCad 5 had no such rule. The
designer may have built the board with a fabricator that allows it.

The import does not pick. The default limit holds, so the board check reports
those places and the router keeps the wider spacing, until the owner writes the
limit. The warning and a comment in the source give the smallest gap found and
the line that keeps it. Poured copper is not measured, because it is poured
again at whatever distance the limit asks for.

## Minimal reproduction

```json
{
  "code": "W-SYNTH-KICAD-111",
  "stage": "import",
  "subject": "limit",
  "detail": "239 via hole(s) have other copper closer than the 0.2mm of jlc-standard, the smallest gap 0.1539mm, and the project states no limit for it. The 0.2mm holds; to keep the designer's spacing write `min_hole_clearance 0.15mm` in `limits`"
}
```

## Suggested fix

To keep the designer's spacing, add the line, and order the board from a
fabricator that builds it:

```synth
limits {
  min_hole_clearance 0.15mm
}
```

To have the board built by the default manufacturer, leave the limit out and
route those places again.
