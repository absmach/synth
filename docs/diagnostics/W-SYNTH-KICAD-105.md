# W-SYNTH-KICAD-105 — a footprint rotation is not a quarter turn

**Severity:** warning
**Stage:** import — placement

## What this means

The placement sidecar stores a footprint rotation as one of 0, 90, 180 or
270 degrees. The imported board has a footprint at some other angle. The
import places the part at the nearest quarter turn and turns the part's own
footprint copy by the rest, so every pad stays where the board has it. The
part gets a footprint copy of its own for this, even when the registry knows
the footprint. The copy notes how far it is turned, in a `Synth turn`
property, and everything Synth writes for others has the real angle: the
footprint in the exported board, `pnp.csv` and the JLCPCB placement file.

## Minimal reproduction

```console
$ synth import kicad board.kicad_pcb --out project/
# report:
{ "what": "footprint", "name": "U7",
  "detail": "rotation 30° is not a quarter turn; the part is placed at 0° and its own footprint copy carries the rest of the turn" }
```

## Suggested fix

Nothing to do: the exported board has the part, its pads and its angle as the
imported board has them. A project imported before Synth kept the angle has
copies without the note, and its parts leave at the quarter turn: import the
board once more. To have the part on a registry footprint again, turn it to a
quarter turn in KiCad and import once more.
