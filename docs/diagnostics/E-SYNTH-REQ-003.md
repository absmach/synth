# E-SYNTH-REQ-003 — board layer count differs from the requirement

**Severity:** error
**Stage:** validation

## What this means

The `requirements` block asks for one copper layer count and the board's `layers` statement declares another.

## Suggested fix

Make the design use the required layer count, or change the requirement if it no longer holds.

```synth
board "x" {
  layers 2
  requirements {
    layers 2
  }
}
```
