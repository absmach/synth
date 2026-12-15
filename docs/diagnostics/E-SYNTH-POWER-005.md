# E-SYNTH-POWER-005 — Voltage domain mismatch

**Severity** — error

**Stage** — ERC, power

## What this means

A rail or a logic driver can exceed a pin's `voltage_max_v` by more
than 0.3 V. The same code reports a clash between power outputs with
nominal voltages more than 0.3 V apart. The margin is an ERC threshold.
Always design to the part's operating limits.

## Minimal reproduction

```synth
board "logic_levels" {
  layers 2
  component U1: mcu "esp32_c3_mini"
  component U2: modem "bg95"
  power "MCU" 3.3v
  net "MCU" { U1.vdd }
  connect U1.txd0 -> U2.rx
}
```

`U1.txd0` can drive 3.3 V into `U2.rx`. The BG95 uses 1.8 V logic and
has a 2.09 V absolute maximum on this pin. See Tables 5 and 35 of
[Quectel BG95 Series Hardware Design V1.3](https://forums.quectel.com/uploads/short-url/wieP9oj3prV804fgYPZPmQ8k2yD.pdf).

## How ERC determines a signal's voltage

ERC takes the highest known logic high among outputs, tri-state outputs
and bidirectional pins. A bidirectional UART RX paired with a dedicated
UART TX counts as a receiver. Open-drain pins do not set the high level.
[POWER-008](E-SYNTH-POWER-008.md) checks pull-ups separately.

A pin's specified drive high or nominal voltage takes precedence. If the
pin has only a maximum rating, its drive level is unknown. Otherwise ERC
uses the supply voltage only when all non-ground power inputs connect to
known rails of the same voltage. ERC skips nets containing a level shifter.

## Suggested fix

Use a level shifter such as `txs0108e` between the 3.3 V and 1.8 V
sides, or use a driver with 1.8 V I/O. For a power output clash,
separate the rails.

Check the reverse UART direction too. POWER-005 checks overvoltage only.
At 3.3 V, the ESP32-C3 requires 2.475 V for a guaranteed high
([ESP32-C3-MINI-1 datasheet, Table 6-3](https://documentation.espressif.com/esp32-c3-mini-1_datasheet_en.pdf#page=21)).
The BG95's 1.8 V TX cannot guarantee that level. Translate both directions.
