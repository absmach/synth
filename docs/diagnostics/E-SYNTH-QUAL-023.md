# E-SYNTH-QUAL-023 — LCSC sells a variant of the part

**Severity:** warning (review finding, not blocking)
**Stage:** mfg — registry qualification, with `synth registry qualify --lcsc`
and in `synth_author_part`

## What this means

The `lcsc_pn` sells a part whose number shares a long stem with the
part's `mpn` but differs after it. Usually that is another grade, reel or
maker of the same part, such as `MMBT3904LT1G` against JSCJ's
`MMBT3904(RANGE:100-300)`. It is also raised when the part names no `mpn`
to compare with.

A difference in a value right after the stem (a voltage, `ADJ`) is not a
variant, and is reported as `E-SYNTH-QUAL-021`.

## Suggested fix

Read what the number sells, which is quoted in the finding. If it is the
same part in every way the board needs, nothing needs to change. If not,
name the number that sells the exact part.
