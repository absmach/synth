# W-SYNTH-DRC-027 — hot part too close to a temperature-sensitive part

**Severity:** warning
**Stage:** drc

## What this means

A linear regulator whose rail load, `(Vin - Vout) x I_load x
thermal_resistance_c_per_w`, gives a junction rise of at least 20 °C has its centre closer than 5 mm to a
temperature-sensitive part (a `sensor` kind) in another group or cluster.
Distances are centre-to-centre, not courtyard clearance. 5 mm and the 20 °C
rise are local thresholds; the fab guides give no number.

The load is the summed `max_current_ma` of the other parts on the regulator's
output rail; the package rating (`max_power_mw`) is not used, so an LDO feeding
a 10 mA sensor is not a heat source. With no known load or rail voltage the
part gets no `Hot` role. The message names both roles and whether each came
from a pin, the part kind, or the load.

## Minimal reproduction

A linear regulator 1 mm from a temperature sensor in another group.

## Suggested fix

Move the hot part away from the sensor, or add a thermal path/slot between
them. If the part has no thermal data, add `thermal_resistance_c_per_w` to its
registry entry, and declare the loads' `max_current_ma`, so the rule can see it.

Exit code: 1
