# Qualification record: BLE environment node (#365)

This file records what was measured on the exported board and what was
checked against datasheets. It is not a qualification sign-off.
`reports/release.json` says `production_status: production` and
`release_ready: true`; its own `gate_scope` says those cover only Synth's
routing and export gates. Every review gate below that needs a person is
open, and `qualification.json` keeps `qualified: false`.

Nothing has been fabricated, powered or RF-measured.

## Toolchain and evidence

- KiCad 10.0.8 (`kicad-cli`, `pcbnew`), KiCadRoutingTools `ebc832a` (v0.24.2).
  At the corpus-pinned `9399bfb`, `qfn_fanout` leaves U1's inner-ring balls
  unescaped and the route is rejected; the matrix row records that and stays
  unrun until the pin moves.
- Synth from `main` plus the fixes in the companion tooling PR (see Synth
  defects). The package was exported from the source in this directory with:

  ```
  synth export-kicad qualification/class-b/ble_node/ble_node.synth \
    --router kicad-routing-tools --strict-registry \
    --allow-unverified-parts --validate-erc --pnp --gerbers --drill
  ```

- Evidence verdict `READY`, design hash `dc2fb5769b447f2d…`
  (`reports/evidence.json`). `kicad/` holds the routed board as exported,
  with the 3D model paths rewritten to `${KICAD10_3DMODEL_DIR}` so it opens on
  other machines. `SHA256SUMS` covers every file here.

## Checks

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | 0 errors, 21 warnings | `reports/ble_node.validate.txt`; dispositioned below |
| KiCad DRC, `--severity-all --refill-zones` | 0 errors, 0 unconnected, 3 warnings | `reports/ble_node.kicad-drc.json`; the warnings are `silk_over_copper` on U2's own outline |
| Schematic/board connectivity | identical | netlist of `kicad/ble_node.kicad_sch` against `pcbnew` pad nets: 130 netted pads, 23 nets, no pad on a different net in either |
| KiCad schematic parity (names, fields) | 66 `net_conflict`, 8 field mismatches; none is a connection | dispositioned below |
| KiCad ERC, all severities | 0 errors, 1 warning | `reports/ble_node.kicad-erc.json`; dispositioned below |
| Board reopens | `pcbnew.LoadBoard` loads 40 footprints | |
| Synth routing | 23 of 23 nets routed | `reports/ble_node.routing.json` |
| Synth signal integrity | 5 advisories, 0 blocking | `reports/release.json`; listed below |
| Synth DFM (advisory) | pad_to_pad warning 8, pth_to_trace warning 3, silk_to_pad danger 51, silk_to_hole danger 15, solder_mask_opening danger 19, silk line width 106 | `reports/evidence.json`; silkscreen and mask clean-up not done |

### Parity dispositions

- 51 `net_conflict` items are pins the board leaves without a net that the
  schematic names `unconnected-(…)`: 45 unused nRF52840 GPIOs, DCC and DEC2,
  J1 SBU1/SBU2, the LP5907 NC pin and E1 pad 2.
- 7 `net_conflict` items are `CC1`, `CC2` and `ANT_FEED` written as sheet-local
  labels (`/CC1`); the members match.
- 8 `net_conflict` items are USB-C pins (A2/A3/A10/A11/B2/B3/B10/B11) that are
  in KiCad's stock receptacle symbol and not on the USB2-only HRO
  TYPE-C-31-M-12 footprint.
- 8 field mismatches: the schematic carries the registry datasheet URL and
  the board's `Datasheet` field is empty.

### ERC disposition

- `pin_to_pin` on U2 SDO (bidirectional) and a PWR_FLAG: SDO is strapped to
  GND to select I2C address 0x76 (BME280 datasheet, I2C interface); intended.

### Synth validate dispositions

| Diagnostic | Count | Disposition |
| --- | --- | --- |
| E-SYNTH-ESD-001 no ESD on CC1/CC2 | 2 | Open. CC carries only the 5.1k pull-downs; add a TVS array if the enclosure exposes the port to field ESD. |
| E-SYNTH-ESD-001 no reverse-polarity protection on VBUS | 1 | Accepted for this node: the USB-C plug is keyed and cannot reverse VBUS. |
| E-SYNTH-SCHEM-003 decoupling separation | 11 | Schematic-sheet spacing only. On the board every decoupling cap is at its ball (table below). |
| E-SYNTH-SCHEM-004 / -005 | 2 | Schematic readability advisories. |
| W-SYNTH-SUPPLY-002 no distributor identity | 2 | Open: `L_RF1` and `L_AM1` are generic 0402 inductors (component review). |
| W-SYNTH-THERMAL-002 | 2 | U1 and the LP5907 dissipate tens of milliwatts; not estimated. |
| W-SYNTH-ANOMALY-001 | 1 | Advisory. |

## The 50 ohm feed

The RF nets (`ANT_NRF` U1.ANT to L_RF1, `RF_FEED` through the Nordic match to
the antenna pi, `ANT_FEED` to E1 pad 1) are an F.Cu microstrip over the
0.1 mm prepreg to the In1.Cu ground plane. `RF50` declares `impedance 50ohm`
and no width; each net is also given a 50 ohm single-ended target, so
E-SYNTH-RF-003 no longer fires.

IPC-2141 microstrip, with h = 0.100 mm, t = 0.035 mm, er = 4.3:

```
Z0 = 87 / sqrt(er + 1.41) * ln(5.98 h / (0.8 w + t))
   = 36.41 * ln(0.598 / (0.8 w + 0.035))
Z0 = 50 ohm  ->  0.8 w + 0.035 = 0.598 / e^(50/36.41) = 0.1515 mm
             ->  w = 0.1456 mm
```

Synth derives the same value from the declared stackup. It is written to the
`RF50` class in `kicad/ble_node.kicad_pro` (`track_width` 0.14556714 mm) and
every routed track on the three RF nets is 0.1456 mm on F.Cu, measured with
`pcbnew`. The class clearance is 0.2 mm. The width only holds if the fab
builds the 0.1 mm, er 4.3 prepreg; JLCPCB's stackup has not been confirmed.

## Antenna and keepout

- Johanson 2450AT43F0100 datasheet: pad 1 is the feed, pad 2 is NC; E1 pad 2
  is left unconnected (the registry calls the pin `gnd`; see defects).
- The datasheet asks for a shunt-series-shunt pi between the line and the
  antenna and gives 0.8 pF shunt / 5.6 nH series for its evaluation board,
  noting the values differ on a customer PCB. `C_AM1` 0.8 pF, `L_AM1` 5.6 nH
  and an unpopulated `C_AM2` slot are fitted; **the values need re-tuning
  with a VNA on this board**.
- Exported rule areas (no tracks, vias or pour): a 4 mm circle on In1.Cu,
  In2.Cu and B.Cu centred on E1 (47.35, 24.0), and a 4 mm F.Cu circle centred
  1.5 mm past it (48.85, 24.0) so the feed can reach pad 1.
- Open: E1 is 11.7 mm inside the right board edge, with board and the CC
  resistors beyond it. Johanson's layout puts the antenna at the edge with
  no copper past it. Move it to the edge or cut the board back before an RF
  build.

## nRF52840 against PS v1.1 configuration 3

Configuration 3 (Table 152): VDD from an external regulator, VDDH N/A, DC/DC
converters off, USB on. Values from Table 153 (v1.1 column):

| Function | Nordic | This board | Pad to ball |
| --- | --- | --- | --- |
| VDD A22 / AD14 / AD23 (C12, C7, C8) | 100 nF X7R 0402 | `C_VDD_A22`, `C_VDD_AD14`, `C_VDD_AD23` 100 nF 0402 | 2.0 / 1.8 / 1.8 mm |
| VDD B1 (C14) | 1.0 uF X7R 0603 | `C_VDD_B1` 1 uF 0603 | 3.1 mm |
| VDD W1 (C6) | 4.7 uF X7R 0603 | `C_VDD_W1` 4.7 uF 0603 | 5.0 mm |
| DEC1 (C5) | 100 nF | `C_DEC1` 100 nF | 1.8 mm |
| DEC3 (C11) | 100 pF NP0 | `C_DEC3` 100 pF | 3.1 mm |
| DEC4 + DEC6 tied (C15) | 1.0 uF X7R 0603 | `C_DEC4` 1 uF 0603 on B5, E24 joined | 3.0 mm |
| DEC5 (C9) | 820 pF NP0 | `C_DEC5` 820 pF | 1.8 mm |
| DECUSB (C20) | 4.7 uF X7R 0603 | `C_DECUSB` 4.7 uF 0603 | 2.8 mm |
| VBUS (C21) | 4.7 uF X7S 0603 | `C_NRF_VBUS` 4.7 uF 0603 | 5.3 mm |
| DCC, DEC2 | not connected | open | |
| VDDH, DCCH | tied to VDD | tied to `VDD_NRF` | |
| VSS, VSS_PA, exposed pad | ground | `GND` | |
| ANT match (C3, L1, C4) | 0.8 pF, 4.7 nH, 0.5 pF | `C_RF1`, `L_RF1`, `C_RF2` | `C_RF1` 2.3 mm |
| HFXO (X1, C1/C2) | 32 MHz CL 8 pF, 12 pF NP0 | ABM11W CL 8 pF, 12 pF | X1 3.1 mm |

Crystal load: CL = (C + Cpcb + Cpin) / 2 with Cpin = 3 pF (PS HFXO table).
For CL = 8 pF, C + Cpcb = 13 pF, so 12 pF with about 1 pF of stray, as Nordic
uses. The optional 32.768 kHz crystal (X2) and the optional 4.7 ohm VBUS
resistor are not fitted; firmware must use the internal LFRC.

The placement sidecar pins these parts; left to `near` hints the placer had
put them 8 to 21 mm away. The DEC4/DEC6 net is 10.0 mm of track because it
joins two balls on opposite sides.

Signal-integrity advisories (W-SYNTH-DRC-016, no ground return via within
0.8 mm of a layer change): DEC3 at (32.8, 23.0), DECUSB at (28.0, 31.5) and
(28.0, 27.8), NRESET at (30.0, 27.8) and XC2 at (36.0, 18.5). These are
low-frequency or DC nets except XC2; review the XC2 via in the RF/SI review.

## USB

USB 2.0 full speed (12 Mbit/s). D+/D- run from J1 (both rows joined) through
PESD5V0S1BA TVS diodes to U1 AD6/AD4. No impedance control is applied: at
full speed the edge rate does not need it, and the tracks are short. The
PESD5V0S1BA's line capacitance has not been checked against the full-speed
limit; do that in the USB review.

## Fabrication

- `requires via_in_pad`, manufacturer `jlc-filled-via`: U1's inner-ring ball
  AC13 (nRESET) leaves through a 0.46 / 0.20 mm via in the ball, which needs
  resin-filled, capped vias. JLCPCB confirmation pending.
- 70 vias, 242 track segments, 59.1 x 49.1 mm, 4 layers.
- Silkscreen and mask DFM advisories above are not cleaned up.

## Per-part datasheet review

| Ref | Part (MPN) | Datasheet check | Status |
| --- | --- | --- | --- |
| U1 | Nordic nRF52840-QIAA | Pin map against the PS v1.1 aQFN-73 ball list (registry); config 3 supply and decoupling as tabled above; VBUS 4.35 to 5.5 V, VDD 1.7 to 3.6 V | checked |
| U_LDO | TI LP5907MFX-3.3 | 5.5 V max input (registry operating conditions) fed from 5 V VBUS, 250 mA; 1 uF in and out; NC pin open | checked |
| J1 | HRO TYPE-C-31-M-12 | USB2-only 16-pin receptacle; VBUS/GND/D+/D- groups joined, CC1/CC2 5.1k to GND (sink) | checked |
| D_ESD_DP/DN | Nexperia PESD5V0S1BA,115 | 5 V bidirectional TVS, SOD-323 | checked |
| L_FB1 | Murata BLM18AG601SN1D | 600 ohm at 100 MHz, 0603 | checked |
| X1 | Abracon ABM11W-32.0000MHZ-8 | 32 MHz, CL 8 pF, 2016 4-pad; pads 1/3 crystal, 2/4 ground | checked |
| E1 | Johanson 2450AT43F0100E | 2.4 to 2.5 GHz, 50 ohm, pad 1 feed, pad 2 NC | checked; match needs tuning |
| U2 | Bosch BME280 | VDD 1.71 to 3.6 V; CSB high and SDO low select I2C 0x76 | checked |
| J_SWD | Harwin M20-9990546 | 1x5 2.54 mm header | checked |
| SW_RESET | C&K PTS645SM43SMTR92 LFS | SPST tactile, SMD | checked |
| C_RF1, C_RF2, C_AM1, C_AM2, C_XTAL1/2, C_DEC3, C_DEC5 | generic 0402 | **Open:** must be NP0/C0G (Nordic table 153); the generic BOM line reads "X7R/X5R" and has no MPN | open |
| L_RF1, L_AM1 | generic 0402 | **Open:** must be high-frequency chip inductors, +/-5 % (Nordic table 153); no MPN | open |
| other R/C | generic 0402/0603/0805 | values per Nordic table and LP5907/BME280 datasheets; no MPN | open for sourcing |

## Synth defects found and fixed

Each is a commit in the companion tooling PR, with a test:

1. A netclass `impedance` target's derived width was not written to the
   `.kicad_pro` class (it exported 0.2 mm); KiCad reads classes from there.
2. KiCadRoutingTools' perimeter escape drew stubs at 0.1 mm, under the
   board's track floor.
3. Synth treats the aQFN-73 as a grid array but `bga_fanout` refuses it, so
   its inner-ring balls (nRESET) could not escape; they now escape through
   `qfn_fanout` with a via in the ball.
4. Net labels on a row of top-edge pins at 2.54 mm pitch shorted each other in
   the schematic (DEC3/DEC4/DEC5/DECUSB merged into VDD_NRF).
5. The USB-C pad-group fan-out ran on every part, putting U1's unused ball
   A12 on VDD_NRF in copper.
6. A `dnp` part's footprint was not marked do-not-populate on the board.

Not fixed here, for follow-up issues: an unmatched `keepout` name is skipped
silently; the RF-003 guidance and DIFF-002 disagree about single-ended
impedance targets; the `ant_chip_2g4` registry entry names the antenna's NC
pad `gnd`.

## Status: NOT QUALIFIED

Open gates: RF review and VNA tuning, antenna edge placement, fabrication
confirmation (stackup and filled via-in-pad), component sourcing (NP0 and RF
inductor MPNs), USB review, silkscreen/mask clean-up, bring-up.
