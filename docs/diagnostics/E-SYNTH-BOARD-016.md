# E-SYNTH-BOARD-016 — duplicate manufacturer definition

**Severity:** error
**Stage:** lowering

## What this means

Two `manufacturer "…" { … }` definitions have the same name. Names compare
without regard to case. The first definition stands and the second is
refused, so which limits a board is held to cannot depend on statement or
import order.

The same file imported along two paths is not a duplicate: a file is read
once however many imports reach it.

## Minimal reproduction

```synth
board "x" {
  layers 2
  manufacturer "MyFab" { min_via_diameter 0.4mm }
  manufacturer "myfab" { min_via_diameter 0.5mm }
  manufacturer "MyFab"
}
```

## Suggested fix

Keep one definition of each name. If two files each define the name, rename
one or remove it. See [manufacturing limits](../manufacturing-limits.md).
