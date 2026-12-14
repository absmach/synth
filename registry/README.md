# Synth component registry

Clean-slate, hand-authored part definitions. Every byte that flows
through the Synth compiler is owned and understood by Synth — no
foreign-library imports at compile time.

## Layout

```
registry/parts/
  connectors/           # Pin headers, USB-C, JST connectors
  crystals/             # Oscillators and crystals
  diodes/               # Diodes, LEDs, TVS, Zeners
  fpga/                 # Field-programmable gate arrays
  ic/                   # Logic, shift registers, multiplexers
  mcus/                 # Microcontrollers (RP2040, STM32, ESP32, etc.)
  memory/               # Flash, EEPROM, SRAM
  opamps/               # Operational amplifiers and comparators
  passives/             # Generic 0402/0603/0805 R, C, L
  protection/           # ESD and overvoltage protection
  regulators/           # LDOs and switching buck/boost converters
  rf/                   # Modems, sub-GHz, Bluetooth/Wi-Fi modules
  sensors/              # Environmental, IMU, temperature sensors
  switches/             # Push buttons, tactile, DIP switches
  transistors/          # MOSFETs, BJTs
```

Each `<id>.synth.toml` file defines exactly one part. The filename stem
must match the `id` field; the loader enforces this.

### User & Custom Components (Runtime Tiers)

At runtime, custom or user-imported parts are loaded from:

- **Project-local parts:** `./parts/<id>.synth.toml` (versioned with your board)
- **User cache:** `~/.local/share/synth/registry/parts/` (XDG Tier-2 directory)

## Schema (V1)

```toml
id = "rp2350"
kind = "mcu"
description = "..."

[[pins]]
name = "gp0"                   # logical pin name used in SynthSpec
number = "3"                   # physical pin number from datasheet
electrical_type = "bidirectional"
capabilities = ["gpio", "spi_mosi", "uart_tx"]
required = false               # connection mandatory for the part to function

[[required_decoupling]]
net = "vdd_io"
value = "100nf"
count = 4
```

Unknown keys are rejected, not ignored: a typo such as `[spcie]` or a
misspelled field fails the load instead of silently dropping data. This is
deliberate, and it applies to every part file, including `synth_author_part`
input.

The `electrical_type` values mirror the standard EDA categorization
(passive, power_input, power_output, bidirectional, input, output,
open_drain, analog, rf, differential_positive, differential_negative,
no_connect).

The `capabilities` list is the _semantic_ layer. A capability like
`usb_dp` may require a specific electrical type (see
[`PinCapability::required_electrical_type`](../crates/synth-registry/src/capability.rs));
the loader rejects parts that violate this.

Programming-access capabilities tell ERC how the part can be programmed:
`swdio` / `swclk`, `isp_mosi` / `isp_miso` / `isp_sck` / `isp_reset`, and
`boot_uart_tx` / `boot_uart_rx`, and `boot_usb_dp` / `boot_usb_dn` for a part
whose ROM serves a USB bootloader (ESP32-C3 GPIO19/GPIO18). A USB bootloader
path needs only D+ and D- on a connector: the host resets the part into
download mode itself, so no strap is checked. Declare `boot_usb_*` only where
the ROM serves USB: a `usb_dp` pin alone does not (an STM32F103's USB needs a
bootloader someone loaded first). Boot straps come in three kinds, and
`E-SYNTH-PROG-002` checks each the way its kind demands:

- `boot_mode` — a mode-select strap the user must drive to the download
  level at reset (ESP32-C3 GPIO9, classic ESP32 GPIO0, STM32 BOOT0). It
  must reach a jumper, switch, header or test pad.
- `boot_strap_low` / `boot_strap_high` — a level strap that must sit at
  that level at reset but need not be selectable: a pull-up, pull-down or
  tie defines it (ESP32-C3 GPIO8 high). Floating fails.
- `boot_strap_low_or_floating` — a strap that must not be pulled high:
  low or floating passes, a pull-up fails (classic ESP32 GPIO2).

Some parts need a strap *combination* (ESP32-C3: GPIO9 selectable-low plus
GPIO8 high; classic ESP32: GPIO0 selectable-low plus GPIO2 not-high).
Checking only the first `boot_mode` pin, or requiring every strap to be
selectable, both misjudge real boards.
When an MCU declares one of those interfaces,
`E-SYNTH-PROG-001` / `E-SYNTH-PROG-002` require a complete path to a connector
or test pads, or an explicit waiver on the MCU's refdes for a pre-programmed
MCU. Declare `boot_uart_*` only on a part that also has a boot strap pin:
without one the UART path can never pass. The ATmega328P has no boot strap
(its UART bootloader is firmware, not ROM) and declares ISP only.

### Pin drive data

An output-capable pin (output, three-statable, open-drain, bidirectional) may
carry the datasheet's DC output-drive data:

```toml
[[pins]]
name = "gpio5"
number = "8"
electrical_type = "bidirectional"

[pins.drive]
high_v = 3.3                     # volts, output level at no load
low_v = 0.0                      # volts, output level at no load
max_source_ma = 4.0              # milliamps, datasheet source limit
max_sink_ma = 4.0                # milliamps, datasheet sink limit
output_resistance_ohm = 25.0     # ohms, optional
datasheet_ref = "Table 5-1"      # required, page or table
```

All four numeric fields are required. `output_resistance_ohm` is optional: when
absent the simulation treats the pin as an ideal source; when present it is a
series resistance. `datasheet_ref` is required whenever the block is present,
and a drive block without one is a load error naming the pin. The loader also
rejects drive data on a pin that cannot output, negative levels, `high_v` not
greater than `low_v`, non-finite levels, non-positive current limits and a
non-positive `output_resistance_ohm`. A missing value is never defaulted.

Every value must come from the part's datasheet, with the page or table
recorded in `datasheet_ref`. Do not guess, and do not copy another part's
numbers. Only DC drive is modelled: PWM, transient output changes and firmware
behaviour are not simulated (see [`docs/spice-sim.md`](../docs/spice-sim.md)).
Adding drive data to a shipped part is a data task done with the datasheet in
hand; tests use fixture parts with made-up numbers.

### SPICE models

A part can attach a SPICE subcircuit with an optional `[spice]` table:

```toml
[spice]
file = "spice/ams1117_3v3.lib"      # relative to a registry directory
subckt = "ams1117_3v3"
pin_order = ["vin", "gnd", "vout"]  # part pin names in subckt terminal order
dialect = "ps"                      # optional: ps | lt | ltps

[spice.params]
rout = "100m"
```

`pin_order` must name every pin of the part exactly once. The table's shape is
checked at load; the model file and subckt are checked only when a simulation
runs, so `validate` and `export` never fail on a missing file. Model files are
resolved from the registry directories (the project `registry/parts` and the
user registry); absolute paths are accepted only when they stay inside one.
Model files live on disk, so the embedded seed registry cannot resolve them:
run from a checkout or point `--registry`/`SYNTH_REGISTRY` at a registry.
Every part in one run must use the same `dialect`, because ngspice applies one
`ngbehavior` setting per run; a part with no `dialect` counts as its own
native mode, so it conflicts with a `ps`/`lt`/`ltps` part.

`[spice.params]` values are emitted into the deck exactly as written. SPICE's
own suffixes therefore apply there: `M` is milli, so write mega as `meg`.
Synth's "`M` is mega" rule applies to component values, not to these
parameters.

## Seed corpus

The V1 seed corpus is intentionally small — three parts covering the
three principal categories (active digital, secure peripheral, passive).

## Qualification

`synth registry qualify` checks every part against the KiCad footprint and
symbol it names, rather than only checking that both exist. A part can load
cleanly, carry provenance and reference a real footprint while still having a
wrong pin map, and that mismatch is invisible until fabrication.

```bash
synth registry qualify                       # human summary, non-zero if not clean
synth registry qualify --part rp2350         # one part
synth registry qualify --report review.json  # the review artifact
```

Eight checks run per part:

| Check | Catches |
| --- | --- |
| `pin_numbering` | duplicate pad numbers, duplicate pin names, blank numbers |
| `pin_pad_coverage` | a pin claiming a pad the footprint does not have |
| `pad_pin_coverage` | an exposed or thermal pad missing from the pin map |
| `footprint_side` | a footprint whose copper is entirely on B.Cu (mirrored) |
| `symbol_pin_coverage` | a pin number absent from the referenced KiCad symbol |
| `package_dimensions` | gross size errors, naming mil/mm confusion or a lost decimal |
| `pin_classification` | a no-connect pin marked required; unclassified pins |
| `provenance` | no reviewer, no datasheet, a missing or garbled review date |

Each check reports `pass`, `fail`, `unknown` or `not_applicable`. The
distinction matters: `not_applicable` means the part declares nothing to
compare against, such as a part with no `kicad_symbol` whose symbol the
exporter synthesizes, while `unknown` means a check that should have run could
not — usually because KiCad's libraries are not installed. An `unknown` part is
not fabrication-safe, because nothing was proven about it.

Findings are `blocking` or `review`. Manufacturing export refuses a board whose
parts carry **structural** blocking findings — a pin map that disagrees with the
named footprint — with no override, since that is simply wrong rather than a
judgement call. Review gaps stay under the existing
`--allow-unverified-parts` gate.

### What qualification cannot prove

A permutation of pin numbers among pads that all exist is not detectable from
the footprint: if `vdd` and `gnd` are swapped between two real pads, every
automated check still passes. Only a reviewer comparing against the datasheet
catches that, which is what `[provenance].reviewed_by` records. Qualification
narrows what a human has to check; it does not replace the check.

The mutation corpus in `fixtures/registry-qualify/` pins each detectable
failure mode to the check that catches it.
