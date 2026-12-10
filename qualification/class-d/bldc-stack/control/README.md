# BLDC stack: control board (Class D)

Control board of the two-board BLDC set for SYN-408 (the same 90 x 66 mm outline as the power board, on four shared corner standoffs): an STM32G030K8 controller with six PWM gate-drive outputs, Hall inputs, ADC sensing and an RS-485 port, powered from the 12 V rail through an LMR38010 3.3 V buck. It has six copper layers, 90 x 66 mm on the JLCPCB process. The prompt to reproduce it is in [`PROMPT.md`](PROMPT.md); the cross-board pin mapping that ties it to its partner is `../interboard_mappings.json`.

The board is **not fabricated, not powered and not hardware-tested**. It is routed with `kicad-routing-tools` and the router reports connected, DRC-clean, 0 open nets, 0 blocking violations. It is not qualified: signal-integrity, thermal and EMC reviews have not been done, and the board is not fabricated.

## Not verified by Synth

- All parts used by the stack carry `reviewed_by` (checked against the manufacturer datasheet or drawing on 2026-12-07/08). Their `max_voltage_v` for `header_2x10` and `header_2x10_socket` is not printed in the drawings (only dielectric withstand), and `mcp6022_sn` `max_current_ma` is not a datasheet limit. The stack is still not a release: simulation covers only the gate dead time and the bootstrap hold-up.
- The 12 V nets use a dedicated `RAIL12` net class (0.3 mm clearance), set from the voltage-derived rule.
- Placement used `SYNTH_PLACE_REPLACE=1` inside the declared outline.

- Known gaps: the two boards are the same 90 x 66 mm outline and share the four corner M2.5 standoffs (11 mm); a notch at x 8-38, y 0-18 clears the power board's 12.5 mm bulk caps; J_B2B is the header on this board's bottom at 88.23,21.57; the overcurrent comparator is not latched, so firmware must latch FAULT_N; the TIM1 dead time (DTG = 45, 703 ns) exists only in the notes because the repo has no firmware; the IR2101 needs VIH 3.0 V min and the MCU drives 3.3 V; the silkscreen still reports overlap warnings.
- Simulated with ngspice (not a full-board simulation): gate dead time, bootstrap hold-up, overcurrent trip range (11.9 to 13.8 A), and the 12 V buck ripple (open-loop switched model at 0.65 A: 1.12 A p-p inductor ripple, 8.0 mV output ripple, matching the hand calculation; no loop or transient simulation).

## Reproducing the route

The RePlAce placer is opt-in and the router wall-clock cap defaults to 20 minutes. This board needs both settings changed:

```sh
SYNTH_PLACE_REPLACE=1 SYNTH_ROUTER_TIMEOUT_SECS=9000 \
  synth export-kicad control.synth --out out --gerbers --drill --pnp --jobs 2
```

Without `SYNTH_PLACE_REPLACE=1` placement stops with `E-SYNTH-PLACE-002`. With the default 20 minute cap the router can end before the via-in-pad retry finishes.

## Files

| Path | Content |
| ---- | ------- |
| `control.synth` | Source |
| `kicad/` | KiCad project, schematic, PCB, rules |
| `fab/` | `gerbers.zip` (with drill), `bom.csv`, `cpl.csv` |
| `images/` | `top.png`, `bottom.png`, `angled.png`, `schematic.pdf` |
| `models/` | `bldc_control.step` board model |

`SHA256SUMS` lists the hashes of every file here.
