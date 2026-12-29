# Desktop motherboard review rework plan and status

Keep one canonical 14-layer MicroATX candidate and preserve its existing routing. The current tracked checkpoint is at 230 footprints and has a passing whole-board connectivity check. The result remains an unverified prototype.

## Completed

1. Promote the source-complete 230-footprint checkpoint into the tracked 14-layer KiCad board and commit it.
2. Route the changed regulator, standby, USB VBUS, DIMM SMBus/power, audio, PCH/protection, +3V3, and PCIe ground connections in incremental KRT passes. Verify each selected-net result before promoting it. Whole-board connectivity now reports zero opens.
3. Re-export Synth IR from the current source and compare it against the saved board. Parity passes for 230 components, 488 nets, and 1,711 connected endpoints; exact hashes are recorded.
4. Fix the two observed focused CI regressions. The local fix commit is `9a94d8e4b`; focused tests passed before the later board-only commits.
5. Keep the rear line-out, line-in, and mic jacks and rotate all three outward. Route their six audio channels incrementally; whole-board connectivity passes.
6. Run independent KiCad DRC on the saved board. It reports 198 violations and zero unconnected items, so the electrical-cleanliness acceptance criteria are not met.

## Remaining

1. Triage and repair the 198 KiCad DRC violations, starting with the 57 shorting items, 38 copper-clearance violations, 28 solder-mask bridges, 24 hole-clearance violations, and two track-width violations. Re-run DRC against the exact saved board after each bounded repair.
2. Export a schematic from the same Synth source and run KiCad ERC. Record exact hashes and results; do not claim ERC passed before this is done.
3. Re-render top, bottom, and angled 3D views and regenerate Gerber/drill/stackup outputs from the final saved board. Keep them labelled as prototype review outputs until DRC and electrical design review pass.
4. Update the PR description with concise, current evidence and images only after those artifacts are regenerated.
5. Push the committed branch and let GitHub CI rerun. The push is currently blocked by local network DNS failure for `github.com`; retry when connectivity is available. Do not claim the remote PR or CI is updated until the remote head confirms it.

## Electrical signoff limit

The board is not yet a validated, functional motherboard. CPU/PCH contact maps, CPU/PCH/GT/SA/I/O power stages and rail capacity, DDR4 sequencing/training, startup supervision, decoupling, HDMI/interface support, and high-speed signal integrity need evidence-based review. DRC and netlist parity do not establish those properties. Do not connect this prototype to an ATX supply.
