# W-SYNTH-DRC-038 — part far from what it serves

**Severity:** warning
**Stage:** drc

## What this means

One of these, centre to centre:

- a part is more than 40 mm from the part its `near:` hint names (test points
  are not judged);
- a regulator or level shifter is more than 40 mm from every connector of its
  own `group` that it shares a net with;
- a supply capacitor is more than 30 mm from everything in its own `group` that
  its rail could hold up, in a group that has a connector on that rail.

The part passes every clearance check and does little where it is. The limits
are Synth's own, and generous. A part with no `near:` hint and no group, or
whose group has no connector on its nets, is not judged.

## Minimal reproduction

An HDMI level shifter with `near: "J_HDMI"`, placed at the opposite edge.

## Suggested fix

Place the part beside the connector, or make the hint hard:
`placement_hint { near: "J_HDMI" priority: hard }`.
