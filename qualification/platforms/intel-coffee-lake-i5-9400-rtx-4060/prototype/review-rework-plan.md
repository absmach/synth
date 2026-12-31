# Desktop motherboard review work plan and status

Keep one canonical 14-layer MicroATX candidate and the existing PR. The goal is a credible marketing-facing prototype for technical customers, not a validated, bootable, power-safe, or fabrication-ready product.

## Verified in the latest pass

- Re-ran KiCad 10.0.9 DRC with zone refill and all-track errors after fixing project footprint-library links, explicitly disconnecting unused ATX −12 V pin J9.14, and incrementally rerouting HDMI DDC SCL, PCH_PWROK, PCH_RTCX2, and PCH_SLP_S3_N: 16 error-severity violations, no shorts, 53 warnings, and three unconnected GND-zone findings.
- Widened two short +3V3 segments to the declared 0.10 mm minimum and changed J10 EPS ground pad 2 to a solid zone connection. These edits removed two width errors and the starved-thermal error without changing pad/net topology.
- Updated exact-hash parity after removing the unused J9.14 endpoint: 230 components, 487 nets, and 1,710 connected endpoints; no missing or extra pads. Source, PCB, and DRC hashes are bound in the evidence.
- Resolved platform-specific footprint links in the KiCad project, added genuine KiCad LQFP-128 and VSON-10 footprints with provenance, and recorded exported-schematic ERC: zero errors and two remaining BSS138 symbol mismatch warnings.
- Added a platform prototype manifest, a discoverability index, and a Rust test for prototype-only status and exact-hash evidence binding. Reorganized the source, PCB, tools, images, and evidence into package folders while preserving pad/net topology and changing copper only for documented J10, +3V3-width, J9.14, HDMI DDC SCL, and PCH_PWROK work.
- Bounded KRT reroutes of HDMI DDC SCL, PCH_PWROK, PCH_RTCX2, and PCH_SLP_S3_N were promoted after disposable trials reduced the error set without adding new error signatures or unconnected items. Pad/net topology stayed identical across all 2,224 PCB pads.

## Remaining

1. Repair the remaining PCH, Q1/L10, HDMI, net_44/net_63, courtyard, and ground-zone DRC defects incrementally. Re-run DRC after each small batch and reject any batch that adds a short or open.
2. Validate reset, CPU GT/SA/IO power stages, PCH clock, PCIe coupling, HDMI, audio, and decoupling against authoritative platform and component documentation before changing source/PCB topology. Keep all unverified CPU/PCH pin-map and power claims explicit.
3. Finish moving reusable motherboard creation checks into Synth's normal validation/export path; keep only fixture orchestration in platform tools. Add focused tests for connector pinouts and geometry, rail sources, interface coupling, placeholder rejection, and report hash binding. A shared nested footprint-library discovery fix and focused regression test were added. The local targeted Rust test could not run: the existing 61 GB `target/debug` cache produced errors for `Board` fields and footprint fields that do not exist in the checked-out source. I did not clean or rebuild this cache because the machine has 63 GB free disk; run the test in a clean CI build or a controlled cache rebuild.
4. Review the two remaining ERC BSS138 symbol warnings and all DRC warnings/ignored checks. Confirm the exported schematic after the J9.14 no-connect correction.
5. Top/bottom/angled renders and copper views are present. After the electrical/DRC work, refresh renders and PR description from the accepted final board, then verify and push. Website showcase work remains a post-merge handoff.

The board is still not DRC-clean. Do not connect it to an ATX supply, call it bootable, or present it as manufacturing-ready.
