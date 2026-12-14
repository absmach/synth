# E-SYNTH-BOARD-005 — duplicate manufacturer statement

**Severity:** error
**Stage:** lowering

## What this means

The board declares a second `manufacturer` statement. The manufacturer profile
picks the process floor; the first declaration stands and the second one is
refused, so the fabrication process cannot depend on statement order.

## Minimal reproduction

```synth
board "x" {
  layers 2
  manufacturer "oshpark"
  manufacturer "jlc-standard"
}
```

## Suggested fix

Keep one `manufacturer` statement and delete the other. If the two profiles
disagree, decide which process builds the board and write only that one.
