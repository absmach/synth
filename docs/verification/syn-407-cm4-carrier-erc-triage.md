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
board and asserts four things: no error-severity diagnostic, the exact set of
warning and info codes with their counts, that no code in `ERC_FIXED`
returns, and that the only remaining `POWER-015` is the 1.8 V `U3.fb` target.
The last check stops a compensating change (fixing the 1.8 V stage while
regressing a buck stage) from keeping the count at one. It is `#[ignore]`d
because the run takes a minute; CI runs it as its own step.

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

## Feedback dividers

`E-SYNTH-POWER-015` named three dividers. The source declared no resistor
tolerance, so the worst-case analysis had no input beyond the nominal value.
`cm4_carrier.synth` now declares `tolerance "1%"` on all six divider resistors:
`R_FB_T`/`R_FB_B`, `R_FB2_T`/`R_FB2_B` and `R_FB3_T`/`R_FB3_B`.

The class comes from the series specification, not from memory:

| Document                                                                                                | Revision                                              | Where                                             | Value                                                |
| ------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- | ------------------------------------------------- | ---------------------------------------------------- |
| Yageo, General Purpose Chip Resistors RC_L series, ±0.1 %, ±0.5 %, ±1 %, ±5 %                           | Product specification, November 14, 2025, V.14        | Ordering information, page 2                      | tolerance code `F` = ±1.0 %                          |
| same                                                                                                    | same                                                  | Table 2 Electrical characteristics, RC0603 row, page 5 | 1 % (E24/E96), 1 Ω ≤ R ≤ 10 MΩ, 1/10 W, 75 V working |

The part is `r_generic_0603` (0603 thick film, any value), so the BOM line
stays generic: the new field specifies the tolerance class that line must be
bought at. All six values (24.9k, 43.2k, 100k, 125k) sit inside the 1 Ω to
10 MΩ 1 % range and are E24/E96 values; an example ordering code is
`RC0603FR-07...L`.

Worst case from the rule's own formula (`divider_tolerance.rs`, vref
0.985–1.015 V, both legs ±1 %, FB leakage 50 nA on U1):

| Stage                 | Nominal | Worst case      | Load window | Verdict    |
| --------------------- | ------- | --------------- | ----------- | ---------- |
| 5 V (U1, 100k/24.9k)  | 5.016 V | 4.857–5.179 V   | 4.75–5.5 V  | inside     |
| 3.3 V (U2, 100k/43.2k)| 3.315 V | 3.220–3.412 V   | 3.0–3.6 V   | inside     |
| 1.8 V (U3, 100k/125k) | 1.800 V | 1.757–1.843 V   | none declared | not judged |

The 5 V window is the CM4 `+5V` pins (4.75–5.5 V) and the 3.3 V window the
USB2514B (3.0–3.6 V), both from the registry. No `E-SYNTH-POWER-013` or `-014`
appeared, so no rail left its window.

### The 1.8 V divider's missing window (tool limitation)

The 1.8 V divider keeps one `E-SYNTH-POWER-015`: it has no load window. The
net's only endpoints are `J_VREF.p3` (a passive header contact) and
`TP_1V8`; the actual load, the CM4 `GPIO_VREF` pin, is one jumper away on net
`GPIO_VREF`. The rule follows nets, not fitted shunts, so it cannot see a
window. This is a limit of the rule for a jumper-selected rail, not a missing
value on the divider.

## Manufacturer profile

`W-SYNTH-PROCESS-001` claims `manufacturer "jlc-hdi"` is not a known profile
and that `jlc-standard` floors apply. That is false in this build:

- `synth_drc::ManufacturerProfile::jlc_hdi()` defines the tier and
  `from_name("jlc-hdi")` returns it (`crates/synth-drc/src/profile.rs`).
- `E-SYNTH-PROCESS-003` uses `from_name`, so the board is already judged
  against the HDI floors.
- `ManufacturerProfile::OFFERING_VIA_IN_PAD` lists `jlc-hdi`.
- Only `recognises_name` (`crates/synth-drc/src/profile.rs:623`) omits it, and
  the diagnostic's `expected` text and `docs/diagnostics/W-SYNTH-PROCESS-001.md`
  repeat the older list.

The board is right and the rule is wrong, so the name is not changed: renaming
it to `jlc-advanced` would make `E-SYNTH-PROCESS-003` judge the declared
0.25/0.1 mm vias against a 0.2 mm drill floor and fail.

Suggested change, not applied because ERC rules are out of scope here: add
`Self::jlc_hdi().name` to the array in `recognises_name`, and add `jlc-hdi` to
the diagnostic's expected list and to `docs/diagnostics/W-SYNTH-PROCESS-001.md`.

### GPIO_VREF wiring (reported, not fixed)

This is the finding behind the 1.8 V divider's missing window, and a board
defect the diagnostics did not name.

Raspberry Pi CM4 datasheet RP-008168-DS-4:

- Table 3 note, page 13: "VGPIO_VREF is the GPIO bank voltage, which must be
  tied to either the 3.3V or the 1.8V rail of the CM4."
- Table 6, page 18, pin 78: "GPIO_VREF Must be connected to CM4_3.3V (pins 84
  and 86) for 3.3V GPIO or CM4_1.8V (pins 88 and 90) for 1.8V GPIO. This pin
  cannot be floating or connected to ground."
- Table 6, page 18, pins 84/86 and 88/90: the module outputs are 3.3 V and
  1.8 V ±2.5 %, and "will be powered down during power-off or GLOBAL_EN being
  set low".

The board wires `J_VREF` pin 1 to the carrier `+3V3` (U2) and pin 3 to the
carrier `+1V8` (U3), with pin 2 to `J_CM4A.p78`; `CM4_3V3` and `CM4_1V8` reach
test points only. So the GPIO bank is referenced to rails that stay up while
the module's own 3.3 V and 1.8 V outputs are down, and the datasheet requires
the module's rails instead.

Exact change, not applied because it needs copper:

- Keep `net "GPIO_VREF"` as `J_CM4A.p78` and `J_VREF.p2`.
- Move `J_VREF.p1` from `+3V3` to `CM4_3V3`, and `J_VREF.p3` from `+1V8` to
  `CM4_1V8` (both nets already exist).
- Re-route the two links and the `CM4_3V3`/`CM4_1V8` test-point nets.
- Decide what happens to U3 and its chain (`L3`, `C_OUT7`-`C_OUT9`, `R_FB3*`,
  `C_FF3`, `R_PG3`, `TP_1V8`): with `CM4_1V8` as the source they have no load
  and should leave the BOM. That is a design decision for the reviewer.

For reference, the module's own 1.8 V is 1.755–1.845 V. The U3 divider's
worst case (1.757–1.843 V) sits inside that band, so the 1.8 V option's
accuracy is not the problem; the rail it comes from is.

### Ticket 02 results

```sh
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
#   red first: expected POWER-015 1, found 3 (0 passed, 1 failed, 156.64 s)
#   after the tolerance change: 1 passed, 0 failed, 221.51 s
```

The result is 86 diagnostics: 0 error, 84 warning, 2 info. `POWER-015` fell
from 3 to 1 (the 1.8 V window), and no `POWER-013`/`014` appeared.

Files the source change makes stale:

- `kicad/cm4_carrier_Power.kicad_sch` (the six divider resistors gain a
  `Tolerance` field), and any other file `synth export-kicad` rewrites on
  regeneration. The committed project includes the `EN_5V` net (417 commit
  52c508f2) but predates this tolerance edit.
- `images/schematic.pdf`, plotted from that schematic.
- `fab/bom.csv` does not carry the `Tolerance` attribute; it is stale only
  because the registry's `C1` datasheet URL changed in this branch.
- The `SHA256SUMS` entries for `cm4_carrier.synth` and the files above.

The PCB input netlist does not change, so `kicad/cm4_carrier.kicad_pcb`,
`fab/cpl.csv` and `fab/gerbers.zip` are not affected by this ticket.

## USB hub TEST pin

`E-SYNTH-CONNECT-008` named `U4.test` on the USB2514B. The datasheet allows
two treatments:

- Microchip USB251xB/xBi data sheet DS00001692E (revision E, dated 07-11-23),
  Table 3-2 "USB251xB/xBi Pin Descriptions", page 14: `TEST` has buffer type
  `IPD` and is described as "Test Pin: treat as a no connect pin or connect to
  ground. No trace or signal should be routed or attached to this pin."

The board had no trace on the pad, so the datasheet's first option is the
change: `no_connect U4.test` in `cm4_carrier.synth`. That is a schematic
annotation; the PCB pad stays unconnected and no copper moves.

## IC decoupling findings

`E-SYNTH-KG-001` is reported twice, and both targets are connectors, not ICs:
the ticket's "two ICs" do not exist on this board.

| Target   | Offending net | Datasheet and actual capacitors                                                                                                                                                                     | Verdict        |
| -------- | ------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------- |
| `J_CM4A` | `CM4_3V3`     | CM4 datasheet RP-008168-DS-4, Table 6, page 18: pins 84/86 are `CM4_3.3V (Output)`, 3.3 V ±2.5 %, 600 mA total. The output is a source; the board loads it with `TP_CM4_3V3` only. Its `+5V` pins are decoupled by `C_OUT1`-`C_OUT3`. | tool limitation |
| `J_BT1`  | `RTC_BAT`     | Keystone 1058 holder; the battery side of the diode-OR carries no switching current. `C_RTC` (100 nF) decouples `RTC_VDD` after `D_RTC2`.                                                            | tool limitation |

The rule identifies a part by its pin types (`check_ic_decoupling`,
`crates/synth-knowledge/src/lib.rs:446`), so every component whose power pin
sits on a net without a capacitor is treated as an IC. A connector's power
output and a coin-cell terminal are not. The USB2514B itself is properly
decoupled (`C_HUB1`-`C_HUB4`, `C_CRFILT`, `C_PLLFILT`) and is not flagged.

Exact changes if the warnings had to go (both add parts and copper, so they
are not applied):

- `CM4_3V3`: a 100 nF 0603 from `CM4_3V3` to `GND` beside `J_CM4A` pins 84/86,
  if that output is ever loaded.
- `RTC_BAT`: none is electrically justified. A capacitor across the coin cell
  would leak into the cell when the board is off; do not fit one.

Suggested rule change, not applied: skip connector-like kinds in
`check_ic_decoupling`, or flag only a part that has an input pin drawing
current from the net.

### Registry note: CM4 output pin types

`hirose_df40c_100ds_0v4_51` types p84 as `power_output` and p86/p88/p90 as
`passive`, while the CM4 datasheet (Table 6, page 18) makes all four module
outputs. Correcting p86 would put two `power_output` pins on `CM4_3V3` and
make `E-SYNTH-POWER-002` (error) fire, because that rule does not group pins
of one component. The registry is left as-is; the tool fix is to let
`E-SYNTH-POWER-002` ignore repeated pins of the same component before the pin
types are corrected.

### Ticket 03 results

```sh
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
#   red first: found CONNECT-008 1, expected none (0 passed, 1 failed, 127.65 s)
#   after no_connect: 1 passed, 0 failed, 159.11 s
```

The result is 85 diagnostics: 0 error, 83 warning, 2 info. `KG-001` stays at 2
by design (tool limitation).

Files the source change makes stale: `kicad/cm4_carrier_Interfaces.kicad_sch`
(the `no_connect` marker on `U4.test`), `images/schematic.pdf`, and the
`SHA256SUMS` entry for `cm4_carrier.synth`. The BOM, PCB, CPL and Gerbers are
unchanged: no part and no net changes.

## Residual-energy anomalies

`E-SYNTH-POWER-004` fires on two power nets. The rule
(`crates/synth-validate/src/lib.rs:3494`) counts, per power net, every
component that is not a capacitor, connector, jack, test point, mounting hole
or fiducial as a load, and computes `residual_score = loads / (capacitors + 1)`.
It fires at `residual_score >= 3.0`, while its message says "> 3.0σ".

| Net       | Loads | Capacitors                    | Score | What the counted "loads" are                                                                                                |
| --------- | ----- | ----------------------------- | ----- | --------------------------------------------------------------------------------------------------------------------------- |
| `SD_VDD`  | 9     | 2 (`C_SD1` 10 µF, `C_SD2` 100 nF) | 3.00  | `U11` (the switch that **sources** the net), five 10 k pull-ups (`R_SD_CMD`, `R_SD_DAT0`-`3`), three ESD arrays (`D_SD1`-`3`) |
| `RTC_VDD` | 6     | 1 (`C_RTC` 100 nF)            | 3.00  | `U12` (its `vdd` and `clkoe` count once), two OR diodes (`D_RTC1`, `D_RTC2`), three 10 k pull-ups (`R_RTC_SDA`/`SCL`/`INT`)   |

Both sit exactly on the boundary: `3.00 >= 3.0` is true, so they fire, but no
switching load sits on either rail. The pull-ups are DC, the ESD arrays and
the OR diodes are clamps, and `U11` is the source, not a sink.

Verdict: tool limitation. Suggested change, not applied: count a component as
a load only when one of its pins on the net is a `power_input` **and** the
component is not the net's source; exclude series/pull-up resistors and clamp
diodes; or compare with `>` so the code matches its message. Either change
clears both.

## Open-drain LED outputs

`E-SYNTH-CONNECT-009` fires on three nets. Each is a CM4 pin to an LED
cathode; the LED anode goes through a 470 Ω resistor to `+3V3`:

| Net           | CM4 pin                              | Resistor             | LED      |
| ------------- | ------------------------------------ | -------------------- | -------- |
| `PI_LED_ACT`  | `J_CM4A.p21` (`Pi_nLED_Activity`)    | `R_ACT` 470 Ω        | `D_ACT`  |
| `ETH_LED_ACT` | `J_CM4A.p15` (`Ethernet_nLED3`)      | `R_ETH` 470 Ω        | `D_ETH`  |
| `ETH_LED_SPD` | `J_CM4A.p17` (`Ethernet_nLED2`)      | `R_ETH2` 470 Ω       | `D_ETH2` |

CM4 datasheet RP-008168-DS-4, Table 6, page 16:

- Pin 15 is "Active-low Ethernet activity indicator ... typically a green LED
  is connected to this pin. IOL = 8mA @ VOL < 0.4V".
- Pin 17 is "Active-low Ethernet speed indicator ... typically a yellow LED is
  connected to this pin. ... IOL = 8mA @ VOL < 0.4V".
- Pin 21 is "Active-low Pi activity LED. 20mA Max, 5V tolerant
  (VOL < 0.4V)".

The pin sinks the LED current, so the LED and its series resistor are the
load. A pull-up would be wrong: it would hold the LED off, or add current to
the sink. Even with the LED forward drop at 0 V and VOL at 0 V the current is
3.3 V / 470 Ω = 7.0 mA, below the 8 mA of pins 15/17 and the 20 mA of pin 21.

Verdict: benign for all three. Optional rule change: skip a net whose
open-drain pin reaches a rail through an LED and a series resistor, or limit
the rule to bus pins (I²C/SMBus), where the pull-up is a protocol requirement.

### Ticket 04 results

No source change was justified, so the pinned set is unchanged:
`POWER-004` stays at 2 (tool limitation) and `CONNECT-009` at 3 (benign).

```sh
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
#   1 passed, 0 failed, 139.73 s
```

No generated file changes: the board source, BOM, schematic and PCB are
untouched by this ticket.

### Anomaly score

`W-SYNTH-ANOMALY-001` reports a whole-board graph score of -2.431 against a
0.0 baseline boundary. It names no component or net, and this board is a
184-part carrier outside the corpus the score was fitted on. There is nothing
to act on. Tool limitation; the suggested change is to name the features that
moved the score so a reviewer can check them, or to leave the score out of the
ERC stage.

### Schematic drawing warnings

`E-SYNTH-SCHEM-001` (three), `-003` (seven), `-004` (six) and `-005` (one) are
aesthetic rules over the schematic auto-layout
(`crates/synth-kicad/src/schem_erc.rs`). The board has no
`cm4_carrier.schematic.layout.toml`, so every sheet position comes from the
auto-layout and these codes describe that drawing: three rail flags pointing
the wrong way, seven capacitors further than 25 mm on the sheet, six wires
longer than 100 mm and one four-way junction.

None of them measures the PCB: the routed board keeps the decoupling
capacitors within 13 mm of their pin (README, Routing history). `-003` is the
clearest case of the wrong measurement: a 25 mm PCB rule applied to schematic
sheet coordinates, and `C_CAM`/`C_DSI` attributed to `U11` because it is the
nearest `+3V3` source, not to the connector they serve. Fixing these means
tuning the layout engine or committing a schematic layout sidecar, not editing
the board source, so they are recorded as tool limitations. The suggested
change is to measure decoupling distance on the PCB (placement sidecar) and
draw long nets as labels in the layout engine.

## Final result

After this PR, `synth validate --format json` on the board reports **85
diagnostics: 0 error, 83 warning, 2 info**, and the pinned test holds that
exact set.

| Verdict         | Baseline | Remaining |
| --------------- | -------- | --------- |
| fixed           | 3        | 0         |
| benign          | 27       | 27        |
| tool limitation | 43       | 43        |
| human sign-off  | 15       | 15        |
| **total**       | **88**   | **85**    |

### Real defects fixed

1. The six feedback-divider resistors carried no tolerance, so the worst-case
   divider analysis had no evidence (`E-SYNTH-POWER-015` on the 5 V and 3.3 V
   stages). The 1 % class is now declared, from the Yageo RC_L series
   specification.
2. The USB2514B `TEST` pin was not declared at all. It is now `no_connect`,
   the datasheet's first allowed treatment, with the citation in the source
   (`E-SYNTH-CONNECT-008`).

### Reported, not fixed (needs copper or a part)

1. `GPIO_VREF` is fed from the carrier `+3V3`/`+1V8` instead of `CM4_3V3`/
   `CM4_1V8`, which the CM4 datasheet forbids. See
   [GPIO_VREF wiring](#gpiovref-wiring-reported-not-fixed). This is the only
   real electrical defect found in the triage; the fix is a `J_VREF` rewire
   and a decision on `U3`.
2. `CM4_3V3` has no local capacitor. Only needed if that module output is
   ever loaded; the exact change is in
   [IC decoupling findings](#ic-decoupling-findings).
3. The CM4 connector's pin types for pins 86, 88 and 90 are `passive` while
   the datasheet makes them outputs; correcting them naively makes
   `E-SYNTH-POWER-002` fire. Registry note in
   [IC decoupling findings](#ic-decoupling-findings).

The tool limitations (43 diagnostics) are listed in the table above with a
suggested rule change each; none is edited in this PR, per the spec. No source
waiver is added either: every accepted finding stays visible here and in the
pinned test, and a waiver mechanism is issue #546 (out of scope).

### Datasheet gaps

None. Every value cited here was read from the manufacturer PDF: Microchip
DS00001692E (USB2514B), Raspberry Pi RP-008168-DS-4 (CM4) and Yageo RC_L
V.14 (0603 resistor series). Document number, revision and page are recorded
beside each value.

### Generated files now stale

Not regenerated, by the spec (the route is not reproducible on this
checkout):

- `kicad/cm4_carrier_Power.kicad_sch` (six resistors gain a `Tolerance`
  field) and `kicad/cm4_carrier_Interfaces.kicad_sch` (the `U4.test`
  no-connect marker), plus any other file `synth export-kicad` rewrites. The
  committed project includes the `EN_5V` net from 417 (commit 52c508f2).
- `images/schematic.pdf`, plotted from that schematic.
- `fab/bom.csv`: its `C1` row still carries the old `wmsc.lcsc.com` datasheet
  URL. The `Tolerance` attribute does not appear in this sourcing BOM.
- The `SHA256SUMS` entries for those files. This PR refreshes only the entries
  for `README.md`, `cm4_carrier.synth` and the new `cm4_carrier.sim.toml`.

Not stale: `kicad/cm4_carrier.kicad_pcb`, `fab/cpl.csv` and
`fab/gerbers.zip` see no net, part or footprint change.

### SHA256SUMS

```sh
cd qualification/class-d/cm4-carrier && sha256sum -c SHA256SUMS
# 29 files OK
# audit.jsonl: FAILED open or read
# sha256sum: WARNING: 1 listed file could not be read
```

`audit.jsonl` is listed but was never committed. That is a pre-existing defect
from PR 417, reported here and not fixed.

### Ticket 05 results

```sh
cargo test -p synth-cli --test cm4_carrier_board -- --ignored the_synth_erc_triage_is_pinned
#   1 passed, 0 failed, 92.96 s
cargo test -p synth-cli --test cm4_carrier_board
#   8 passed, 0 failed, 2 ignored, 53.30 s
cargo fmt --all -- --check
#   clean
cargo clippy -p synth-cli --all-targets -- -D warnings
#   clean, 46.84 s
```
