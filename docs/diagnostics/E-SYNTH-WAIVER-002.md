# E-SYNTH-WAIVER-002 — waiver names a blocking or unwaivable finding

**Severity:** error
**Stage:** validate

A waiver may only accept a warning-class finding. It cannot turn a hard error
into a pass: a short, an unconnected supply pin, a failed DRC or an unreviewed
part stays visible. `W-SYNTH-PART-UNVERIFIED` is always unwaivable because a
person, not the author, has to review the part.

Fix the finding, or ask the named reviewer to sign it off.

```synth
// rejected: a short is not the author's to accept
waive "E-SYNTH-CONNECT-001" "U1" "known"
```
