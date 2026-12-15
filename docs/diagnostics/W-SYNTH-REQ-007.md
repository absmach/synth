# W-SYNTH-REQ-007 — board is larger than the size it aims for

**Severity:** warning
**Stage:** validation

## What this means

The `requirements` block states the size as a target, `size about <w> x <h>`, and the board is larger than that, turned either way. Synth compares the first of these it has:

1. the exported board;
2. the declared `outline`;
3. before placement, the parts: their courtyards, or the board they usually need.

A target is a size the board aims for, not one it must keep to, so this never blocks. It says how far the board outgrew the target, so whoever owns it can accept the size or change the design.

## Suggested fix

Accept the larger board, or make it smaller: smaller packages, fewer parts, or parts on both sides. If the board must fit something, state the size as a limit, `size <w> x <h>`, and Synth lays the board out within it and holds it there (`E-SYNTH-REQ-004`).
