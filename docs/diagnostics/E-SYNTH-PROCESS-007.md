# E-SYNTH-PROCESS-007 — a manufacturer definition has the name of a built-in profile

**Severity:** error
**Stage:** erc

## What this means

The source defines a manufacturer (`manufacturer "…" { … }`) under a name a
built-in profile already answers to. Synth does not pick one in silence:
taking the definition would replace limits a fabricator publishes, and taking
the built-in would ignore limits the author wrote.

A built-in profile answers to its own name (`jlc-standard`, `jlc-filled-via`,
`jlc-advanced`, `jlc-hdi`), to `jlcpcb` and `jlc`, and to any name that
contains `pcbway` or `oshpark`.

## Example

    board "node" {
      layers 4
      manufacturer "jlcpcb" { min_via_diameter 0.4mm }   // a built-in name
      manufacturer "jlcpcb"
    }

## How to fix it

Give the definition a name of its own:

    manufacturer "jlc-quoted-2026" { min_via_diameter 0.4mm }
    manufacturer "jlc-quoted-2026"

To hold a board to limits stricter than a built-in profile's, keep the
built-in `manufacturer` and add a `minimum` block. See
[manufacturing limits](../manufacturing-limits.md).

## What this does not report

A `manufacturer` statement that names a manufacturer nobody defines; that is
`W-SYNTH-PROCESS-001`.
