# E-SYNTH-REQ-006 — part is not rated for the board's ambient temperature

**Severity:** error
**Stage:** validation

## What this means

A fitted part's datasheet operating range (`ambient_min_c` to `ambient_max_c` in the registry) does not cover the `ambient` range the `requirements` block states. A part with no range in the registry is not reported here; it leaves the line unverified.

## Suggested fix

Use a part rated for the whole range (often an industrial-grade variant of the same one), or narrow the `ambient` requirement if the board will not see those temperatures.
