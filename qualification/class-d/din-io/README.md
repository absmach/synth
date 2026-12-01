# DIN-rail 24 V industrial I/O module (SYN-409)

Status: **engineering draft. Not fabricated, not tested, not qualified.**

This is the Class D case 3 board from #409: a 90 x 36 mm DIN-rail module with
8 x 24 V digital inputs, 4 x 24 V high-side outputs, 2 x 4-20 mA analog
inputs, RS-485 with a selectable termination, SWD/UART service and status
LEDs. The source validates with zero blocking diagnostics. The current
autoroute is **not complete** (FastRoute: 40 connected nets, 28 open;
KiCadRoutingTools timed out at 1200 s), so `synth check` returns
`NOT_READY`. Do not fabricate this revision.

## What it is

- 24 V input on J1 through a 1.1 A / 33 V PTC, reverse-block SS36 and SMBJ30A
  clamp.
- LMR38010 24 V -> 5.0 V buck at up to 1 A, then LP5907-3.3 for the logic and
  RS-485 rail.
- STM32G030K8 LQFP-32 at 3.3 V with SWD, UART and a reset button.
- 8 digital inputs on J2: 20k series, 6.8k to GND, 100 nF and a 3.3 V zener.
- 4 high-side outputs on J4: DMP3098L P-MOSFET, 2N3904 level shift, 12 V gate
  clamp, 1.1 A PTC and SS36 inductive flyback. **No per-channel current-sense
  or diagnostic output.**
- 2 analog inputs on J6: 250 ohm 0.1 % shunt, 1k/100 nF filter, MCP6022 buffer
  on 5 V, 2:1 divider to the 3.3 V ADC.
- RS-485 on J7 with THVD1450, TVS array and a 120 ohm termination selected by
  J10.
- SWD header J9, UART header J8, six test points and power/run LEDs.

## Board and layer use

- Outline 90 x 36 mm, four copper layers, `jlcpcb` profile.
- Components are on both sides. The placement sidecar puts the field
  connectors, ICs, MOSFETs and test points on top and the passives, PTCs,
  flybacks and diodes on the bottom. This is double-sided assembly: the CPL
  must carry both sides.
- The sidecar is `din_io.placement.layout.toml` (board millimetres).

## Reproduce

```sh
synth validate qualification/class-d/din-io/din_io.synth
synth export-kicad qualification/class-d/din-io/din_io.synth \
  --out /tmp/din-io --allow-incomplete --router fastroute
SYNTH_CHECK_STAGE_BUDGET_SECS=1800 synth check \
  qualification/class-d/din-io/din_io.synth --router fastroute --json
```

The committed `reports/check.json` is the result of the last command:
`source: pass`, `drc: fail` (28 open nets). The exact failing nets are listed
in that file.

## Not verified by Synth

- Isolation, creepage/clearance for 24 V field wiring beyond DRC, surge/burst
  immunity (IEC 61000-4), ESD beyond the RS-485 TVS, and any functional-safety
  or reliability claim.
- Thermal behaviour beyond the estimate in `QUALIFICATION.md`.
- Derating. The table is manual and marked as such.
- Enclosure fit: no DIN-rail enclosure has been selected, so the latch
  keepouts and 14 mm height limit are requirements, not measurements.
- Firmware, loop compliance, ADC accuracy and 4-20 mA calibration.
- Fabrication, assembly, bring-up and EMC.

`qualified` stays false. No human reviewer has signed this package.
