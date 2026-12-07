# Mechanical fit and bring-up checks

These are the checks the `mechanical_fit` and `bring_up` gates in
[`../qualification.json`](../qualification.json) wait on. **None has been run.**
The board has not been fabricated or assembled. Each check names its pass
condition, so the person who runs it can record a result here, with their name
and the date, and the gate can be judged against it.

`qualification/RUBRIC.md` is the review the package must pass. These checks
are the evidence its rows 6 (thermal and power) and 7 (mechanical) call for,
plus the functional tests for this board's interfaces.

## Mechanical fit

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| M1 | Board outline | 44.59 × 90.10 mm ± 0.2 mm | not run |
| M2 | Mounting holes H1–H4 | M2.5 screw passes each hole; hole positions match `kicad/i2c_sensor_node.kicad_pcb` | not run |
| M3 | J2 USB-C | A USB-C plug seats fully, the shell front at the left edge | not run |
| M4 | J1 JST-XH 2-pin, J3 JST-PH 4-pin | The mating housing latches from its board edge (J1 left, J3 right) | not run |
| M5 | J4 SWD, J5 GPIO headers | 2.54 mm header and cable seat; J5 reachable on the top edge | not run |
| M6 | Assembly clearance | No part body touches another; compare with `models/i2c_sensor_node.step` | not run |

## Power paths

Measure with no firmware loaded, then again running.

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| P1 | No shorts | +5V_PROT (TP1), +3V3 (TP2) and VIN_FUSED (TP8) to GND (TP3) are not a short, unpowered | not run |
| P2 | USB-C input | 5 V on J2 from a USB-C source (CC Rd 5.1 kΩ, R1/R2): TP1 4.5–5.0 V after F2/D2 | not run |
| P3 | JST input | 5 V on J1: TP8 present after F1, TP1 4.5–5.0 V after D1 | not run |
| P4 | Both inputs | J1 and J2 together: neither source back-feeds the other (D1/D2 OR) | not run |
| P5 | 3.3 V rail | TP2 3.25–3.35 V (AMS1117-3.3), D15 lit | not run |
| P6 | Idle current | Input current with the MCU held in reset, recorded | not run |
| P7 | Regulator temperature | U1 case temperature after 10 min at the running load, recorded | not run |

## Interfaces

| # | Check | Pass condition | Result |
| --- | --- | --- | --- |
| S1 | SWD | A probe on J4 (pin 1 3V3_REF, 2 SWDIO, 3 SWCLK, 4 GND, 5 NRST) reads the STM32G030F6P6 ID and programs and verifies flash | not run |
| S2 | Reset | SW1 and the SWD probe's NRST each reset U2 | not run |
| U1 | USB enumeration | The host enumerates the CH340C (VID 0x1A86) on J2 | not run |
| U2 | Serial console | Firmware prints over USART1 (PA9/PA10) and the host reads it through U4; typed characters echo back | not run |
| U3 | BOOT0 hold-low | With the CH340C connected, a host opening the port does not boot U2 into the system bootloader (Q1/R5–R8) | not run |
| T1 | J3 UART | Loopback on J3 (USART2, PA2/PA3) passes at 115200 baud | not run |
| I1 | I2C bus | A bus scan finds 0x50 (24LC256, A0–A2 to GND) and 0x76 (BME680, SDO to GND); nothing else | not run |
| E1 | EEPROM | Write a 64-byte page at 0x0000 and the last page (0x7FC0), power-cycle, read back identical | not run |
| B1 | BME680 | Chip ID register 0xD0 reads 0x61; temperature, pressure and humidity read within ±2 °C, ±1 hPa and ±5 %RH of a reference | not run |
| G1 | GPIO header | Each J5 GPIO toggles and reads back through its 330 Ω series resistor | not run |
| L1 | LEDs | D15 (3V3), D16 (MCU), D17/D18 (bridge TX/RX) light when driven | not run |

## Sign-off

| Gate | Run by | Date | Result |
| --- | --- | --- | --- |
| mechanical_fit | | | |
| bring_up | | | |
