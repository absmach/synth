# E-SYNTH-BOARD-017 — a manufacturing limit must be greater than zero

**Severity:** error
**Stage:** lowering

## What this means

A limit in a `limits` block or a `manufacturer "…" { … }` definition is zero.
A limit of nothing is no limit: it would pass any copper. The limit is left
out, so the default profile's figure applies for it.

## Minimal reproduction

```synth
board "x" {
  layers 2
  limits { min_clearance 0mm }
}
```

## Suggested fix

State the smallest size the manufacturer makes, or remove the line to take
the default profile's figure. See
[manufacturing limits](../manufacturing-limits.md).
