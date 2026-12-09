# JLCPCB DFM check, 2026-12-08

Run on jlcdfm.com on 2026-12-08, signed in to JLCPCB, with no order placed.
It repeats the PCB DFM of 2026-11-04
([`../reports/jlcdfm_pcb_dfm_2026-11-04_11-54_daa736de85.pdf`](../reports/jlcdfm_pcb_dfm_2026-11-04_11-54_daa736de85.pdf))
and adds the BOM match and the placement preview, which that run did not
record.

| File uploaded | SHA-256 |
| --- | --- |
| `fab/i2c_sensor_node_gerbers.zip` (Gerber content hash `daa736de85`, unchanged) | `a7c8c52c58e32bb8f535e196288d82a0227ecb172b399dbac1d1fb03a540dc01` |
| `fab/i2c_sensor_node_bom_orderable.csv` (unchanged) | `d4ab4f9da04f801a5da6c26a2f53e17756a47650520a27ea03a6c99b806c64ad` |
| `fab/i2c_sensor_node_cpl.csv` as committed before this check (first BOM match) | `f536d0187d9f5414777a3ff2b6b8f6905a68dde0b2d420760fd95d8a20c079db` |
| `fab/i2c_sensor_node_cpl.csv`, corrected (second BOM match, now committed) | `9f88c5a9d41e46192c5066993a0e347e65adc1bb4eb612a75bcfa4e8238eb88d` |

| Step | Result |
| --- | --- |
| PCB DFM | Read as a 2-layer board. **0 danger** findings; 6 warning types, each below ([`jlcdfm-pcb-dfm.png`](jlcdfm-pcb-dfm.png)) |
| BOM match | 55 placed parts: 54 matched and confirmed, `J4` not selected ([`jlcdfm_bom_match.csv`](jlcdfm_bom_match.csv), [`jlcdfm-bom-match.png`](jlcdfm-bom-match.png)) |
| Placement preview | With the CPL as committed before, 9 parts were turned or off their pads. With the corrected CPL every placed part sits on its pads with pin 1 at the board's pad 1 |

## PCB DFM warnings

Each finding is checked against JLCPCB's published capabilities for 2-layer
boards (jlcpcb.com/capabilities/pcb-capabilities, read on 2026-12-08).

| Check | Warnings | What it is | Disposition |
| --- | ---: | --- | --- |
| Trace width | 8 | Top-copper tracks in JLCDFM's 0.10 to 0.13 mm warning band: the 0.127 mm stubs at the pads of `U2` | Above JLCPCB's 0.10 mm minimum for 1 oz on 2 layers. The README ("Power copper and the routing report") lists them and the current they carry. |
| Unconnected trace end | 2 | Two 0.127 mm tracks ending on nothing | The two `track_dangling` branches near `U2` that KiCad DRC reports (`GPIO_PB9_MCU`, `GPIO_PA4_MCU`); they join nothing and carry no current. |
| Annular ring | 4 | 0.13 mm ring on 0.46 mm vias over a 0.2 mm drill; the board has three, near `U2`: two on `GPIO_PA1_MCU` (39.33, 26.68 and 45.23, 33.9) and one on `GND` (42.95, 32.3) | Inside JLCPCB's 2-layer via limit (0.15 mm hole, 0.25 mm diameter). JLCPCB charges extra for a 0.2 mm hole only below a 0.45 mm via diameter. |
| Solder mask opening exposing trace | 1 | A 0.25 mm top track 0.10 mm from a pad's mask opening | JLCPCB asks for at least 0.09 mm between a mask opening and a neighbouring trace. |
| Sharp trace corner | 1 | One acute corner on a 0.25 mm top track | Etch acid trap; cosmetic at 0.25 mm on 1 oz copper. |
| Pth without pad | 4 | The 2.5 mm holes `H2` and `H3`, once per copper side | Non-plated mounting holes. |

No danger finding and no other warning: soldermask bridge, silkscreen to pad and
to hole, through-hole to SMD, via in pad, pad and trace to board edge and drill
checks are clean.

## Placement: the CPL is corrected for JLCPCB

The CPL KiCad writes is not the one JLCPCB places from. In the first preview
([`jlcdfm-placement-before.png`](jlcdfm-placement-before.png)) the 12-pin
header `J5` is turned 90° and hangs off the top edge, `U1` (SOT-223), `U2`
(TSSOP-20) and `U5` (SOIC-8) are a quarter turn off their pads, and `J1` and
`J3` sit beside theirs. KiCad and JLCPCB's part library do not share a zero
rotation for these packages, and a KiCad connector's origin is pin 1 where
JLCPCB places the body centre.

[`../agent-run/tools/jlc_cpl.py`](../agent-run/tools/jlc_cpl.py), now run by
`fab_package.sh`, writes the CPL with these corrections:

| KiCad footprint | Parts | Rotation added | Position |
| --- | --- | ---: | --- |
| `SOIC-8`, `TSSOP-20` | `U5`, `U2` | −90° | origin |
| `SOT-223-3_TabPin2`, `CP_EIA-3528-21` | `U1`, `C3` | 180° | origin |
| `Bosch_LGA-8` | `U3` | 90° | origin |
| `PinHeader_1x05`, `PinHeader_1x12` | `J4`, `J5` | 90° | centre of pads |
| JST XH and PH horizontal | `J1`, `J3` | 0° | centre of pads |

With the corrected CPL ([`jlcdfm-placement-after.png`](jlcdfm-placement-after.png),
close-ups of `J1`, `J3`, `U1` and `J5` in
[`jlcdfm-parts-after.png`](jlcdfm-parts-after.png)):

- `U1`: three pins on the three left pads, tab on the large pad, pin 1 top-left as on the board (pad 1 at 21.85, 19.7).
- `U2`, `U5`: pin-1 dot top-left, at pad 1 (44.14, 29.57 and 69.53, 44.59).
- `U3`: the model's chamfered pin-1 corner and JLCPCB's pin marker top-left, at pad 1 (66.8, 19.81); the circle at the opposite corner is the BME680 vent.
- `C3`: the "+" mark on the left, at pad 1 (the anode).
- `J1`, `J3`, `J5`: every pin over its pad; `J1` and `J3` open to the left edge, `J5` runs along the top.

The other 46 parts (chip resistors and capacitors, the SOD-123 diodes, `D15`,
`F1`, `SW1`) needed no correction. JLCPCB's preview is marked "for reference
only": its engineers confirm placement after an order.

## Part matching

All 54 matched parts carry the BOM's MPN. `D4` (PTVS6V0S1UR) and `U5`
(24LC256-I/SN) are sourced from Farnell and RS in the BOM; JLCPCB matched the
same MPNs to its own stock, C18723426 and C411625. `J4`, the SWD header, has no
JLCPCB match and is hand-fitted from Farnell 1022253, as the README states.
