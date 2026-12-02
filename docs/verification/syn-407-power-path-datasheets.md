# SYN-407 CM4 carrier: power-path datasheet evidence index

Scope: the power path of
`qualification/class-d/cm4-carrier/cm4_carrier.synth` — the 12 V input
protection (`F1`, `Q1`, `D1`), the three switching stages (`U1`–`U3`,
`L1`–`L3`, `L_FB1`), the six load switches (`U5`–`U8`, `U10`, `U11`) and the
rail capacitors. Twelve registry part ids are in scope and are listed below.

This file is the index, not a fifth audit: one row per audited part, the
fields that changed, the board-level verdicts with their arithmetic, the
consolidated 417 defect list, the blast radius and the commands actually run.
The per-field tables — every field checked, every value the datasheet does
not publish, the page and table for each — stay in the four files below and
are linked, not copied.

| Area | Evidence |
| ---- | -------- |
| Input protection (`F1`, `Q1`, `D1`) | [syn-407-input-protection.md](syn-407-input-protection.md) |
| Power conversion (`U1`–`U3`, `L1`–`L3`, `L_FB1`) | [syn-407-power-conversion.md](syn-407-power-conversion.md) |
| Load switches (`U5`–`U8`, `U10`, `U11`) | [syn-407-load-switches.md](syn-407-load-switches.md) |
| Capacitor ratings (`C1`, `C2`… and the three ceramics) | [syn-407-capacitor-ratings.md](syn-407-capacitor-ratings.md) |
| Previous PR's enable simulation | [syn-407-power-enable-sim.md](syn-407-power-enable-sim.md) |

## Status after the 417 fixes

The board-level verdicts and the defect list below were written against the
board at 417 commit `52c508f2`. 417 has since moved to `0937b648`
(`a78d31d9`, `6b076ec3`, `0937b648`), checked here against
`cm4_carrier.synth`:

| # | Defect | Status on `0937b648` | Evidence in the source |
| - | ------ | -------------------- | ---------------------- |
| 1 | `Q1` diode-connected | fixed | drain on `F1.p2`, source on `VIN_PROT`, gate to `GND` through `R_G1`; new `D_G1` 12 V zener holds Vgs inside the ±20 V limit |
| 2 | 5 V rail labelled 4 A, `L1` 3.60 A | fixed | rail labelled 3 A in the header and notes |
| 3 | `F1` hold current is a 23 °C number | stated, not changed | the notes now state 2.60 A at 23 °C, 2.00 A at 60 °C, 1.63 A at 85 °C and size the 12 V input current against the 60 °C figure; the fuse is the same part |
| 4 | USB ports without over-current protection, `U10.on` tied high | fixed | `U5`–`U8` and `U10` are `tps2553_sot23_6` with `R_ILIM*` and `FAULT` to `HUB_OCS1`–`4`; `U10.en` is driven from `J_CM4A.p34` with `R_HDMI_EN` |
| 5 | 3.3 V stage stated as 800 kHz | fixed | notes say 784 kHz with the RT equation |
| 6 | `GPIO_VREF` from the carrier rails | fixed | `J_VREF` pins 1 and 3 on `CM4_3V3` and `CM4_1V8` |
| 7 | `C_FF`, `C_FF2`, `C_FF3` open at `p2` | fixed | `C_FF.p2` on `+5V`, `C_FF2.p2` on `+3V3`; the 1.8 V stage and `C_FF3` are removed |
| 8 | `audit.jsonl` listed in `SHA256SUMS` but not committed | fixed | the entry is no longer listed |

The per-area files keep the arithmetic as written. Read the 12 V, 8.66 V and
800 kHz numbers as the pre-fix board; the registry-field corrections in the
audited-parts table do not depend on the board and still apply. Two numbers
still matter on the fixed board: `VIN_PROT` is about 8.7 V at the full-load
ceiling (the `Q1` drop is now the channel drop, far smaller, so re-derive it
before quoting), and the UVLO simulation sources `VIN_PROT` at 9.0 V
directly.

## Audited parts

Eight of the twelve part ids have a manufacturer document; `ferrite_bead_0603`
and the three `c_generic_*` parts have none, so their rows record a gap
rather than a check. "Outcome" counts registry fields corrected. "Checked"
means the registry value agrees with the document. "Not published" means the
document has no such value and none was invented. Document revisions are
read from the PDF title block or footer; the URLs, download bytes and
SHA-256 are in each area file's Documents section.

| Part id | What it is | Manufacturer document and revision | Pages | Outcome |
| ------- | ---------- | ---------------------------------- | ----- | ------- |
| `polyfuse_2r6a_16v` | PPTC resettable fuse, 2.6 A hold, 16 V, 1812 | PTTC, "SMD1812 HF Series Surface Mount PTC Devices", Revision R, 2017-06-22 | 15 | 2 corrected (datasheet URL, revision); hold current and voltage checked; pin map not published |
| `p_mosfet_dmp3098l` | P-channel MOSFET, −30 V, −3.8 A, SOT-23 | Diodes Incorporated, DS31447 Rev. 8-2, October 2013 | 5 | 1 corrected (revision); maximum ratings, RDS(on) and pin names checked; VGS/VGS(th)/RDS(on) have no schema field; pad numbers not published |
| `smaj15a_tvs` | 400 W unidirectional TVS, 15 V standoff, DO-214AC | Littelfuse, "TVS Diodes, Surface Mount – 400W, SMAJ series", Revised BA. 10/21/20 | 6 | 5 corrected (2 dimensions, 3 breakdown fields); standoff and clamp checked; no nominal breakdown published |
| `lmr33640` | 36 V, 4 A synchronous buck, 400 kHz, HSOIC-8 (DDA) | TI, SNVSB99C, October 2019, revised November 2020 | 44 | 1 corrected (`en` required); the remaining datasheet-backed fields checked (the simulation-set enable/PG fields spot-checked); `pad` pin name carries review finding E-SYNTH-QUAL-017 |
| `lmr38010` | 80 V, 1 A synchronous buck, HSOIC-8 (DDA) | TI, SNVSC73B, January 2022, revised September 2023 | 40 | 1 corrected (description frequency range, 400 → 200 kHz); the remaining datasheet-backed fields checked; no IFB published |
| `l_bourns_srn6045ta_6r8m` | 6.8 µH semi-shielded power inductor | Bourns, "SRN6045TA Series", REV. 06/24 | 4 | no correction; the datasheet-backed fields checked; Isat and DCR live only in the description; pin map not published |
| `ferrite_bead_0603` | 0603 ferrite bead, 600 Ω placeholder | none | — | not published: no MPN, no datasheet, no current rating; gap |
| `tps22918_sot23_6` | 5.5 V, 2 A load switch, SOT-23-6 (DBV) | TI, SLVSD76C, February 2016, revised July 2017 | 30 | 2 corrected (revision in description, CT pin type); the remaining datasheet-backed fields checked; no current limit, OCP or thermal shutdown published |
| `c_electrolytic_smd_8x10` | 47 µF, 50 V aluminium electrolytic, 8 × 10.2 mm | Honor Elec / HONORCAP, "RVT-VT.pdf"; no revision or document number printed (PDF creation 2021-12-06) | 5 | 1 corrected (datasheet URL); values checked; no reverse-voltage rating published |
| `c_generic_1206` | 1206 ceramic placeholder | none | — | not published; the 50 V is unsourced; gap |
| `c_generic_0603` | 0603 MLCC placeholder, "X7R/X5R" | none | — | not published; the 50 V and the dielectric are unsourced; gap |
| `c_generic_0805` | 0805 MLCC placeholder, "X7R/X5R" | none | — | not published; the 50 V and the dielectric are unsourced; gap |

### Corrected registry fields

Thirteen field edits in seven parts. The other five parts have either no
document to contradict them (`ferrite_bead_0603`, the three ceramics) or
nothing the document contradicts (`l_bourns_srn6045ta_6r8m`).

| Part | Field | Old → new | Datasheet page, table |
| ---- | ----- | --------- | --------------------- |
| `polyfuse_2r6a_16v` | `provenance.datasheet_url` | LCSC product page → PTTC PDF | the document itself, 15 pp |
| `polyfuse_2r6a_16v` | `provenance.revision` | "LCSC product page, checked 2026-11-03" → "PTTC SMD1812 HF Series, Revision R, 2017-06-22" | title and footer, pp. 1–15 |
| `p_mosfet_dmp3098l` | `provenance.revision` | "DMP3098L Rev. 08-1" → "DS31447 Rev. 8-2, October 2013" | footer, pp. 1–5 |
| `smaj15a_tvs` | `footprint_dimensions.width_mm` | 6.5 → 5.28 | p. 5, Dimensions, G maximum |
| `smaj15a_tvs` | `footprint_dimensions.height_mm` | 1.8 → 2.79 | p. 5, Dimensions, C maximum |
| `smaj15a_tvs` | `operating_conditions.breakdown_voltage_min_v` | absent → 16.7 | p. 2, Electrical Characteristics |
| `smaj15a_tvs` | `operating_conditions.breakdown_voltage_max_v` | absent → 18.5 | p. 2, Electrical Characteristics |
| `smaj15a_tvs` | `operating_conditions.breakdown_test_current_ma` | absent → 1.0 | p. 2, Electrical Characteristics |
| `lmr33640` | pin `en` `required` | absent → `true` | p. 4, Table 6-1 |
| `lmr38010` | `description` | "400 kHz-2.2 MHz" → "200 kHz-2.2 MHz" | p. 1, Features; p. 4, 7.3 |
| `tps22918_sot23_6` | `description` | "SLVSD76:" → "SLVSD76C (July 2017):" | page headers, pp. 1–22 |
| `tps22918_sot23_6` | pin `ct` `electrical_type` | passive → output | p. 3, Pin Functions; p. 14, 8.3.3 |
| `c_electrolytic_smd_8x10` | `provenance.datasheet_url` | LCSC CDN path (served a 142-byte HTML stub) → LCSC datasheet PDF | the document itself, 5 pp |

No `reviewed_by`, `reviewed_at` or other sign-off field was touched. Every
stamp that already existed predates the correction it would cover, so none
of them is a review of the new values. Two parts have no reviewer
(`polyfuse_2r6a_16v`, `p_mosfet_dmp3098l`), which is why `registry qualify`
blocks them; that is pre-existing.

## Board-level findings

These are claims about the board, checked against the corrected numbers.
They are separate from the registry edits above and none is fixed in this
change.

| # | Claim | Verdict | Arithmetic |
| - | ----- | ------- | ---------- |
| 1 | `F1`'s 16 V rating covers the 12 V input | holds | 16 − 12 = 4 V of margin, 25 %; the rail uses 75 % of the rating |
| 2 | `F1`'s hold current covers the design load | does not hold at 60 °C | 20 + 3.3 + 1.8 = 25.1 W; ÷ 0.90 ÷ 12 V = 2.32 A (2.13 A with `L1` limited to 3.587 A) against 2.60 A at 23 °C, 2.00 A at 60 °C, 1.63 A at 85 °C |
| 3 | `Q1` blocks reverse polarity and passes 12 V at 2.6 A | does not hold | gate tied to drain through `R_G1` → diode-connected; 3.34 V drop typical (2.61–3.61 V across the VGS(th) window), 6.8–9.4 W in a 1.08 W SOT-23; `VIN_PROT` ≈ 8.66 V puts 1.180 V on `U1.EN` against the 1.2 V minimum; reversed, the body diode conducts |
| 4 | `D1` clamps at 24.4 V, below the 38 V LMR33640 absolute maximum | holds | 38 − 24.4 = 13.6 V (36 %); 11.6 V against the 36 V recommended maximum; 30 − 24.4 = 5.6 V against the P-FET's VDSS |
| 5 | `U1`'s input is inside 3.8–36 V | holds, but the board's UVLO does not | 12 V at `J1` is 24 V below 36 V; 8.66 V at the pin is 4.86 V above 3.8 V, yet below the board's own 9.0 V turn-on at full load (defect 1) |
| 6 | The 5 V rail delivers 4 A | does not hold | `L1` is rated Irms 3.60 A; at 4 A the RMS is 4.012 A, 11.4 % over; the largest continuous output is 3.587 A |
| 7 | `U2` and `U3` are inside 4.2–80 V and 1 A | holds at the actual loads | 5 V behind `L_FB1` is 0.8 V above the 4.2 V minimum (less the bead's unknown drop) and 75 V below the maximum; at exactly 1 A the valley is 0.895 / 0.892 A against the 0.9 A low-side minimum (marginal, not a defect) |
| 8 | 33 kΩ programs 800 kHz on `U2`/`U3` | does not hold | RT(kΩ) = 30970 × fSW(kHz)^−1.027 gives 783.9 kHz; 800 is 2.05 % high and appears only inside the ±4 % spread-spectrum span |
| 9 | `L1`–`L3` peaks are below Isat | holds | worst is 4.536 A against 5.70 A, 1.164 A (20.4 %) of margin |
| 10 | `L1` carries 4 A within its RMS rating | does not hold | 4.012 A against 3.60 A, 0.412 A (11.4 %) over; 4.006 A with the post P-FET input |
| 11 | `L_FB1` carries the aux load within its ratings | cannot be checked | no MPN, no datasheet, no current rating; 1.133 A on the 5 V side at the two 1 A ceilings; the LMR38010 EN limit implies DCR ≤ 0.265 Ω |
| 12 | The six `TPS22918` uses are inside 2 A and 5.5 V | holds | worst use 0.5 A is 25 % of 2 A and 43 % of the 105 °C thermal ceiling (1.18 A); drop 29.5 mV at 25 °C and 39.5 mV at 105 °C, 19.8 mW |
| 13 | The USB ports have a 500 mA limit and over-current sensing | does not hold | no current limit is published; `OCS_N1`–`OCS_N4` are tied high through 10 kΩ; a short is bounded only by the switch's thermal ceiling, 3.04 A at 25 °C down to 1.18 A at 105 °C, with no shutoff |
| 14 | `U10` current-limits the HDMI 5 V | does not hold | no current limit is published; the load (about 50 mA, 2.5 % of 2 A) holds, the claim does not; `U10.on` is tied to `+3V3`, so the port cannot be switched |
| 15 | The rail capacitors hold 50 V at 12 V and at the 24.4 V clamp | holds on the declared rating | 50 − 12 = 38 V of margin (the rail is 24 % of the rating); 50 − 24.4 = 25.6 V (the clamp is 48.8 % of the rating); every ceramic's 50 V is unsourced, and `C1` under reverse bias is defect 7 |
| 16 | `C_FF`, `C_FF2` and `C_FF3` provide feedforward | does not hold | each has `p1` on the feedback node and `p2` in no net; all three do nothing |

### The load path in numbers

```
12 V J1 → F1 (2.60 A hold at 23 °C, 2.00 A at 60 °C)
        → Q1 (3.34 V drop at 2.6 A) → VIN_PROT 8.66 V
        → U1 5 V (4 A regulator), L1 (3.60 A Irms, 3.59 A max output)
        → +5V → L_FB1 → U2, U3 (784 kHz, 2 × 1 A)
```

- **Input power at the design ceilings:** 25.1 W out, 27.9 W in at 90 %,
  **2.32 A** from 12 V. With `L1` limited to 3.587 A it is **2.13 A**. Both
  are above the PTC's 2.00 A hold at 60 °C.
- **`Q1`'s drop is the input to everything downstream.** At 2.6 A the
  buck sees 8.66 V; the 63.4 k / 10 k divider puts 1.180 V on `U1.EN`, below
  the 1.2 V minimum. At 0.1 A the drop is about 2.1 V and the converter may
  start, then lose UVLO as the load rises.
- **The 5 V stage's own input current at 4 A** is 20 W ÷ 0.90 ÷ 12 V =
  1.85 A, before the aux stages.
- **`L1`'s ripple** is 1.072 A pp at 12 V in, 400 kHz, so the RMS at 4 A is
  4.012 A and the continuous output ceiling is 3.587 A. The reference module
  already says 3 A.
- **`U2`/`U3`** run at 784 kHz, not 800; their peaks at 1 A are 1.105 and
  1.108 A against Isat 5.70 A.
- **TVS and capacitors:** the 24.4 V clamp is 13.6 V below the buck's 38 V
  absolute maximum and 25.6 V below the 50 V capacitor rating.
- **`TPS22918` thermal ceilings** (TJ = 125 °C, RθJA 183.2 °C/W) are 3.04 A
  at 25 °C, 2.06 A at 70 °C, 1.75 A at 85 °C and 1.18 A at 105 °C. The 2 A
  rating is a 70 °C figure.

## 417 defects

Consolidated from the four area files, deduplicated. Each is a board or
documentation defect, not a registry value; none is fixed in this change.
Line numbers are `qualification/class-d/cm4-carrier/cm4_carrier.synth`
unless another file is named.

1. **`Q1` is a diode-connected pass element, not reverse-polarity
   protection.** Lines 345–353: source on `VIN_FUSED` (input), drain on
   `VIN_PROT` (load), gate through `R_G1` to the drain. Consequences in
   finding 3: a 2.6–3.6 V drop and 6.8–9.4 W in a 1.08 W part at 2.6 A,
   `VIN_PROT` below the board's 9.0 V UVLO at full load, and a forward-biased
   body diode on a reversed supply. Fix: drain on the input, source on the
   load, `R_G1` returned to ground (or a gate driver that pulls the gate
   below the source).

2. **The 5 V rail is labelled 4 A; `L1` is rated 3.60 A.** Line 2
   ("5 V (4 A)"), line 85 ("LMR33640 4 A, 400 kHz"), `README.md` lines 16
   and 74. At 4 A the inductor RMS is 4.012 A, 11.4 % over, and the largest
   continuous output is 3.587 A. Fix: label the rail 3 A (the reference
   module already does) or fit an inductor with a higher Irms.

3. **The 3.3 V and 1.8 V stages are stated as 800 kHz; 33 kΩ programs
   784 kHz.** Line 109; `qualification/class-b/buck/buck.synth` lines 6, 64,
   66; `buck_neg_fb_sw.synth` lines 8, 65, 67; `class-b/buck/README.md`
   lines 24, 52, 53. Equation 2 gives 783.9 kHz; 800 is 2.05 % high and only
   appears inside the ±4 % spread-spectrum span. Fix: say 784 kHz and redo
   the ripple and minimum-inductance arithmetic that quotes 800.

4. **The USB ports have no over-current protection, and two documents say
   they do.** Line 234 claims a "500 mA port limit"; line 236 ties
   `OCS_N1`–`OCS_N4` high through 10 kΩ; line 233 and `README.md` line 19
   claim over-current sensing. The switch publishes no current limit, OCP or
   thermal shutdown. Fix: a current-limited switch with a flag into `OCS_N`,
   or a sense resistor and comparator, and remove the claim either way.

5. **`U10` does not current-limit the HDMI 5 V.** Line 273. The switch has
   no current limit; the HDMI load is far inside 2 A, so only the sentence is
   wrong. `U10.on` is tied to `+3V3` (line 409), so the port is permanently
   on with no control. Fix: reword the note and add an ON control if the
   port is meant to be switchable.

6. **`C_FF`, `C_FF2` and `C_FF3` have one end open.** Lines 79, 102, 124;
   their only nets are `FB_5V`, `FB_3V3` and `FB_1V8` at 363–365, 381–383 and
   396–398, with `p1` on the feedback node and `p2` on nothing. Already
   reported in the previous PR's evidence (`syn-407-power-enable-sim.md`,
   finding 6); recorded here for completeness, not as new. Fix: connect
   `C_FF.p2` to `+5V`, `C_FF2.p2` to `+3V3`, `C_FF3.p2` to `+1V8`.

7. **`C1` is reverse-biased by a reversed input.** `C1.p1` on `VIN_PROT`
   (line 348), `C1.p2` on GND. With `Q1` as wired, a reversed 12 V puts
   `VIN_PROT` at about −10.7 V (12 V less the body diode's 1.26 V maximum),
   and the electrolytic publishes no reverse-voltage rating. A consequence
   of defect 1; the same board fix removes it.

8. **`F1`'s hold current is a 23 °C number, not the board's.** The
   input-protection file records this as a sizing question. At the datasheet
   ceilings the 12 V draw is 2.32 A (2.13 A with `L1`'s limit), against
   2.60 A hold at 23 °C, 2.00 A at 60 °C and 1.63 A at 85 °C. The voltage
   rating holds; the current rating is the tight one. Fix: a higher-hold
   PTC, a lower load ceiling, or a documented ambient limit.

### Numbers resolved across the four files

The four files were written one after another, so their counts move with the
stack. The right-hand column is what this index carries and what this run
saw. Two figures were corrected in the source files during the final review;
the rest are earlier runs of the same command and are named here.

| Number | In the four files | Resolution |
| ------ | ----------------- | ---------- |
| `cargo test -p synth-registry` total | 168 (input), 171 (power), 172 (load), 174 (capacitor) | **174 passed, 0 failed** now. The earlier figures are the same command at earlier commits, not a disagreement about the code. |
| `cargo test -p synth-cli --test cm4_carrier_board` | 7 passed, 1 ignored in the four area files | **8 passed, 0 failed, 2 ignored** now (47 s): the UVLO simulation tests landed after the four audits, and the ERC triage added a second ignored test. The 7/1 figures are earlier runs, not a disagreement. |
| `cargo test -p synth-place` ignored | 14 (power), 13 (load) | **14 ignored, 368 passed** now. The load-switches figure is stale. |
| `TPS22918` current ceiling at 105 °C | 1.17 A in the load-switches file's finding 1; 1.18 A in its finding 2 table | **1.18 A** (1.176 A). The 1.17 A was a truncation; the file now says 1.18 A in both places. |
| Capacitor margin at the 24.4 V clamp | "25.6 V, 48.8 %" in the capacitor table | Both numbers are right but measure different things: **25.6 V is the margin (51.2 % of 50 V)**, **48.8 % is the applied fraction** (24.4 / 50). The table and prose now label them that way. |
| `c_generic_*` naming-file totals | 129 / 52 / 9 (`0603` / `0805` / `1206`) | **130 / 53 / 10** with the same grep today: the audit's own test file names all three ids. The boards are unchanged. |

## Blast radius

`grep -rn '"<part-id>"' --include='*.synth' --include='*.rs'
--include='*.toml'` outside `registry/parts`, excluding `target/` and
`.git/`. The four area files list the same readers. Counts are files
matching those three extensions, so generated KiCad files and JSON reports
are excluded; the committed KiCad schematics embed the ids but are not
sources.

| Part | Change | Boards and fixtures that name it | Scoped check rerun | Result |
| ---- | ------ | -------------------------------- | ------------------ | ------ |
| `polyfuse_2r6a_16v` | 2 provenance fields | `cm4_carrier.synth` (`F1`); 3 files total | `cm4_carrier_board` | 7 passed, 0 failed, 1 ignored |
| `p_mosfet_dmp3098l` | 1 provenance field | `cm4_carrier.synth` (`Q1`); 3 files total | `cm4_carrier_board` | 7 passed, 0 failed, 1 ignored |
| `smaj15a_tvs` | 5 fields | `cm4_carrier.synth` (`D1`); `crates/synth-place/tests/fixtures/fpv_fc.synth` (`D_TVS`); a frozen Class A `reproduce/user-registry` copy; 5 files total | `cm4_carrier_board`; `synth-place` | 7 passed, 0 failed, 1 ignored; 368 passed, 0 failed, 14 ignored |
| `lmr33640` | 1 field | `cm4_carrier.synth` (`U1`); `registry/modules/buck_lmr33640_5v/module.synth` (`U1`); `fpv_fc.synth` (`U_BUCK`); 6 files total | `cm4_carrier_board`; `synth-registry`; `synth-place` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed; 368 passed, 0 failed, 14 ignored |
| `lmr38010` | 1 field | `cm4_carrier.synth` (`U2`, `U3`); `class-b/buck/buck.synth` and `buck_neg_fb_sw.synth` (`U1`); 6 files total | `cm4_carrier_board`; `pin_reconcile` (lowers `buck.synth`); `synth-registry` | 7 passed, 0 failed, 1 ignored; 4 passed, 0 failed; 174 passed, 0 failed |
| `l_bourns_srn6045ta_6r8m` | none | `cm4_carrier.synth` (`L1`–`L3`); the reference module; both Class B buck boards; 6 files total | `cm4_carrier_board`; `synth-registry`; `synth-place` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed; 368 passed, 0 failed, 14 ignored; bytes unchanged |
| `ferrite_bead_0603` | none | `cm4_carrier.synth` (`L_FB1`); `class-b/rtd-afe/rtd_afe.synth`; `class-c/ice40-sdram-node/ice40_sdram_node.synth`; `crates/synth-place/tests/fixtures/rtd_afe.synth`; an ERC fixture; 6 files total | `cm4_carrier_board`; `synth-place` | 7 passed, 0 failed, 1 ignored; 368 passed, 0 failed, 14 ignored |
| `tps22918_sot23_6` | 2 fields | `cm4_carrier.synth` (`U5`–`U8`, `U10`, `U11`); `class-a/protected-power-entry/protected_power_entry.synth` (`U3`); a frozen Class A copy; `crates/synth-registry/tests/class_a_hub_parts.rs`; 6 files total | `cm4_carrier_board`; `synth-registry` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed |
| `c_electrolytic_smd_8x10` | 1 URL | `cm4_carrier.synth` (`C1`); both Class B buck boards; `fpv_fc.synth`; 6 files total | `cm4_carrier_board`; `synth-place`; `synth-registry` | 7 passed, 0 failed, 1 ignored; 368 passed, 0 failed, 14 ignored; 174 passed, 0 failed |
| `c_generic_1206` | none | `class-a/protected-power-entry`, both Class B buck boards, `cm4_carrier.synth`; the two modules; a frozen Class A copy; a place fixture; 10 files total | `cm4_carrier_board`; `synth-registry`; `synth-place` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed; 368 passed, 0 failed, 14 ignored; bytes unchanged |
| `c_generic_0603` | none | 9 boards (`class-a/{i2c-sensor-node, negative-broken-mcu-board, protected-power-entry}`, `class-b/{buck, buck_neg_fb_sw, rtd-afe, usb-uart}`, `class-c/ice40-sdram-node`, `class-d/cm4-carrier`), a module, examples, fixtures; 130 files total | `cm4_carrier_board`; `synth-registry`; `synth-place` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed; 368 passed, 0 failed, 14 ignored; bytes unchanged |
| `c_generic_0805` | none | 4 boards (`class-a/i2c-sensor-node`, `class-b/rtd-afe`, `class-c/ice40-sdram-node`, `class-d/cm4-carrier`), 3 modules, examples, fixtures; 53 files total | `cm4_carrier_board`; `synth-registry`; `synth-place` | 7 passed, 0 failed, 1 ignored; 174 passed, 0 failed; 368 passed, 0 failed, 14 ignored; bytes unchanged |

The frozen `reproduce/user-registry` copies are Class A reproduction evidence;
no board or test here loads them, and they were not edited.

Not rerun here: the `synth validate` checks on the Class B buck boards, the
ice40 board and the rtd-afe board that the power-conversion and capacitor
files record. Those runs followed the corrections in this branch; the part
bytes have not changed since, and the crate-wide and board tests above cover
the same parts. The CM4 board's own full `synth validate` now finishes (1 to
9 minutes, 85 diagnostics triaged in
`syn-407-cm4-carrier-erc-triage.md`), so `cm4_carrier_board` is its scoped
check.

## Not audited

Out of scope and named so the scope is honest:

- **Connectors:** `J1`, `J_USB1`/`J_USB2`, `J_SD`, `J_ETH`, `J_CM4A`/`J_CM4B`,
  both 22-pin FFC connectors, the 40-pin GPIO header, the fan header,
  `J_VREF`.
- **USB hub:** `U4` (USB2514B) and its crystal and bias network.
- **HDMI:** `U9` and the DDC level shifters, the HDMI ESD arrays and the
  connector-side pull-ups.
- **RTC:** `U12` (PCF85063) and its crystal.
- **ESD arrays:** every `PRTR5V0U2X` and the other TVS arrays.
- **Crystals:** `Y1`, `Y2`.
- **LEDs, resistors, test points, mounting holes:** every instance.

The two gap classes are in scope but cannot be audited:

- **`ferrite_bead_0603`** has no MPN, no manufacturer, no datasheet, no
  current rating and no DCR. The "600 Ω" is an impedance at 100 MHz with
  nothing to convert it, and the "50 V" has no source. Its aux-rail current
  (finding 11) cannot be checked, so the 600 Ω claim is unverified and the
  DCR limit from the LMR38010's EN rating stays a requirement. `registry
  qualify` reports E-SYNTH-QUAL-009.
- **`c_generic_1206`, `c_generic_0603`, `c_generic_0805`** have no
  manufacturer, MPN or datasheet; the 50 V and the "X7R/X5R" dielectric are
  placeholders. Every ceramic derating verdict in this pass is conditional
  on that unsourced 50 V, and the board sets neither `dielectric` nor
  `voltage`, so `E-SYNTH-CAP-001` declines on all 59 capacitor instances —
  an abstention, not a pass. `registry qualify` reports E-SYNTH-QUAL-009 on
  each.

## Other gaps and notes

- **No schema fields** for Isat, DCR, RON, VGS(th), RDS(on), current
  limits, switching frequency, CT, QOD, capacitance, ESR or ripple. Those
  values live in the four area files and, where the description carries
  them, in the pinned test.
- **Symbols:** `lmr38010` has no `kicad_symbol`; `lmr33640`'s `pad` pin
  triggers E-SYNTH-QUAL-017; the P-FET names
  `Transistor_FET:Si2301CDS`. The input-protection file records that the
  installed KiCad library has `Si2319CDS` instead; in this run KiCad was not
  on the path, so `registry qualify` reports `symbol_pin_coverage` as
  unknown. All are library/design choices, not datasheet values.
- **The TVS's `datasheet_url` is the Littelfuse product page**, not a PDF
  link, and its comment block still reasons about an MP2307 (26 V absolute
  maximum) that is not on this board. The values were corrected; the comment
  was not rewritten.
- **The PTC's time-to-trip at the board's fault current is not
  established**: the datasheet gives 5.00 s maximum at 8.00 A, not a curve
  value for this design.
- **The electrolytic has no reverse-voltage rating** and the repository has
  no electrolytic derating policy; the 50 % figures are the ceramic rule
  applied as a comparison.
- **The electrolytic's ripple share is not established**: 0.91 A RMS total
  at 4 A out, but the split needs an ESR the document does not publish.
- **`reviewed_by` was not touched** on any part. The two empty stamps block
  `polyfuse_2r6a_16v` and `p_mosfet_dmp3098l`; the existing stamps do not
  cover the corrections made here.
- **Noticed while indexing, outside the four files:** `class-b/buck/README.md`
  line 93 still cites **SNVSBM3B** for the LMR38010; the audited PDF header
  is **SNVSC73B**. Not fixed here and not counted as one of the 417 items.

## Commands and counts

Run from the repository root with an empty data home, one cargo command at a
time and `cargo clean` after each build or test.

```sh
export XDG_DATA_HOME=/tmp/xdg-empty
mkdir -p "$XDG_DATA_HOME"
cd /home/steve/work/synth-407-datasheets

cargo test -p synth-registry
#   174 passed, 0 failed across 11 targets
#   (113 unit, 61 integration, 0 doc-tests)
cargo clean
cargo test -p synth-cli --test cm4_carrier_board
#   7 passed, 0 failed, 1 ignored (169.62 s)
cargo clean
cargo test -p synth-place
#   368 passed, 0 failed, 14 ignored (20 test targets)
cargo clean
cargo test -p synth-kicad --test pin_reconcile
#   4 passed, 0 failed
cargo clean
cargo fmt --all -- --check
#   exit 0
cargo clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings
#   exit 0, no warnings (3 m 07 s from clean)
```

`registry qualify` on each part with a registry entry (all twelve):

| Part | Result |
| ---- | ------ |
| `polyfuse_2r6a_16v` | blocked: E-SYNTH-QUAL-008 (no reviewer) |
| `p_mosfet_dmp3098l` | blocked: E-SYNTH-QUAL-008; `symbol_pin_coverage` unknown (Si2301CDS unreadable) |
| `smaj15a_tvs` | qualified |
| `lmr33640` | qualified; review E-SYNTH-QUAL-017 (`pad` on pad 9) |
| `lmr38010` | qualified |
| `l_bourns_srn6045ta_6r8m` | qualified; review E-SYNTH-QUAL-017 (`p1`/`p2` on pads 1/2) |
| `ferrite_bead_0603` | qualified; review E-SYNTH-QUAL-009 (no datasheet URL) |
| `tps22918_sot23_6` | qualified |
| `c_electrolytic_smd_8x10` | qualified |
| `c_generic_1206` | qualified; review E-SYNTH-QUAL-009 |
| `c_generic_0603` | qualified; review E-SYNTH-QUAL-009 |
| `c_generic_0805` | qualified; review E-SYNTH-QUAL-009 |

A review finding is reported, not fatal: the ten qualified parts pass. The
two blocked parts are blocked on the reviewer field only, which is a human
gate and is left alone.

## PR inputs

- **Title:** `SYN-407 - CM4 carrier qualification: UVLO sim, power-path datasheet audit, ERC triage`
- **Base branch:** `syn-407-cm4-carrier` (stacked on PR 417; retarget to `main` after 417 merges)
- **Head branch:** `syn-407-qualification`
- **Diff:** the power-path audit is seven registry part files under
  `registry/parts/`, `crates/synth-registry/tests/class_d_power_path_parts.rs`,
  and this evidence set. The full branch also carries the UVLO testbench,
  the ERC triage and the CM4 board source edits.
- **Nothing was pushed.** No PR exists. No merge was performed.

## What this does not prove

- No measurement and no simulation of the converters, the switches or the
  protection chain. Every number is read from a PDF or computed from those
  numbers; no board was powered, no transient applied and no short tested.
- The P-FET dissipation is a square-law fit to the datasheet's typical
  RDS(on) at VGS = −10 V; the lower bound (1.0 V × 2.6 A = 2.6 W) does not
  depend on it. The thermal rises are steady-state arithmetic on the
  datasheet's test boards, not a thermal simulation.
- The USB, HDMI and SD load figures are external standards or assumptions,
  not read from a PDF in this pass.
- The ceramic capacitors' 50 V is a placeholder, so every ceramic margin
  above is conditional on a rating nobody has verified.
- The CM4 board's full `synth validate` is triaged in its own evidence file,
  not here; its scoped evidence for these registry edits is the board test.
- The fuse derating uses the datasheet chart, not a measured board ambient.
