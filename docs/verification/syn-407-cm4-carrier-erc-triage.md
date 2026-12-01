# SYN-407 CM4 carrier: Synth ERC triage

Scope: every diagnostic `synth validate` reports on
`qualification/class-d/cm4-carrier/cm4_carrier.synth`, classified as fixed,
benign, tool limitation or human sign-off. This is the Synth ERC stage only.
KiCad ERC is a separate check with its own result (0 errors, 1 warning, the
`Q1` symbol not in the KiCad library) and is not triaged here.

## Baseline

Run from the repository root with an empty data home, so a user registry
cannot shadow the checkout's parts:

```sh
export XDG_DATA_HOME=/tmp/xdg-empty
synth validate --format json qualification/class-d/cm4-carrier/cm4_carrier.synth > /tmp/validate.json
# 88 diagnostics: 0 error, 86 warning, 2 info
```

The run takes minutes (74 s to 8m29s observed, depending on machine load). The
result is byte-identical to `.scratch/407-erc/validate-baseline.json`, so the
counts below are the ones the pinned test saw.

## Triage

Each row is one diagnostic target pattern. Bulk codes are triaged by rule and
each distinct target is listed.

| Code                    | Count | Target                                                                                                 | Verdict      | Reason                                                                                                                                                                                                                                                                  |
| ----------------------- | ----- | ------------------------------------------------------------------------------------------------------ | ------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `W-SYNTH-BOARD-004`     | 1     | board outline                                                                                          | benign       | Info: the parts need about 141.3 x 141.3 mm at a square aspect. The 100 x 80 mm outline comes from the board prompt, not from this triage.                                                                                                                              |
| `W-SYNTH-BOARD-005`     | 2     | `J_CM4A`, `J_CM4B` hard `region: centre` hints                                                         | benign       | The two DF40 receptacles must sit at the module centre; the hint pins each 99.9 mm from the far side. The spec does not tune placement hints.                                                                                                                          |
| `W-SYNTH-PLACE-004`     | 1     | board                                                                                                  | benign       | Info that recommends `synth validate --placement-preflight`; placement is committed and not re-run in this change.                                                                                                                                                     |
| `E-SYNTH-CONNECT-008`   | 1     | `U4.test` (USB hub)                                                                                    | fixed        | USB2514B DS00001692E Table 3-2, page 14: the TEST pin is "treat as a no connect pin or connect to ground". The board had no trace on it, so it is marked `no_connect`. See [USB hub TEST pin](#usb-hub-test-pin).                                                       |
| `E-SYNTH-CONNECT-009`   | 3     | `PI_LED_ACT` (`J_CM4A.p21`), `ETH_LED_ACT` (`p15`), `ETH_LED_SPD` (`p17`)                                | benign       | Each CM4 pin is an active-low LED sink; the LED and its 470 ohm series resistor to `+3V3` are the load, so no pull-up belongs on the net. CM4 datasheet RP-008168-DS-4 Table 6, page 16. See [Open-drain LED outputs](#open-drain-led-outputs).                          |
| `E-SYNTH-KG-001`        | 2     | `J_CM4A` (`CM4_3V3`), `J_BT1` (`RTC_BAT`)                                                              | tool limitation | The rule identifies an IC by pin type, so any connector with a power pin must have a capacitor on every power net it touches. `J_CM4A`'s `+5V` pins are decoupled by `C_OUT1`-`C_OUT3`; `CM4_3V3` is a module output with no carrier load, and `RTC_BAT` is a coin cell whose output is decoupled by `C_RTC` after the OR diode. See [IC decoupling findings](#ic-decoupling-findings). |
| `E-SYNTH-POWER-004`     | 2     | `SD_VDD` (9 loads, 2 caps), `RTC_VDD` (6 loads, 1 cap)                                                 | tool limitation | Both score exactly 3.00 and the code fires at `>= 3.0` while the message says "> 3.0". The load set includes pull-up resistors, ESD diode rails and the net's own source (`U11.vout`). See [Residual-energy anomalies](#residual-energy-anomalies).                        |
| `E-SYNTH-POWER-015`     | 2     | `U1.fb` (`R_FB_T`/`R_FB_B`), `U2.fb` (`R_FB2_T`/`R_FB2_B`)                                            | fixed        | The 5 V and 3.3 V dividers gain the 1 % tolerance their parts are specified to; the worst case stays inside the load windows. See [Feedback dividers](#feedback-dividers).                                                                                                |
| `E-SYNTH-POWER-015`     | 1     | `U3.fb` (`R_FB3_T`/`R_FB3_B`), `+1V8` load window                                                       | tool limitation | The 1.8 V divider gains the same tolerance, but its only load is the CM4 `GPIO_VREF` behind the `J_VREF` jumper, which the rule does not follow. The jumper wiring is a separate finding. See [Feedback dividers](#feedback-dividers).                                   |
| `W-SYNTH-PROCESS-001`   | 1     | `manufacturer "jlc-hdi"`                                                                              | tool limitation | `jlc-hdi` is a built-in profile (`ManufacturerProfile::jlc_hdi`), resolved by `from_name` and used by `E-SYNTH-PROCESS-003`, but `recognises_name` omits it. See [Manufacturer profile](#manufacturer-profile).                                                          |
| `W-SYNTH-ANOMALY-001`   | 1     | whole board, anomaly score -2.431                                                                      | tool limitation | A whole-board graph statistic against a baseline corpus, with no component or net to act on. See [Anomaly score](#anomaly-score).                                                                                                                                      |
| `E-SYNTH-SCHEM-001`     | 3     | `+5V` flag on component 8 pin 0, `+5V` flag on component 183 pin 1, `GND` flag on component 183 pin 0   | tool limitation | The flags are placed and oriented by the schematic auto-layout; the board source cannot set an orientation and the board has no schematic layout sidecar. See [Schematic drawing warnings](#schematic-drawing-warnings).                                                |
| `E-SYNTH-SCHEM-003`     | 7     | `C1`/`C2`/`C3` to `U1` (292.0/257.5/218.9 mm), `C_AUX` to `U2` (181.2 mm), `C_HDMI_VCCB` to `U10` (30.6 mm), `C_CAM` to `U11` (158.2 mm), `C_DSI` to `U11` (197.2 mm) | tool limitation | The distance is schematic-sheet distance on an auto-layout, not PCB distance; the routed board places these caps within 13 mm of their pin (README, Routing history). `C_CAM`/`C_DSI` are attributed to `U11` because it is the nearest `+3V3` source, not the connector they serve. |
| `E-SYNTH-SCHEM-004`     | 6     | nets 4, 6, 17, 19, 34, 81 (101.6 to 135.9 mm)                                                          | tool limitation | The auto-layout draws these wires; truncating them to net labels is a layout-engine change, not a board-source change.                                                                                                                                                 |
| `E-SYNTH-SCHEM-005`     | 1     | node (33.02, 320.04) mm with 4 wire lines                                                              | tool limitation | Same auto-layout junction; the source does not place wires.                                                                                                                                                                                                            |
| `W-SYNTH-IMPEDANCE-001` | 19    | `ETH0`-`ETH3`, `USB_UP`, `USB1`-`USB4`, `HDMI_D0`-`D2`/`CK`, `CAM_D0`/`D1`/`CK`, `DSI_D0`/`D1`/`CK`    | tool limitation | The check is a closed-form coupled-pair estimate for outer layers; these pairs use `In2.Cu` and `In3.Cu`. A field solver or SI review is the real gate (README, Not verified by Synth).                                                                                  |
| `W-SYNTH-PART-UNVERIFIED` | 15  | `polyfuse_2r6a_16v`, `p_mosfet_dmp3098l`, `hirose_df40c_100ds_0v4_51`, `hirose_df40c_100ds_0v4_51_b`, `usb2514b`, `xtal_24mhz_3225`, `usb_a_stacked_cui_uj2_adh_th` (2 uses), `rj45_ude_rb1_125b8g1a`, `microsd_molex_47219_2001`, `ffc_22p_hirose_fh12_22s_0_5sh` (2 uses), `pcf85063atl`, `xtal_32k768_3215`, `coin_cell_keystone_1058` | human sign-off | The parts have an empty `reviewed_by`. Setting a review sign-off is a human-only gate and is untouched.                                                                                                                                                                |
| `W-SYNTH-SUPPLY-002`    | 20    | `TP_5V`, `TP_3V3`, `TP_1V8`, `TP_CM4_3V3`, `TP_CM4_1V8`, `TP_RUN_PG`, `TP_NEXTRST`, `TP_GLOBAL_EN`, `TP_PG5V`, `TP_PG3V3`, `TP_PG1V8`, `J_VREF`, `Q_LED`, `D_ETH2`, `H1`-`H4`, `J_GPIO1`, `J_GPIO2` | benign | No `mpn` or `lcsc_pn` yet. The sourcing status is recorded in `fab/bom.csv` and the README Sourcing table; it is not an electrical defect.                                                                                                                              |

### Summary by verdict

| Verdict         | Diagnostics |
| --------------- | ----------- |
| fixed           | 3           |
| benign          | 27          |
| tool limitation | 43          |
| human sign-off  | 15          |
| **total**       | **88**      |

## Pinned test

`crates/synth-cli/tests/cm4_carrier_board.rs` holds
`the_synth_erc_triage_is_pinned`. It runs `synth validate --format json` on the
board and asserts three things: no error-severity diagnostic, the exact set of
warning and info codes with their counts, and that no code in `ERC_FIXED`
returns. It is `#[ignore]`d because the run takes minutes; CI runs it as its own
step.

A new warning, a changed count or a fixed defect that comes back therefore
fails the build instead of going unnoticed.

## Commands

```sh
export XDG_DATA_HOME=/tmp/xdg-empty
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
```

### Ticket 01: triage table and pinning test

```sh
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
#   1 passed; 0 failed; 74.04 s
cargo test -p synth-cli --test cm4_carrier_board
#   8 passed; 0 failed; 2 ignored; 634.72 s
cargo fmt --all -- --check
#   clean
cargo clippy -p synth-cli --all-targets -- -D warnings
#   clean, 2m36s
```

The test was pinned to the baseline here (88 diagnostics: 86 warning, 2 info).
Tickets 02 to 04 update the pinned set as they fix defects.
