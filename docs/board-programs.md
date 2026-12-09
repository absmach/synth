# Reference board programs

Status: accepted, 2026-11-13. Covers #69, #260 and #263.

These are product-shaped acceptance programs, not unit tests. A board is done
when its source, placement sidecar, exported KiCad project and qualification
record all reproduce from one commit.

## Every board: programming access

Every board with an MCU must expose a usable programming path after assembly:
SWD, ISP, or a UART bootloader with a selectable boot strap. The path must
reach a connector or test pads; a UART console with a hard-strapped boot pin is
not a programming port. `E-SYNTH-PROG-001` and `E-SYNTH-PROG-002` enforce this
from the registry capabilities (`swdio`, `swclk`, `isp_*`, `boot_uart_*`,
`boot_mode`, `boot_strap_low`, `boot_strap_high`,
`boot_strap_low_or_floating`). Where download boot needs a strap
combination (ESP32-C3: GPIO9 selectable-low plus GPIO8 pulled high;
classic ESP32: GPIO0 selectable-low plus GPIO2 not pulled high), every
strap requirement must hold: mode-select straps externally selectable,
level straps biased to their reset level. A board that is programmed before assembly, socketed, or
programmed on a fixture records a waiver for the finding on each MCU's refdes,
with its reason; the finding stays visible as information.

## Class A integration board: irrigation controller (#263)

- STM32G030, two valve outputs, soil and flow inputs, I2C sensor header and an
  MP2307 buck.
- Pinned floorplan: the valve, soil and flow connectors keep the edges their
  hard hints name; a corner mounting hole is not allowed to push them inward.
- Acceptance: `synth check --fab --json` is `release_ready`, DRC has no danger
  rows, and every connector courtyard touches Edge.Cuts on its hinted edge.

## MCU + SWD/JTAG + crystal + reset + status LED (#260)

- Met by the irrigation controller: SWD header, crystal, reset button and a
  status LED are all on that board.
- The RP2350 QFN-60 is explicitly **not** the Class A vehicle. Its escape is a
  Class C problem (#320); the part map itself is correct (#152).
- Acceptance: the SWD header, crystal load capacitors and reset pull-up are
  placed within their declared `near:` distances, and the status LED current
  is computed from its resistor.

## Precision analog front end (#69)

- PT100/ADS124S08/REF5025 class front end with a split AGND/DGND intent and a
  declared single join point (see `docs/ground-domains.md`).
- Blocked on a reference layout that demonstrates the join and the ADC input
  filter; until then its rows are recorded as **unverified**, not omitted.
- Acceptance: the analog and digital ground domains are declared, the join is
  a net tie, and every signal crossing the boundary has a stitching path.

## What is deliberately not claimed

A board program is not evidence that a *family* of boards works. Each row names
the exact commit, the router version and the Gerber hash it was judged on.
