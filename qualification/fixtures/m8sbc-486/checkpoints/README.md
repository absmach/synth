# M8SBC-486 latest qualification checkpoint

This directory keeps one final saved candidate from the M8SBC-486 Mini-ITX
Synth MCP qualification. Earlier incremental route snapshots and duplicate
project exports were removed. The authoritative upstream-derived source
fixture remains in `../source/`.

The final board and its parity evidence are in `phase2h-parity/`. The
170 × 170 mm Mini-ITX outline and C/F/H/J mounting pattern are preserved. This
is an incomplete negative qualification result: KiCad reports zero ERC
violations, zero DRC errors, two silkscreen warnings, and 283 unconnected
items. Whole-board readback finds 85 unrouted nets and three unresolved
connections (U2 GND, /A8, /A17). Netlist parity has zero violations across 190
connected net groups and 335 pad groups.

The candidate lacks PCIe, NVMe, and SATA; no fabrication outputs were
generated. Do not treat it as a completed or fabrication-ready motherboard.
`route-evidence.json` records the retained final result and its limits.
