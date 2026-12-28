# E-SYNTH-OVERRIDE-001 — override names a finding that cannot be overridden

**Severity:** error
**Stage:** validate

An `override` accepts one blocking finding of the board check. Only findings
that are a judgement about how parts sit can be accepted this way:

- `courtyards_overlap`
- `pth_inside_courtyard`
- `npth_inside_courtyard`

A short, an open connection or copper closer than the fabricator can make is
not on the list. That is a board that does not match its schematic or cannot
be built, and no reason makes it right.

Fix the board. For a warning, use `waive`.

```synth
// rejected: a short is nobody's to accept
override "shorting_items" "U1 C4" "known"
```
