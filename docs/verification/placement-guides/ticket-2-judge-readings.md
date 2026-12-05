# Ticket 2 — judge separation readings

## Change

`crates/synth-place/src/roles.rs` gained `Separation` and the closest-pair
queries `closest_noise_pair`, `closest_thermal_pair`, `closest_stress_pair`.

- A pair is measured only across territories: two declared groups, two
  cluster anchors, or a declared group and an anchor outside it. Parts in the
  same declared group, or anywhere inside one functional cluster (anchor and
  member, or two members), are never compared.
- `noise_separation`: `Noisy` to `Sensitive`; `thermal_separation`: `Hot` to
  `TempSensitive`; `stress_clearance`: `StressSensitive` to a mounting hole.
- Distance is centre to centre in millimetres.

`crates/synth-place/src/judge.rs` appends three readings after `hole_corner`:
`noise_separation`, `thermal_separation`, `stress_clearance`. Each has
`limit: None`, `score: None`, `failures: 0`; when no pair exists the row is
present with measured `0.0` and an assumption explains why.

## Tests

`crates/synth-place/tests/judge.rs`:

- `noise_separation_measures_a_buck_two_mm_from_an_opamp_in_another_group`:
  buck in group `POWER`, opamp in group `AFE`, centres 2.0 mm apart →
  `measured == 2.0`, `failures == 0`, `limit == None`, `score == None`, and
  the placement is bit-identical after the judge.
- row-order test now ends `… hole_corner, noise_separation,
  thermal_separation, stress_clearance`.

`crates/synth-place/tests/roles.rs`:

- `a_noisy_and_a_sensitive_part_in_one_group_are_not_measured_apart`: the same
  buck and opamp in one declared group produce no noise pair.

## Commands and counts

```
cargo test -p synth-place
passed=385 failed=0 ignored=8 (exit 0)

tests/judge.rs: 10 passed, 0 failed, 1 ignored
tests/roles.rs: 5 passed, 0 failed
cargo fmt --check
exit 0
cargo clippy -p synth-place --all-targets -- -D warnings
exit 0
```

`cargo clean` run after the build.

## Open items

- All three thresholds are readings only here; ticket 3 chooses the warning
  distances.
- A pair of ungrouped, unclustered singletons is treated as two territories
  and is measured. Nothing in the guides says whether two loose parts should
  be compared; this is the conservative reading.
- Distance is centre-to-centre, fixed by the ticket's 2 mm test. It is not
  courtyard clearance: large parts can overlap at 5 mm centres, and the
  mounting-hole courtyard is wider than the 2 mm stress threshold.
