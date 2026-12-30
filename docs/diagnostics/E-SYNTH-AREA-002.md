# E-SYNTH-AREA-002 — an area states a limit looser than the manufacturer the board names

**Severity:** error
**Stage:** erc — board

## What this means

The board names a manufacturer, and an `area` states a limit below that
manufacturer's: a smaller hole, a narrower track, a smaller gap. A named
manufacturer is never undercut. What it cannot make on the board it cannot
make in one corner of it, and the export would write a rule that lets the
router draw copper there that the manufacturer does not build.

The message names each limit of the area that is looser, with the
manufacturer's figure.

An area on a board that names no manufacturer is not judged this way. There
the limits are the board's own (`limits { … }`) or the default profile's,
and an area that relaxes them is the owner's statement of where the tighter
process is used.

## Minimal reproduction

```synth
board "x" {
  layers 4
  manufacturer "jlcpcb"
  area "underFPGA" {
    polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm)
    limits { min_drill 0.1mm }
  }
}
```

## Suggested fix

One of:

- raise the area's limit to what the manufacturer makes,
- name a manufacturer whose process makes it, or define one
  (`manufacturer "MyFab" { … }`) with the limits the fabricator quoted,
- remove `manufacturer "…"` and state the board's own `limits`, if the
  board is built to its own rules.

See [manufacturing limits](../manufacturing-limits.md#limits-inside-an-area).
