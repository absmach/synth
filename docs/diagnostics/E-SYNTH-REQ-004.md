# E-SYNTH-REQ-004 — board is larger than the size requirement

**Severity:** error
**Stage:** validation

## What this means

The board does not fit the largest size the `requirements` block allows, turned either way. Synth compares the first of these it has:

1. the exported board (`synth requirements --board`, or `synth check --fab`);
2. the declared `outline`;
3. the parts' courtyards: when they alone cover more than 60% of the allowed area, the board is not going to fit. Hand layouts reach about 60%; Synth's own placer fitted a 65-part gateway at 38%.

A board that declares no `outline` is laid out within the limit: the limit becomes its outline, so the placer packs the parts into it rather than sizing the board to them. That outline proves nothing about the parts, so before export they are still checked against it (3), and the check fails early rather than after a placement that cannot succeed.

A size stated as a target, `size about <w> x <h>`, is never this error: a board larger than a target is `W-SYNTH-REQ-007`.

## Suggested fix

Use smaller packages or fewer parts, put parts on both sides, or raise the size if the enclosure allows it.
