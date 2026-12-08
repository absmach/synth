# Mechanical fit and bench bring-up

The checks to run on a built board, with their pass conditions. **None has
been run**: no board has been built. Record each result in the Result column,
with the board serial, date, instruments and the person who ran it, and set
the matching gate in [`../qualification.json`](../qualification.json) only
when every row of that table passes.

Board: the package in `fab/` (Gerber content hash `daa736de85`, CPL corrected
for JLCPCB), assembled by JLCPCB with `J4` hand-fitted. Net names and pins are
from [`../i2c_sensor_node.synth`](../i2c_sensor_node.synth).

## Equipment

Bench supply with a current limit, a DMM, a J-Link or ST-LINK (3.3 V logic), a
3.3 V USB-UART adapter, calipers, two M2.5 screws and stand-offs, a JST XHP-2
and a JST PHR-4 lead, and a 1x12 2.54 mm socket strip.

## Mechanical fit (M)

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| M1 | Outline | 84.0 x 50.0 mm, each within ±0.2 mm (calipers) | not run |
| M2 | Mounting holes `H2`, `H3` | 2.5 mm non-plated, centres 6.78, 6.77 mm (`H2`) and 79.78, 41.27 mm (`H3`) from the board's top-left corner, within ±0.2 mm (KiCad 8.0, 7.5 and 81.0, 42.0 against the outline corner at 1.225, 0.73); an M2.5 screw passes and its head clears every part | not run |
| M3 | `J1` (JST S2B-XH-A-1) | An XHP-2 plug mates fully from the left edge; nothing overhangs the board edge except the connector shroud | not run |
| M4 | `J3` (JST S4B-PH-K-S) | A PHR-4 plug mates fully from the left edge | not run |
| M5 | `J5` (1x12 header) | A 1x12 socket strip seats over the full row along the top edge | not run |
| M6 | `J4` (SWD, hand-fitted) and `SW1` | The probe cable fits `J4` without touching `SW1`; `SW1` can be pressed with a finger | not run |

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
| Mechanical fit (M1–M6) | | | | no |
| Bring-up (P, S, U, I, E, B, L) | | | | no |
