# Desktop motherboard review evidence

## Canonical checkpoint

The canonical 14-layer candidate is [`draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb`](draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb). It is paired with `i5_9400_b360_microatx_ddr4_pinmap_candidate.synth` and its placement sidecar in the same directory. The saved board now has 230 footprints, matching the 230 Synth components.

- Independent Synth IR to KiCad pad/net parity passes: 488 nets, 1,711 connected endpoints, 230 components on each side, no missing or extra pads. Exact source and board SHA-256 values are in `draft/ddr4-pinmap-candidate/netlist-parity-14layer.json`.
- KiCadRoutingTools whole-board connectivity passes with zero unconnected nets after zone refill.
- KiCad 10.0.9 DRC was rerun with `--severity-all --refill-zones` on that exact saved board. It reports 198 violations and zero unconnected items. The report and exact source/board hashes are in `draft/ddr4-pinmap-candidate/final-14layer-drc.json`. This is not a clean DRC or fabrication signoff.
- The DRC count improved from 263 violations and 36 unconnected items on the earlier 230-footprint checkpoint to 198 violations and zero unconnected items on the saved candidate. The remaining errors include shorts, copper clearances, solder-mask bridges, hole clearances, courtyard overlaps, track widths, and a starved thermal. Review and fix them before claiming a DRC pass.
- `verify_netlist_parity.py` now checks component counts and records exact source/board hashes. It takes the Synth source, dumped IR JSON, and KiCad board as arguments.

## Routing history

Routing was incremental from the existing 14-layer copper. Each accepted output was checked for its selected nets before promotion to the tracked board. The saved checkpoint includes the 230 source components, closed `ATX_PWR_OK`, +12 V and +5 V regulator inputs, the six audio support nets, the four PCH/protection nets, +3V3SB and VCCRTC PCH escapes, the +3V3 rail connections, and the PCIe slot GND island. HDI F.Cu-to-In1.Cu microvias were used for the tight PCH escapes and final GND connection. This routing result proves pad connectivity only; it does not establish current capacity, signal integrity, or manufacturability.

## Electrical limitations

The source and PCB remain a conceptual prototype. CPU and PCH pin assignments, the real i5-9400/B360 power design, VRM capacity and compensation, DDR4 rail requirements and training, startup sequencing, decoupling adequacy, HDMI level/interface support, and high-speed timing have not received electrical signoff. A connected netlist and a 3D render do not prove those circuits work. Do not connect the board to an ATX supply or describe it as a working motherboard.

No ERC result is claimed yet because a schematic has not been exported and checked. Top and bottom 3D renders were regenerated from the exact 230-footprint board. Rear audio jacks J17 (line-out), J18 (line-in), and J19 (mic-in) are retained and rotated outward toward the left board edge; their six audio channels were rerouted. The top render shows the corrected openings. Copper-layer preview PNGs remain review imagery. They are current visual evidence, not fabrication signoff. Fabrication plots are still pending while the DRC errors remain open.

## CI and delivery

The branch was rebased on the locally available `origin/main`. After rebase, both named CI regressions pass locally: `a_supply_plane_and_a_class_given_by_pattern_reach_the_source` and `jlcpcb_six_and_eight_layer_default_tier_requires_filled_via_option`. The deterministic KiCad export golden test also passes. The bounded real-board round-trip gate passes for BLE node, mnt-mainboard, homebrew_486, and mnt-rk3588-som.

The rebased branch has not reached GitHub. A push retry using a clean SSH config failed because this machine could not resolve `github.com`; the GitHub connector still reports PR #731 at `e36a4c9`. The PR description and remote CI therefore still describe the old head and have not been updated against this checkpoint.
