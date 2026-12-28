# Routing checkpoint status

## Canonical board

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the single current board candidate: 14 copper layers, 177 footprints, 450 nets, and 1,519 assigned pin endpoints. Its editable Synth source and placement sidecar are in this directory. The saved `.copper.toml` was extracted from this same KiCad board; it preserves track/via layer spans.

The source-to-board pad/net comparison is exact for the current source: 450 nets and 1,519 endpoints. The board is fully connected in the saved checkpoint. Independent KiCad 10.0.9 DRC with zones refilled reports 0 errors, 0 unconnected items, and 49 warnings (24 footprint-library issues, 12 silkscreen-to-edge, 8 silkscreen-to-mask, 4 footprint mismatches, 1 dangling via). The authoritative report is `final-14layer-drc.json`.

## Latest targeted correction

Reviewer found that the CPU fan +12 V feed was only 0.127 mm wide despite the 0.60 mm `PROTO_PWR` rule. The saved board segment from `(51.5, 230.0)` to `(46.0, 224.5)` on `In11.Cu` is now 0.60 mm. Re-running independent KiCad DRC on the edited board still reports 0 errors and 0 unconnected items, with the same 49 warnings.

## Latest reviewer pass

Synth validation found DIMM B bulk capacitors C67 and C69 had floating VDDQ pads. Both pads are now assigned to the shared `DIMM_1V2` rail in the canonical source. KiCadRoutingTools routed the targeted rail pass (66/66 pads, 2 edges, 0 failed edges, 0 vias); independent KiCad DRC remained clean. Synth-to-board pad/net parity was 1,513/1,513. See `review-pass30-dimm-vddq.json` for the pass record.

The SPD address pins were also floating. J1 is hard-strapped to `000` (0x50), and J2 to `001` (0x51). KiCadRoutingTools routed the +3V3 connection (50/50 pads, 0 failed edges, 2 vias); GND straps connect through the refilled ground copper. Independent DRC reports 0 errors, 0 unconnected items, and 49 warnings. Synth-to-board pad/net parity is 1,519/1,519. See `review-pass31-spd-address.json`. The source and board both use the routed project's conceptual DIMM footprint, not the TE socket's exact mechanical pattern.

The rear USB 3 connector J16 and audio jacks J17–J19 already have the reviewed 270° orientation in both the placement sidecar and saved KiCad footprints. They sit at the left I/O edge (J16 at x=11.2 mm; audio jacks at x=3.5 mm). No copper was changed for this check. Their remaining edge-adjacent silkscreen warnings are listed in the DRC report.

## Open electrical and qualification issues

- ATX `+5VSB`, `PS_ON_N`, and `PWR_OK` remain singleton nets; no complete standby/startup sequencing is represented.
- CPU/PCH pin maps and power-stage models remain conceptual. Board power, clocks, reset, training, high-speed signal integrity, thermal performance, and real component signoff are not proven. Do not connect this board to a power supply.
- The stale 8-layer and 12-layer Gerber bundles were removed. Fresh fabrication outputs must be exported from the canonical 14-layer board after the open electrical review items are resolved.

This is a routed topology/layout prototype, not a bootable or manufacturing-qualified motherboard.


## Reviewer rework in progress (pass 32)

The canonical Synth source now models an NCT6796D-E Super I/O, a +5VSB-to-3V3SB LDO, ATX PS_ON#/PWR_OK and PCH power-sequencing signals, DDR VDDQ/VPP enable and VPP power-good, a front-panel power switch, RTC crystal and coin-cell OR-ing, and supporting pull-ups/decoupling. The NCT part pin numbers are based on the Nuvoton NCT6796D datasheet v0.6; added PCH control pins are source-backed by the checked ballout table. `synth validate --jobs 1` reports no error-level diagnostics.

These additions are not yet present in the routed KiCad checkpoint or placement sidecar. Do not report pass 32 as routed, netlist-parity checked, or independently DRC-verified. The Super I/O host LPC/eSPI bus and other reviewer-listed power/support circuits still need implementation; the board must remain marked as a conceptual routing prototype and must not be powered.
