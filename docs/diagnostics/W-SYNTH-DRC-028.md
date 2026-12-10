# W-SYNTH-DRC-028 — stress-sensitive part too close to a mounting hole

**Severity:** warning
**Stage:** drc

## What this means

A stress-sensitive part (a crystal or a `sensor` kind) has its centre closer
than 2 mm to a mounting-hole centre. Board flex and screw torque around the
hole disturb the part's reading or its reference. Distances are
centre-to-centre, not courtyard or hole-edge clearance, so a part that only
grazes the hole courtyard may stay quiet. 2 mm is a local threshold; the fab
guides give no number.

The message says whether the role came from a pin or the part kind.

## Minimal reproduction

A crystal whose centre is 1 mm from a mounting hole.

## Suggested fix

Move the crystal or sensor away from the hole and the board edge, or move the
hole. Check the courtyard overlap independently if the centres are further
apart than 2 mm.

Exit code: 1
