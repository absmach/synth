# E-SYNTH-REQ-004 — board is larger than the size requirement

**Severity:** error
**Stage:** validation

## What this means

The board does not fit the largest size the `requirements` block allows, turned either way. Synth compares the first of these it has:

1. the exported board (`synth requirements --board`, or `synth check --fab`);
2. the declared `outline`;
3. the parts' courtyards: when they alone cover more than the allowed area, no placement can fit.

## Suggested fix

Use smaller packages or fewer parts, put parts on both sides, or raise the size if the enclosure allows it.
