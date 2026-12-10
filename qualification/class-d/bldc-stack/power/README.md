# BLDC stack: power stage (Class D)

Power stage of the two-board BLDC set for SYN-408 (the same 90 x 66 mm outline as the control board, on four shared corner standoffs): a 24 V / 10 A three-phase half-bridge stage with P-FET reverse protection, shunt current sensing, an overcurrent FAULT_N comparator and a 12 V buck. It has four copper layers, 90 x 66 mm on the JLCPCB process. The prompt to reproduce it is in [`PROMPT.md`](PROMPT.md); the cross-board pin mapping that ties it to its partner is `../interboard_mappings.json`.

The board is **not fabricated, not powered and not hardware-tested**. It is routed with `kicad-routing-tools` and the router reports connected, DRC-clean, 0 open nets, 0 blocking violations. It is not qualified: signal-integrity, thermal and EMC reviews have not been done, and the board is not fabricated.

## Not verified by Synth

- All parts used by the stack carry `reviewed_by` (checked against the manufacturer datasheet or drawing on 2026-12-07/08). Their `max_voltage_v` for `header_2x10` and `header_2x10_socket` is not printed in the drawings (only dielectric withstand), and `mcp6022_sn` `max_current_ma` is not a datasheet limit. The stack is still not a release: simulation covers only the gate dead time and the bootstrap hold-up.
- The 12 V nets use a dedicated `RAIL12` net class (0.3 mm clearance), set from the voltage-derived rule.
- Placement used `SYNTH_PLACE_REPLACE=1` inside the declared outline.

- Known gaps: the two boards are the same 90 x 66 mm outline and share the four corner M2.5 standoffs (11 mm); J_B2B is the socket on this board's top at 88.23,21.57; the heatsink provision is a low-profile plate carried by the same four corner standoffs between the boards, over the six FETs, with a thermal pad on the FET tops; it adds no board holes and is not modelled or thermally simulated; the overcurrent comparator is not latched, so firmware must latch FAULT_N; the TIM1 dead time (DTG = 45, 703 ns) exists only in the notes because the repo has no firmware; the IR2101 needs VIH 3.0 V min and the MCU drives 3.3 V; the silkscreen still reports overlap warnings.
- Simulated with ngspice (not a full-board simulation): gate dead time, bootstrap hold-up, overcurrent trip range (11.9 to 13.8 A), and the 12 V buck ripple (open-loop switched model at 0.65 A: 1.12 A p-p inductor ripple, 8.0 mV output ripple, matching the hand calculation; no loop or transient simulation).

- Current capacity (IPC-2221 hand calculation, not a thermal simulation), stackup 2 oz outer / 1 oz inner: a 2.0 mm outer track carries 8.9 A at a 20 C rise and 10.6 A at 30 C, so the 2.0 mm VBUS and PHASE tracks hold the 10 A rating on the outer layers (about 25 C rise on one layer alone). A 2.0 mm inner track carries only 2.7 A at 20 C, so the inner copper on those nets is a parallel help, not the main path. On `SHUNT_U` (the same pattern holds on V and W) the net holds the three FET source pads, the gate pull-down, the shunt and the sense tap. The router necks the 2 mm `PWR` class down around the SuperSO8 pads: the FET-to-shunt power path is about 5 mm of 1.0 mm outer track plus a 5.7 mm 1.0 mm inner run, and the 0.5 mm runs belong to the small-current branches. 1.0 mm 2 oz outer carries 5.4 A at a 20 C rise, so a 7 A low-side RMS gives about 36 C on that short run and the full 10 A about 80 C. That is marginal for a 5 mm run, not a verified failure; a copper zone or a wider neck-down on the shunt nets, plus a thermal measurement, would close it. `python3 shunt_path_check.py` solves the routed copper as a resistor network (2 oz outer, 1 oz inner, vias 0.2 mOhm) and gives the FET-source to shunt resistance: `SHUNT_V` 14.17 mOhm (1.4 W and 142 mV at 10 A, nearly three times the shunt's own 50 mV) and `SHUNT_W` 7.04 mOhm (0.7 W and 70 mV); `SHUNT_U` is not modelled because no routed segment lies within 0.9 mm of its pads. The model is a DC estimate and was not checked against a field solve. The check flags V and W, so they are open defects of this layout, not margin notes; the fix is a shunt-net copper zone or a router rule keeping `PWR` nets at their class width, both outside this PR. Shunt dissipation is 0.5 W at 10 A and 0.83 W at the 12.9 A trip (2512 part, 1 W); BSC030N08NS5 conduction loss is about 0.24 W per FET at 10 A.

## Reproducing the route

The RePlAce placer is opt-in and the router wall-clock cap defaults to 20 minutes. This board needs both settings changed:

```sh
SYNTH_PLACE_REPLACE=1 SYNTH_ROUTER_TIMEOUT_SECS=9000 \
  synth export-kicad power.synth --out out --gerbers --drill --pnp --jobs 2
```

Without `SYNTH_PLACE_REPLACE=1` placement stops with `E-SYNTH-PLACE-002`. With the default 20 minute cap the router ends before the second net order (`inside_out`) runs, and the first order leaves nets open. The board declares `requires via_in_pad` and uses the `jlc-filled-via` manufacturer profile, so the fab fills the vias under pads.

## Files

| Path | Content |
| ---- | ------- |
| `power.synth` | Source |
| `kicad/` | KiCad project, schematic, PCB, rules |
| `fab/` | `gerbers.zip` (with drill), `bom.csv`, `cpl.csv` |
| `images/` | `top.png`, `bottom.png`, `angled.png`, `schematic.pdf` |
| `models/` | `bldc_power.step` board model |

`SHA256SUMS` lists the hashes of every file here.
