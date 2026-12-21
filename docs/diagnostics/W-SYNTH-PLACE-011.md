# W-SYNTH-PLACE-011 — part outside the board outline in the kept placement

**Severity:** warning
**Stage:** export — placement

## What this means

`<design>.placement.layout.toml` sets `keep_placement = true`, so the export
takes every pinned part exactly where the sidecar puts it. The courtyard of one
or more parts reaches past the board outline (the sidecar's `[[outline]]`, or
the outline the design declares), and the export leaves them there. The warning
names each part.

A non-rectangular outline is judged by its bounding box.

Without an outline the export fits one round the parts, so no part can be
outside it; give the sidecar an `[[outline]]` to fix the board edge.

## Suggested fix

- Move or rotate the named part inside the outline.
- Or enlarge the outline in the sidecar.
