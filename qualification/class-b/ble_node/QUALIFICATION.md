# Qualification record: BLE environment node (#365)

This file records what was measured on the exported board and what was
checked against datasheets. It is not a qualification sign-off.
`reports/release.json` says `production_status: production` and
`release_ready: true` with no overrides: the seven new Murata parts are now
reviewed against their datasheets (see Parts), so the export no longer needs
`--allow-unverified-parts`. Its own `gate_scope` says that verdict covers
only Synth's routing and export gates; it is not a fabrication approval.
Every review gate below that needs a person is open, and
`qualification.json` keeps `qualified: false`.

Nothing has been fabricated, powered or RF-measured.

## Toolchain and evidence

- KiCad 10.0.8 (`kicad-cli`, `pcbnew`), KiCadRoutingTools `ebc832a` (v0.24.2).
  The corpus pin moved from `9399bfb` to `ebc832a` in this change (CI and
  `qualification/matrix.toml`): at `9399bfb`, `qfn_fanout` leaves U1's
  inner-ring balls unescaped and the route is rejected.
- The package was exported from the source in this directory with:

  ```
  synth export-kicad qualification/class-b/ble_node/ble_node.synth \
    --router kicad-routing-tools --strict-registry \
    --user-registry qualification/class-b/ble_node/reproduce/user-registry \
    --validate-erc --pnp --gerbers --drill --step
  ```

  The KiCad DRC and ERC reports are `kicad-cli pcb drc --severity-all
  --refill-zones --schematic-parity` and `kicad-cli sch erc --severity-all`
  on that export; the images use `kicad-cli pcb render` and
  `sch export pdf`, as `class-b/rtd-afe/check.sh` does.
- Evidence verdict `READY`, design hash `a4447731be7ebbc1…`
  (`reports/evidence.json`). `kicad/` holds the routed board as exported,
  with the 3D model paths rewritten to `${KICAD10_3DMODEL_DIR}` so it opens on
  other machines. `SHA256SUMS` covers every file here.
- Qualification matrix: the `ble-node` row now runs
  (`expect = "pass"`, `user_registry = "reproduce/user-registry"`).
  `scripts/run_qualification_matrix.py --only ble-node` at `ebc832a`:
  verdict `pass`, DRC routed by kicad-routing-tools, 0 errors, 0 unconnected,
  3 warnings, design source verified against `SHA256SUMS`.

## Checks

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | 0 errors, 17 warnings, 2 info | `reports/ble_node.validate.txt`; dispositioned below |
| KiCad DRC, `--severity-all --refill-zones` | 0 errors, 0 unconnected, 3 warnings | `reports/ble_node.kicad-drc.json`; the warnings are `silk_over_copper` on U2's stock outline |
| KiCad schematic parity (names) | 63 `net_conflict`; none is a connection | dispositioned below |
| KiCad ERC, all severities | 0 errors, 2 warnings | `reports/ble_node.kicad-erc.json`; dispositioned below |
| Board reopens | `pcbnew.LoadBoard` loads 39 footprints | |
| Synth routing | 23 of 23 nets routed, 260 segments, 62 vias | `reports/ble_node.routing.json` |
| Synth signal integrity | 8 advisories, 0 blocking | `reports/release.json`; listed below |
| Synth DFM (advisory, JLC profile) | 0 solder-mask, 0 THT-to-SMD; silkscreen and via-spacing findings dispositioned below | `reports/evidence.json` |

### Parity dispositions

- 61 `net_conflict` items are pins the board leaves without a net that the
  schematic names `unconnected-(…)`: 45 unused nRF52840 GPIOs, DCC and DEC2,
  J1 SBU1/SBU2, the LP5907 NC pin, E1 pad 2 and the four TPD4E05U06 NC pins
  (6, 7, 9, 10).
- 8 are `Footprint J1` items: USB-C pins (A2/A3/A10/A11/B2/B3/B10/B11) that are
  in KiCad's stock receptacle symbol and not on the USB2-only HRO
  TYPE-C-31-M-12 footprint.

### ERC disposition

- `pin_to_pin` on U2 SDO (bidirectional) and a PWR_FLAG: SDO is strapped to
  GND to select I2C address 0x76 (BME280 datasheet, I2C interface); intended.
- `lib_symbol_mismatch` on `D_ESD`: the schematic's embedded TPD4E05U06DQA
  symbol differs from the installed library copy in fields only; the pins
  match the netlist.

### Synth validate dispositions

| Diagnostic | Count | Disposition |
| --- | --- | --- |
| E-SYNTH-ESD-001 no reverse-polarity protection on VBUS | 1 | Accepted for this node: the USB-C plug is keyed and cannot reverse VBUS. |
| E-SYNTH-SCHEM-003 decoupling separation | 11 | Schematic-sheet spacing only. On the board every decoupling cap is at its ball (table below). |
| E-SYNTH-SCHEM-004 / -005 | 2 | Schematic readability advisories. |
| W-SYNTH-THERMAL-002 | 2 | U1 and the LP5907 dissipate tens of milliwatts; not estimated. |
| W-SYNTH-ANOMALY-001 | 1 | Advisory. |

The CC1/CC2 ESD finding and the two "no distributor identity" findings of
the previous revision are gone: CC now goes through the ESD array and the
RF inductors have MPNs.

## Antenna and keepout

- Johanson 2450AT43F0100 datasheet: pad 1 is the feed, pad 2 is NC; E1 pad 2
  is left unconnected (the registry calls the pin `gnd`; see defects). Body
  6.0 x 2.0 mm, land 7.0 mm long.
- E1 is now at the physical board edge. The board is a 44.5 x 49 mm main
  body with a 10 x 10 mm tab (x 44.5 to 54.5, y 19 to 29) that carries only
  E1 and its feed, as in Johanson's mounting drawing (10 mm no-ground region
  at the board end). The outline is drawn by
  `ble_node.placement.layout.toml`; E1 is at (49.0, 24.0), its land runs
  x 45.5 to 52.5.
- Copper past the main body, measured with `pcbnew` after a zone refill:
  only the `ANT_FEED` track on F.Cu and E1's two pads. The GND pour on all
  four layers stops 1.10 mm from the land; the drawing asks for 1.0 mm.
- Keepouts (13 mm circles centred at (57.3, 24.0)): In1.Cu, In2.Cu and B.Cu
  refuse tracks, vias and pour; F.Cu refuses pour and every net but
  `ANT_FEED`. The first export, with the circle at 57.5, measured 0.90 mm
  because KiCad fills against a polygon inscribed in the circle; the 0.2 mm
  move is what restored the 1.0 mm.
- The datasheet asks for a shunt-series-shunt pi between the line and the
  antenna and gives 0.8 pF shunt / 5.6 nH series for its evaluation board,
  noting the values differ on a customer PCB. `C_AM1` 0.8 pF, `L_AM1` 5.6 nH
  and an unpopulated `C_AM2` slot are fitted.
- **Open: VNA tuning.** The match values are the evaluation-board start
  point. They must be re-tuned with a VNA on a built board, and the RF
  review must sign off the layout, before the 50 ohm calculation below is
  treated as evidence of a matched antenna.

## The 50 ohm feed

The RF nets (`ANT_NRF` U1.ANT to L_RF1, `RF_FEED` through the Nordic match to
the antenna pi, `ANT_FEED` to E1 pad 1) are an F.Cu microstrip over the top
prepreg to the In1.Cu ground plane. `RF50` declares `impedance 50ohm` and no
width.

The stackup is now JLCPCB's JLC04161H-3313, as published on
jlcpcb.com/impedance: 0.035 mm outer copper, 0.0994 mm 3313 prepreg
(er 4.1), 0.0152 mm inner copper, 1.265 mm core (er 4.6). The previous
revision assumed a 0.1 mm, er 4.3 prepreg that JLC does not list.

IPC-2141 microstrip, with h = 0.0994 mm, t = 0.035 mm, er = 4.1:

```
Z0 = 87 / sqrt(er + 1.41) * ln(5.98 h / (0.8 w + t))
   = 37.06 * ln(0.5944 / (0.8 w + 0.035))
Z0 = 50 ohm  ->  0.8 w + 0.035 = 0.5944 / e^(50/37.06) = 0.1542 mm
             ->  w = 0.1490 mm
```

Synth derives the same value from the declared stackup. It is written to the
`RF50` class in `kicad/ble_node.kicad_pro` (`track_width` 0.14905 mm) and
every routed track on the three RF nets is 0.1491 mm on F.Cu, measured from
the board. The class clearance is 0.2 mm. IPC-2141 is an approximation:
check the width with JLC's impedance calculator when ordering, and order with
the JLC04161H-3313 stackup and impedance control, or the width is wrong.

## nRF52840 against PS v1.1 configuration 3

Configuration 3 (Table 152): VDD from an external regulator, VDDH N/A, DC/DC
converters off, USB on. Values from Table 153 (v1.1 column). Distance is pad
centre to the nearest U1 ball centre on the same net, measured on the board:

| Function | Nordic | This board | Pad to ball |
| --- | --- | --- | --- |
| VDD A22 / AD14 / AD23 (C12, C7, C8) | 100 nF X7R 0402 | `C_VDD_A22`, `C_VDD_AD14`, `C_VDD_AD23` 100 nF 0402 | 2.0 / 2.7 / 2.8 mm |
| VDD B1 (C14) | 1.0 uF X7R 0603 | `C_VDD_B1` 1 uF 0603 | 4.3 mm |
| VDD W1 (C6) | 4.7 uF X7R 0603 | `C_VDD_W1` 4.7 uF 0603 | 3.9 mm |
| DEC1 (C5) | 100 nF | `C_DEC1` 100 nF | 2.7 mm |
| DEC3 (C11) | 100 pF NP0 | `C_DEC3` 100 pF C0G (GRM1555C1H101JA01D) | 3.1 mm |
| DEC4 + DEC6 tied (C15) | 1.0 uF X7R 0603 | `C_DEC4` 1 uF 0603 on B5, E24 joined | 2.9 mm |
| DEC5 (C9) | 820 pF NP0 | `C_DEC5` 820 pF C0G (GRM1555C1H821JA01J) | 1.8 mm |
| DECUSB (C20) | 4.7 uF X7R 0603 | `C_DECUSB` 4.7 uF 0603 | 4.3 mm |
| VBUS (C21) | 4.7 uF X7S 0603 | `C_NRF_VBUS` 4.7 uF 0603 | 4.4 mm |
| DCC, DEC2 | not connected | open | |
| VDDH, DCCH | tied to VDD | tied to `VDD_NRF` | |
| VSS, VSS_PA, exposed pad | ground | `GND` | |
| ANT match (C3, L1, C4) | 0.8 pF, 4.7 nH, 0.5 pF | `C_RF1` 0.8 pF C0G, `L_RF1` 4.7 nH +/-0.1 nH, `C_RF2` 0.5 pF C0G | `C_RF1` 2.2 mm |
| HFXO (X1, C1/C2) | 32 MHz CL 8 pF, 12 pF NP0 | ABM11W CL 8 pF, `C_XTAL1`/`C_XTAL2` 12 pF C0G (GJM1555C1H120JB01D) | X1 3.1 mm |

Crystal load: CL = (C + Cpcb + Cpin) / 2 with Cpin = 3 pF (PS HFXO table).
For CL = 8 pF, C + Cpcb = 13 pF, so 12 pF with about 1 pF of stray, as Nordic
uses. The optional 32.768 kHz crystal (X2) and the optional 4.7 ohm VBUS
resistor are not fitted; firmware must use the internal LFRC.

The placement sidecar pins these parts; left to `near` hints the placer had
put them 8 to 21 mm away.

Signal-integrity advisories (W-SYNTH-DRC-016, no ground return via within
0.8 mm of a layer change), by location: (31.8, 11.7) and (32.6, 10.3) beside
the ESD array (CC1 and USB_DP), DEC3 at (32.8, 23.0), DEC4_DEC6 at
(28.0, 21.8), DECUSB at (28.0, 31.5) and (28.0, 27.8), NRESET at
(30.0, 27.8) and XC2 at (36.0, 18.5). All are DC, low-frequency or
12 Mbit/s nets except XC2; the XC2 via belongs to the RF/SI review.

## USB

USB 2.0 full speed (12 Mbit/s). D+/D- run from J1 (both rows joined) to
U1 AD6/AD4. No impedance control is applied: at full speed the edge rate
does not need it, and the tracks are short.

ESD: the two PESD5V0S1BA diodes are replaced by one TI TPD4E05U06 (`D_ESD`,
USON-10) at J1, on D+ (ch1), D- (ch2), CC1 (ch3) and CC2 (ch4). From the TI
datasheet (SLVSBO7O): IO capacitance 0.5 pF typical, reverse working voltage
5.5 V, IEC 61000-4-2 +/-12 kV contact and +/-15 kV air; TI positions it for
USB 3.0 and HDMI 2.0 lines, which are far more capacitance-sensitive than a
12 Mbit/s full-speed pair. The previous PESD5V0S1BA line capacitance was
never verified, which is why the part changed.

CC1/CC2 disposition: protected by the same array. CC carries only the 5.1k
sink pull-downs (at most VBUS-level on a fault pin), within the 5.5 V
working voltage.

Open for the USB review: the full-speed capacitance budget itself is not
quoted here from the USB 2.0 specification; the reviewer should confirm
0.5 pF per line against it.

## Fabrication

- Stackup: JLC04161H-3313 (above). Order with that stackup selected and
  impedance control; the 50 ohm width depends on it.
- `requires via_in_pad`, manufacturer `jlc-filled-via`. Five vias sit in
  pads: U1 balls D23 (DEC3), AC5 (DECUSB) and AC13 (nRESET) and U2 pad 2,
  all 0.46 / 0.20 mm, and X1 pad 3 (0.6 / 0.3 mm). They need epoxy-filled,
  capped vias (JLC's POFV). JLC's POFV guide says the fill works on vias of
  0.15 to 0.55 mm, which covers 0.20 and 0.30 mm. POFV is free on 6+ layer
  boards; JLC's own news post says 4-layer POFV is charged. **Open:** confirm
  4-layer POFV availability and price, and the stackup, on a JLC quote. That
  needs a person with a JLC account; it has not been done.
- 54.6 x 49.1 mm overall, 4 layers, 62 vias, 260 track segments.

### DFM dispositions

Synth's DFM check, against the JLC profile (`reports/evidence.json`):

| Finding | Count | Disposition |
| --- | --- | --- |
| solder_mask_opening (danger) | 0 | Was 19. They were USON-10 and 0402 mask slivers measured at exactly the 0.1 mm floor, reported through rounding; fixed in the DFM check (defect 2 below). |
| tht_to_smd (danger) | 0 | Moved the CC resistors and the ESD array clear of J1's shield pins. |
| silk_to_pad (danger) | 51 | 48 are KiCad's stock 0402 capacitor silk, 0.100 mm from its pads (12 parts x 4); 3 are the stock Bosch LGA-8 outline on U2 (0.040 to 0.049 mm). JLC's minimum is 0.15 mm and JLC's CAM clips silk inside that buffer. Editing stock footprints would raise KiCad `lib_footprint_mismatch`, so they stay stock. |
| silk_to_hole (danger) | 14 | Router vias under silk lines (8 directly under, 6 within 0.15 mm). JLC clips silk over holes; nothing is lost but those line segments. |
| silk_line_width (warning) | 103 | KiCad stock 0.12 mm silk lines against a 0.15 mm preference; JLC prints 0.12 mm lines. |
| pad_to_pad (warning) | 6 | Escape vias 0.145 to 0.148 mm from U1 balls (EP, F23, AC11, AC15) under the 0.15 mm warning line. KiCad DRC, at the board's 0.127 mm clearance, is clean. |
| pth_to_trace (warning) | 2 | Tracks 0.257 mm from a via hole against a 0.28 mm preference; above JLC's 4-layer minimum and DRC-clean. |
| silk text not measured | 36 | Reported by the checker as unmeasured, not as findings. |

Three reference labels (`C_XTAL2`, `C_DEC5`, `C_AM1`) are hidden. The
labeller put them up to 9 mm from their parts or against the antenna tab's
root; the CPL carries every designator. KiCad DRC's three remaining
warnings are `silk_over_copper` on U2's stock LGA-8 outline, the same
stock-footprint silk as the U2 `silk_to_pad` findings.

## Parts

| Ref | Part (MPN) | Datasheet check | Status |
| --- | --- | --- | --- |
| U1 | Nordic nRF52840-QIAA | Pin map against the PS v1.1 aQFN-73 ball list (registry); config 3 supply and decoupling as tabled above; VBUS 4.35 to 5.5 V, VDD 1.7 to 3.6 V | checked |
| U_LDO | TI LP5907MFX-3.3 | 5.5 V max input (registry operating conditions) fed from 5 V VBUS, 250 mA; 1 uF in and out; NC pin open | checked |
| J1 | HRO TYPE-C-31-M-12 | USB2-only 16-pin receptacle; VBUS/GND/D+/D- groups joined, CC1/CC2 5.1k to GND (sink) | checked |
| D_ESD | TI TPD4E05U06DQAR | 4-channel, 0.5 pF, 5.5 V VRWM, USON-10; pins against SLVSBO7O | checked |
| L_FB1 | Murata BLM18AG601SN1D | 600 ohm at 100 MHz, 0603 | checked |
| X1 | Abracon ABM11W-32.0000MHZ-8 | 32 MHz, CL 8 pF, 2016 4-pad; pads 1/3 crystal, 2/4 ground | checked |
| E1 | Johanson 2450AT43F0100E | 2.4 to 2.5 GHz, 50 ohm, pad 1 feed, pad 2 NC | checked; match needs tuning |
| U2 | Bosch BME280 | VDD 1.71 to 3.6 V; CSB high and SDO low select I2C 0x76 | checked |
| J_SWD | Harwin M20-9990546 | 1x5 2.54 mm header | checked |
| SW_RESET | C&K PTS645SM43SMTR92 LFS | SPST tactile, SMD | checked |
| C_RF1, C_AM1 | Murata GJM1555C1HR80WB01D (LCSC C88902) | 0.8 pF +/-0.05 pF, C0G, 50 V, 0402 | MPN chosen; reviewed 2026-12-07 |
| C_RF2 | Murata GJM1555C1HR50WB01D (LCSC C76912) | 0.5 pF +/-0.05 pF, C0G, 50 V, 0402 | MPN chosen; reviewed 2026-12-07 |
| C_XTAL1, C_XTAL2 | Murata GJM1555C1H120JB01D (LCSC C85875) | 12 pF +/-5 %, C0G, 50 V, 0402 | MPN chosen; reviewed 2026-12-07 |
| C_DEC3 | Murata GRM1555C1H101JA01D (LCSC C77177) | 100 pF +/-5 %, C0G, 50 V, 0402 | MPN chosen; reviewed 2026-12-07 |
| C_DEC5 | Murata GRM1555C1H821JA01J (LCSC C2169145) | 820 pF +/-5 %, C0G, 50 V, 0402 | MPN chosen; reviewed 2026-12-07 |
| L_RF1 | Murata LQG15HS4N7B02D (LCSC C162543) | 4.7 nH +/-0.1 nH (+/-2.1 %), multilayer high-frequency, 0402 | MPN chosen; reviewed 2026-12-07 |
| L_AM1 | Murata LQG15HS5N6B02D (LCSC C162545) | 5.6 nH +/-0.1 nH (+/-1.8 %), multilayer high-frequency, 0402 | MPN chosen; reviewed 2026-12-07 |
| C_AM2 | generic 0402 footprint, **DNP** (`dnp` in the source, excluded from the BOM and CPL) | value set by VNA tuning | DNP until tuning |
| C_VDD_A22, C_VDD_AD14, C_VDD_AD23, C_DEC1 | Samsung CL05B104KO5NNNC (LCSC C1525) | 100 nF +/-10 %, X7R, 16 V, 0402; VDD_NRF 3.3 V and DEC1 0.9 V | sourced; reviewed 2026-12-07 |
| C_SENS, C_RESET | Samsung CL10B104KB8NNNC (LCSC C1591) | 100 nF +/-10 %, X7R, 50 V, 0603; 3.3 V | sourced; reviewed 2026-12-07 |
| C_LDO_IN, C_LDO_OUT, C_VDD_B1, C_DEC4 | Samsung CL10A105KB8NNNC (LCSC C15849) | 1 uF +/-10 %, X5R, 50 V, 0603; VBUS 5 V at most | sourced; reviewed 2026-12-07 |
| C_NRF_VBUS, C_DECUSB, C_VDD_W1 | Samsung CL10A475KO8NNNC (LCSC C19666) | 4.7 uF +/-10 %, X5R, 16 V, 0603; VBUS 5 V at most (3.2x margin); X5R DC bias lowers the effective value on VBUS, accepted for bulk decoupling | sourced; reviewed 2026-12-07 |
| C_VBUS | Samsung CL21A106KAYNNNE (LCSC C15850) | 10 uF +/-10 %, X5R, 25 V, 0805; VBUS 5 V | sourced; reviewed 2026-12-07 |
| R_RESET | UNI-ROYAL 0603WAF1002T5E (LCSC C25804) | 10 kohm +/-1 %, 100 mW, 0603 | sourced; reviewed 2026-12-07 |
| R_I2C_SCL, R_I2C_SDA | UNI-ROYAL 0603WAF4701T5E (LCSC C23162) | 4.7 kohm +/-1 %, 100 mW, 0603 | sourced; reviewed 2026-12-07 |
| R_CC1, R_CC2 | UNI-ROYAL 0603WAF5101T5E (LCSC C23186) | 5.1 kohm +/-1 %, 100 mW, 0603; inside Type-C's 5.1 kohm +/-20 % Rd | sourced; reviewed 2026-12-07 |

The populated generic passives now name these parts through package
registry entries in `reproduce/user-registry/` (`c_samsung_*`,
`r_uniroyal_*`), each with `reviewed_by = "rodneyosodo"`. Each was checked
against its LCSC listing and the manufacturer's part-numbering scheme (size,
dielectric, value, tolerance and voltage codes), and its rail against the
rating. All are two-terminal and non-polar on KiCad's stock IPC-7351 lands,
the same footprints the generic parts used, so the route is unchanged.

The seven Murata parts live in `reproduce/user-registry/` with
`reviewed_by = "rodneyosodo"`, `reviewed_at = "2026-12-07"`. Each was checked
against Murata's own document, as LCSC serves it for that part number:

| Part | Murata document | Checked |
| --- | --- | --- |
| GJM1555C1HR50WB01D | reference sheet GJM1555C1HR50WB01_ | 0.5 pF +/-0.05 pF (W), C0G 0+/-30 ppm/C, DC 50 V, -55 to 125 C |
| GRM1555C1H101JA01D | reference sheet GRM1555C1H101JA01_ | 100 pF +/-5 % (J), C0G, DC 50 V, -55 to 125 C |
| GRM1555C1H821JA01J | reference sheet GRM1555C1H821JA01_ | 820 pF +/-5 % (J), C0G, DC 50 V; J = 330 mm reel |
| GJM1555C1H120JB01D | C02E catalog, GJM part list | 12 pF +/-5 %, C0G, DC 50 V, T 0.55 mm max |
| GJM1555C1HR80WB01D | GJM catalog, GJM part list | 0.80 pF +/-0.05 pF, C0G, DC 50 V |
| LQG15HS4N7B02D | O05E catalog, LQG15HS_02 list | 4.7 nH +/-0.1 nH (B), Q 8 min at 100 MHz, 700 mA, 0.16 ohm, SRF 6 GHz |
| LQG15HS5N6B02D | O05E catalog, LQG15HS_02 list | 5.6 nH +/-0.1 nH (B), Q 8 min at 100 MHz, 650 mA, 0.18 ohm, SRF 4.5 GHz |

- **Package and pins.** Every body is 1.0 x 0.5 x 0.5 mm (+/-0.05), 1005 /
  0402. All seven are two-terminal and non-polar, so pins 1 and 2 may land on
  either electrode: no pin permutation is possible.
- **Lands.** The board uses KiCad's stock 0402 lands. They are close to
  Murata's recommendation, slightly larger outward:

  | | Gap | Pad length / overall | Pad width |
  | --- | --- | --- | --- |
  | Murata GJM/GRM15 reflow (body +/-0.05) | 0.3 to 0.5 | 0.35 to 0.45 each | 0.4 to 0.6 |
  | Murata GJM15 RF table | 0.4 | 1.5 overall | 0.5 |
  | KiCad `C_0402_1005Metric` | 0.40 | 0.56 each, 1.52 overall | 0.62 |
  | Murata LQG15H | 0.4 | 1.4 to 1.5 overall | 0.5 to 0.6 |
  | KiCad `L_0402_1005Metric` | 0.38 | 1.56 overall | 0.64 |

  Accepted: gap and overall length match within 0.06 mm, and the extra land
  is the IPC-7351 nominal fillet. Murata notes an LQG's Q is highest when the
  land does not project past the electrode; the small excess is part of what
  the open VNA tuning absorbs.
- The Nordic table asks for +/-5 % inductors; both are +/-0.1 nH (+/-2.1 %
  and +/-1.8 %). Murata's thinner LQP15MN thin-film series was not used
  because DigiKey lists it obsolete.

The parts stay in the package's user registry rather than `registry/parts/`;
moving them into the shipped registry is a separate change.

## Synth defects found and fixed

Each has a test:

1. A corridor keepout (`allow "NET"`) let the ground pour through: the
   exported rule area refused tracks and vias but allowed copper pour, so
   GND filled under the antenna. It now refuses pour unless the allowed net
   is itself a poured net (`crates/synth-kicad/src/pcb.rs`).
2. The DFM solder-mask check reported slivers exactly at the 0.1 mm floor as
   under it, through nanometre rounding; it now allows a 1 nm measuring
   tolerance (`crates/synth-drc/src/dfm.rs`).

Earlier in this PR's history, in the companion tooling PR: the netclass
impedance width not reaching the `.kicad_pro`, perimeter-escape stubs under
the track floor, aQFN inner-ring escape, top-row net labels shorting, USB-C
pad-group fan-out on every part, and DNP footprints not marked.

Not fixed here, for follow-up issues: an unmatched `keepout` name is skipped
silently; the RF-003 guidance and DIFF-002 disagree about single-ended
impedance targets; the `ant_chip_2g4` registry entry names the antenna's NC
pad `gnd`; a source `outline W x H` fails fixed-outline placement
(PLACE-002) on this board, so the outline is drawn by the sidecar instead;
sidecar label offsets do not land where `dx`/`dy` say.

## Status: NOT QUALIFIED

Open gates:

- RF review and VNA tuning of the antenna pi on a built board.
- JLC quote confirming JLC04161H-3313 with impedance control and 4-layer
  POFV.
- USB review of the 0.5 pF ESD capacitance against the full-speed budget.
- Bring-up.

The component review is not in this list: every populated part now has a
sourced MPN checked against its datasheet or listing (see Parts), signed
off by rodneyosodo on 2026-12-07. `C_AM2` stays DNP until VNA tuning sets
its value.
