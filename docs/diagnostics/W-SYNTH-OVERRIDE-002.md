# W-SYNTH-OVERRIDE-002 — override names a part the board does not have

**Severity:** warning
**Stage:** validate

An `override` names the parts its finding is between, by reference and
separated by spaces. One of them is not on the board: it was renamed or
removed, or the name is misspelled. The override accepts nothing.

It is still shown, so a dead exception does not stay in the source unseen.
Remove it, or name the parts the finding is between now.

```synth
// stale: H102 was removed in revision B
override "courtyards_overlap" "J1 H102" "the hole sits in the socket's cut-out"
```
