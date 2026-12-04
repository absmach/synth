# Ticket 3 — noise, thermal and stress warnings

## Change

`crates/synth-place/src/roles.rs`:

- `role_warnings(board, placement)` emits at most one warning per rule from
  the closest pair:
  - `W-SYNTH-DRC-026` — noisy part under 5.0 mm from a sensitive part.
  - `W-SYNTH-DRC-027` — hot part under 5.0 mm from a temperature-sensitive
    part.
  - `W-SYNTH-DRC-028` — stress-sensitive part under 2.0 mm from a mounting
    hole.
- Every message names the role and whether it came from a pin or the kind,
  e.g. `U1 is noisy by pin and sits 1.0 mm from U2, sensitive by kind; keep
  them at least 5.0 mm apart`.

`crates/synth-drc/src/emc.rs` maps each `RoleWarning` to a `Violation`
(with witness position and refdes list) after the existing DRC-021 checks.

`crates/synth-place/src/lib.rs` appends the same lines, prefixed with their
code, to `describe_placement().functional_warnings`, so the MCP
`placement_review` gate sees them.

## Tests

`crates/synth-drc/src/emc.rs` unit tests:

- `a_crystal_one_mm_from_a_mounting_hole_is_a_stress_warning` — crystal
  (`xtal_generic`) 1.0 mm from a mounting hole → exactly one
  `W-SYNTH-DRC-028`, message contains `by kind` and `1.0 mm`.
- `a_buck_one_mm_from_an_opamp_is_a_noise_warning` → one
  `W-SYNTH-DRC-026`, message contains `by pin` and `by kind`.
- `a_regulator_one_mm_from_a_temperature_sensor_is_a_thermal_warning` → one
  `W-SYNTH-DRC-027`, message contains `by kind`.

`crates/synth-place/tests/roles.rs`:

- `describe_placement_surfaces_the_stress_warning` — the same crystal/hole
  pair appears in `functional_warnings` with `W-SYNTH-DRC-028` and `by kind`.

## MCP placement gate: pass → warn list

A board goes pass → warn only when it had zero `functional_warnings`. A
diagnostic run of `place` + fit + trim + `describe_placement` over the 14
`qualification/**/*.synth` boards and the six snapshot/placement fixtures
found **no board whose warning list consists only of the new role warnings**:

```
qualification/class-c/ice40-bga-node: total=43 role=0 other=43
qualification/class-c/ice40-sdram-node: total=31 role=0 other=31
qualification/class-b/buck/buck_neg_fb_sw: total=9 role=0 other=9
qualification/class-b/buck/buck: total=13 role=0 other=13
qualification/class-b/rtd-afe: total=24 role=0 other=24
qualification/class-b/usb-uart: total=21 role=0 other=21
qualification/class-d/estop-negative (3 designs): total=20 role=0 other=20 each
qualification/class-a/negative-broken-mcu-board: total=2 role=0 other=2
qualification/class-a/protected-power-entry: total=51 role=0 other=51
qualification/class-a/i2c-sensor-node: total=38 role=0 other=38
examples/sensor_logger: total=17 role=0 other=17
fixtures/designs/secure_tracker: total=13 role=0 other=13
fixtures/designs/feather_m4_express: total=27 role=0 other=27
crates/synth-place/tests/fixtures/dense_101: total=9 role=0 other=9
crates/synth-place/tests/fixtures/rtd_afe: total=26 role=0 other=26
crates/synth-place/tests/fixtures/fpv_fc: total=47 role=0 other=47
```

(`ice40_hdmi_node` and `din_io` fail to place on this base revision,
independent of this change; both were already failing.)

Conclusion: **no existing board moves pass → warn**; every board listed was
already on `warn` for other functional warnings. The list is empty.

## Commands and counts

```
cargo test -p synth-place -p synth-drc -p synth-validate -p synth-mcp
passed=1069 failed=0 ignored=8 (exit 0)
cargo fmt --check
exit 0
cargo clippy -p synth-place -p synth-drc -p synth-validate -p synth-mcp --all-targets -- -D warnings
exit 0
```

`cargo clean` run after the build.

## Open items

- 5.0 mm (noise, thermal) and 2.0 mm (stress) are local choices; the guides
  give no separation numbers.
- One warning per rule (the closest pair), not one per violating pair.
