# W-SYNTH-PLACE-006 — placement kept over a review finding

**Severity:** warning
**Stage:** placement — RePlAce on a declared outline

Not to be confused with `E-SYNTH-PLACE-006` (duplicate placement block): the
prefix differs, the number is shared.

## What this means

The board declares an `outline`, and the default first-fit placer cannot place
the parts inside it. The RePlAce solver can, but its result trips the visual
review or the wire-length check that would normally send a placement back. With
no default placement to fall back to, the legal RePlAce arrangement is kept
instead of failing with `E-SYNTH-PLACE-002`.

The declared outline is unchanged. Every courtyard is inside it, with the copper
edge clearance, and no two courtyards on the same side overlap. What remains is
the named finding (for example an escape corridor that is tight) or a wire
length above the baseline. Routing may need `--force` or may not complete.

## Minimal reproduction

A declared outline smaller than the first-fit default needs, with a hard-hinted
edge connector, so the default path fails and RePlAce is used
(`SYNTH_PLACE_REPLACE=1`).

## Suggested fix

Read the finding in the message, then either:

1. enlarge the declared outline, so the default path places it and the finding
   goes away; or
2. fix the named finding: move or loosen the hint, or give the part more room.

## See also

`W-SYNTH-PLACE-004` for the placement preflight, `E-SYNTH-PLACE-002` for the
failure this warning replaces.
