# Intel i5-9400 / B360 MicroATX prototype

This is the platform-level entry for the single 14-layer desktop-board
prototype. The current Synth source, routed KiCad PCB, exact-hash parity report,
and DRC report are listed in [`manifest.toml`](manifest.toml). The package has
the same source / KiCad / images / evidence separation used by qualification
boards, without an assembly or fabrication package.

- [Synth source](i5_9400_b360_microatx_ddr4_pinmap_candidate.synth)
- [Placement sidecar](i5_9400_b360_microatx_ddr4_pinmap_candidate.placement.layout.toml)
- [Routed KiCad PCB](kicad/i5_9400_b360_ddr_signal_150_217.kicad_pcb)
- [Top render](images/top.png), [bottom render](images/bottom.png), [angled render](images/angled.png), and copper views
- [Render hash manifest](evidence/rendering.json), bound to the accepted PCB SHA-256
- [Parity, DRC, exported schematic, and ERC evidence](evidence/)
- [Review status](review-rework-evidence.md)

**Status: unverified prototype.** KiCad 10.0.9 DRC records 16 errors,
including three unconnected ground-zone items, plus 53
warnings. The source-exported schematic now has two ERC warnings: BSS138 symbol
mismatches that need review against the part pin map. CPU/PCH land
maps, power design, startup, signal integrity, and electrical signoff are not
established. Do not connect the
board to a power supply or manufacture it.

The platform is intentionally outside the release qualification matrix and has
no fabrication package. Website showcase integration is a post-merge handoff.
