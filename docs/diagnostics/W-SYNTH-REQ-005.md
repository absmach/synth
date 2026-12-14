# W-SYNTH-REQ-005 — the parts probably do not fit the size requirement

**Severity:** warning
**Stage:** validation

## What this means

There is no exported board yet and no `outline` other than the one the size limit implies, and the board the parts usually need (their courtyards at the fill a fitted board reaches, plus its rim) is larger than the `size` requirement. It is an estimate: the placer may still fit them, so the line stays unverified.

## Suggested fix

Expect to need smaller packages, fewer parts or a larger size. Place the board to find out: `synth validate --placement-preflight`.
