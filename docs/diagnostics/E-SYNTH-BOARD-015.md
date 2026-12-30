# E-SYNTH-BOARD-015 — duplicate limits statement

**Severity:** error
**Stage:** lowering

## What this means

The board declares a second `limits` block. The first one stands and the
second is refused, so the manufacturing limits a design states cannot depend
on statement order. A file the board imports counts: its `limits` block is
the board's.

## Minimal reproduction

```synth
board "x" {
  layers 2
  limits { min_via_diameter 0.4mm }
  limits { min_drill 0.2mm }
}
```

## Suggested fix

Write all limits in one block: `limits { min_via_diameter 0.4mm min_drill 0.2mm }`.
To keep several sets of limits side by side, define each as a manufacturer
(`manufacturer "MyFab" { … }`) and select one with `manufacturer "MyFab"`. See
[manufacturing limits](../manufacturing-limits.md).
