# BLDC stack: control board (Class D)

Control board of the two-board BLDC set for SYN-408: an STM32G030K8 controller with six PWM gate-drive outputs, Hall inputs, ADC sensing and an RS-485 port, powered from the 12 V rail through an LMR38010 3.3 V buck. It is **64 x 36 mm**, six copper layers, on the JLCPCB process, and has **no mounting holes**: the 20-pin `J_B2B` header on its bottom at (59.68, 3.57) plugs into the power board's socket at (88.23, 21.57) and carries the board. The control sits at (28.55, 18.0) over the power board's right half, clear of its 12.5 mm bulk capacitors by 3.6 mm; its right edge overhangs the power board by 2.55 mm. The power board's four corner M2.5 holes mount the assembly. The prompt to reproduce it is in [`PROMPT.md`](PROMPT.md); the cross-board pin mapping that ties it to its partner is `../interboard_mappings.json`.

Silkscreen references carry the **major parts only** - ICs, transistors, connectors, inductors, diodes and the bulk capacitors; the resistor and capacitor references are hidden in `control.placement.layout.toml` so the labels do not collide on the dense board.

The board is **not fabricated, not powered and not hardware-tested**. It is routed with `kicad-routing-tools` and the router reports connected, DRC-clean, 0 open nets, 0 blocking violations. It is not qualified: signal-integrity, thermal and EMC reviews have not been done, and the board is not fabricated.

## Not verified by Synth

- All parts used by the stack carry `reviewed_by` (checked against the manufacturer datasheet or drawing on 2026-12-07/08). Their `max_voltage_v` for `header_2x10` and `header_2x10_socket` is not printed in the drawings (only dielectric withstand), and `mcp6022_sn` `max_current_ma` is not a datasheet limit. The stack is still not a release: the ngspice runs below cover parts of the circuit, not the whole board.
- The 12 V nets use a dedicated `RAIL12` net class (0.3 mm clearance), set from the voltage-derived rule.
- Placement is fixed by `control.placement.layout.toml`: the automatic placer stops with `E-SYNTH-PLACE-002` on this outline, and the sidecar pins every part at the layout that routes.

- Known gaps: the control is 64 x 36 mm with no mounting holes and is carried by `J_B2B`; the power board is 90 x 66 mm and owns the four corner M2.5 holes; the two IRF4905 TO-220s (`Q_REV`, `Q_GE`) sit on the power board's top at its bottom edge, outside this board's outline, under C4693 heatsinks whose bases overhang the power board edge by 4.5 mm; the control's route is exported with `--force` past `W-SYNTH-DRC-029` on `SW_BUCK` (0.90 mm over a gap in the In1.Cu pour at 16.9, 22.9) and on `VBUS_SENSE`/`VBUS_SENSE_ADC` (0.6-0.95 mm runs), which are real signal-integrity warnings; the overcurrent comparator is not latched, so firmware must latch FAULT_N; the TIM1 dead time (DTG = 45, 703 ns) and the BKIN break are set by [`../firmware/bldc_pwm.c`](../firmware/bldc_pwm.c), which is checked by a host test of its register writes and has not run on the MCU; the IR2101 needs VIH 3.0 V min and the MCU drives 3.3 V; the silkscreen has no reference overlaps; 4 silk_over_copper and a few silk_edge_clearance warnings remain and are not blocking.
- Simulated with ngspice (not a full-board simulation): gate dead time, bootstrap hold-up, overcurrent trip range (11.9 to 13.8 A), and the 12 V buck ripple (open-loop switched model at 0.65 A: 1.12 A p-p inductor ripple, 8.0 mV output ripple, matching the hand calculation; no loop or transient simulation).

## Reproducing the route

The router wall-clock cap defaults to 20 minutes; this board needs a longer one, and the export needs `--force` past the `SW_BUCK` signal-integrity warning:

```sh
SYNTH_ROUTER_TIMEOUT_SECS=9000 \
  synth export-kicad control.synth --out out --gerbers --drill --pnp --step --jobs 2 --force
```

The placement is read from `control.placement.layout.toml`; the automatic placer stops with `E-SYNTH-PLACE-002`, so keep the sidecar.

## Files

| Path | Content |
| ---- | ------- |
| `control.synth` | Source |
| `control.placement.layout.toml` | Pinned placement |
| `kicad/` | KiCad project, schematic, PCB, rules |
| `fab/` | `gerbers.zip` (with drill), `bom.csv`, `cpl.csv` |
| `images/` | `top.png`, `bottom.png`, `angled.png`, `schematic.pdf` |
| `models/` | `bldc_control.step` board model |

`SHA256SUMS` lists the hashes of every file here.
