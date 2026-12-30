# W-SYNTH-PROCESS-002 — the board states limits and names a manufacturer

**Severity:** warning
**Stage:** erc

## What this means

The board has a `limits` block and a `manufacturer` statement. A named
manufacturer always wins, so the board is held to the manufacturer's limits
and the `limits` block is not used.

The message names each stated limit that is looser than the manufacturer's,
with both figures. Those are the ones that matter: the board may have been
laid out to a size the manufacturer does not make, and the checks will say so
against the manufacturer's figure.

## Example

    board "node" {
      layers 4
      manufacturer "pcbway"
      limits { min_via_diameter 0.4mm min_drill 0.2mm }
    }

`pcbway` drills 0.3 mm at the smallest and makes a 0.6 mm via, so both limits
are looser than the manufacturer's and both are named.

## How to fix it

Decide who sets the limits and remove the other statement:

- The manufacturer does: remove the `limits` block. To ask for more than the
  manufacturer's minimum, use a `minimum` block.
- The board does: remove the `manufacturer` statement, or define the
  manufacturer in source (`manufacturer "MyFab" { … }`) with the limits it
  quoted and name that.

See [manufacturing limits](../manufacturing-limits.md).

## What this does not report

A board that names a manufacturer the source defines and states no `limits`
block; the definition's limits apply and nothing conflicts.
