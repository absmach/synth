# E-SYNTH-REQ-001 — requirement range is empty

**Severity:** error
**Stage:** lowering

## What this means

A requirement states a range no design can meet: its highest value is below its lowest (`ambient 70C to -20C`), or a size has a zero or negative side. The line is left out, so it is never reported as met.

## Suggested fix

Put the lowest value first:

```synth
ambient -20C to 70C
```
