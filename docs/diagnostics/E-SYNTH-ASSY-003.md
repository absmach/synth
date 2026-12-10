# E-SYNTH-ASSY-003 — the placement file places a part that is not on the board

**Severity:** error
**Stage:** assembly (`synth assembly --placement`)

## What this means

A row of the placement file names a designator the board does not have. The
file was written for another board, or from positions the board no longer
has.

## Minimal reproduction

Add a row `R99,…` to the placement file and run
`synth assembly board.kicad_pcb --placement pnp.csv`.

## Suggested fix

Write the placement file from the board you send. See
[assembly](../assembly.md).
