# W-SYNTH-DRC-027 — hot part too close to a temperature-sensitive part

**Severity:** warning
**Stage:** drc

## What this means

A part whose declared `max_power_mw` times `thermal_resistance_c_per_w` gives a
junction rise of at least 20 °C has its centre closer than 5 mm to a
temperature-sensitive part (a `sensor` kind) in another group or cluster.
Distances are centre-to-centre, not courtyard clearance. 5 mm and the 20 °C
rise are local thresholds; the fab guides give no number.

The message names both roles and whether each came from a pin or from the part
kind, so a missing thermal entry on a package is visible.

## Minimal reproduction

A linear regulator 1 mm from a temperature sensor in another group.

## Suggested fix

Move the hot part away from the sensor, or add a thermal path/slot between
them. If the part has no thermal data, add `max_power_mw` and
`thermal_resistance_c_per_w` to its registry entry so the rule can see it.

Exit code: 1
