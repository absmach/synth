# E-SYNTH-BOARD-007 — duplicate layers statement

**Severity:** error
**Stage:** lowering

## What this means

The board declares a second `layers` statement. The layer count chooses the
copper stack and every impedance reference; the first declaration stands and
the second one is refused, so the stack cannot depend on statement order.

## Minimal reproduction

```synth
board "x" {
  layers 2
  layers 4
}
```

## Suggested fix

Keep one `layers` statement and delete the other. If the two counts disagree,
decide which stack the board uses and write only that count.
