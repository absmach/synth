# SYN-407 CM4 carrier: load switch evidence

> **Board revision.** The board-level findings in this file were written against 417 commit `52c508f2`. The fixes since then are listed in [syn-407-power-path-datasheets.md](syn-407-power-path-datasheets.md#status-after-the-417-fixes); the registry-field tables are unaffected.

Scope: the six TPS22918 load switches of
`qualification/class-d/cm4-carrier/cm4_carrier.synth` — `U5`–`U8` on the
four USB ports, `U10` on the HDMI 5 V and `U11` on the microSD rail — plus
`U3` on `qualification/class-a/protected-power-entry/protected_power_entry.synth`,
which reads the same part. Every registry field is compared with SLVSD76C
read from the PDF; each of the six uses is checked against its rail and its
load. The board's notes claim that the switch limits current on two of
those rails; that claim is checked against the whole document, not only the
feature list, and the arithmetic is in the board-level section.

## Documents

| Part | Document | Revision | Pages read |
| ---- | -------- | -------- | ---------- |
| `tps22918_sot23_6` | TI, "TPS22918 5.5-V, 2-A, 52-mΩ On-Resistance Load Switch", SLVSD76C, 30 pp | February 2016, revised July 2017 (page header on every body page) | 1 (Features, Description, Device Information), 3 (Pin Functions), 4 (6.1 Absolute Maximum Ratings, 6.2 ESD, 6.3 Recommended Operating Conditions, 6.4 Thermal Information), 5 (6.5 Electrical Characteristics), 6 (6.6 Switching Characteristics), 13–15 (8.3 Feature Description), 15 (Table 4), 17 (9.2.2.1 Input Capacitor), 20 (10 Power Supply Recommendations), 21 (11.3 Thermal Considerations), 22 (12.5 Electrostatic Discharge Caution), 23 (Package Option Addendum), 27 (DBV0006A package outline) |

The `datasheet_url` in the registry was downloaded again and serves the
audited bytes unchanged (SHA-256
`1b28eb58003d28b18bf919a15734056f296a499bebee2bd493a1e4358c4dfb1c`,
checked 2026-12-01). Page numbers 1–22 are the printed footers; the package
addendum and the DBV0006A drawing carry no printed page number and are
cited by PDF page.

The body of the audited copy is SLVSD76C (July 2017), but the copy is a
later reprint: the Package Option Addendum is dated 15-Jul-2026 and the
DBV0006A drawing is `4214840/G 08/2024`. The revision is C. The registry
description cited the document number only; it now names the revision.

## Registry audit

Verdicts: **corrected** (registry disagreed with the datasheet and changed),
**checked** (agrees, unchanged), **not published** (the datasheet has no such
value), **design choice** (not a datasheet number). Values are the PDF's.

### Load switch (`registry/parts/regulators/tps22918_sot23_6.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description`, device claims | "1 V to 5.5 V, 2 A load switch with controlled slew rate and quick output discharge, SOT-23-6 (DBV)" | Input voltage range 1 V to 5.5 V; 2-A maximum continuous switch current; configurable rise time with CT; adjustable QOD; SOT-23-6 (DBV), body 2.90 × 1.60 mm | 1, Features, Description and Device Information; 4, 6.3 | checked |
| `description`, datasheet revision | "Pinout per datasheet SLVSD76:" → "Pinout per datasheet SLVSD76C (July 2017):" | every body page header reads `SLVSD76C – FEBRUARY 2016 – REVISED JULY 2017` | 1…22 | corrected — the revision read is C |
| `description`, symbol stand-in | "KiCad has no TPS22918 symbol; TPS22917DBV has the identical six-pin map" | not a datasheet claim; the installed `Power_Management:TPS22917DBV` symbol has VIN 1, GND 2, ON 3, CT 4, QOD 5, VOUT 6 | — | checked against the KiCad library; design choice |
| `mpn` | `TPS22918DBVR` | `TPS22918DBVR`, Active, Production, SOT-23 (DBV) 6, 3000 large T&R | 23, Package Option Addendum | checked |
| `kicad_footprint` | `Package_TO_SOT_SMD:SOT-23-6` | DBV0006A, SOT-23, six leads on 0.95 mm pitch, 1.45 mm maximum height, JEDEC MO-178 | 27, Package Outline | checked |
| `footprint_dimensions.width_mm`, `height_mm` | 4.1, 3.4 | body 2.90 × 1.60 mm; no 4.1 × 3.4 dimension is published | 1, Device Information; 27 | design choice — the SOT-23-6 courtyard extent this registry records for every SOT-23-6 part (`tvs_array_5v` carries the comment); not a body dimension, not changed |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.min_voltage_v` | 1.0 | VIN 1 V to 5.5 V; 6.3 lists VIN 0 V minimum, the switch held off; section 10: "designed to operate from a VIN range of 1 V to 5.5 V" | 1, Features; 4, 6.3; 20, 10 | checked — 1.0 V is the functional minimum, not the table's 0 V |
| `operating_conditions.max_voltage_v` | 5.5 | VIN maximum 5.5 V recommended (6 V absolute maximum) | 4, 6.1 and 6.3 | checked |
| `operating_conditions.max_current_ma` | 2000 | "2-A Maximum Continuous Switch Current"; IMAX 2 A at ambient temperature = 70 °C | 1, Features; 4, 6.1 | checked — the 2 A is a 70 °C figure; see finding 2 for the derating |
| pins `vin`/`gnd`/`on`/`ct`/`qod`/`vout` | 1/2/3/4/5/6 | VIN 1, GND 2, ON 3, CT 4, QOD 5, VOUT 6 | 3, Pin Functions | checked |
| pin `ct` electrical type | passive → output | I/O column: CT is `O`; 8.3.3: "A capacitor to GND on the CT pin sets the slew rate of VOUT" | 3, Pin Functions; 14, 8.3.3 | corrected — the pin drives its capacitor; the named KiCad symbol types it output too |
| pin `qod` electrical type | passive | I/O column: QOD is `O`; the documented connections are to VOUT through REXT or directly, or left floating | 3, Pin Functions; 15, Table 4 | design choice — an `output` or open-drain type makes QOD-to-VOUT an ERC pin conflict against VOUT's `power_output`, so `passive` is the only type that lets the datasheet's recommended wiring pass |
| pin `on` electrical type, `vin`/`gnd`/`vout` types | input; power_input; power_output | I/O column `I`, `—`, `O` | 3, Pin Functions | design choice — ERC roles; ON is an input as published |
| `on`'s `required` flag | `true` | "Active high switch control input. Do not leave floating"; "This pin cannot be left floating and must be driven either high or low for proper functionality" | 3, Pin Functions; 13, 8.3.1 | checked |
| `ct`, `qod` `required` flags | `false` | CT "Can be left floating"; QOD may be left floating to disable the discharge | 3, Pin Functions | checked |
| `required_decoupling` | `vin` 1uf ×1 | CIN 1 µF minimum; "A 1 µF ceramic capacitor, CIN, placed close to the pins, is usually sufficient" | 4, 6.3; 17, 9.2.2.1 | checked |
| `lifecycle` | `active` | footer: `PRODUCTION DATA` | 1 | checked |
| `provenance.datasheet_url` | `https://www.ti.com/lit/ds/symlink/tps22918.pdf` | the document itself; serves the audited bytes | — | checked |
| `provenance.reviewed_by`, `reviewed_at` | `JeffMboya`, 2026-10-28 | — | — | untouched — the stamp predates both corrections |

Not compared: `id`, `kind`, `version`, `signed_by`, `substitutes`, `lcsc_pn`
(a distributor reference; not checked), `kicad_symbol` (a library choice, see
gaps), `provenance.source`, `provenance.generator`.

There is no schema field for RON, VIH/VIL, a current limit, thermal
shutdown, the CT capacitor or the QOD configuration. Those values are read
here and used in the board-level arithmetic; the new test pins only what the
registry carries.

## Board-level findings

### 1. The six uses, their rails and their loads — every load holds

Switch rating at the rail (finding 2): 2 A continuous at TA = 70 °C,
1.75 A at 85 °C and 1.18 A at 105 °C after the RON and TJ derating. Input
range 1 V to 5.5 V (page 1; 6.3, page 4).

| RefDes | Use | VIN net (V) | VOUT net | ON pin | Load used here (source) | Rating at this rail | Verdict |
| ------ | --- | ----------- | -------- | ------ | ----------------------- | ------------------- | ------- |
| `U5` | USB1 | `+5V` (5.0) | `USB_VBUS1` | `USB_ON1`, from `U4.prtpwr1` | 0.5 A — board note, `cm4_carrier.synth` line 234 ("500 mA port limit"); the 500 mA is the USB 2.0 unit-load ceiling, an external standard, not this datasheet | 2 A at 70 °C; 1.18 A at 105 °C | holds — 25 % of 2 A, 43 % of the hot limit |
| `U6` | USB2 | `+5V` (5.0) | `USB_VBUS2` | `USB_ON2`, from `U4.prtpwr2` | 0.5 A, as `U5` | as `U5` | holds |
| `U7` | USB3 | `+5V` (5.0) | `USB_VBUS3` | `USB_ON3`, from `U4.prtpwr3` | 0.5 A, as `U5` | as `U5` | holds |
| `U8` | USB4 | `+5V` (5.0) | `USB_VBUS4` | `USB_ON4`, from `U4.prtpwr4` | 0.5 A, as `U5` | as `U5` | holds |
| `U10` | HDMI 5 V | `+5V` (5.0) | `HDMI_5V` | `+3V3`, permanently (line 409) | not stated in the tree; the HDMI sink's +5 V draw is tens of mA — external standard, not read from a PDF in this pass; 50 mA used | 2 A at 70 °C | holds — 2.5 % of 2 A |
| `U11` | microSD VDD | `+3V3` (3.3) | `SD_VDD` | `SD_PWR_ON`, CM4 pin 75 with a 100 kΩ pull-up to `+3V3` (`R_SD_PWR`) | not stated in the tree; a microSD card draws up to about 200 mA — external standard, not read from a PDF in this pass | 2 A at 70 °C; 1.18 A at 105 °C | holds — 10 % of 2 A |

At 0.5 A the drop is 0.5 × 0.059 = **29.5 mV** at 25 °C and
0.5 × 0.079 = **39.5 mV** at 105 °C (RON maxima, page 5, VIN = 5 V), and
the dissipation 0.25 × 0.079 = **19.8 mW**, a 3.6 °C rise on RθJA
183.2 °C/W (page 4). Every use is far inside the part.

The four USB ports are not independent loads on the 5 V rail: 4 × 0.5 A =
2 A, on top of the CM4's 1.4 A typical. That budget is the power-conversion
evidence's problem (its finding 2), not this switch's.

### 2. No current limit, over-current protection or thermal shutdown is published

The whole file was extracted and searched for "current limit", "over-current",
"OCP", "thermal shutdown", "fault", "protect" and "limit"; every body page
was read. There is no current-limit specification, no over-current
protection, no OCP threshold, no thermal shutdown, no fault output and no
reverse-current protection anywhere in it. What the document does publish:

- Features, page 1: the bullets are temperature range, input range, RON,
  2-A maximum continuous switch current, quiescent current, control
  threshold, adjustable QOD, configurable rise time, package and ESD. None
  is a protection.
- 6.1 Absolute Maximum Ratings, page 4: VIN, VOUT and VON −0.3 V to 6 V;
  IMAX 2 A at TA = 70 °C; IPLS 2.5 A for pulses under 300 µs at 2 % duty;
  TJ 125 °C maximum; Tstg −65 °C to 150 °C. Ratings are limits, not
  behaviour: nothing acts on them.
- 6.5 Electrical Characteristics, page 5: IQ, ISD, ION, RON, VHYS and RPD
  only.
- 8.3 Feature Description, pages 13–15: on/off control, QOD and CT. The
  switch is an N-channel MOSFET, a charge pump, control logic and a
  discharge FET (8.1, page 12).
- 9.2.2.1 Input Capacitor, page 17: "To limit the voltage drop on the
  input supply caused by transient in-rush currents when the switch turns
  on into a discharged load capacitor or short-circuit, a capacitor needs
  to be placed between VIN and GND." A short circuit is something CIN must
  ride through, not something the device limits.
- 8.3.2.2 Internal QOD Considerations, page 14: "Care must be used to
  ensure that excessive current does not flow through RPD during discharge
  so that the maximum TJ of 125°C is not exceeded." The designer limits the
  current, with REXT; the device does not.
- 11.3 Thermal Considerations, page 21: "The maximum IC junction
  temperature should be restricted to 125°C under normal operating
  conditions. To calculate the maximum allowable dissipation, PD(max) for
  a given output current and ambient temperature, use Equation 14." The
  junction limit is a design instruction.
- 12.5 Electrostatic Discharge Caution, page 22: "These devices have
  limited built-in ESD protection." The only protection the document
  names, and it is ESD.

The only continuous-current ceiling is thermal. Solving
PD = I² × RON(max) = (125 °C − TA) ÷ 183.2 °C/W (RθJA, page 4; RON maxima
at VIN = 5 V, page 5):

| TA | RON max | I at TJ = 125 °C | Note |
| -- | ------- | ---------------- | ---- |
| 25 °C | 59 mΩ | **3.04 A** | 25 °C RON |
| 70 °C | 71 mΩ | **2.06 A** | the datasheet's own IMAX condition: its 2 A agrees with this arithmetic |
| 85 °C | 71 mΩ | **1.75 A** | |
| 105 °C | 79 mΩ | **1.18 A** | top of the operating range |

At 2 A and 85 °C ambient: 4 × 0.071 = 0.284 W, a 52 °C rise, TJ = 137 °C —
above the 125 °C maximum. The 2 A rating is not available above about
70 °C. Past the thermal ceiling there is no shutoff: the die keeps heating.

### 3. The USB ports have no 500 mA limit and no over-current path — does not hold

`cm4_carrier.synth` line 234: "One TPS22918 per port (500 mA port limit),
one PRTR5V0U2X per port." The device has no current limit (finding 2), so
the 500 mA does not exist as a switch behaviour. The hub cannot supply it
either: line 236 says "OCS_N1-4 are tied high (no over-current sensor)",
and the nets confirm it — `R_OCS1`–`R_OCS4` are 10 kΩ from `+3V3` to
`U4.ocs_n1`–`ocs_n4` (lines 203–205, 579–590), the inactive level of an
active-low over-current input. The same note block opens with "individual
port power and over-current" (line 233), and `README.md` line 19 says
"individual port power and over-current sensing". Both are false as wired:
there is no sensor and no limit.

What a port short does instead: the switch passes current until its own
junction exceeds 125 °C, i.e. about 3.0 A at 25 °C and 1.75 A at 85 °C
(finding 2), with no shutoff. Nothing upstream is a port protector either:
the 5 V buck's high-side current limit is 4.8 A minimum (power-conversion
evidence, finding 1), and at 4.5 A the switch dissipates 4.5² × 0.059 =
**1.19 W**, a 219 °C rise on its own RθJA. A 4.5 A port at 5 V is 22.5 W,
about 2.1 A from 12 V at 90 %, which is below the PTC's 23 °C hold of
2.6 A and near its 60 °C value of 2.0 A (input-protection evidence,
finding 1), so the input fuse does not trip first either. A single shorted
USB cable takes the 5 V rail down and destroys the switch; nothing turns
the port off. The board note's "port limit" is the opposite of what the
hardware does.

### 4. "U10 current-limits the HDMI +5V" — does not hold

`cm4_carrier.synth` line 273: "U10 current-limits the HDMI +5V; 1 uF +
100 nF." The switch has no current limit (finding 2). The load is far below
the 2 A rating, so the *use* holds and only the claim is wrong. The note
also does not say that `U10.on` is tied to `+3V3` (line 409): the HDMI 5 V
is permanently on whenever the 3.3 V rail is up, with no control and no
discharge. `+5V` rises before `+3V3` through the `PG_5V` → `U2` →
`PG_3V3` chain, so ON is asserted after VIN and the CT slew control still
applies (section 10, page 20: ON before VIN loses it).

### 5. The ON pin is driven on all six uses, and the thresholds hold

Datasheet: ON is active high; VIH 1 V minimum to 5.5 V, VIL 0 V to 0.5 V
maximum over VIN = 1 V to 5.5 V; VHYS 107 mV typical; VON absolute maximum
6 V (pages 4–5). All six ON pins are driven:

- `U5`–`U8` from `U4.prtpwr1`–`prtpwr4`, 3.3 V CMOS push-pull — 3.3 V is
  **2.3 V above** the 1 V VIH minimum and 2.2 V below the 5.5 V maximum.
- `U10` tied to `+3V3` — driven high permanently; not floating, which is
  what the rule forbids. It costs the ability to turn the port off.
- `U11` from the CM4's `SD_PWR_ON` (pin 75) with a 100 kΩ pull-up to
  `+3V3` — 3.3 V logic, 2.3 V of VIH margin. The pull-up also means
  `SD_VDD` is on by default while the CM4 pin is high-impedance.

The registry's `required = true` on ON matches "Do not leave floating"
(page 3; 8.3.1, page 13). On the Class A board `U3.on` is driven from
`LOAD_EN` through 1 kΩ, pulled down by 100 kΩ and clamped by a 5.1 V zener
(`D10`), inside the 6 V VON maximum.

### 6. CT, QOD and the input capacitor

- **CT.** All six switches have 1 nF from CT to GND (`C_CT1`–`C_CT4`,
  `C_HDMI_CT`, `C_SD_CT`). Equation 3, page 14 gives a slew rate of
  0.55 × 1000 + 30 = 580 µs/V, about 2.9 ms at 5 V; the measured Table 2
  (page 14) gives 2540 µs at VIN = 5 V with CT = 1000 pF. A documented use
  of the pin.
- **CT capacitor voltage rating.** Table 3, page 15 recommends a 20 V CT
  capacitor for VIN = 4 V to 5.5 V and 16 V for 1.2 V to 4 V. The board's
  CT capacitors are `c_generic_0603` with no voltage rating recorded
  anywhere; that is a gap, not a datasheet contradiction.
- **QOD.** No `qod` pin appears in any net of either board (the six CM4
  switches and `U3` all leave it open). Table 4, page 15: ON low with QOD
  open leaves VOUT open. The outputs therefore decay through their loads
  only; QOD is a feature this board does not use. Not a violation, and the
  description's "quick output discharge" is a property of the part, not a
  claim about this board.
- **Input capacitor.** The registry asks for 1 µF on `vin`, which is the
  datasheet minimum (6.3, page 4) and the usual value (9.2.2.1, page 17).
  The board has no 1 µF at any of the six VIN pins: `U5`–`U8` and `U10`
  sit on `+5V`, whose 2 × 22 µF are at the buck output (`C_OUT1`,
  `C_OUT2`), and `U11` sits on `+3V3` with 100 nF (`C_SD_IN`) and the
  2 × 22 µF at `L2`. The ERC rule collects capacitors from the pin's net,
  not from its neighbourhood (`E-SYNTH-POWER-001` counts them,
  `E-SYNTH-POWER-006` weighs them), so a capacitor anywhere on `+5V`
  satisfies it; the datasheet's condition,
  "placed close to the pins", is not met at the switch. The 10:1 CIN:CL
  recommendation (9.2.2.2, page 17) holds on the net, not at the pin.

## 417 defects (not fixed here)

1. **The USB ports have no over-current protection, and two documents say
   they do.** `cm4_carrier.synth` line 234 claims a "500 mA port limit" on
   a TPS22918, which publishes no current limit (SLVSD76C pages 1, 4, 5,
   13–15, 21); line 236 ties `OCS_N1`–`OCS_N4` high through 10 kΩ, so the
   hub cannot report over-current either; line 233 and `README.md` line 19
   claim "over-current" / "over-current sensing" anyway. A shorted port
   draws up to the switch's thermal limit — about 3.0 A at 25 °C, 1.75 A
   at 85 °C — with no shutoff, from a 5 V rail rated 4 A. The fix is a
   current-limited switch with a flag into `OCS_N`, or a sense resistor
   and comparator; the notes must stop claiming a limit either way.

2. **`U10` does not current-limit the HDMI 5 V.** `cm4_carrier.synth`
   line 273 says it does; the device has no current limit. The board's
   HDMI load holds, so this is a documentation defect unless a limiting
   part is wanted.

## Gaps and notes

- **No local 1 µF at the six switch VIN pins, but the rails are not short
  of capacitance.** `cm4_carrier.synth` gives `U5`–`U8`, `U10` and `U11` no
  capacitor of their own on the input side; SLVSD76C 9.2.2.1 (page 17) asks
  for "a 1 µF ceramic capacitor, CIN, placed close to the pins". Each input
  net already carries the buck's output bank (44 µF plus 100 nF on `+5V`,
  the same on `+3V3`), so the 6.3 minimum is met at the net level and only
  the locality is unproven — this board's layout distances are not in the
  source. Recorded as a layout note for 417, not as a violated claim.

- **No registry field for the datasheet's remaining numbers.** RON
  (59/71/79 mΩ maximum at 5 V, page 5), VIH/VIL (1 V / 0.5 V, page 4),
  the CT formula and the 1 µF CIN live only in this file and in the test
  comments; a later registry edit cannot be caught by the pinned test
  because the registry does not carry them.
- **HDMI and SD loads are external assumptions.** Neither rail has a
  current figure anywhere in the tree, and neither the HDMI nor the SD
  specification was read for this pass. Only the USB figure comes from the
  board itself (which states it as a limit, see defect 1).
- **`lcsc_pn = C131941` is unchecked.** A distributor reference, not a
  datasheet value; no distributor page was read.
- **`kicad_symbol = Power_Management:TPS22917DBV`** is a stand-in for a
  symbol KiCad does not ship. Its six pins were checked against the
  DBV pin table; its CT/QOD electrical types are the library's, not the
  registry's. `registry qualify` resolves it.
- **QOD cannot be typed as a driver without an ERC conflict.** The
  datasheet's recommended QOD-to-VOUT wiring would be a pin conflict if QOD
  were typed `output` or open-drain against VOUT's `power_output`; `passive`
  is deliberate, and the test says so.
- **The CT capacitors are `c_generic_0603`**, a placeholder with no
  datasheet and no voltage rating; the 20 V CT recommendation for a 5 V
  input (Table 3, page 15) cannot be checked against it.
- **`reviewed_by` was not touched.** The part carries `JeffMboya`,
  2026-10-28, which predates both corrections, so the stamp does not cover
  them. `registry qualify` still reports the part qualified because the
  reviewer field is set — test `every_hub_part_has_a_reviewer_a_date_a_datasheet_and_qualifies_without_findings`
  in `crates/synth-registry/tests/class_a_hub_parts.rs` depends on that and
  was left intact.

## Blast radius

`grep -rn '"tps22918_sot23_6"' --include='*.synth' --include='*.rs'
--include='*.toml'` outside `registry/parts`:

| Reader | Scoped check | Result |
| ------ | ------------ | ------ |
| `qualification/class-d/cm4-carrier/cm4_carrier.synth` (`U5`–`U8`, `U10`, `U11`) | `cargo test -p synth-cli --test cm4_carrier_board` | 7 passed, 0 failed, 1 ignored (pre-existing slow export) |
| `crates/synth-registry/tests/class_a_hub_parts.rs` (pins the pin numbers, 5.5 V maximum, the `vin` decoupling and the reviewer/qualify gate) | `cargo test -p synth-registry` | 172 passed, 0 failed (11 test targets) |
| `qualification/class-a/protected-power-entry/protected_power_entry.synth` (`U3`) | `cargo test -p synth-place` (test `only_a_single_pad_part_on_its_origin_goes_on_the_bottom` loads the whole board against the real registry) | 368 passed, 0 failed, 13 ignored |
| `qualification/class-a/protected-power-entry/reproduce/user-registry/tps22918_sot23_6.synth.toml` | none — a frozen copy from a reproduction run; no board or test loads it, and it was not edited | not run |

The Class A board does not lower clean against the shipped registry: it
reports pre-existing `E-SYNTH-COMP-001`/`-002`/`-005` diagnostics for parts
that only exist in its reproduction `user-registry/`. `U3` itself resolves
against the shipped part — `synth dump-ir` emits `tps22918_sot23_6` and
`U3` — and the placer test that loads the board passes.

The part also appears in `qualification/matrix.toml` only through the
Class A board path. No other `.synth`, `.rs` or `.toml` names it.

## Commands

Run from the repository root with `XDG_DATA_HOME=/tmp/xdg-empty`, one cargo
command at a time and `cargo clean` after each.

```sh
cargo test -p synth-registry --test class_d_power_path_parts
                                        # red: 6 passed, 1 failed (CT pin type)
                                        # green: 7 passed, 0 failed
cargo test -p synth-registry            # 172 passed, 0 failed (11 test targets)
cargo test -p synth-cli --test cm4_carrier_board
                                        # 7 passed, 0 failed, 1 ignored
cargo test -p synth-place               # 368 passed, 0 failed, 13 ignored
cargo fmt --all -- --check              # clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings
                                        # clean
cargo run -p synth-cli -- registry qualify --part tps22918_sot23_6
                                        # 1 part(s): 1 qualified, 0 blocked, 0 unproven
```

The new test is
`crates/synth-registry/tests/class_d_power_path_parts.rs`; it loads the
registry through `synth_registry::load_dir` and every assertion names its
document, table and page. The TPS22918 test is the seventh.

## What this does not prove

- No measurement and no simulation. Every number is read from the PDF or
  computed from it; no board was powered and no short was applied.
- The thermal current ceilings use the datasheet's RθJA 183.2 °C/W on its
  JEDEC test board, steady state, with the maximum RON for the temperature
  band. A real board's copper changes both. They are limits, not measured
  behaviour.
- The USB 500 mA, the HDMI 50 mA and the SD 200 mA are external figures
  (USB 2.0, the HDMI specification, the SD specification), not read from a
  PDF in this pass and not the switch datasheet. Only the USB figure is in
  the tree, as a claim.
- The short-circuit consequence is inferred from the absence of protection
  and from the ratings; nothing was tested. The 5 V buck's 4 A and the
  inductor's 3.59 A are the power-conversion evidence's figures.
- The CT rise time is Equation 3's nominal and Table 2's typical
  measurement; no scope was taken.
- **The full `synth validate` run is not evidence here.** On the
  184-component CM4 board it was still in the bounded placer/router repair
  search after nine minutes and was stopped with no output. The Class A
  board stops at pre-existing `E-SYNTH-COMP-001`/`-002`/`-005` diagnostics
  from its reproduction `user-registry/`, so neither board gives a before
  and after diagnostic count for the CT pin-type change. What is known: the
  ERC pin-conflict table has no `output`-to-`passive` or
  `output`-to-`power_output` entry, CT nets in both boards carry only one
  capacitor, and both boards' scoped tests pass.
