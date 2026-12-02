# SYN-407 CM4 carrier: power conversion evidence

> **Board revision.** The board-level findings in this file were written against 417 commit `52c508f2`. The fixes since then are listed in [syn-407-power-path-datasheets.md](syn-407-power-path-datasheets.md#status-after-the-417-fixes); the registry-field tables are unaffected.

Scope: the three switching stages of
`qualification/class-d/cm4-carrier/cm4_carrier.synth`: `U1` the LMR33640
5 V buck, `U2` and `U3` the LMR38010 3.3 V and 1.8 V bucks, `L1`–`L3` the
SRN6045TA-6R8M inductors and `L_FB1` the ferrite bead that feeds the aux
rail. Every registry field is compared with the manufacturer datasheet read
from the PDF; the board's claims about these parts are checked with
arithmetic. The regulator `enable_*` and `pg_*` fields were set in the
power-enable simulation change and are not audited again here (one row each
records the spot check).

## Documents

| Part | Document | Revision | Pages read |
| ---- | -------- | -------- | ---------- |
| `lmr33640` | TI, "LMR33640 SIMPLE SWITCHER 3.8-V to 36-V, 4-A Synchronous Step-down Converter", SNVSB99C, 44 pp | October 2019, revised November 2020 | 1 (Device Information), 3 (Device Comparison), 4 (Table 6-1 Pin Functions), 5 (7.1 Absolute Maximum, 7.3 Recommended Operating Conditions), 6–7 (7.5 Electrical Characteristics), 8 (7.7 System Characteristics), 19 (Table 9-2), 20 (9.2.2.3 Inductor Selection), 21 (9.2.2.5 Input Capacitor Selection), 22 (9.2.2.6–7), 41 (DDA0008B package outline) |
| `lmr38010` | TI, "LMR38010 4.2-V to 80-V, 1-A, Synchronous SIMPLE SWITCHER Power Converter with 40-µA IQ", SNVSC73B, 40 pp | January 2022, revised September 2023 | 1 (Features, Package Information), 3 (Device Comparison, Table 6-1 Pin Functions), 4 (7.1, 7.3), 5–6 (7.5 Electrical Characteristics), 7 (7.6 System Characteristics), 11 (8.3.4, Equation 2, Table 8-1), 12 (8.3.5), 19 (Table 9-1), 20 (9.2.2.4 Inductor Selection), 21 (9.2.2.6 Input Capacitor Selection), 22 (9.2.2.7 CBOOT), 38 (DDA0008B package outline) |
| `l_bourns_srn6045ta_6r8m` | Bourns, "SRN6045TA Series – Semi-shielded Power Inductors", 4 pp | REV. 06/24 (page 3 footer) | 1 (Electrical Specifications, General Specifications, Product Dimensions, Recommended Layout), 3 (revision) |
| `ferrite_bead_0603` | none | — | — |

The registry's `datasheet_url` for each part was downloaded again and serves
the audited bytes unchanged (SHA-256, checked 2026-12-01):

- `lmr33640.pdf` `d167da6e9f16f5fa3f32b0eded19c2aaa7617461128d162c9ab9cb8d3a78ee44`
- `lmr38010.pdf` `b8b6dced113ffb83012e0d38187af8b807dab8cbfa8b842e3af54387f98d7418`
- `srn6045ta.pdf` `a5144a82a215a9176eef5deb8baa5879f8a261f6cc56027fda4ac47c303905be`

Page numbers are the printed footers. TI's mechanical pages carry no
printed number; the package outline is cited by PDF page.

The registry's `SNVSC73B` is the document number in the audited PDF header;
the older `SNVSBM3B` citation was corrected before this pass. The LMR33640
copy carries a 2025 copyright line and a 09/2025 package drawing, but every
page header is `SNVSB99C – OCTOBER 2019 – REVISED NOVEMBER 2020`; the
revision is C.

## Registry audit

Verdicts: **corrected** (registry disagreed with the datasheet and changed),
**checked** (agrees, unchanged), **not published** (the datasheet has no such
value), **design choice** (not a datasheet number). Values are the PDF's.

### 5 V buck regulator (`registry/parts/regulators/lmr33640.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "3.8-36 V, 4 A, 400 kHz, HSOIC-8 (DDA), VFB 1.0 V, VIN abs max 38 V" | VIN 3.8–36 V, IOUT 4 A, 400 kHz DDA option, VFB 1 V, VIN abs max 38 V | 3, Device Comparison; 5, 7.1 and 7.3; 6, 7.5 | checked |
| `mpn` | `LMR33640ADDA` | LMR33640ADDA, 4 A, 400 kHz (the 1 MHz option is LMR33640DDDA) | 3, Device Comparison | checked |
| `kicad_footprint` | `Package_SO:HSOP-8-1EP_3.9x4.9mm_P1.27mm_EP2.41x3.1mm` | DDA: body A 4.80…5.00, B 3.80…4.00 mm, 8 pins on 1.27 mm, exposed pad 2.80…3.40 × 2.11…2.71 mm | 41, DDA0008B | checked — the named 2.41 × 3.1 mm pad sits inside the published pad window |
| `footprint_dimensions.width_mm`, `height_mm` | 4.9, 3.9 | body nominal 4.9 × 3.9 (A 4.80…5.00, B 3.80…4.00); the front page's 5.00 × 4.00 is the same window's maximum | 41, DDA0008B | checked |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.min_voltage_v` | 3.8 | VIN minimum 3.8 V | 5, 7.3 | checked |
| `operating_conditions.max_voltage_v` | 36.0 | VIN maximum 36 V (abs max 38 V) | 5, 7.1 and 7.3 | checked |
| `operating_conditions.max_current_ma` | 4000 | IOUT 0 to 4 A | 5, 7.3 | checked |
| `feedback_vref_min_v`, `feedback_vref_max_v` | 0.985, 1.015 | VFB 0.985 / 1 / 1.015 V | 6, 7.5 | checked |
| `feedback_leakage_max_a` | 50e-9 | IFB 50 nA maximum | 6, 7.5 | checked |
| `enable_*`, `enable_hysteresis_v_typ` | 1.2 / 1.231 / 1.26, 0.1 | VEN-H 1.2 / 1.231 / 1.26 V, VEN-HYS 100 mV typ | 6, 7.5 | not re-audited (set in the simulation change); spot check found no contradiction |
| `pg_vol_max_v`, `pg_test_current_ma` | 0.2, 0.05 | VPG 0.2 V max at 50 µA | 7, 7.5 | not re-audited; spot check found no contradiction |
| pin `en` `required` | absent → `true` | EN "Can be connected directly to VIN; Do not float" | 4, Table 6-1 | corrected |
| pins `gnd`/`vin`/`en`/`pg`/`fb`/`vcc`/`boot`/`sw`/`pad` | 1/2/3/4/5/6/7/8/9 | PGND 1, VIN 2, EN 3, PG 4, FB 5, VCC 6, BOOT 7, SW 8, thermal pad AGND (no number) | 4, Table 6-1 | names and numbers checked; the pad's 9 is the KiCad PowerPAD convention |
| pin electrical types | power_input / input / open_drain_low / passive | the table's G, A, P categories | 4, Table 6-1 | design choice — ERC roles. `VCC` is `passive` on purpose (a bias pin must not be a rail to load); PGND/AGND are `power_input` as on every other regulator in the registry |
| `required_decoupling` | `vin` 10uf ×1, `vin` 220nf ×1 | minimum 10 µF ceramic plus a 220 nF high-frequency bypass; Table 9-2 repeats 10 µF + 220 nF for 400 kHz, 5 V | 21, 9.2.2.5; 19, Table 9-2 | checked |
| `provenance.datasheet_url` | `https://www.ti.com/lit/ds/symlink/lmr33640.pdf` | document itself | — | checked |
| `provenance.reviewed_by`, `reviewed_at` | `Steve Munene`, 2026-10-28 | — | — | untouched — the stamp predates the `en` change |

Not compared: `id`, `kind`, `version`, `lifecycle`, `kicad_symbol`,
`provenance.source`. The symbol is `Regulator_Switching:LMR33640ADDA`, which
`registry qualify` does resolve; it reports `E-SYNTH-QUAL-017` for the `pad`
pin name (see gaps).

### 3.3 V and 1.8 V buck regulator (`registry/parts/regulators/lmr38010.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "adjustable 400 kHz-2.2 MHz through RT" → "adjustable 200 kHz-2.2 MHz through RT" | Features: "200-kHz to 2.2-MHz adjustable switching frequency"; 7.3: frequency adjustment range 200 to 2200 kHz | 1, Features; 4, 7.3 | corrected |
| `description`, other claims | "4.2-80 V, 1 A, PFM with spread spectrum, HSOIC-8 (DDA), VFB 1.0 V, VIN abs max 85 V" | 4.2–80 V, 1 A, LMR38010SDDAR is PFM with spread spectrum, DDA, VREF 1 V, VIN abs max 85 V | 3, Device Comparison; 4, 7.1 and 7.3; 5, 7.5 | checked |
| `mpn` | `LMR38010SDDAR` | LMR38010SDDAR, 1 A, FPWM No, spread spectrum Yes | 3, Device Comparison | checked |
| `kicad_footprint` | `Package_SO:HSOP-8-1EP_3.9x4.9mm_P1.27mm_EP2.41x3.1mm` | DDA package, 4.89 × 3.90 mm including pins | 1, Package Information; 38, DDA0008B | checked |
| `footprint_dimensions.width_mm`, `height_mm` | 4.9, 3.9 | package size 4.89 × 3.90 mm nominal | 1, Package Information | checked |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.min_voltage_v` | 4.2 | input voltage range 4.2 to 80 V (3.8 V once operating) | 4, 7.3; 5, 7.5 | checked — 4.2 V is the recommended minimum, not the 3.8 V running minimum |
| `operating_conditions.max_voltage_v` | 80.0 | 80 V recommended, 85 V absolute maximum | 4, 7.1 and 7.3 | checked |
| `operating_conditions.max_current_ma` | 1000 | 1 A continuous output | 4, 7.3 | checked |
| `feedback_vref_min_v`, `feedback_vref_max_v` | 0.985, 1.015 | VREF 0.985 / 1 / 1.015 V (FPWM) | 5, 7.5 | checked |
| `feedback_leakage_max_a` | absent | no IFB is published | — | not published, correctly absent |
| `enable_*` | 1.1 / 1.25 / 1.4, 0.95 / 1.10 / 1.22 | VEN-H 1.1 / 1.25 / 1.4 V, VEN-L 0.95 / 1.10 / 1.22 V | 5, 7.5 | not re-audited (set in the simulation change); spot check found no contradiction |
| `pg_rds_on_typ_ohm` | 140 | RPG 140 Ω typ at VEN = 0 V (92 Ω at 3.3 V); no PG low level or test current | 6, 7.5 | not re-audited; spot check found no contradiction |
| pins `gnd`/`en`/`vin`/`rt_sync`/`fb`/`pg`/`boot`/`sw`/`pad` | 1/2/3/4/5/6/7/8/9 | GND 1, EN 2, VIN 3, RT/SYNC 4, FB 5, PG 6, BOOT 7, SW 8, EP (no number) | 3, Table 6-1 | names and numbers checked; the pad's 9 is the KiCad convention |
| pin electrical types | power_input / input / passive / open_drain_low | G, A, P categories | 3, Table 6-1 | design choice — ERC roles; RT/SYNC is `passive` because a resistor sets it and nothing drives it |
| pin `rt_sync` `required` | `true` | "The RT/SYNC pin cannot be left floating or shorted to ground" | 3, Table 6-1; 11, 8.3.4 | checked |
| `required_decoupling` | `vin` 10uf ×1, `vin` 220nf ×1 | at least 4.7 µF ceramic plus 100 nF to 220 nF at the pin | 21, 9.2.2.6 | checked — 10 µF is above the minimum (design choice), 220 nF is the top of the published range |
| `provenance.datasheet_url`, `generator` | TI URL, "hand-written from the TI LMR38010 datasheet (SNVSC73B)" | document itself | — | checked |
| `provenance.reviewed_by`, `reviewed_at` | `Steve Munene`, 2026-10-29 | — | — | untouched — the stamp predates the description correction |

Not compared: `id`, `kind`, `version`, `lifecycle`, `provenance.source`. The
part has no `kicad_symbol` (see gaps).

### Buck inductor (`registry/parts/passives/l_bourns_srn6045ta_6r8m.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "SRN6045TA-6R8M 6.8 uH, 6.0 x 6.0 mm, Isat 5.7 A (L drops 30%), Irms 3.6 A, DCR 34 mOhm ±20%" | 6.8 µH ±20 %, body 6.0 ± 0.3 × 6.0 ± 0.3 mm, DCR 34 mΩ ±20 %, Irms 3.60 A typ, Isat 5.70 A typ; Isat is a 30 % inductance drop, Irms a 40 °C rise | 1, Electrical Specifications and General Specifications | checked |
| `mpn` | `SRN6045TA-6R8M` | SRN6045TA-6R8M row | 1, Electrical Specifications | checked |
| `kicad_footprint` | `Inductor_SMD:L_Bourns_SRN6045TA` | recommended layout 6.5 mm overall with 5.1 × 1.8 mm pads | 1, Recommended Layout | checked — the library's pads are 2.35 × 5.1 mm against the recommended 1.8 × 5.1 mm, so each is 0.55 mm longer and reaches further inward; the 6.5 × 5.1 mm envelope is the datasheet's |
| `footprint_dimensions.width_mm`, `height_mm` | 7.0, 6.5 | body 6.0 × 6.0 ± 0.3 (max 6.3); the 7.0 × 6.5 is the KiCad footprint's own courtyard | 1, Product Dimensions | design choice — a placement courtyard, not a body dimension |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.max_current_ma` | 3600 | Irms 3.60 A typ, defined as a 40 °C rise at rated current | 1, Electrical Specifications; 1, General Specifications | checked |
| `pins` `p1`, `p2` | 1, 2, passive | two-terminal inductor; no pin table | — | not published |
| `provenance.datasheet_url` | `https://www.bourns.com/docs/Product-Datasheets/SRN6045TA.pdf` | document itself | — | checked |
| `provenance.reviewed_by`, `reviewed_at` | `Steve Munene`, 2026-10-28 | — | — | untouched |

Not compared: `id`, `kind`, `version`, `lifecycle`, `kicad_symbol`,
`provenance.source`. There is no schema field for Isat or DCR, so both live
in the description only (see gaps).

### Ferrite bead (`registry/parts/passives/ferrite_bead_0603.synth.toml`)

| Field | Registry value | Datasheet | Verdict |
| ----- | -------------- | --------- | ------- |
| `description` | "0603 ferrite bead, 600 Ω @ 100 MHz — EMI suppression" | none | not published |
| `mpn` | absent | none | gap |
| `kicad_footprint` | `Inductor_SMD:L_0603_1608Metric` | none | not published |
| `footprint_dimensions.width_mm`, `height_mm` | 2.96, 1.46 | none — these are the KiCad 0603 courtyard, not a part | not published |
| `operating_conditions.max_voltage_v` | 50.0 | none — no source for 50 V | not published |
| `operating_conditions.max_current_ma` | absent | none — no current rating to check | gap |
| `pins` `p1`, `p2` | 1, 2, passive | none | not published |
| `provenance.datasheet_url` | absent | none | gap; `registry qualify` reports `E-SYNTH-QUAL-009` |
| `provenance.reviewed_by`, `reviewed_at` | `Steve Munene`, 2026-11-05 | — | untouched |

No field of this part can be corrected: there is no manufacturer document to
contradict them. The 600 Ω and 50 V values are unsourced and are left as they
are rather than replaced by a guess.

## Board-level findings

### 1. LMR33640 36 V / 4 A against the 12 V input and the 5 V load

- The VIN pin sees `VIN_PROT`, not `VIN_12V`: 12 V from `J1` less `Q1`'s
  drop, which the input-protection evidence puts at 3.34 V at 2.6 A, i.e.
  ≈ **8.66 V**. Both are far below the 36 V recommended maximum: **24 V of
  margin** at the connector (12 V is 33 % of 36 V), 27.3 V at the pin, and
  26 V below the 38 V absolute maximum (7.1, page 5).
- The lower edge is the tight one. At the pin, 8.66 − 3.8 = **4.86 V** of
  headroom to the recommended 3.8 V minimum (7.3, page 5). But the board's
  own 9.0 V UVLO sits above 8.66 V, so the converter does not start at full
  load. That is the input-protection defect already written up for 417 and
  is not repeated here.
- Output: 5 V × 4 A = 20 W. At 90 % efficiency the 12 V input current is
  20 W ÷ 12 V ÷ 0.90 = **1.85 A**.
- **The 5 V rail's actual load:** the CM4's `+5V` pins draw 1.4 A typical
  (`README.md`, from the CM4 datasheet), 35 % of the 4 A rating. The same
  net also feeds the four TPS22918 USB port switches, the HDMI 5 V switch,
  the fan header, the power LED and the PG/FB dividers, and no current
  figure for those exists in the tree. The total is therefore **not
  established**; 1.4 A typical plus unquantified USB/HDMI/fan is all that
  can be said. `cm4_carrier.synth` lines 402–403 carry the net.
- At 4 A the regulator itself is inside its limits: the peak is 4.536 A
  against the 4.8 A minimum high-side current limit (0.26 A, 5.5 %), and the
  valley 3.464 A against the 3.9 A minimum low-side limit (7.5, page 6).
  The inductor is the limit, not the regulator (finding 3).

### 2. LMR38010 against the 3.3 V and 1.8 V stages

- **Input.** `U2.vin` and `U3.vin` are on `+5V_AUX`, i.e. `+5V` behind
  `L_FB1` (`cm4_carrier.synth` lines 402–407). The recommended range is
  4.2 V to 80 V (7.3, page 4): at the rail's nominal 5 V that is **0.8 V
  above the minimum** and 75 V below the maximum. The bead's DC drop is
  unknown and comes straight off the 0.8 V. Duty is 66 % at 3.3 V out and
  36 % at 1.8 V, inside the 97 % maximum (7.6, page 7).
- **Output current against the 1 A rating.** The rating is 1 A (7.3,
  page 4). Neither rail has a summed load budget in the tree: the 3.3 V
  rail feeds the USB hub, the microSD switch, both FFC connectors, the HDMI
  DDC A side, the RTC, the LEDs and the 40-pin header; the 1.8 V rail feeds
  only `J_VREF`'s `GPIO_VREF` pin, whose default is `+3V3`, so its load is
  negligible. Both are far below 1 A.
- **At exactly 1 A** the ripple of finding 3 puts the valley at 0.895 A
  (3.3 V) and 0.892 A (1.8 V), 5 and 8 mA below the **0.9 A minimum
  low-side current limit** (7.5, page 5). A worst-case device would
  current-limit just under its rated 1 A. With the actual loads far below
  1 A this is not a defect, but the full 1 A is not available at the pin.
- **Switching frequency.** `R_RT2` and `R_RT3` are 33 kΩ. Section 8.3.4,
  Equation 2, page 11: RT(kΩ) = 30970 × fSW(kHz)^−1.027, so
  fSW = (30970 ÷ 33)^(1/1.027) = **783.9 kHz**. Table 8-1 (page 12) lists
  750 kHz at 34.8 kΩ and 1000 kHz at 25.5 kΩ; interpolating gives 788 kHz.
  The board's "33k RT = 800 kHz" is **2.05 % above the programmed nominal**.
  It is inside the ±4 % spread-spectrum span (FsSS, 7.6, page 7; FSPREAD
  ±8 %, 7.5, page 6), so a scope will show 800 kHz at some instants, but
  the set point is 784 kHz. The arithmetic below uses 784 kHz.
- The high-side current-limit minimum at 1 A is 1.3 A against a 1.105 A
  peak, so there is 0.195 A (15 %) there.

### 3. Inductor ripple and current against Isat and Irms

Definitions, Bourns SRN6045TA, General Specifications, page 1:

- "**Temperature Rise** ...... 40 °C at rated Irms"
- "**Rated Current** ...... Inductance drops 30 % at Isat"

Ripple is ΔI = (VIN − VOUT) × VOUT ÷ (L × fSW × VIN) with L = 6.8 µH
(LMR33640 9.2.2.3, Equation 4, page 20; LMR38010 9.2.2.4, Equation 10,
page 20). RMS current is √(Iout² + ΔI²/12).

| Stage | VIN | VOUT | fSW | ΔI (A pp) | Peak at full load (A) | Isat margin (A) | Irms (A) | Irms margin (A) |
| ----- | --- | ---- | --- | --------- | --------------------- | --------------- | -------- | --------------- |
| 5 V, 4 A | 12 V | 5 V | 400 kHz | 1.072 | 4.536 | +1.164 (20.4 %) | 4.012 | **−0.412 (−11.4 %)** |
| 5 V, 4 A (post-P-FET) | 8.66 V | 5 V | 400 kHz | 0.777 | 4.388 | +1.312 (23.0 %) | 4.006 | **−0.406 (−11.3 %)** |
| 3.3 V, 1 A | 5 V | 3.3 V | 784 kHz | 0.210 | 1.105 | +4.595 (80.6 %) | 1.002 | +2.598 (72.2 %) |
| 1.8 V, 1 A | 5 V | 1.8 V | 784 kHz | 0.216 | 1.108 | +4.592 (80.6 %) | 1.002 | +2.598 (72.2 %) |

- **Peak current is inside Isat on every stage.** The worst case is the
  5 V stage at 4 A: 4.536 A against Isat 5.70 A, **1.164 A (20.4 %) of
  margin**. It is also inside the LMR33640's 4.8 A minimum high-side
  current limit, and 5.7 A is above the 5 A maximum low-side limit, which
  is the datasheet's rule for saturation in a short circuit (LMR33640
  9.2.2.3, page 20).
- **RMS current is exceeded on the 5 V stage at 4 A.** At 4 A the RMS is
  4.012 A, **0.412 A (11.4 %) above the 3.6 A rating**. The largest
  continuous output that keeps Irms at 3.6 A is
  √(3.6² − 1.072²/12) = **3.587 A**. The post-P-FET input does not save it:
  4.006 A, 11.3 % over. This is the board-level defect in 417.
- The two 1 A stages are far inside both ratings: 1.105 A peak and 1.002 A
  RMS at full load, because their ripple is only 21 % of 1 A.
- The module's own port description already says the 3.6 A rating limits
  `buck_lmr33640_5v` to 3 A; the CM4 carrier's notes still say 4 A.

### 4. Aux rail through the ferrite bead

- The path is `+5V` → `L_FB1` → `+5V_AUX` → `U2.vin`, `U3.vin`
  (`cm4_carrier.synth` lines 402–407). The bead carries both bucks' input
  current.
- At the 1 A ceilings, IIN = VOUT × IOUT ÷ (VIN × η) with VIN = 5 V and
  η = 0.9: 3.3 V × 1 A gives **0.733 A**, 1.8 V × 1 A gives **0.400 A**,
  **1.133 A** total. The actual current is dominated by the 3.3 V stage,
  whose load has no budget; the 1.8 V stage is negligible. So the bead sees
  at most ≈0.73 A in practice and 1.13 A at the design ceiling.
- **The check cannot be made.** The part has no MPN, no datasheet, no rated
  current and no DCR. "600R" is an impedance at 100 MHz, not a current
  rating, and there is nothing to convert it with. Neither the board's
  600 Ω claim nor a current margin can be verified until a part is chosen.
  This is a recorded gap, not a defect.
- Two requirements the chosen part must meet come out of the neighbouring
  datasheets. `U2.en` and `U3.en` are driven from `PG_5V`/`PG_3V3` on the
  `+5V`/`+3V3` side while their VIN is `+5V_AUX` behind the bead, and EN
  must not exceed VIN + 0.3 V (LMR38010 7.1, page 4). The bead's DC drop
  must therefore stay under 0.3 V: **DCR ≤ 0.265 Ω** at the 1.133 A
  ceiling (0.75 Ω at 0.4 A). And VIN must stay above the 4.2 V start-up
  minimum, so the drop must stay under 0.8 V. A 0603 bead that meets both
  may not exist at 1.13 A; that is exactly what a part number would settle.

## 417 defects (not fixed here)

1. **The 3.3 V and 1.8 V stages are stated as 800 kHz; 33 kΩ programs
   784 kHz.** `cm4_carrier.synth` line 109 ("L2 6.8 uH, 33k RT = 800 kHz"),
   `qualification/class-b/buck/buck.synth` line 64 and
   `buck_neg_fb_sw.synth` line 65, and the class-B README all carry the
   800 kHz figure. SNVSC73B 8.3.4, Equation 2, page 11 gives 783.9 kHz at
   33 kΩ; Table 8-1, page 12 has no 800 kHz row and interpolates to
   788 kHz. 800 kHz is 2.05 % high and only appears inside the ±4 %
   spread-spectrum span (FsSS, page 7). The ripple arithmetic derived from
   it is 2 % low: the class-B board's 0.53 A pp at 800 kHz becomes 0.54 A pp
   at 784 kHz, and its Equation 11 minimum of 1.03 µH becomes 1.05 µH. No
   design conclusion changes; the claim and the arithmetic that quotes it
   do.

2. **The 5 V rail is labelled 4 A; `L1` carries 3.59 A.** `cm4_carrier.synth`
   line 2 ("5 V (4 A)") and the 5 V group note ("LMR33640 4 A") state the
   regulator's rating as the rail's. The SRN6045TA-6R8M is rated
   Irms 3.60 A typ (40 °C rise, page 1); at 4 A out and 12 V in the ripple
   is 1.072 A pp, so the RMS is 4.012 A, 11.4 % over, and the largest
   continuous output that stays inside is 3.587 A. The reference module
   already documents 3 A for the same part
   (`registry/modules/buck_lmr33640_5v/module.toml`); the CM4 carrier's
   notes and README do not. A 4 A load is a 20 W rail through a 3.6 A
   inductor.

## Gaps and notes

- **The ferrite bead is unverifiable.** `ferrite_bead_0603` has no MPN, no
  datasheet and no current rating; the 600 Ω and the 50 V are unsourced.
  `registry qualify` reports `E-SYNTH-QUAL-009` (no datasheet URL).
  `qualification/class-b/rtd-afe/rtd_afe.synth` overrides the instance with
  `mpn "BLM18AG601SN1D"` (LCSC C19330); that part's datasheet was not part
  of this audit, so the registry id still has no verified part. The aux
  load and the DCR limit are in finding 4.
- **`lmr38010` has no `kicad_symbol`.** `registry qualify` passes by
  generating one, but the pin map is never reconciled against a library
  symbol. The LMR33640 has one and is reconciled.
- **`lmr33640`'s `pad` pin is not the datasheet's name.** Table 6-1 calls
  the thermal pad AGND; the registry calls it `pad`, and `registry qualify`
  reports `E-SYNTH-QUAL-017` because pad 9 of
  `Regulator_Switching:LMR33640ADDA` does not print that name. It is left
  alone: `U1.pad` is used by the reference module and three boards.
- **The registry has no field** for Isat, DCR, switching frequency,
  high/low-side current limits, soft-start, line or load regulation. The
  Isat is carried in the inductor's description, which the new test pins;
  DCR is in the description only; the rest are in this file only. The
  LMR38010 publishes no IFB, so its `feedback_leakage_max_a` is correctly
  absent.
- **Boot and VCC decoupling are required by the datasheets but not declared
  as `required_decoupling`.** LMR33640: 100 nF BOOT-to-SW and 1 µF on VCC
  (9.2.2.6–7, page 22). LMR38010: 100 nF BOOT-to-SW, at least 16 V (9.2.2.7,
  page 22). Every board and the reference module have them (`C_BOOT`,
  `C_VCC`, `C_BOOT2`, `C_BOOT3`), so adding the rules would not fail today;
  it is not done here because a new rule changes ERC for every user of the
  part, which is beyond a value correction.
- **`reviewed_by` was not touched.** The LMR33640 part carries
  `Steve Munene`, 2026-10-28 and the LMR38010 `Steve Munene`, 2026-10-29;
  both stamps predate the two corrections in this file, so they do not cover
  them. The inductor's stamp is 2026-10-28.
- The inductor's Irms and Isat are **typical** values only; the datasheet
  publishes no minimum, so every margin above is against a typical rating.
- `lmr38010`'s `kicad_footprint` and `lmr33640`'s are the same HSOP-8 land
  pattern; the LMR33640's front page gives the body as 5.00 × 4.00 mm
  (the A/B maxima) and the LMR38010's as 4.89 × 3.90 mm (the nominal). Both
  agree with the DDA drawing, and the registry's 4.9 × 3.9 is the nominal.

## Blast radius

`grep -rn '"<part-id>"' --include='*.synth' --include='*.rs' --include='*.toml'`
outside `registry/parts`:

| Part | Read by | Scoped check | Result |
| ---- | ------- | ------------ | ------ |
| `lmr33640` | `qualification/class-d/cm4-carrier/cm4_carrier.synth` (`U1`), `registry/modules/buck_lmr33640_5v/module.synth` (`U1`), `crates/synth-place/tests/fixtures/fpv_fc.synth` (`U_BUCK`) | `cargo test -p synth-cli --test cm4_carrier_board`; `cargo test -p synth-registry`; `cargo test -p synth-place`; `synth validate` on the module fixture with its declaration inlined | 7 passed, 0 failed, 1 ignored; 171 passed, 0 failed; 368 passed, 0 failed, 14 ignored; exit 0, 0 errors, 6 warnings |
| `lmr38010` | the same CM4 board (`U2`, `U3`), `qualification/class-b/buck/buck.synth` (`U1`), `buck_neg_fb_sw.synth` (`U1`) | `cargo test -p synth-cli --test cm4_carrier_board`; `cargo test -p synth-kicad --test pin_reconcile` (lowers `buck.synth` and generates `U1`'s symbol); `synth validate` on both boards | 7 passed, 0 failed, 1 ignored; 4 passed, 0 failed; `buck.synth` exit 0, 0 errors, 12 warnings; `buck_neg_fb_sw.synth` exit 1, 1 error `E-SYNTH-POWER-011` (the documented negative case), 13 warnings |
| `l_bourns_srn6045ta_6r8m` | the CM4 board (`L1`–`L3`), the reference module (`L1`), both class-B buck boards (`L1`) | the checks above | same counts |
| `ferrite_bead_0603` (unchanged) | the CM4 board (`L_FB1`), `crates/synth-place/tests/fixtures/rtd_afe.synth`, `qualification/class-b/rtd-afe/rtd_afe.synth`, `qualification/class-c/ice40-sdram-node/ice40_sdram_node.synth`, `fixtures/erc/pass__power_003_through_a_series_element.synth` | `cargo test -p synth-place` (the fixture); `synth validate` on the ice40 and rtd-afe boards | 368 passed, 0 failed; ice40 exit 1, 2 errors `E-SYNTH-COMP-005` for `led_green_0603` (obsolete part, unrelated and pre-existing), 61 warnings; rtd-afe exit 0, 0 errors, 27 warnings |

The Class-B buck's `buck_neg_fb_sw.synth` is the negative twin and must fail:
its header says `synth validate` must report `E-SYNTH-POWER-011`, and it does.
The ice40 board's two errors are an obsolete LED part, not a power part.

## Commands

Run from the repository root with `XDG_DATA_HOME=/tmp/xdg-empty`.

```sh
cargo test -p synth-registry            # 171 passed, 0 failed (11 test targets)
cargo test -p synth-cli --test cm4_carrier_board
                                        # 7 passed, 0 failed, 1 ignored
cargo test -p synth-place               # 368 passed, 0 failed, 14 ignored
cargo test -p synth-kicad --test pin_reconcile
                                        # 4 passed, 0 failed
cargo fmt --all -- --check              # clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings
                                        # clean

cargo run -p synth-cli -- validate qualification/class-b/buck/buck.synth
                                        # exit 0: 0 errors, 12 warnings
cargo run -p synth-cli -- validate qualification/class-b/buck/buck_neg_fb_sw.synth
                                        # exit 1: E-SYNTH-POWER-011, 13 warnings
cargo run -p synth-cli -- validate qualification/class-c/ice40-sdram-node/ice40_sdram_node.synth
                                        # exit 1: 2 × E-SYNTH-COMP-005 (led_green_0603)
cargo run -p synth-cli -- validate qualification/class-b/rtd-afe/rtd_afe.synth
                                        # exit 0: 0 errors, 27 warnings
```

`registry/modules/buck_lmr33640_5v/fixture.synth` alone has no module
declaration and fails parsing with `E-SYNTH-MODULE-001`; the scoped check
was run on the fixture with `module.synth` inserted inside its board body,
which is what `synth module instantiate` writes. That copy is a temporary
file, not a repository file: exit 0, 0 errors, 6 warnings.

The acceptance test is
`crates/synth-registry/tests/class_d_power_path_parts.rs`; it loads the
registry through `synth_registry::load_dir` and every assertion names its
document, table and page. The three tests added here are the LMR33640,
LMR38010 and SRN6045TA audits.

## What this does not prove

- No measurement and no simulation of the converters. Every number is read
  from a PDF or computed from those numbers. Ripple uses nominal L and fSW
  with no inductance tolerance (−20 % would raise the ripple by 25 %), no
  DC-bias derating of the ceramics, and 90 % efficiency as an assumption.
- The 5 V rail's load is not summed: the USB, HDMI and fan currents are not
  in the tree, so the 1.4 A CM4 figure is the only one this check can use.
- The inductor margins are against typical Isat and Irms; no minimum is
  published. Thermal rise is the datasheet's 40 °C at Irms, not a board
  measurement.
- The 784 kHz is Equation 2's nominal. The part has ±4 % (or ±8 %, 7.5) of
  spread spectrum and no measured frequency.
- The ferrite bead's current, impedance and DCR are not checked at all; the
  DCR figure in finding 4 is a requirement derived from the LMR38010's EN
  absolute maximum, not a part value.
- The package and land-pattern comparison is against the drawings, not a
  fabricated or assembled board.
