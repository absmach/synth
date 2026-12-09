# Ticket 1 — placement role classifier

## Change

`crates/synth-place/src/roles.rs` classifies each resolved component:

- `Noisy` by pin: any `SwitchNode` or `ClockOutput` capability.
- `Sensitive` by pin: any `AnalogInput`, `RfFeed` or `Feedback` capability.
- `Hot` by load: a linear regulator (a `power_output` and a non-ground
  `power_input` pin, not a buck/boost) whose rail load puts
  `(Vin - Vout) * I_load * thermal_resistance_c_per_w / 1000 >= 20 °C` on it.
  `I_load` is the summed `max_current_ma` of the other parts on the output
  rail (connectors and test points skipped; parts whose figure is a supply
  budget, such as a downstream regulator, skipped via
  `Part::supplies_a_rail`); voltages come from the inferred power domains.
  The `max_power_mw` rating is not used. With no known load or voltage,
  `classify` records an assumption and assigns no role. Evidence is `by load`.
- By kind/id fallback: crystal/oscillator → `Sensitive` + `StressSensitive`;
  sensor → `TempSensitive` + `StressSensitive`; opamp → `Sensitive`;
  antenna → `Sensitive`; buck/boost/DC-DC id → `Noisy`. "Kind" means the
  source kind or the resolved registry part kind, so a sensor written as
  `ic "tmp117_temperature"` still gets the sensor roles.
- A component with no resolved registry part gets no role and one
  assumption line.

`is_crystal` and `is_switching_converter` moved verbatim from
`crates/synth-drc/src/emc.rs` into `roles.rs`; `emc.rs` imports them.

## Tests

`crates/synth-place/tests/roles.rs` (new, 4 tests):

- buck (`lmr38010`) with a `switch_node` pin is `Noisy`, evidence `ByPin`.
- `TMP117` is `TempSensitive` + `StressSensitive`, evidence `ByKind`.
- a plain resistor has no role.
- a sensor declared as `ic "tmp117_temperature"` still gets
  `TempSensitive` by the registry kind.
- an unresolved part (`ic "not_a_registry_part"`) has no role and an
  assumption naming its refdes.

## Commands and counts

```
cargo test -p synth-place -p synth-drc
passed=599 failed=0 ignored=8   (24 test targets, exit 0)
```

`tests/roles.rs`: 4 passed, 0 failed.

```
cargo fmt --check
FMT_OK (exit 0)
cargo clippy -p synth-place -p synth-drc --all-targets -- -D warnings
exit=0 (no warnings)
```

Existing `synth-drc` tests, including `dfm_committed_boards`, are unchanged
and pass. `cargo clean` run after the build.

## Open items

- Hot is judged on the board's own load, so a board that declares no loads on
  a regulator rail gets no `Hot` role (an assumption is recorded instead).
- Hot threshold is a judgement call (20 °C junction rise); the guides give no
  number.
