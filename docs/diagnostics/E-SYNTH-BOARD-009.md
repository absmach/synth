# E-SYNTH-BOARD-009 — `signal` names a layer that is not an inner layer

**Severity:** error
**Stage:** lowering

## What this means

`layers <count> signal "<layer>"` says that an inner layer carries signals
although copper is poured over it. The name given is an outer layer, which
always carries signals, or a layer the board does not have.

## Minimal reproduction

```synth
board "x" {
  layers 4 signal "In3.Cu"
}
```

## Suggested fix

Name an inner layer of the board: a 4-layer board has `In1.Cu` and `In2.Cu`.

```synth
board "x" {
  layers 4 signal "In2.Cu"
}
```
