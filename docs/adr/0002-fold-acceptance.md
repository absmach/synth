# 0002 — Under RePlAce, a fold may move a gated row inside its limit when it seats a connector

**Status:** accepted (2026-11-21)

## Context

`fold_is_better` keeps a folded candidate only when no measured row is worse
than the input. On `rtd_afe` the folded candidate is 25 % smaller, seats all
three connectors where the input seats one, and clears six group-gap failures.
It moves the USB 0.435 mm, inside the judge's 0.5 mm limit. The strict
not-worse comparison rejected it and kept the larger, undocked board, so the
compression tests that assert a clean judge could not pass.

## Decision

Under the RePlAce seam (`place_with_replace`), a row with a pass/fail limit may
move while the value after the fold still passes, but only when the fold also
reduces the docking failure count. The default placement paths pass
`allow_usb_move = false` and keep the strict not-worse comparison. Every other
row keeps the strict comparison everywhere, alignment and ring including their
slack, and a value past a limit always rejects.

`usb_offset` is currently the only row with a limit and a lower-is-better
direction, so the exemption is written for that row.

## Consequences

- The rtd fold is accepted under the RePlAce seam; the two compression tests
  are no longer ignored.
- A RePlAce fold may trade up to 0.5 mm of USB centring for a docked connector
  and a smaller board. The production default path may not.
- A fold that does not change the docking count keeps the strict comparison,
  so the FPV default path is unchanged (verified by its USB-frame and
  edge-header tests).
- If another gated row with a lower-is-better limit is added, it needs the same
  decision, not a copy of this branch.

## Amendment (2026-12-11): rows judged as rules, and what the fold must keep

The correct W25Q128 footprint (SOIC-8 208 mil, 1.9 mm wider) exposed fold
rejections that were not about quality:

- **Group gap is a rule, not a score.** A fold that closes two groups up to
  exactly the gap the board keeps (the judge's 2 mm, or more under a declared
  spacing) is not worse than one that left 2.027 mm. The comparison now
  accepts a `group_gap` that still meets the board's floor with no failures,
  on every path; below the floor the strict comparison still applies.
- **Header rows are compared.** A fold may not spread the header row or turn a
  header across it (`header_alignment`, `header_parallel`); the comparison did
  not read those rows before.
- **The ring counts what a capacitor serves.** A crystal's load capacitor is
  measured against its crystal, not the chip the crystal feeds, in the judge and
  in the fold's own block scoring. The folded candidate is hugged (capacitors
  back beside their pins) before the judge compares it.

The USB exemption above is unchanged.
