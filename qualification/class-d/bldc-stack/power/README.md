# BLDC stack: power stage (Class D)

Power stage of the two-board BLDC set for SYN-408: a 24 V / 10 A three-phase half-bridge stage with P-FET reverse protection, shunt current sensing, an overcurrent FAULT_N comparator and a 12 V buck. It is **90 x 66 mm**, four copper layers on the JLCPCB process, and owns the assembly's four corner M2.5 holes. The 64 x 36 mm control board sits at (28.55, 18.0) over its right half, carried by the 20-pin socket at (88.23, 21.57); the control clears the 12.5 mm bulk capacitors by 3.6 mm and overhangs this board by 2.55 mm on the right. The two IRF4905 TO-220s (`Q_REV`, `Q_GE`) are on **this board's top at the bottom edge** (19,62 and 70,62), outside the control's outline: each C4693 heatsink base clears the control (which ends at y 54) and overhangs this board's bottom edge by 4.5 mm, with the fins rising in open air. The prompt to reproduce it is in [`PROMPT.md`](PROMPT.md); the cross-board pin mapping that ties it to its partner is `../interboard_mappings.json`.

Silkscreen references carry the **major parts only** - ICs, transistors, connectors, inductors, diodes and the bulk capacitors; the resistor and capacitor references are hidden in `power.placement.layout.toml` so the labels do not collide on the dense board.

The board is **not fabricated, not powered and not hardware-tested**. It is routed with `kicad-routing-tools` and the router reports connected, DRC-clean, 0 open nets, 0 blocking violations. It is not qualified: signal-integrity, thermal and EMC reviews have not been done, and the board is not fabricated.

## Not verified by Synth

- All parts used by the stack carry `reviewed_by` (checked against the manufacturer datasheet or drawing on 2026-12-07/08). Their `max_voltage_v` for `header_2x10` and `header_2x10_socket` is not printed in the drawings (only dielectric withstand), and `mcp6022_sn` `max_current_ma` is not a datasheet limit. The stack is still not a release: the ngspice runs below cover parts of the circuit, not the whole board.
- The 12 V nets use a dedicated `RAIL12` net class (0.4 mm trace, 0.3 mm clearance), set from the voltage-derived rule.
- Placement is fixed by `power.placement.layout.toml`: the automatic placer stops with `E-SYNTH-PLACE-002`, and the sidecar pins every part at the layout that routes.

- Known gaps: the control is 64 x 36 mm and has no mounting holes; this board owns the four corner M2.5 holes; `J_B2B` is the socket on this board's top at 88.23,21.57; `Q_REV` and `Q_GE` are on the top at the bottom edge with C4693 heatsinks (23.5 x 16 x 20 mm, 2 x 1.4 mm pins at 16.5 mm and an M3 tab screw) - the bases overhang the board edge by 4.5 mm and the heatsinks are a provision recorded in the notes, not modelled as a footprint (their 1.4 mm pin holes are not drawn); the overcurrent comparator is not latched, so firmware must latch FAULT_N; the TIM1 dead time (DTG = 45, 703 ns) and the BKIN break are set by [`../firmware/bldc_pwm.c`](../firmware/bldc_pwm.c), which is checked by a host test of its register writes and has not run on the MCU; the IR2101 needs VIH 3.0 V min and the MCU drives 3.3 V; the silkscreen has no reference overlaps; 4 silk_over_copper and a few silk_edge_clearance warnings remain and are not blocking.
- Simulated with ngspice (not a full-board simulation): the hardware gate-supply cutoff ([`gate_en_fault.cir`](gate_en_fault.cir): with PB9 still driving `GATE_EN` high and `FAULT_N` asserted, `GE_IN` sits at 0.16 V, `Q_GE_CTRL` is off and the 12 V driver supply falls to 0 V, with PB9 sourcing 0.66 mA through `R_GE_SER`; without the fault the supply is 12.0 V), gate dead time, bootstrap hold-up, overcurrent trip range (11.9 to 13.8 A before the sense-tap copper), and the 12 V buck ripple (open-loop switched model at 0.65 A: 1.12 A p-p inductor ripple, 8.0 mV output ripple, matching the hand calculation; no loop or transient simulation).

- Current capacity (IPC-2221 hand calculation, not a thermal simulation), stackup 2 oz outer / 1 oz inner: a 2.0 mm outer track carries 8.9 A at a 20 C rise and 10.6 A at 30 C, so the 2.0 mm VBUS and PHASE tracks hold the 10 A rating on the outer layers (about 25 C rise on one layer alone). A 2.0 mm inner track carries only 2.7 A at 20 C, so the inner copper on those nets is a parallel help, not the main path. The 12 V rails use the `RAIL12` class at 0.4 mm, which meets the 1.08 A `+12V_GD` draw on 1 oz inner copper as well as on the outer layers. On each `SHUNT_U`/`V`/`W` net the low-side FET source pads and the shunt's pad 1 are tied by declared copper fills on `F.Cu`, `B.Cu` and `In2.Cu`, with fixed pad-edge vias stitching the layers; this bypasses the router's 0.2 mm neck-down on the FET-to-shunt path. `python3 shunt_path_check.py` solves the routed copper as a resistor network (2 oz outer, 1 oz inner, vias 0.2 mOhm; segments and filled zones on a 0.1 mm grid) and gives the FET-source to shunt resistance: `SHUNT_U` 1.63 mOhm (0.16 W and 16 mV at 10 A), `SHUNT_V` 0.81 mOhm (0.08 W and 8 mV) and `SHUNT_W` 1.47 mOhm (0.15 W and 15 mV), all below its 2 mOhm limit. The model is a DC estimate and was not checked against a field solve. The current-sense input (`R_CS_x_IN` pad 1) taps each net at the shunt; U and V taps add 0.00 mOhm so their nominal 12.9 A trip is unchanged, while W's tap adds 0.14 mOhm and puts its nominal trip at 12.6 A. Shunt dissipation is 0.5 W at 10 A and 0.83 W at the 12.9 A trip (2512 part, 1 W); BSC030N08NS5 conduction loss is about 0.24 W per FET at 10 A.

## Reproducing the route

The router wall-clock cap defaults to 20 minutes; this board needs a longer one. The placement is read from `power.placement.layout.toml`:

```sh
SYNTH_ROUTER_TIMEOUT_SECS=9000 \
  synth export-kicad power.synth --out out --gerbers --drill --pnp --step --jobs 2
```

Without the sidecar the automatic placer stops with `E-SYNTH-PLACE-002`. With the default 20 minute cap the router ends before the retry orders run. The board declares `requires via_in_pad` and uses the `jlc-filled-via` manufacturer profile, so the fab fills the vias under pads.

## Files

| Path | Content |
| ---- | ------- |
| `power.synth` | Source |
| `power.placement.layout.toml` | Pinned placement |
| `kicad/` | KiCad project, schematic, PCB, rules |
| `fab/` | `gerbers.zip` (with drill), `bom.csv`, `cpl.csv` |
| `images/` | `top.png`, `bottom.png`, `angled.png`, `schematic.pdf` |
| `models/` | `bldc_power.step` board model |

`SHA256SUMS` lists the hashes of every file here.
