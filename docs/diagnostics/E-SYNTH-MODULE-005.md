# E-SYNTH-MODULE-005 — recursive module instantiation

**Severity:** error
**Stage:** lower

## What this means

A module instantiates itself directly or through another module, or the
hierarchy exceeds the supported depth of 32. The diagnostic includes the
instance path and module chain.

## Suggested fix

Break the cycle and instantiate the shared circuit in an acyclic hierarchy.
