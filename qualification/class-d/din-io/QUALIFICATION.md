# Qualification record: DIN-rail 24 V I/O module (SYN-409)

This file is the honest record of the current revision. It is not a
qualification sign-off. `qualified.json` stays `qualified: false`.

## Check matrix

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | pass, 0 errors | `reports/validate.txt` |
| Source gate inside `synth check` | pass | `reports/check.json` (`gates[source]`) |
| FastRoute routing | fail: 40 connected, 28 open | `reports/check.json` (`stages.drc.result.statistics`) |
| KiCadRoutingTools | timeout at 1200 s | `reports/krt-timeout.txt` |
| `synth check` verdict | NOT_READY | `reports/check.json` |
| KiCad PCB DRC | not run on a complete route | no delivered routed board |
| KiCad schematic ERC | not re-run for this revision | see open items |
| Fabrication/DFM | not run | no routed board |

The open nets include `+3V3`, `AI1_BUF`, `DI1_IN`..`DI8_NODE`, `DO1_SW`,
`DO1_OUT`, `DO2_SW`, `DO2_OUT`, `DO3_SW`, `FB_5V`, `NRST`, `PG_5V`,
`RS485_B`, `RS485_DE`, `RT_5V`, `SWCLK`, `SWDIO` and `UART_RX`. They are
listed in full in `reports/check.json`. The routing is not release evidence.

## Derating (manual, not tool-verified)

Ratios are applied value / rated value. A blank cell is not a pass.

| Class | Part / rail | Rated | Applied | Ratio | Verdict |
| --- | --- | --- | --- | --- | --- |
| Capacitor | C1, 24 V rail | 50 V | 24 V | 0.48 | pass by the 50 % rule |
| Capacitor | C2/C3, 24 V rail | 50 V | 24 V | 0.48 | pass |
| Capacitor | C5/C6, 5 V rail | 25 V | 5 V | 0.20 | pass |
| Capacitor | C7..C11, 3.3/5 V | 16 V | 5 V | 0.31 | pass |
| Resistor | R_DI*_A, 24 V input | 100 mW (0603) | 45 mW at 30 V | 0.45 | pass, estimate |
| Resistor | R_DO*_B, gate | 100 mW | <1 mW | <0.01 | pass |
| Resistor | R_DO*_PU, 24 V | 100 mW | 5.8 mW | 0.06 | pass |
| Semiconductor | DMP3098L | 30 V / 3.8 A | 24 V / 0.5 A | 0.80 / 0.13 | pass |
| Semiconductor | SS36 flyback | 60 V / 3 A | 24 V / 0.5 A | 0.40 / 0.17 | pass |
| Semiconductor | 2N3904 | 40 V / 200 mA | 12 V / 1 mA | 0.30 / 0.01 | pass |
| Fuse/PTC | F_DO*, 24 V output | 33 V / 1.1 A | 24 V / 0.5 A | 0.73 / 0.45 | pass; 0.63 A hold at 70 C leaves little margin |
| Connector | J1/J2/J4/J6/J7 | 250 V / 3 A (header) | 24 V / 0.5 A | 0.10 / 0.17 | pass, header rating is generic |
| Connector | J1 JST XH | 250 V / 3 A | 24 V / 0.55 A | 0.10 / 0.18 | pass |

The resistor power is a calculation from the 30 V worst case, not a
measurement. The PTC hold current at 70 C is from the registry description;
the enclosure temperature is not known.

## Thermal budget (estimate, not a test)

| Part | Dissipation | Copper | Estimated rise | Junction at 55 C ambient |
| --- | --- | --- | --- | --- |
| LMR38010 | about 0.27 W at 5 V / 0.3 A, 85 % assumed | exposed pad on F.Cu pour | about 11 C at 40 C/W | about 66 C |
| LP5907 | about 0.17 W at 5 V -> 3.3 V / 0.1 A | SOT-23-5 pads | about 40 C at 240 C/W | about 95 C |
| DMP3098L x4 | about 0.014 W each at 0.5 A, 56 mOhm | SOT-23 pads | <5 C | <60 C |

These are estimates from datasheet theta-JA values and assumed load, not
measurements. The board is not in an enclosure and no thermal test was run.

## Mechanical (requirements and known numbers)

| Item | Value | Source / status |
| --- | --- | --- |
| Outline | 90 x 36 mm | declared in `din_io.synth`; `reason "DIN-rail module face"` |
| Mounting holes | 2 x M2.5 NPTH | `mounting_hole_m2_5` registry entry |
| Field terminals | J1 24 V in, J2 DI1..8, J3 field GND, J4 DO1..4, J6 AI1/AI2, J7 RS-485 | header/JST registry entries |
| Field terminals on opposite long edges | J2/J4/J6/J7 are placed near edges in the sidecar | **not measured** against a DIN enclosure |
| Height limit 14 mm | not checked | no enclosure or 3D height check |
| Latch keepouts | not encoded | no enclosure selected |
| Service access | J8/J9 and LEDs are on the top face | **not measured** |

The 90 x 36 mm outline is the DIN-rail module face. No specific enclosure
datasheet has been selected, so no latch or height dimension has a source
URL. That is an open mechanical item, not a pass.

## Sourcing

`BOM_sourcing.md` lists the MPN and LCSC code from the registry for every
part. Parts without a recorded alternate are marked "none recorded"; that is
a finding, not a claim that a second source does not exist. The two authored
parts are the DMP3098L and the force-guided relay requirement is not present
on this board.

## Open items

1. Complete the route and rerun `synth check` and `kicad-cli pcb drc`.
2. Re-run schematic ERC on the final export and disposition every finding.
3. Select the DIN-rail enclosure and measure the latch keepouts, height and
   service access.
4. Review the derating and thermal tables against the selected enclosure
   temperature.
5. Replace the outputs' missing current-sense/diagnostic function or record
   it as accepted for this qualification board.
6. Independent SI/PI, thermal, EMC and functional-safety review.
