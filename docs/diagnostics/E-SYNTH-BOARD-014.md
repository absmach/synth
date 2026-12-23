# E-SYNTH-BOARD-014 — net class below the design's own minimum

**Severity:** error
**Stage:** lowering

## What this means

A `netclass` asks for a track, clearance, via or drill that is smaller than the
board's own `minimum` block allows. The two statements contradict each other,
and no routed board could satisfy both.

## Minimal reproduction

```synth
board "x" {
  layers 2
  minimum { via_diameter 0.8mm }
  netclass "SIG" { via_diameter 0.6mm }
}
```

## Suggested fix

Raise the class to the minimum, or lower the minimum if the design does allow
the smaller size.
