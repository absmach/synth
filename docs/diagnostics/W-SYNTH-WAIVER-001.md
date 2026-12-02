# W-SYNTH-WAIVER-001 — waiver matches no diagnostic

**Severity:** warning
**Stage:** validate

A `waive` statement names a diagnostic code and a target, but this run reports
no finding with that code on that target. The waiver is dead: either the code
is misspelled, the finding no longer fires, or the component, net or group was
renamed.

The waiver is still shown, because silently dropping it would hide that the
author believes an exception is recorded. Remove it, or point it at the target
that still needs it.

```synth
// stale: U2 no longer has the warning
waive "E-SYNTH-CONNECT-009" "U2" "open-drain output drives an LED"
```
