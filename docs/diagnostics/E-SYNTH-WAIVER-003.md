# E-SYNTH-WAIVER-003 — waiver has no reason

**Severity:** error
**Stage:** validate

Every waiver must say why the design accepts the finding. The reason is shown
beside the finding in `validate` and `check`, so a reviewer can judge the
exception instead of guessing. An empty or whitespace-only reason is a load
error.

```synth
waive "W-SYNTH-BOARD-004" "gateway" "the 180 x 120 mm rectangle is the enclosure"
```
