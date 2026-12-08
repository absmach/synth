# W-SYNTH-PLACE-008 — support part too far from the pin it serves

**Severity:** warning
**Stage:** export — placement

## What this means

A capacitor, resistor or diode that supports one pin of another part ended up
farther from that pin than its job allows. The warning is about the layout that
was exported, and names each part with the pin, the distance and the limit:

```text
warning: [W-SYNTH-PLACE-008] support part too far from the pin it serves (b:0-311)
  1 support part(s) on the exported board are farther from the pin they serve than their job allows: `C2` is 21.3 mm from `U1.vcc` (limit 8.0 mm)
```

The distance is from the centre of the support part to the pad it serves. The
limit depends on what the part does:

| Part | Limit |
| --- | --- |
| Decoupling capacitor | 4 mm |
| Crystal load capacitor, regulator capacitor, ESD diode, RF matching part | 6 mm |
| Divider resistor | 8 mm |
| Pull-up, reset part, series part | 10 mm |
| Other capacitor on a rail | 12 mm |

When the other part has many pins, the limit is 4 mm longer, because the placer
keeps a ring round such a part free for its tracks.

A supply rail often has several parts on it, so the nets alone do not always
say which one a capacitor is for. A `near:` hint with `priority: hard` does, and
the distance is then measured to the part the hint names.

The board can still pass DRC. A decoupling capacitor that is too far away does
little against supply noise, a regulator can oscillate when its capacitor is far
from it, and an ESD diode away from its connector protects less.

## Suggested fix

- Name the pin in the design: `placement_hint { near: "U1.vcc" priority: hard }`.
- If the outline is declared, make it a little larger, so there is room beside
  the pin.
- If a placement sidecar sets the positions, move the named part there.
