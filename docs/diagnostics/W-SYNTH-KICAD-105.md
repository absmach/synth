# W-SYNTH-KICAD-105 — a footprint rotation is not a quarter turn

**Severity:** warning
**Stage:** import — placement

## What this means

The placement sidecar stores a footprint rotation as one of 0, 90, 180 or
270 degrees. The imported board has a footprint at some other angle; the
import snaps it to the nearest quarter turn and reports it.

## Minimal reproduction

```console
$ synth import kicad board.kicad_pcb --out project/
# report:
{ "what": "footprint", "name": "U7",
  "detail": "rotation 30° is not a quarter turn; placed at 0° in the sidecar" }
```

## Suggested fix

- Rotate the part to a quarter turn in the source or the placement sidecar.
- Or leave it: the footprint is still on the board at its imported origin; only
  its angle is rounded.
