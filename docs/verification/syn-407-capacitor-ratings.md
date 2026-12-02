# SYN-407 CM4 carrier: capacitor rating evidence

> **Board revision.** The board-level findings in this file were written against 417 commit `52c508f2`. The fixes since then are listed in [syn-407-power-path-datasheets.md](syn-407-power-path-datasheets.md#status-after-the-417-fixes); the registry-field tables are unaffected.

Scope: every capacitor of
`qualification/class-d/cm4-carrier/cm4_carrier.synth` that sits on a power
rail — the 12 V input node `VIN_PROT`, the 5 V rail `+5V`, the aux rail
`+5V_AUX` behind the ferrite bead, `+3V3`, `+1V8`, the 3 V `RTC_VDD` and the
switched 5 V and 3.3 V outputs (`USB_VBUS1`–`4`, `HDMI_5V`, `SD_VDD`). Four
part ids are involved: `c_electrolytic_smd_8x10` and the generic ceramics
`c_generic_1206`, `c_generic_0603`, `c_generic_0805`. The electrolytic has a
manufacturer document; the ceramics have none and are placeholders. The
rating, the derating margin and the repository policy that would judge it
are checked per instance. No board file is edited here.

## Documents

| Part | Document | Revision | Pages read |
| ---- | -------- | -------- | ---------- |
| `c_electrolytic_smd_8x10` | Honor Elec (printed brand HONORCAP), "RVT-VT.pdf" — RVT series chip type aluminium electrolytic capacitors, 5 pp | none printed | 1 (Specifications), 2 (Dimensions, Standard Size, ripple multiplier), 3 (Dimensions, Standard Size for 100–2200 µF), 4 (Explanation of Part Number), 5 (Taping reel and packing quantity, reflow profile) |
| `c_generic_1206`, `c_generic_0603`, `c_generic_0805` | none | — | — |

The document prints no revision and no document number; its PDF CreationDate
metadata is 2021-12-06, which is a file property, not a revision. Page
numbers are the printed footers `1`…`5`.

The part's `provenance.datasheet_url` was the LCSC CDN path
`https://wmsc.lcsc.com/wmsc/upload/file/pdf/v2/lcsc/2109290630_Honor-Elec-RVT1H470M0810_C2895739.pdf`.
Today that URL answers HTTP 200 with a 142-byte `text/html` redirect stub,
not a PDF (SHA-256 `4151d66a…`). The document itself is served at
`https://datasheet.lcsc.com/datasheet/pdf/4ec4cfc2b89f173d2532ed891957b1a7.pdf?productCode=C2895739`:
HTTP 200, `application/pdf`, 5 pages, 2 745 493 bytes, SHA-256
`285ae57abc097a56fae89388feef643b79f8d7c2901d6457de4bc00a5f91ce1b`, byte for
byte the audited copy. LCSC is the only host found for the manufacturer's
document; no Honor Elec or HONORCAP download page was found.

## Derating policy

The repository has exactly one capacitor derating rule, and it names its
threshold:

- **`E-SYNTH-CAP-001`, Class-II ceramic used at a high DC bias**
  (`docs/diagnostics/E-SYNTH-CAP-001.md`). A Class-II ceramic (X5R, X7R,
  X7S, Y5V, Z5U) on a rail at more than `ceramic_dc_bias_threshold` of its
  rated voltage is a warning; the default is **0.5** and it is set in
  `<design>.synth.erc.toml` (`crates/synth-validate/src/config.rs`,
  `ErcConfig::ceramic_dc_bias_threshold`). Class-I (C0G/NP0) parts are never
  flagged. The rule reads the `dielectric` and `voltage` properties of the
  **instance**, plus the net's declared rail voltage, and declines when any
  of the three is missing (`crates/synth-validate/src/deep_erc.rs`,
  `CeramicDcBiasDeratingRule`). It does not read the registry part's
  `operating_conditions.max_voltage_v`.

There is **no repository policy for aluminium electrolytics**. The 50 %
figures quoted for `C1` below are the same threshold applied as a
comparison, not a rule.

So, plainly: the **50 V** on each row of the table below is a datasheet
number for the electrolytic (part-number code and Standard Size row) and an
**unsourced placeholder** for the three ceramics. The **50 %** is a
repository policy, not a datasheet number, and it is scoped to Class-II
ceramics.

## Registry audit

Verdicts: **corrected** (registry disagreed with the datasheet and changed),
**checked** (agrees, unchanged), **not published** (the datasheet has no such
value), **design choice** (not a datasheet number).

### Bulk electrolytic (`registry/parts/passives/c_electrolytic_smd_8x10.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "Honor Elec RVT1H470M0810, 47 uF 50 V +/-20 % 105 C SMD aluminium electrolytic, 8 mm diameter x 10.2 mm, polarised (pin 1 is +); JLCPCB C2895739" | 47 µF, 50 V, ±20 % at 120 Hz/+20 °C, −55…+105 °C, 2000 h at 105 °C, Φ8 × 10.2 mm, polarised | 1, Specifications; 2, Standard Size; 4, Explanation of Part Number | checked — every value is published; the brand printed on the document is HONORCAP (see gaps) |
| `mpn` | `RVT1H470M0810` | `RVT` + `1H` (50 V) + `470` (47 µF) + `M` (±20 %) + `0810` (8 × 10.2 mm) | 4, Explanation of Part Number | checked |
| `kicad_footprint` | `Capacitor_SMD:CP_Elec_8x10` | Φ8, L 10.2 ± 0.5 mm, Fig. 1 | 2, Dimensions | checked — the KiCad land pattern named for that case |
| `footprint_dimensions.width_mm`, `height_mm` | 10.5, 8.8 | body Φ8; A 9.1, B 8.3, L 10.2 ± 0.5 | 2, Dimensions | design choice — the `CP_Elec_8x10` courtyard is x −5.25…+5.25, y −4.4…+4.4 mm (10.5 × 8.8), a land-pattern extent, not a body dimension |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.max_voltage_v` | 50.0 | 50 V: voltage code `1H`; the 47 µF/50 V row is offered in the 8 × 10.2 mm case | 4, Explanation of Part Number; 2, Standard Size | checked |
| pins `p1`, `p2` | 1, 2, passive | no pin table; the case marks ⊕ and ⊖ on the base | 2, Dimensions | numbers are the KiCad polarity convention; types are a design choice for a two-terminal part |
| `provenance.datasheet_url` | `https://wmsc.lcsc.com/…/2109290630_Honor-Elec-RVT1H470M0810_C2895739.pdf` → `https://datasheet.lcsc.com/datasheet/pdf/4ec4cfc2b89f173d2532ed891957b1a7.pdf?productCode=C2895739` | the document itself | — | corrected — the old URL serves a 142-byte HTML stub, not the PDF |
| `provenance.reviewed_by`, `reviewed_at` | `Steve Munene`, 2026-10-28 | — | — | untouched — the stamp predates the URL correction |

Not compared: `id`, `kind`, `version`, `lifecycle`, `lcsc_pn` (absent; the
description carries the JLCPCB number C2895739), `kicad_symbol`,
`provenance.source`. There is no schema field for capacitance, ripple
current, ESR, dissipation factor or life, so those values live in this file
only.

### Generic ceramics (`registry/parts/passives/c_generic_*.synth.toml`)

| Field | Registry value | Datasheet | Verdict |
| ----- | -------------- | --------- | ------- |
| `description` | "Generic 1206 ceramic capacitor, any value" / "Generic 0603 MLCC, X7R/X5R, any value" / "Generic 0805 MLCC, X7R/X5R, any value" | none | not published — the dielectric claim is a placeholder, not a part |
| `mpn` | absent | none | gap |
| `kicad_footprint`, `footprint_dimensions` | `C_1206_3216Metric` 4.6 × 2.3; `C_0603_1608Metric` 2.96 × 1.46; `C_0805_2012Metric` 3.4 × 1.96 | none — these are KiCad courtyards, not body dimensions | not published |
| `operating_conditions.max_voltage_v` | 50.0 on all three | none | gap — unsourced, left as it is; no derating margin can be claimed from it |
| pins `p1`, `p2` | 1, 2, passive | none | not published |
| `provenance.datasheet_url` | absent on all three | none | gap — `registry qualify` reports `E-SYNTH-QUAL-009` |

No field of these three parts can be corrected: there is no document to
contradict them, and inventing a part, a dielectric or a voltage is exactly
what the audit must not do. The `kicad_symbol` is `Device:C` (unpolarised)
on all three, which is consistent with a ceramic placeholder.

## Board-level findings

### 1. What sits on each rail

Nets are read from `cm4_carrier.synth` (declarations lines 38–47, net bodies
lines 343–826). The board declares rail voltages (`power "+5V" 5v` and so
on), so the "rail" column is the board's own declaration, not an assumption.

| Rail (declared V) | Instances | Part | Value | Rated V | At the rail: margin, share used | At the 24.4 V clamp: margin, share used | Verdict |
| ----------------- | --------- | ---- | ----- | ------- | ------------------ | ------------------- | ------- |
| `VIN_PROT` (12) | `C1` | `c_electrolytic_smd_8x10` | 47 µF | **50 (datasheet)** | 38 V, 24 % of rating | 25.6 V, 48.8 % | holds — datasheet rating |
| `VIN_PROT` (12) | `C2` | `c_generic_1206` | 10 µF | 50 (unsourced) | 38 V, 24 % | 25.6 V, 48.8 % | holds on the declared rating; rating unsourced |
| `VIN_PROT` (12) | `C3` | `c_generic_0603` | 220 nF | 50 (unsourced) | 38 V, 24 % | 25.6 V, 48.8 % | holds on the declared rating; rating unsourced |
| `+5V` (5.0) | `C_OUT1`, `C_OUT2` | `c_generic_1206` | 22 µF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `+5V` (5.0) | `C_OUT3`, `C_HDMI_VCCB` | `c_generic_0603` | 100 nF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `+5V_AUX` (5.0) | `C_AUX`, `C_IN2_1`, `C_IN3_1` | `c_generic_1206` | 10 µF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `+5V_AUX` (5.0) | `C_IN2_2`, `C_IN3_2` | `c_generic_0603` | 220 nF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `+3V3` (3.3) | `C_OUT4`, `C_OUT5` | `c_generic_1206` | 22 µF | 50 (unsourced) | 46.7 V, 6.6 % | — | holds on the declared rating; rating unsourced |
| `+3V3` (3.3) | `C_HUB4` | `c_generic_1206` | 10 µF | 50 (unsourced) | 46.7 V, 6.6 % | — | holds on the declared rating; rating unsourced |
| `+3V3` (3.3) | `C_OUT6`, `C_HUB1`, `C_HUB2`, `C_HUB3`, `C_SD_IN`, `C_CAM`, `C_DSI`, `C_HDMI_VCCA` | `c_generic_0603` | 100 nF | 50 (unsourced) | 46.7 V, 6.6 % | — | holds on the declared rating; rating unsourced |
| `+1V8` (1.8) | `C_OUT7`, `C_OUT8` | `c_generic_1206` | 22 µF | 50 (unsourced) | 48.2 V, 3.6 % | — | holds on the declared rating; rating unsourced |
| `+1V8` (1.8) | `C_OUT9` | `c_generic_0603` | 100 nF | 50 (unsourced) | 48.2 V, 3.6 % | — | holds on the declared rating; rating unsourced |
| `RTC_VDD` (3.0) | `C_RTC` | `c_generic_0603` | 100 nF | 50 (unsourced) | 47 V, 6 % | — | holds on the declared rating; rating unsourced |
| `USB_VBUS1`–`4` (5.0) | `C_USB1`–`C_USB4` | `c_generic_0805` | 1 µF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `USB_VBUS1`–`4` (5.0) | `C_USB1B`–`C_USB4B` | `c_generic_0603` | 100 nF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `HDMI_5V` (5.0) | `C_HDMI1` | `c_generic_0805` | 1 µF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `HDMI_5V` (5.0) | `C_HDMI2` | `c_generic_0603` | 100 nF | 50 (unsourced) | 45 V, 10 % | — | holds on the declared rating; rating unsourced |
| `SD_VDD` (3.3) | `C_SD1` | `c_generic_1206` | 10 µF | 50 (unsourced) | 46.7 V, 6.6 % | — | holds on the declared rating; rating unsourced |
| `SD_VDD` (3.3) | `C_SD2` | `c_generic_0603` | 100 nF | 50 (unsourced) | 46.7 V, 6.6 % | — | holds on the declared rating; rating unsourced |
| `VCC_5V` (**no declared rail**) | `C_VCC` | `c_generic_0603` | 1 µF | 50 (unsourced) | 44.75 V at 5.25 V max, 10.5 % | — | holds on the declared rating; the 5.25 V is the LMR33640's VCC maximum, not a board rail |

Counts: 59 capacitor instances of these four parts, 40 of them on a rail, a
switched rail output or the VCC bias node, 19 off-rail (`C_BOOT`–`3`,
`C_FF`–`3`, `C_CT1`–`4`, `C_HDMI_CT`, `C_SD_CT`, `C_X1`, `C_X2`,
`C_RESET`, `C_GEN`, `C_TCT`, `C_CRFILT`, `C_PLLFILT`). The off-rail group is
not part of the derating question: bootstrap capacitors sit across BOOT–SW
at the switch node, feedforward capacitors across the top feedback resistor
at 1 V, CT and crystal capacitors on signal pins.

`VCC_5V` is the LMR33640's internal LDO output (4.75 / 5 / 5.25 V for
6 V ≤ VIN ≤ 36 V, SNVSB99C 7.5, page 6). It is a bias node with one
capacitor, not a rail: the board declares no voltage for it, so even with
the instance properties present `E-SYNTH-CAP-001` would have nothing to
compare against.

**There is no capacitance on the raw side of the PTC.** `VIN_12V` is
`J1.p1, F1.p1` and `VIN_FUSED` is `F1.p2, Q1.s`; neither net carries a
capacitor. `C1` is the first capacitance and it is downstream of both the
fuse and the P-FET, on `VIN_PROT`. The board's group note calls `C1` the
"47 uF bulk" — it is input bulk for the buck, not bulk for the connector.

### 2. The 50 V rating at 12 V and at the TVS clamp

The clamp: `D1` is an SMAJ15A on `VIN_PROT` (`D1.cathode` on the rail,
`D1.anode` on GND), maximum clamping voltage **24.4 V at IPP = 16.4 A**
(Littelfuse, page 2, Electrical Characteristics; cited in
`docs/verification/syn-407-input-protection.md`, finding 3). Between
VBR max 18.5 V and 24.4 V the clamp sits somewhere in that window; 24.4 V
is the worst case for a capacitor.

- **At 12 V:** 50 − 12 = **38 V of margin**; the rail uses **24 %** of the
  rating, a quarter of the part.
- **At 24.4 V:** 50 − 24.4 = **25.6 V of margin**, and the applied 24.4 V is
  **48.8 %** of the rating. That is 1.2 percentage points and 0.6 V inside
  the 50 % policy line, so a clamp
  event neither violates the electrolytic's rating nor reaches the
  repository threshold the ceramics are judged by.
- In normal operation the node is *below* 12 V: `Q1` sits between the input
  and `VIN_PROT` and drops volts (≈3.34 V at 2.6 A, input-protection
  evidence, finding 2), so the steady-state node is ≈8.66 V at full load.
  12 V is the no-load case.
- The case a 12 V rail on a **16 V** part would be — 16 − 12 = **4 V of
  margin, 75 % of rating**, and **152 % at 24.4 V**, 8.4 V over — does not
  occur: every capacitor on the 12 V node is a 50 V part. That is what a
  16 V choice would cost; the 50 V electrolytic is not that part.
- The 5 V and 3.3 V rows are at 10 % and 6.6 % of rating. No derating
  question arises there on any of the declared ratings.

### 3. The derating check declines on this board

`E-SYNTH-CAP-001` needs three inputs: `dielectric` and `voltage` on the
instance, and a declared rail voltage on the net. The CM4 board sets
**none** of the first two: `grep -c 'dielectric\|voltage "'` over
`cm4_carrier.synth` is **0** for all 59 capacitor instances, which carry
only `value`. So the rule emits no diagnostic for this board. That is an
abstention, not a pass: nothing in the tree says what dielectric any of
these capacitors is, and the 50 V in the registry is the placeholder's
value, not an instance rating.

The registry does not fill the gap either: `OperatingConditions` has no
`dielectric` field, and the capacitor path of the rule reads instance
properties, not `operating_conditions.max_voltage_v`. This is a
**board-level gap**, not a registry value, and it is not fixed here.

### 4. `C1` is a polarised part behind a reverse-protection device that does not block

`C1.p1` is on `VIN_PROT`, `C1.p2` on `GND`, and the part is polarised
(⊕/⊖ marked on the case, page 2). The input-protection evidence finds that
`Q1`, as wired, does not block reverse polarity: its body diode (anode
drain, cathode source) is forward-biased by a reversed supply, so the board
conducts from the reversed input through the load. In that condition
`VIN_PROT` sits at about **−10.7 V** (12 V less the body diode's 1.26 V
maximum at −2.7 A, DMP3098L page 2), and `C1` is reverse-biased by that
10.7 V — 21 % of its 50 V rating in magnitude, but in the direction the
document does not rate at all.

The RVT document publishes **no reverse-voltage rating**. It marks the
polarity and gives forward ratings only; nothing in the five pages covers a
reverse bias. The 50 V checked above does not describe that condition.

The cause is the `Q1` wiring, already written up for 417 in the
input-protection evidence; the fix is the same board change and no separate
one is proposed here. It is recorded because it is a consequence for a
capacitor and the rating table above does not cover it.

### 5. Three feedforward capacitors have one end open

Found while tracing the rails, not a rating issue. `C_FF` (100 pF),
`C_FF2` (56 pF) and `C_FF3` (100 pF) each connect `p1` to the feedback node
(`FB_5V`, `FB_3V3`, `FB_1V8`) and **`p2` appears in no net** — lines 79,
102, 124 declare them, lines 364, 382, 397 are their only nets, and
`grep 'C_FF.p2'` finds nothing. A feedforward capacitor across the top
feedback resistor needs its second terminal on the output rail; as drawn
these three parts do nothing. No connectivity rule reports them either: the
capacitor `p1`/`p2` pins are `passive` and not `required`, and
`E-SYNTH-CONNECT-001` only checks required pins
(`crates/synth-validate/src/lib.rs`). A full `synth validate` on the
184-component CM4 board was not run for this audit; the ERC triage covers it
separately (85 diagnostics, `syn-407-cm4-carrier-erc-triage.md`).

## 417 defects (not fixed here)

**No capacitor is below the named policy at 12 V or at 24.4 V.** Against the
rating on the record (50 V) the worst case is 48.8 % at the clamp, inside
the 50 % line. The ceramics' 50 V is unsourced, so that statement is about
the declared value only, not about a verified part.

Two board defects were found by this audit:

1. **`C_FF`, `C_FF2` and `C_FF3` are unconnected at `p2`**
   (`cm4_carrier.synth` lines 79, 102, 124; nets at 364, 382, 397). The
   feedforward capacitors across the three regulators' top feedback
   resistors have one terminal on the feedback node and the other on
   nothing, so they add no feedforward zero. Fix: connect `C_FF.p2` to
   `+5V`, `C_FF2.p2` to `+3V3`, `C_FF3.p2` to `+1V8`. No registry value is
   involved.

2. **`C1` is reverse-biased by a reversed input** at about −10.7 V, and the
   RVT document publishes no reverse-voltage rating (finding 4). Same root
   cause and same fix as the `Q1` defect in the input-protection evidence;
   listed here so the capacitor consequence is not lost with it.

## Gaps and notes

- **The three generic ceramics are unverifiable.** `c_generic_1206`,
  `c_generic_0603` and `c_generic_0805` have no MPN, no datasheet and no
  manufacturer. Their `max_voltage_v = 50.0` and their "X7R/X5R" description
  are unsourced; both are left as they are rather than replaced by a guess.
  `registry qualify` reports `E-SYNTH-QUAL-009` (no datasheet URL) for each.
  Every derating verdict above that rests on 50 V rests on a placeholder.
- **The board declares no dielectric and no instance voltage**, so
  `E-SYNTH-CAP-001` cannot run on this board (finding 3). The rule is the
  named policy; without its inputs the policy is not applied, by design.
- **No reverse-voltage rating is published** for the electrolytic, and no
  repository policy covers electrolytics at all.
- **The electrolytic's ripple current is not checked.** Standard Size,
  page 2, gives 120 mA at 105 °C, 120 Hz for the 47 µF/50 V 8 × 10.2 mm
  case; the frequency multiplier on the same page is 1.50 at ≥10 kHz, i.e.
  180 mA at the buck's 400 kHz. At 4 A out and 12 V in the buck's input
  capacitors carry about Iout × √(D(1−D)) = 1.85 × √(0.4167 × 0.5833) ≈
  0.91 A RMS in total, split between `C1`, `C2` and `C3`. The split needs
  the electrolytic's ESR, which the document does not publish, so the share
  `C1` carries is not established and no margin is claimed. Gap, not a
  defect.
- **Life is 2000 h at 105 °C** (page 1, endurance: rated voltage with
  maximum ripple for 2000 h, then 16 h recovery). The board's ambient is
  not stated anywhere in the tree, so no life estimate at the board's
  temperature is made.
- **The manufacturer name is not on the document.** The registry says
  "Honor Elec"; the PDF prints the HONORCAP brand and its metadata title is
  `RVT-VT.pdf`. "Honor Elec" is the distributor's manufacturer name and is
  left as it is; a reviewer looking for the maker will find the logo, not
  the words.
- **`lcsc_pn` is absent** on the electrolytic; the JLCPCB number C2895739 is
  carried in the description only. Not compared — a distributor reference,
  not a datasheet value.
- **`reviewed_by` was not touched.** The electrolytic keeps `Steve Munene`,
  2026-10-28 and the generics their seed stamps; every stamp predates this
  pass, so none of them covers the URL correction. `registry qualify` still
  reports the electrolytic qualified because the reviewer field is set.
- **No schema field for capacitance.** A capacitor's value is the board
  instance's `value` and, for the electrolytic, the description. The test
  pins the description text for that reason.
- **There is no capacitor ERC rule that reads a part's
  `max_voltage_v`.** `E-SYNTH-POWER-012` (operating envelope) is scoped to
  connectors, diodes and transistors (`in_scope` in
  `crates/synth-validate/src/deep_erc.rs`), so the 50 V on a capacitor part
  is documentation to a reviewer and to this test, not an input to a gate.

## Blast radius

`grep -rn '"<part-id>"' --include='*.synth' --include='*.rs'
--include='*.toml'` outside `registry/parts`, excluding `target/`:

| Part | Readers | Scoped check | Result |
| ---- | ------- | ------------ | ------ |
| `c_electrolytic_smd_8x10` (changed: URL only) | `qualification/class-d/cm4-carrier/cm4_carrier.synth` (`C1`), `qualification/class-b/buck/buck.synth`, `qualification/class-b/buck/buck_neg_fb_sw.synth`, `crates/synth-place/tests/fixtures/fpv_fc.synth`, this audit's test | `cargo test -p synth-cli --test cm4_carrier_board`; `synth validate` on both class-B buck boards; `cargo test -p synth-place --test default_rules --test judge` (the fixture is loaded by both); `cargo test -p synth-registry` | 7 passed, 0 failed, 1 ignored; buck exit 0, 0 errors, 12 warnings; buck_neg_fb_sw exit 1, 1 error `E-SYNTH-POWER-011` (its documented negative case), 13 warnings; 52 passed, 4 ignored and 9 passed, 1 ignored; 174 passed, 0 failed |
| `c_generic_1206` (no change) | 4 boards: `qualification/class-a/protected-power-entry/protected_power_entry.synth`, `class-b/buck/buck.synth`, `class-b/buck/buck_neg_fb_sw.synth`, `class-d/cm4-carrier/cm4_carrier.synth`; 2 modules: `registry/modules/buck_lmr33640_5v/module.synth`, `registry/modules/ldo_ams1117_3v3/module.synth`; 1 frozen `reproduce/user-registry` copy; 1 place fixture; this test | the checks above | unchanged — no rating changed |
| `c_generic_0603` (no change) | 9 boards: `class-a/{i2c-sensor-node, negative-broken-mcu-board, protected-power-entry}`, `class-b/{buck, buck_neg_fb_sw, rtd-afe, usb-uart}`, `class-c/ice40-sdram-node`, `class-d/cm4-carrier`; `registry/modules/buck_lmr33640_5v/module.synth`; 2 examples (`env_logger`, `sensor_logger`); 2 frozen `reproduce/user-registry` copies; 81 fixtures; 33 crate sources/tests with inline designs; this test | the checks above | unchanged — no rating changed |
| `c_generic_0805` (no change) | 4 boards: `class-a/i2c-sensor-node`, `class-b/rtd-afe`, `class-c/ice40-sdram-node`, `class-d/cm4-carrier`; 3 modules (`buck_lmr33640_5v/fixture.synth`, `ldo_ams1117_3v3`, `usb_c_sink_esd`); 4 examples; 2 frozen `reproduce/user-registry` copies; 26 fixtures; 12 crate sources/tests; this test | the checks above | unchanged — no rating changed |

The three generic ids appear in 129 (`0603`), 52 (`0805`) and 9 (`1206`)
files in total. That is a **list of users, not a behaviour change**: their
bytes are untouched, so no board's diagnostics, placement or export can
move because of this audit. The electrolytic's one changed field is a URL,
which no rule, model or exporter reads; the scoped boards above are run
because they load the part, not because the change can affect them.

The frozen `reproduce/user-registry` copies are reproduction evidence for
Class A runs; no board or test loads them here and they were not edited.

## Commands

Run from the repository root with `XDG_DATA_HOME=/tmp/xdg-empty`, one cargo
command at a time.

```sh
cargo test -p synth-registry --test class_d_power_path_parts
                                        # red:   8 passed, 1 failed (datasheet URL)
                                        # green: 9 passed, 0 failed
cargo test -p synth-registry            # 174 passed, 0 failed (11 test targets)
cargo test -p synth-cli --test cm4_carrier_board
                                        # 7 passed, 0 failed, 1 ignored
cargo test -p synth-place --test default_rules --test judge
                                        # 52 passed, 0 failed, 4 ignored
                                        # 9 passed, 0 failed, 1 ignored
cargo run -p synth-cli -- validate qualification/class-b/buck/buck.synth
                                        # exit 0: 0 errors, 12 warnings
cargo run -p synth-cli -- validate qualification/class-b/buck/buck_neg_fb_sw.synth
                                        # exit 1: 1 × E-SYNTH-POWER-011, 13 warnings
cargo fmt --all -- --check              # clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings
                                        # clean
cargo run -p synth-cli -- registry qualify --part c_electrolytic_smd_8x10
                                        # 1 part(s): 1 qualified, 0 blocked, 0 unproven
cargo run -p synth-cli -- registry qualify --part c_generic_0603
                                        # 1 qualified, with the E-SYNTH-QUAL-009
                                        # finding (no datasheet URL)
```

The two tests added here are
`the_input_bulk_electrolytic_carries_the_series_voltage_and_part_number` and
`the_generic_ceramics_keep_their_unsourced_placeholder_rating` in
`crates/synth-registry/tests/class_d_power_path_parts.rs`. Both load the
registry through `synth_registry::load_dir` and every assertion names its
document, table and page.

## What this does not prove

- No measurement and no simulation. Every number is read from the PDF,
  computed from it, or taken from the board's own declarations.
- The ceramics' 50 V is a placeholder. Every ceramic verdict above is
  conditional on a rating nobody has verified; the table cannot be upgraded
  to a real margin until a part with a datasheet is chosen.
- The 24.4 V case is the datasheet's maximum clamp at 16.4 A, not a measured
  transient; below that current the clamp is between 18.5 V and 24.4 V.
- The reverse-polarity figure (−10.7 V on `C1`) is arithmetic from the
  P-FET's body-diode drop, not a test, and the electrolytic's behaviour
  under reverse bias is outside the document, so nothing is claimed about
  survival time or failure mode.
- No ESR, ripple split or thermal measurement. The 0.91 A input-capacitor
  RMS is the buck's total at 4 A out, 12 V in and 90 % efficiency, with no
  tolerance and no DC-bias derating of the ceramics.
- The derating policy is not applied to this board at all (finding 3), so
  this document states margins, not policy compliance. On a board that sets
  `dielectric` and `voltage`, the same 50 V ceramics at 24.4 V would sit at
  48.8 %: inside the 50 % default, 1.2 points from a warning.
