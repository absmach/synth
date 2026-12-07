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
  their centres at least 5.0 mm apart`.
- Distances are centre-to-centre. A courtyard can overlap at 5 mm centres
  (the `lmr38010` and `tl072` courtyards are wider than 5 mm), so the warning
  is a placement read, not a DRC clearance proof.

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
- `a_loaded_regulator_one_mm_from_a_temperature_sensor_is_a_thermal_warning` → one
  `W-SYNTH-DRC-027`, message contains `by load` (and a 10 mA load gives none).

`crates/synth-place/tests/roles.rs`:

- `describe_placement_surfaces_the_stress_warning` — the same crystal/hole
  pair appears in `functional_warnings` with `W-SYNTH-DRC-028` and `by kind`.

## MCP placement gate: pass → warn list

A board goes pass → warn only when it had zero `functional_warnings`. The gate
counts the whole list, so the audit classifies every warning as `old` or `new`
(the six new role/flow/orientation messages) before comparing. A headless
`place_with_sidecar` + `describe_placement` audit over every `.synth` under
`qualification/`, `examples/`, `fixtures/designs/` and the place test fixtures
reached placement on 72 boards. Every board that gained a new warning already
had at least one old warning:

| board | total | old | new | requires_revision |
| --- | ---: | ---: | ---: | --- |
| `qualification/class-a/i2c-sensor-node` | 31 | 30 | 1 | no |
| `qualification/class-b/buck/buck_neg_fb_sw` | 10 | 9 | 1 | no |
| `qualification/class-b/rtd-afe` | 34 | 33 | 1 | no |
| `qualification/class-b/usb-uart` | 33 | 32 | 1 | no |
| `qualification/class-c/ice40-bga-node` | 42 | 40 | 2 | no |
| `qualification/class-c/ice40-hdmi-node` | 52 | 51 | 1 | no |
| `qualification/class-d/din-io` | 74 | 73 | 1 | yes |
| `examples/placement_and_diff_pair` | 4 | 3 | 1 | no |
| `fixtures/designs/ethernet_phy` | 19 | 18 | 1 | no |
| `crates/synth-place/tests/fixtures/rtd_afe` | 28 | 26 | 2 | no |

No audited board has `old == 0 && new > 0`, and every zero-warning fixture
stayed at zero. **No board moves pass → warn**; the list is empty. The boards
above changed their total counts and messages but were already on `warn`.

Boards not in the table fail earlier than placement on the shipped registry
(stale/obsolete parts or duplicate refdes): `negative-broken-mcu-board`,
`protected-power-entry`, `ice40-sdram-node`, `secure_tracker`,
`feather_m4_express`, `fpv_fc`. That is independent of this change; a Tier-2
registry overlay may resolve them.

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
- Centre-to-centre is the measurement the ticket's 2.0 mm test pins down. It
  under-reports courtyard overlap for large parts and for the 2.5 mm mounting
  hole; a courtyard-clearance variant is the next step if DRC must catch the
  physical conflict.
- The three codes now have `docs/diagnostics/W-SYNTH-DRC-026/027/028.md`.
