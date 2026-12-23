# W-SYNTH-PLACE-010 — courtyards overlap in the kept placement

**Severity:** warning
**Stage:** export — placement

## What this means

`<design>.placement.layout.toml` sets `keep_placement = true`, so the export
takes every pinned part exactly where the sidecar puts it. Two parts on the
same side of the board have courtyards that overlap, and the export leaves
them there instead of moving one. The warning names each pair.

Courtyards that only touch are fine. Parts on opposite sides never overlap.

The export still writes the board. Fabrication would hit the overlap at DRC
and assembly, so treat the warning as an unfinished edit, not a result.

## Suggested fix

- Move or rotate one of the named parts in the sidecar.
- Or undo the last edit; nothing else on the board was moved by it.
