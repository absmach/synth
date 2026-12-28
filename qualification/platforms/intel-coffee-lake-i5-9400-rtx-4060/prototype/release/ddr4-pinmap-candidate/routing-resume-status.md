# Routing resume status

## Current checkpoint

`i5_9400_b360_ddr_signal_150_217.kicad_pcb` is the best saved checkpoint. It has 175 footprints and 12 copper layers. It is not a completed route.

## Measured progress

- Starting checkpoint: 58 KiCad unconnected items.
- Routed `net_5`, `net_24`, and 19 nets in the `net_160` to `net_189` signal range. The KRT runs used 0.127 mm tracks, 0.46 mm vias, 0.20 mm drills, 0.10 mm signal clearance, and the existing 12-layer stack.
- A focused GND route used 0.20 mm tracks, 0.46 mm vias, 0.20 mm drills, and 0.15 mm clearance. KiCad's independent checker now reports 20 unconnected items: four GND zone links and 16 signal nets: `net_31`, `net_44`, `net_55`, `net_63`, `net_68`, `net_82`, `net_140`, `net_151`, `net_154`, `net_162`, `net_174`, `net_207`, `net_210`, `net_211`, `net_215`, and `net_292`.
- Independent KiCad 10 DRC on the current board reports 20 unconnected-item errors and 46 warnings. Warning types: 24 library footprint issues, 8 silk-over-copper, 8 dangling tracks, 4 footprint mismatches, and 2 dangling vias. The report is `ddr_signal_150_217_drc.json`.
- The last GND pass connected 369/374 KRT pad pairs; KiCad still finds four disconnected GND zone links. Its result is retained as `resume-gnd-closure-v046.kicad_pcb`.

## Remaining route blockers

U1 is a custom 315-pad LGA concept at 0.914 mm pitch. Several outstanding nets have no U1 escape stub; KRT reports their pads boxed by existing copper and static package geometry. Examples include `net_63` at U1.132, `net_68` at U1.137, `net_82` at U1.151, and `net_174` at U1.243. A 0.41 mm dogbone via did not fit those sites. Under-pad escape is disallowed by the board's declared escape policy. Targeted rip-up and 0.05 mm-grid runs did not free these pads. The next meaningful change is to rework the U1 escape copper as a coordinated fanout, then route the affected nets and displaced blockers together.

## Fabrication caveat

KRT reports 219 vias in pad or paste openings. 208 were already filled and capped in the input; 11 are not recorded as Type VII. The fabrication package must state IPC-4761 Type VII filled, capped, and plated for every via-in-pad site, or those sites must be redesigned. This board is not ready to fabricate.

Resume from `i5_9400_b360_ddr_signal_150_217.kicad_pcb` and its sibling `.kicad_pro`. Do not use `all_nets_connected_checkpoint`; prior KiCad DRC found 1,467 violations there.
