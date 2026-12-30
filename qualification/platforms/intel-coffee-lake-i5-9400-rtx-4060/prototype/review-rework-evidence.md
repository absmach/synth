# Desktop motherboard review evidence

## Canonical checkpoint

The canonical 14-layer candidate is [`draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb`](draft/ddr4-pinmap-candidate/i5_9400_b360_ddr_signal_150_217.kicad_pcb). It is paired with `i5_9400_b360_microatx_ddr4_pinmap_candidate.synth` and its placement sidecar in the same directory. The saved board now has 230 footprints, matching the 230 Synth components.

- Independent Synth IR to KiCad pad/net parity passes: 488 nets, 1,711 connected endpoints, 230 components on each side, no missing or extra pads. Exact source and board SHA-256 values are in `draft/ddr4-pinmap-candidate/netlist-parity-14layer.json`.
- KiCadRoutingTools selected-net connectivity has zero open pad pairs. KiCad 10.0.9 DRC was rerun with `--severity-all --refill-zones` on the current exact saved board: 28 error-severity violations, 54 warnings, three unconnected GND-zone findings, and zero shorts (31 total errors). Exact source/board hashes are in the parity report. This is not a clean DRC or fabrication signoff.
- Targeted KRT repairs reduced shorts from 57 at the earlier checkpoint to zero while preserving exact parity. Remaining DRC findings include copper clearances, solder-mask bridges, hole clearance, courtyard overlap, track width, a starved thermal, and three disconnected GND-zone findings. J16 is at y=168 mm, J17–J19 at x=3.5 mm, and all three audio jacks face out.
- `verify_netlist_parity.py` now checks component counts and records exact source/board hashes. It takes the Synth source, dumped IR JSON, and KiCad board as arguments.

## Routing history

Routing was incremental from the existing 14-layer copper. Each accepted output was checked for its selected nets before promotion to the tracked board. The saved checkpoint includes the 230 source components, closed `ATX_PWR_OK`, +12 V and +5 V regulator inputs, the six audio support nets, the four PCH/protection nets, +3V3SB and VCCRTC PCH escapes, the +3V3 rail connections, and the PCIe slot GND island. HDI F.Cu-to-In1.Cu microvias were used for the tight PCH escapes and final GND connection. This routing result proves pad connectivity only; it does not establish current capacity, signal integrity, or manufacturability.

## Electrical limitations

The source and PCB remain a conceptual prototype. CPU and PCH pin assignments, the real i5-9400/B360 power design, VRM capacity and compensation, DDR4 rail requirements and training, startup sequencing, decoupling adequacy, HDMI level/interface support, and high-speed timing have not received electrical signoff. A connected netlist and a 3D render do not prove those circuits work. Do not connect the board to an ATX supply or describe it as a working motherboard.

No ERC result is claimed yet because a schematic has not been exported and checked. Top and bottom 3D renders were regenerated from the exact 230-footprint board. Rear audio jacks J17 (line-out), J18 (line-in), and J19 (mic-in) are retained and rotated outward toward the left board edge; their six audio channels were rerouted. The top render shows the corrected openings. Copper-layer preview PNGs remain review imagery. They are current visual evidence, not fabrication signoff. Fabrication plots are still pending while the DRC errors remain open.

## CI and delivery

The branch contains merge commit `32770e4cd` with current `main`; GitHub reports PR #731 mergeable. The focused JLCPCB via-fill test, the Synth importer regression test, and `cargo fmt --all -- --check` pass locally. GitHub Actions for the pushed head `eae6d5552` are pending. The PR description links the top and bottom 3D component renders and the current hash-bound parity and DRC reports.

The current pushed checkpoint has exact parity (230 components, 488 nets, and 1,711 connected pad endpoints) and no short pairs. KiCad reports 28 error-severity violations, 54 warnings, and three unconnected GND-zone findings (31 total DRC errors). Electrical-design gaps remain open; do not power or fabricate this board.
