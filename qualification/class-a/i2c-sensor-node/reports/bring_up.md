# Mechanical design review and bench bring-up

Two different things live here. The **mechanical checks (M1–M6)** are a
design review against the PCB/3D CAD: they were measured from
`../export/i2c_sensor_node.kicad_pcb` and are signed off below. The
**bench bring-up checks (P, S, U, I, E, B, L)** need a built board: none
has been built, so they are **not run** and stay listed as unperformed
hardware validation, outside the Class A design-qualification gate in
[`../qualification.json`](../qualification.json). Record each bench result
in its Result column, with the board serial, date, instruments and the
person who ran it, when a board exists.

Board: the package in `fab/` (Gerber content hash `daa736de85`, CPL corrected
for JLCPCB), assembled by JLCPCB with `J4` hand-fitted. Net names and pins are
from [`../i2c_sensor_node.synth`](../i2c_sensor_node.synth).

## Equipment

Bench supply with a current limit, a DMM, a J-Link or ST-LINK (3.3 V logic), a
3.3 V USB-UART adapter, calipers, two M2.5 screws and stand-offs, a JST XHP-2
and a JST PHR-4 lead, and a 1x12 2.54 mm socket strip.

## Mechanical design review (M)

Measured from the CAD with [`../agent-run/tools/mechanical_measure.py`](../agent-run/tools/mechanical_measure.py)
on `export/i2c_sensor_node.kicad_pcb` (pad positions cross-checked with
KiCad 10.0.8 `pcbnew`; the STEP renders in `../images/` inspected for the
connector mouths and access). Distances are to footprint courtyards in the
export, which the exporter synthesises from the pads. Screw-head clearance
assumes an M2.5 head of Ø4.5 mm (r 2.25 mm, ISO 7045 pan-head maximum).

- **M1 outline:** Edge.Cuts rectangle (1.225, 0.73)–(85.215, 50.7) =
  83.99 x 49.97 mm, within ±0.2 mm of 84.0 x 50.0 mm.
- **M2 holes:** `H2`/`H3` are 2.5 mm NPTH (drill 2.5 mm) at (6.78, 6.77) mm
  and (79.78, 41.27) mm from the top-left corner — the stated centres
  exactly. Screw-head edge gap (r 2.25 mm): `H2` 13.00 mm to the nearest
  top-side part (`C4`), `H3` 3.05 mm (`C12`). No part sits on `B.Cu`, so
  the stand-off side is clear.
- **M3 `J1`:** pad centres x 9.32 mm (8.10 mm from the left edge); pads and
  courtyard fully inside the outline (no overhang); the insertion corridor
  from the courtyard to the left edge contains no other part; nearest
  neighbour `F1` is 4.13 mm from the courtyard. The housing mouth is flush
  with the left edge in the STEP render, so an XHP-2 plug mates from the
  left.
- **M4 `J3`:** pad centres x 7.97 mm (6.75 mm from the left edge); corridor
  to the edge empty; nearest neighbours `R11`/`R12` 4.70 mm away; housing
  flush with the left edge in the render.
- **M5 `J5`:** pad span 28.72–56.66 mm = 27.94 mm (11 x 2.54 mm); row
  1.77 mm from the top edge, so a 2.54 mm-wide socket strip centred on the
  row ends 0.50 mm inside the top outline edge and seats over the full
  row; nearest neighbour `R15` 5.17 mm away.
- **M6 `J4`/`SW1`:** `J4`–`SW1` courtyard gap 6.52 mm, so a probe cable
  fitted over `J4` from above does not reach `SW1`. `SW1` centre to the
  nearest part edge (`R14`) is 4.02 mm (courtyard-to-`R14` gap 1.12 mm);
  the neighbours are low-profile SMD parts and the actuator stands on top
  of the switch body, clear of them, so the button can be pressed.

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| M1 | Outline | 84.0 x 50.0 mm, each within ±0.2 mm | pass (design review): 83.99 x 49.97 mm |
| M2 | Mounting holes `H2`, `H3` | 2.5 mm non-plated, centres 6.78, 6.77 mm (`H2`) and 79.78, 41.27 mm (`H3`) from the top-left corner, within ±0.2 mm; an M2.5 screw passes and its head clears every part | pass (design review): centres exact; head gaps 13.00 mm (`H2`), 3.05 mm (`H3`) |
| M3 | `J1` (JST S2B-XH-A-1) | An XHP-2 plug mates fully from the left edge; nothing overhangs the board edge except the connector shroud | pass (design review): corridor empty, nothing overhangs, mouth flush in STEP render |
| M4 | `J3` (JST S4B-PH-K-S) | A PHR-4 plug mates fully from the left edge | pass (design review): corridor empty, mouth flush in STEP render |
| M5 | `J5` (1x12 header) | A 1x12 socket strip seats over the full row along the top edge | pass (design review): span 27.94 mm, strip 0.50 mm inside the top edge |
| M6 | `J4` (SWD, hand-fitted) and `SW1` | The probe cable fits `J4` without touching `SW1`; `SW1` can be pressed with a finger | pass (design review): 6.52 mm gap; actuator clear of neighbours |

## Bring-up (P, S, U, I, E, B, L)

Run in order. Stop at the first failure.

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| P1 | Rail resistance, unpowered | `+5V_PROT`, `+3V3` and `3V3_REF` each above 1 kΩ to `GND` | not run |
| P2 | Reverse polarity | -5 V on `J1` pin 1 with the supply limited to 100 mA: under 1 mA flows and `+3V3` stays at 0 V (`D1` blocks) | not run |
| P3 | First power, no firmware | 5.0 V on `J1` with a 100 mA limit: input current under 25 mA, `D15` lit | not run |
| P4 | Rails | `+5V_PROT` 4.5 to 5.0 V (5 V less the `D1` drop); `+3V3` 3.235 to 3.365 V (AMS1117-3.3 ±2 %); `3V3_REF` 2.9 to 3.3 V (`+3V3` less the `D14` drop) | not run |
| P5 | Minimum input | At 4.5 V on `J1`, `+3V3` still 3.235 V or more | not run |
| S1 | SWD connect | The probe on `J4` reads the STM32G030 device ID (`0x466`) | not run |
| S2 | Flash and reset | A test image programs and verifies; `SW1` and `J4` pin 5 each reset the MCU | not run |
| U1 | UART | The test image prints on `J3` pin 2 (`UART_TX`, PA2) at 115200 baud, and echoes a character sent to `J3` pin 3 (`UART_RX`, PA3) | not run |
| I1 | I2C scan | A scan on PB7 (SDA) and PB6 (SCL) finds exactly 0x50 (`U5`) and 0x76 (`U3`) | not run |
| E1 | EEPROM | Write 64 bytes across a page boundary of `U5`, power-cycle, read back identical (`WP` is tied low) | not run |
| B1 | BME680 | Register 0xD0 of `U3` reads 0x61; a forced-mode reading gives temperature within 2 °C and pressure within 2 hPa of a reference instrument, and humidity between 10 and 90 % RH | not run |
| L1 | Load | With the test image running and the GPIO on `J5` driven, input current on `J1` under 100 mA (the supported 3.3 V budget); `U1` case under 60 °C after 10 minutes at 25 °C ambient | not run |

## Sign-off

| Table | Run by | Date | Board serial | All pass |
| --- | --- | --- | --- | --- |
| Mechanical design review (M1–M6, from CAD) | rodneyosodo | 2026-12-09 | n/a (no board built) | yes |
| Bring-up (P, S, U, I, E, B, L) | | | | no |
