# JLCPCB DFM check

Run on 2026-12-08 by rodneyosodo, signed in to JLCPCB, with no order placed.
Uploaded: `fab/gerbers.zip`, `fab/bom.csv` and `fab/cpl.csv` from this
package.

| Step | Tool | Result |
| --- | --- | --- |
| Quote upload | cart.jlcpcb.com/quote | Detected a 4-layer board, 90 × 44.49 mm ([`jlcpcb-quote-detected.png`](jlcpcb-quote-detected.png)). This upload was the previous `gerbers.zip`, with PTH and NPTH in one drill file; the copper, mask, silkscreen and outline layers are unchanged since, apart from their creation dates. |
| PCB DFM | jlcdfm.com, default rules | 4 danger types and 7 warning types, all below. Same counts before and after the drill files were split. |
| BOM match | jlcdfm.com | 74 of 74 placed parts matched and confirmed ([`jlcdfm_bom_match.csv`](jlcdfm_bom_match.csv), [`jlcdfm-bom-match.png`](jlcdfm-bom-match.png)) |
| Placement preview | jlcdfm.com | Every part on its pads with pin 1 at the board's pin-1 mark, after the CPL correction below |

## Files checked

| File | SHA-256 uploaded | Committed |
| --- | --- | --- |
| `fab/gerbers.zip` (PCB DFM) | `eabdf32cb308bb615c555e89d43c55d45f0325315d0d76d37bc33323325d2c60` | `c1a322bf80e60a968d3220b232bac715bca36c86ed75e375c50dbf6fd5a78815`: regenerated with the CPL fix; every Gerber and drill file differs only in its creation-date lines |
| `fab/bom.csv` | `29ec14de0747b50e2e25e25da44d4ebf8e146eddbd2eb2baa43223fb36d6ad54` | same |
| `fab/cpl.csv` (corrected, placement preview) | `82537161ca72808f7377d5a3dabdfd3e9b992085ad7aad74eb03b319debe9c89` | same |

## PCB DFM findings

The three counts are JLCDFM's danger, warning and good. Each finding is
checked against JLCPCB's published capabilities
(jlcpcb.com/capabilities/pcb-capabilities, read on 2026-12-08).

| Check | Danger / warning | What it is | Disposition |
| --- | --- | --- | --- |
| Soldermask bridge | 9 / 20 | 0.10 mm (danger) and 0.15 mm (warning) webs between the `J2` USB-C pads | Buildable. JLCPCB's minimum soldermask bridge on 1 oz copper is 0.10 mm in green, red, yellow, blue and purple; black and white need 0.13 mm. **Order this board in green** (or another of those colours). Synth's DFM reports the same webs as 15 `solder_mask_opening` findings at 0.100 mm. |
| Slot width check | 4 / 0 | The four plated slots of the `J2` shell, 0.60 mm wide | Buildable. JLCDFM's default danger line is 0.61 mm; JLCPCB's minimum plated slot on a multilayer board is 0.35 mm. |
| Silkscreen to pad | 18 / 32 | 0.12 mm silkscreen lines 0.09 mm from the 1.5 mm test-point pads (danger), and 0.15 mm from other pads | Cosmetic. Stock KiCad footprint artwork; JLCPCB clips silkscreen off exposed copper. |
| Silkscreen to hole | 42 / 6 | Silkscreen 0 to 0.13 mm from 0.2, 0.3 and 0.4 mm via drills | Cosmetic. JLCPCB clips silkscreen off holes. |
| Pad spacing | 0 / 1 | A 0.8 mm via 0.13 mm from a `J2` pad | Above JLCPCB's 0.10 mm minimum spacing; KiCad's DRC enforces 0.127 mm and passes. Synth reports the same via. |
| Annular ring | 0 / 200 (capped) | Vias 0.3/0.6 mm (0.15 mm ring) and 0.2/0.46 mm (0.13 mm ring) | Above JLCPCB's multilayer via minimum (0.15 mm hole, 0.25 mm diameter). The ring check JLCDFM applies is the component-hole one. |
| Solder mask opening exposing trace | 0 / 56 | Mask openings 0.08 to 0.12 mm from copper | JLCPCB asks for at least 0.09 mm between an opening and a neighbouring trace. 55 are at 0.12 mm, above it. One, beside a 0.8 mm via pad, is at 0.08 mm: an exposed sliver of copper at worst, not a short, since the mask opening only uncovers copper. |
| Silkscreen line width | 0 / 50 | 0.12 mm stock footprint lines | Legible; JLCPCB recommends 0.15 mm. |
| Pth without pad | 0 / 12 | The two 0.65 mm `J2` locating pegs and the four 2.5 mm M2.5 holes | Non-plated holes, each listed twice. They are in `i2c_sensor_node-NPTH.drl` (`TF.FileFunction,NonPlated`); JLCDFM labels every drill layer "plated" on import. |

Every other check is clean: trace width and spacing, trace and pad to board
edge, via in pad, through-hole to SMD, plated hole spacing, unconnected vias
and short slots.

## Assembly placement: the CPL is corrected for JLCPCB

The first BOM match used `cpl.csv` as KiCad writes it. JLCPCB's placement
preview put U1, U2, U4 and U5 a quarter or half turn off their pads, `C3`
(tantalum) reversed, the SOT-143 ESD arrays turned, and `J2`, `J3`, `J4` and
`J5` off their pads ([`jlcdfm-placement-before.png`](jlcdfm-placement-before.png),
[`jlcdfm-parts-before.png`](jlcdfm-parts-before.png)). KiCad and JLCPCB's
part library do not share a zero rotation for these packages, and a KiCad
connector's origin is pin 1 where JLCPCB places the body centre.

[`agent-run/tools/jlc_cpl.py`](../agent-run/tools/jlc_cpl.py), run by
`fab_package.sh`, now writes the CPL with these corrections:

| KiCad footprint | Rotation added | Position |
| --- | ---: | --- |
| `SOIC-*`, `TSSOP-*` (`U2`, `U4`, `U5`) | −90° | origin |
| `SOT-223` (`U1`), `SOT-23` (`Q1`), `CP_EIA-*` (`C3`) | 180° | origin |
| `SOT-143` (`D5`–`D13`) | −90° | origin |
| `Bosch_LGA-8` (`U3`) | 90° | origin |
| `PinHeader_1x*` (`J4`, `J5`) | 90° | centre of pads |
| USB-C HRO TYPE-C-31-M-12 (`J2`), JST XH/PH horizontal (`J1`, `J3`) | 0° | centre of pads |

Re-uploaded, every corrected part sits on its pads with JLCPCB's pin-1 mark
at the board's ([`jlcdfm-placement-after.png`](jlcdfm-placement-after.png),
[`jlcdfm-parts-after-1.png`](jlcdfm-parts-after-1.png),
[`jlcdfm-parts-after-2.png`](jlcdfm-parts-after-2.png)). The other 53 parts
(chip resistors and capacitors, LEDs, SOD-123 diodes, fuses, the switch)
needed no correction; the LED and diode anode marks agree with the board's
cathode pads. JLCPCB's preview is marked "for reference only": its engineers
confirm the final placement after an order.

## Part matching

All 74 placed parts matched the BOM's MPN. 63 rows also carry the LCSC number
JLCPCB matched. The other 11, `D3`, `D4` (PTVS6V0S1UR) and `D5`–`D13`
(PRTR5V0U2X), have no LCSC number in `fab/bom.csv`; JLCPCB matched them by
MPN to C18723426 and C2827688.
