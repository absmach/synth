# E-SYNTH-POWER-019 — power startup dependency cycle

**Severity:** error
**Stage:** erc — power

## What this means

Typed `power_good` and `power_enable` pins on the same net create a startup
dependency edge. A cycle means each rail can wait for another rail that will
not become good until it is enabled. Only directly shared nets are followed;
the check does not trace through resistors, logic gates, or other components.

## Minimal reproduction

```synth
board "x" {
  component U1: regulator "regulator_a"
  component U2: regulator "regulator_b"
  connect U1.pg -> U1.en
}
```

Connecting `U1.pg` to `U2.en` and `U2.pg` to `U1.en` also forms a cycle.

## Suggested fix

Remove the self-dependency or redesign the enable policy so the startup
dependencies form a directed acyclic graph. Verify polarity and timing from
the regulator datasheets; this check validates topology only.
