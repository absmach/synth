# SYN-407 CM4 carrier: input protection evidence

> **Board revision.** The board-level findings in this file were written against 417 commit `52c508f2`. The fixes since then are listed in [syn-407-power-path-datasheets.md](syn-407-power-path-datasheets.md#status-after-the-417-fixes); the registry-field tables are unaffected.

Scope: the 12 V input protection chain of
`qualification/class-d/cm4-carrier/cm4_carrier.synth`: `F1` the PTC fuse,
`Q1` the P-channel MOSFET and `D1` the TVS. Each registry field is compared
with the manufacturer datasheet read from the PDF; the board's three claims
about these parts are checked with arithmetic. Other power-path parts are
audited separately.

## Documents

| Part | Document | Revision | Pages read |
| ---- | -------- | -------- | ---------- |
| `polyfuse_2r6a_16v` | PTTC (Polytronics Technology Corp.), "SMD1812 HF Series Surface Mount PTC Devices" | Revision R, 2017/06/22, 15 pp | 3 (electrical characteristics), 4 (term definitions), 6 (thermal derating), 10 (dimensions), 15 (part-number system) |
| `p_mosfet_dmp3098l` | Diodes Incorporated, DMP3098L, document DS31447 | Rev. 8-2, October 2013, 5 pp | 1 (product summary, pin configuration, ordering), 2 (maximum ratings, thermal, electrical), 4 (SOT-23 outline) |
| `smaj15a_tvs` | Littelfuse, "TVS Diodes, Surface Mount – 400W, SMAJ series" | Revised BA. 10/21/20, 6 pp | 1 (maximum ratings), 2 (electrical characteristics), 5 (DO-214AC dimensions) |

The PTTC file was downloaded from the manufacturer at
`https://www.pttc.com.tw/files/Products/OCP/PPTC/SMD/file/Data%20Sheet%20for%20SMD1812%20Series%20(Rev.%20R).pdf`;
the bytes served there are identical to the audited copy
(SHA-256 `fd56e0378b967ec7daa02fb91dd4e63a7af641e09f650d4fe795f2da44d25197`).
The Diodes link in the P-FET's provenance likewise serves the audited PDF
unchanged (SHA-256 `63ed7e3b1baeffab7278f50472161759e4c2db18f25bdf321e1ea2b05c51b215`).
Page numbers are the printed `Page: N of 15` footers where present.

The Littelfuse URL in the registry is the product page, not a PDF link. The
asset document it points at now serves **Revised GD. 12/02/25 V.1**; the
SMAJ15A row there is identical to BA. 10/21/20 (15.0 / 16.70 / 18.50 V at
1 mA / 24.4 V at 16.4 A), so the audited values survive the revision. The
audited copy is the BA revision, the one this evidence cites.

## Registry audit

Verdicts: **corrected** (registry disagreed with the datasheet and changed),
**checked** (agrees, unchanged), **not published** (the datasheet has no such
value), **design choice** (not a datasheet number). Values are the PDF's,
not a distributor's.

### PTC fuse (`registry/parts/protection/polyfuse_2r6a_16v.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "2.6 A hold, 16 V, 1812" | Ihold 2.60 A, Vmax 16 Vdc, 1812 body | 3, Electrical Characteristics; 10, Physical Dimensions | checked |
| `mpn` | `SMD1812P260TF/16` | SMD1812P260TF/16 row; `/16` = 16 V special rating | 3; 15, Part Number System | checked |
| `kicad_footprint` | `Fuse:Fuse_1812_4532Metric` | 1812 body, A 4.54…4.90 mm, B 3.16…3.50 mm | 10, Physical Dimensions | checked |
| `footprint_dimensions.width_mm` | 4.5 | 1812 nominal; the /16 body's A minimum is 4.54 mm | 10, Physical Dimensions | design choice — 0.04 mm below the A minimum, but this is the series nominal the named KiCad land pattern uses; noted, not changed |
| `footprint_dimensions.height_mm` | 3.2 | B 3.16…3.50 mm | 10 | checked |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.max_voltage_v` | 16.0 | Vmax 16 Vdc | 3, Electrical Characteristics | checked |
| `operating_conditions.max_current_ma` | 2600 | Ihold 2.60 A at 23 °C still air | 3, Electrical Characteristics; 4, note on terms | checked |
| pins `p1`, `p2` | passive, required | no pin table for a two-terminal PPTC | — | not published |
| `provenance.datasheet_url` | `https://www.lcsc.com/product-detail/C438899.html` → PTTC PDF URL above | document itself | — | corrected |
| `provenance.revision` | "LCSC product page, checked 2026-11-03" → "PTTC SMD1812 HF Series, Revision R, 2017-06-22" | title and footer | 1…15 | corrected |
| `provenance.reviewed_by` | empty | — | — | untouched |

Not compared: `id`, `kind`, `version`, `lifecycle`, `lcsc_pn` (distributor
reference), `kicad_symbol`, `provenance.source`.

### P-channel MOSFET (`registry/parts/transistors/p_mosfet_dmp3098l.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "-30 V, -3.8 A, SOT-23, Vgs ±20 V, Rds(on) 56 mΩ at -10 V" | VDSS -30 V; ID -3.8 A; VGSS ±20 V; RDS(on) 56 mΩ typ at VGS = -10 V | 2, Maximum Ratings and Electrical Characteristics | checked — the 56 mΩ is the typical value; the maximum is 70 mΩ |
| `mpn` | `DMP3098L-7` | DMP3098L-7, SOT23 | 1, Ordering Information | checked |
| `kicad_footprint` | `Package_TO_SOT_SMD:SOT-23` | SOT-23 | 1, Mechanical Data; 4, Package Outline | checked |
| `footprint_dimensions` | 3.0 × 1.4 mm | H 2.80…3.00, B 1.20…1.40 mm | 4, Package Outline | checked — maxima |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.min_voltage_v` | 0.0 | not published as a window | — | design choice (magnitude of VDS) |
| `operating_conditions.max_voltage_v` | 30.0 | VDSS -30 V | 2, Maximum Ratings | checked |
| `operating_conditions.max_current_ma` | 3800 | ID -3.8 A at TA = +25 °C | 2, Maximum Ratings | checked — -2.9 A at TA = +70 °C |
| pins `g`/`s`/`d` | 1/2/3, input/passive/passive | pin configuration names G, S, D; DS31447 prints no pad numbers | 1, Pin Configuration | names checked; numbers are the SOT-23 convention, types are a design choice |
| `provenance.datasheet_url` | Diodes PDF | document itself | — | checked |
| `provenance.revision` | "DMP3098L Rev. 08-1" → "DS31447 Rev. 8-2, October 2013" | footer | 1…5 | corrected |
| `provenance.reviewed_by` | empty | — | — | untouched |

Not compared: `id`, `kind`, `version`, `lifecycle`, `lcsc_pn`,
`kicad_symbol`, `provenance.source`. There is no schema field for VGS,
VGS(th) or RDS(on); those values are in the board-level section below.

### TVS (`registry/parts/protection/smaj15a_tvs.synth.toml`)

| Field | Registry old → new | Datasheet | Page, table | Verdict |
| ----- | ------------------ | --------- | ----------- | ------- |
| `description` | "400 W unidirectional, 15 V standoff, 24.4 V clamp, DO-214AC" | PPPM 400 W single die; VR 15.0 V; VC 24.4 V; DO-214AC | 1, Maximum Ratings; 2, Electrical Characteristics; 5, Physical Specifications | checked |
| `mpn` | `SMAJ15A` | SMAJ15A row | 2, Electrical Characteristics | checked |
| `kicad_footprint` | `Diode_SMD:D_SMA` | DO-214AC (SMA) | 5, Dimensions | checked |
| `footprint_dimensions` | 6.5 × 1.8 mm → 5.28 × 2.79 mm | G 4.800…5.280 mm overall length; C 2.400…2.790 mm body height | 5, Dimensions | corrected — 6.5 × 1.8 matches no published dimension (1.8 mm is below the 2.4 mm body minimum); replaced by the maximum extents |
| `courtyard_margin_mm` | 0.25 | not published | — | design choice |
| `operating_conditions.max_voltage_v` | 15.0 | VR 15.0 V | 2, Electrical Characteristics | checked |
| `breakdown_voltage_min_v` | absent → 16.7 | VBR 16.70 V min at IT = 1 mA | 2, Electrical Characteristics | corrected |
| `breakdown_voltage_max_v` | absent → 18.5 | VBR 18.50 V max at IT = 1 mA | 2, Electrical Characteristics | corrected |
| `breakdown_test_current_ma` | absent → 1.0 | IT 1 mA | 2, Electrical Characteristics | corrected |
| `breakdown_voltage_v` | absent | no nominal is published, only the window | 2, Electrical Characteristics | checked absent — not invented |
| pins `cathode`/`anode` | 1/2, passive | unidirectional, colour band denotes cathode | 5, Physical Specifications | checked; numbers are the DO-214AC convention, types are a design choice |
| `provenance.datasheet_url` | Littelfuse product page | document itself | — | unchanged — the page serves this PDF, but it is not a PDF link |
| `provenance.reviewed_by`, `reviewed_at` | `synth-seed-review`, 2026-11-13 | — | — | untouched — the stamp predates the fields added here |

Not compared: `id`, `kind`, `version`, `lifecycle`, `kicad_symbol`,
`provenance.source`. The part has no `lcsc_pn`.

## Board-level findings

### 1. Fuse 16 V rating against the 12 V input — holds

`J1.p1` is +12 V and `F1.p1` sits on it (`VIN_12V`); `F1.p2` feeds `Q1.s`
(`VIN_FUSED`). The PTC's Vmax is the maximum voltage it can withstand at
rated current (page 4). 16 V − 12 V = **4 V margin, 25 %**; the rail uses
75 % of the rating. Holds.

The current rating is the tighter one. Ihold is 2.60 A at 23 °C only; the
thermal derating chart (page 6) gives 2.00 A at 60 °C, 1.85 A at 70 °C and
1.63 A at 85 °C. The 5 V stage alone is rated 4 A, which is
20 W ÷ 12 V ÷ 0.90 ≈ **1.85 A** from the input at 90 % efficiency, before
the 3.3 V and 1.8 V stages. A full-load input current above 2.0 A is
therefore outside the 60 °C hold current. The registry's 2600 mA is the
23 °C datasheet value and is correct; the derating is a board sizing
question for 417, not a registry error.

Observation: the TVS clamps at up to 24.4 V downstream, so a fault that
trips the PTC and holds it off while the clamp conducts puts more than the
PTC's 16 V across it. The 16 V rating covers the 12 V steady state, not a
tripped fault at the clamp.

### 2. P-FET at 12 V and 2.6 A — does not hold

The nets (`cm4_carrier.synth` lines 343–353):

- `VIN_FUSED`: `F1.p2, Q1.s` — the source is on the *input* side.
- `VIN_PROT`: `Q1.d, R_G1.p1, D1.cathode, C1.p1, …, U1.vin` — the drain is
  on the *load* side.
- `VIN_GATE`: `Q1.g, R_G1.p2` — the gate has one connection, a 100 kΩ
  resistor to the drain. Nothing ties it to ground or to the source.

So at DC `V(g) = V(d)`: the gate is tied to the drain and the part is
diode-connected, not switched.

**Vgs.** The board never applies a fixed gate-source voltage. In forward
conduction the part settles where `Vsg = Vsd`; in reverse polarity the gate
sits at the load potential (≈ 0 V) and the source at −12 V, so Vgs = +12 V.
Both are inside the ±20 V VGSS maximum (page 2). But the gate is never
pulled below the source, so the VGS(th) window of **−1.0 / −1.8 / −2.1 V**
at ID = −250 µA (page 2, Electrical Characteristics) is not a drive level
here — it is the drop the part needs before it conducts at all.

**Rds(on) and dissipation.** RDS(on) is 56 mΩ typ, 70 mΩ max at
VGS = −10 V, ID = −3.8 A. The gate never reaches −10 V, so that number does
not describe this circuit. Diode-connected, the drop is at least
|VGS(th)| = 1.0 V, i.e. **1.0 V × 2.6 A = 2.6 W** — already 2.4× the
1.08 W total power dissipation (page 2, Thermal Characteristics). Fitting
the datasheet's 56 mΩ at −10 V to a square law gives, across the threshold
window:

| VGS(th) | Drop at 2.6 A | Dissipation | Junction rise (115 °C/W) |
| ------- | ------------- | ----------- | ------------------------ |
| −1.0 V (min) | 2.61 V | 6.8 W | 780 °C |
| −1.8 V (typ) | 3.34 V | 8.7 W | 1000 °C |
| −2.1 V (max) | 3.61 V | 9.4 W | 1080 °C |

The datasheet's own Fig. 1, Typical Output Characteristics (page 3), puts the
diode-connected locus (VGS = −VDS) at about VDS = 3 V, ID ≈ 2.2 A for the
VGS = −3.0 V curve: ≈ 6.6 W. That is the same operating point the fit above
gives, read off the graph instead of modelled.

Driven properly at VGS = −10 V the same part carries 2.6 A at
2.6² × 0.070 = **0.47 W**, a 54 °C rise, inside its rating. The part is
adequate; the wiring is not.

**Consequence for the buck.** `VIN_PROT` = 12 V − 3.34 V ≈ **8.66 V** at
2.6 A. The UVLO divider (63.4 k / 10 k) puts 8.66 × 0.1362 = **1.180 V** on
`U1.EN`, below the LMR33640's 1.2 V minimum rising threshold (SNVSB99C 7.5,
page 6). At full load the 5 V converter does not start; at light load the
drop is smaller (≈ 2.1 V at 0.1 A) and it may start, then lose the UVLO as
the load rises. The board's 9.0 V UVLO was designed against a pass element
that drops millivolts, not volts.

**Vds.** Forward drop 3.3 V; 12 V in reverse; against the TVS clamp
24.4 V. The 30 V VDSS leaves **5.6 V** against the clamp. Not the failure.

**Reverse polarity.** The body diode's anode is the drain and its cathode
the source (page 1, Equivalent Circuit; VSD = −1.26 V max at IS = −2.7 A,
page 2, confirms the polarity). With the source on the input, a reversed
supply forward-biases that diode through the load to ground, so the part
conducts instead of blocking. The gate, tied to the drain, sees Vgs = +12 V
and keeps the channel off, but the diode carries the current. Reverse-
polarity protection does not work as wired.

### 3. "D1 clamps at 24.4 V, below the 38 V LMR33640 absolute maximum" — holds

- SMAJ15A maximum clamping voltage VC = 24.4 V at IPP = 16.4 A (page 2,
  Electrical Characteristics). It is a maximum at the full 10/1000 µs pulse
  current; at lower currents the clamp sits between VBR max 18.5 V and
  24.4 V.
- LMR33640 VIN to PGND absolute maximum 38 V (SNVSB99C 7.1, page 5). The
  recommended operating maximum is 36 V (SNVSB99C 7.3, page 5).
- 38 V − 24.4 V = **13.6 V margin (36 %)** against the absolute maximum;
  36 V − 24.4 V = **11.6 V** against the recommended maximum. Holds.
- The 12 V rail is 80 % of the 15 V standoff; VBR min 16.70 V is above it,
  so the TVS does not conduct at 12 V. Leakage is ≤ 1 µA at VR (page 2).
- P-FET VDSS margin against the same clamp: 30 V − 24.4 V = **5.6 V**.

## 417 defects (not fixed here)

1. **`Q1` does not provide reverse-polarity protection, and is a
   diode-connected pass element in normal operation.** The source is on the
   input, the drain on the load and the gate tied to the drain through
   `R_G1` (`cm4_carrier.synth` lines 343–353). Consequences, with the
   arithmetic above: a 2.6–3.6 V drop and 6.8–9.4 W in a 1.08 W SOT-23 in
   normal operation; `VIN_PROT` ≈ 8.66 V at 2.6 A, below the board's own
   9.0 V UVLO; and in reverse polarity the body diode is forward-biased so
   the board's return path is fed from the reversed input. Not a registry
   value and not a part choice: the part meets its ratings when driven at
   VGS = −10 V. The board fix is to put the drain on the input and the
   source on the load, with `R_G1` returned to ground (or to drive the gate
   below the source with a controller). That is a board change, owned by
   417.

## Gaps and notes

- The PTC has no pin table; its two-terminal pin map is not published.
- The PTC's time-to-trip at the board's fault current is not established:
  the datasheet gives 5.00 s maximum at 8.00 A (page 3), not a curve value
  for this design.
- The P-FET's `kicad_symbol` is `Transistor_FET:Si2301CDS`, which the
  installed KiCad 10 library does not contain (the library has
  `Si2319CDS`). `registry qualify` therefore reports `symbol_pin_coverage`
  as `unknown`. Not changed: choosing a symbol is a design decision outside
  this audit.
- The registry has no field for VGS(th), RDS(on) or VGS on a transistor, so
  the test file cannot pin them; `operating_conditions.max_power_mw` exists
  but is unset, so the PD limit is checked here only.
- The TVS has no `lcsc_pn`; its `datasheet_url` is the Littelfuse product
  page rather than a PDF link, and was left as it was.
- The TVS's comment block still reasons about an MP2307 (`26 V` absolute
  maximum, `23 V` operating) that is not on this board. On this board the
  downstream part is the LMR33640 at 38 V. The comment is not rewritten
  here; only the values it guards were corrected.
- `reviewed_by` is empty on the fuse and the P-FET, so `registry qualify`
  reports `E-SYNTH-QUAL-008` for both — pre-existing, and not set here.
  The TVS keeps `reviewed_by = "synth-seed-review"` and
  `reviewed_at = "2026-11-13"` untouched; that stamp predates the breakdown
  fields added here, so its `qualified` verdict does not cover them.

## Blast radius

| Part | Used by | Scoped test | Result |
| ---- | ------- | ----------- | ------ |
| `polyfuse_2r6a_16v` | `qualification/class-d/cm4-carrier/cm4_carrier.synth` (`F1`) | `cargo test -p synth-cli --test cm4_carrier_board` | 7 passed, 0 failed, 1 ignored (pre-existing slow export) |
| `p_mosfet_dmp3098l` | same board (`Q1`) | same | 7 passed, 0 failed, 1 ignored |
| `smaj15a_tvs` | same board (`D1`); `crates/synth-place/tests/fixtures/fpv_fc.synth` (`D_TVS`) | `cargo test -p synth-cli --test cm4_carrier_board`; `cargo test -p synth-place` | 7 passed, 0 failed, 1 ignored; 368 passed, 0 failed |
| all three | the registry | `cargo test -p synth-registry` | 168 passed, 0 failed (11 test targets) |

`qualification/class-a/protected-power-entry/reproduce/user-registry/` holds
an older copy of this part from a reproduction run; the class-a board itself
names `smaj13a_tvs`, so no board there reads the audited part and its tests
are not part of this change. No other `.synth`, `.rs` or `.toml` references
the three ids.

## Commands

Run from the repository root with `XDG_DATA_HOME=/tmp/xdg-empty`.

```sh
cargo test -p synth-registry            # 168 passed, 0 failed (11 test targets)
cargo test -p synth-cli --test cm4_carrier_board
                                        # 7 passed, 0 failed, 1 ignored
cargo test -p synth-place               # 368 passed, 0 failed
cargo fmt --all -- --check              # clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings
                                        # clean
cargo run -p synth-cli -- registry qualify --part smaj15a_tvs
                                        # 1 qualified
cargo run -p synth-cli -- registry qualify --part polyfuse_2r6a_16v
                                        # 1 blocked: E-SYNTH-QUAL-008, no reviewer
cargo run -p synth-cli -- registry qualify --part p_mosfet_dmp3098l
                                        # 1 blocked: E-SYNTH-QUAL-008, no reviewer;
                                        # symbol_pin_coverage unknown (Si2301CDS)
```

The new acceptance test is
`crates/synth-registry/tests/class_d_power_path_parts.rs`; it loads the
registry through `synth_registry::load_dir` and every assertion names its
document, table and page.

## What this does not prove

- No measurement. Every number above is read from a PDF or computed from
  those numbers; nothing was bench-tested or simulated.
- The P-FET dissipation estimate is a square-law fit to the datasheet's
  typical RDS(on) at VGS = −10 V. The lower bound (1.0 V × 2.6 A = 2.6 W)
  does not depend on the fit; the 2.6–3.6 V range and the junction-rise
  column do. The datasheet's own PD and RθJA are used only as limits.
- The junction-rise figures are steady-state DC at TA = 25 °C on the
  datasheet's 2 oz, 0.5 in² copper pads, t ≤ 5 s. They are not a thermal
  simulation, and they do not model the fuse or the board.
- No input tolerance: the arithmetic uses 12.0 V and 2.6 A nominal.
- No surge or ESD testing: 24.4 V is the datasheet's specified maximum
  clamp at 16.4 A, not a measured transient.
- The fuse derating uses the datasheet chart at 23…85 °C, not a measured
  board ambient.
