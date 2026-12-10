# W-SYNTH-DRC-026 — noisy part too close to a sensitive part

**Severity:** warning
**Stage:** drc

## What this means

A part that radiates — a switching-node or clock-output pin, or a buck/boost
part id — has its centre closer than 5 mm to a part that is disturbed by it: an
analog-input, RF-feed or feedback pin, or an opamp, crystal or antenna. The
pair must sit in different declared groups or functional clusters; parts inside
one group or cluster are not compared. Distances are centre-to-centre, not
courtyard clearance. 5 mm is a local threshold; the fab guides give no number.

The message names both roles and whether each came from a pin or from the part
kind, so a false positive can be traced to the classifier.

## Minimal reproduction

A buck with a `switch_node` pin 1 mm from an opamp in another group.

## Suggested fix

Move the aggressor and victim into separate groups, or reorder the groups so
they are not adjacent.

Exit code: 1
