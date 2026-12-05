# Ticket 4 — flow readings and warnings

## Change

New `crates/synth-place/src/flow.rs`:

- `group_links(board)` is the placer's link rule moved out of
  `default_rules.rs`: a net counts for a pair of groups when it touches at
  most three groups; the private `Placer::group_links` now delegates to it.
- `link_crossings`: group centroids (average of placed members) are joined
  for every linked pair; two segments count as crossing only when they
  properly cross and share no group. Endpoint touches and collinear overlaps
  do not count.
- `hs_connector_reach`: for each declared `diff_pair`, the nearest
  connector-to-IC distance on its legs; the worst pair is reported. IC kinds
  are `ic`, `mcu`, `processor`, `sensor`, `memory`, `fpga`, `regulator`.
- Warnings when crossings > 0, or when the reach exceeds
  `HS_REACH_MAX_MM = 10.0` ("10 mm is too far" from the guides).

`judge.rs` appends `link_crossings` and `hs_connector_reach` rows after
`stress_clearance`, both `limit: None`, `score: None`, `failures: 0`.
`describe_placement` appends the flow warnings to `functional_warnings`.

## Tests

`crates/synth-place/tests/flow.rs`:

- `two_linked_groups_swapped_cross_once`: four groups on a square linked
  A-B, B-C, C-D, D-A. Straight layout → `link_crossings == 0`; B and C
  swapped → `link_crossings == 1`; placement unchanged.
- `a_high_speed_connector_twenty_mm_from_its_ic_reads_twenty_mm`: USB-C to
  RP2350 on declared `USB_DP/USB_DN`, 20.0 mm apart →
  `hs_connector_reach == 20.0`, and `describe_placement` warns with
  "high-speed" and "20.0 mm".

`tests/judge.rs` row order now ends `… stress_clearance, link_crossings,
hs_connector_reach`.

## Commands and counts

```
cargo test -p synth-place
passed=388 failed=0 ignored=8 (exit 0)
  tests/flow.rs: 2 passed
  tests/judge.rs: 10 passed, 1 ignored
  tests/snapshots.rs: 12 passed — all four placement snapshots unchanged

cargo test -p synth-place -p synth-drc -p synth-validate -p synth-mcp
passed=1071 failed=0 ignored=8 (exit 0)

cargo fmt --check
exit 0
cargo clippy -p synth-place -p synth-drc -p synth-validate -p synth-mcp --all-targets -- -D warnings
exit 0
```

`cargo clean` run after the build.

## Open items

- The exact `group_links` rule is inherited from the placer
  (`LINK_MAX_GROUPS = 3`), not from a guide.
- `HS_REACH_MAX_MM = 10.0` comes from the guides' only distance remark;
  there is no stated limit for other pair types.
- Group position is the mean of member centres, not a group-box anchor; a
  group with one huge connector shifts the centroid.
- `hs_connector_reach` takes the nearest connector-to-IC pair on a declared
  pair, then the worst declared pair. A pair with two connectors reports the
  nearer one, which can mask the other; the test has one of each. Requiring a
  per-connector reach is the next step if pass-through pairs are declared.
