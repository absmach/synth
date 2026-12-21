# PCB best-practice registry

One row per practice. The point is to see, at a glance, what Synth checks and what it does not.
When a reviewer, a datasheet, a fab or a failed board teaches us something new, add a row here
first, then a ticket.

## Status

| Status | Meaning |
| ------ | ------- |
| Covered | A rule exists on `main` and gates or reports it. |
| Partial | A rule exists but misses part of the practice (named in Notes). |
| In PR | Implemented in an open PR, not on `main` yet. |
| Ticket | Drafted, not built. |
| Missing | No rule, no ticket. |

Rule IDs link to `docs/diagnostics/<ID>.md` when the page exists. Rows marked `unverified` were
filled from the diagnostics index, not from reading the rule's code; confirm before quoting them.

## Sources

| Tag | Source |
| --- | ------ |
| DS | A manufacturer datasheet or application note layout section. |
| STD | A standard (IPC-2221, IPC-2152, IPC-7351, IPC-A-610, ...). |
| FAB | A fabricator's published DFM limits. |
| BOOK | Johnson, *High-Speed Digital Design*; Montrose, *EMC and the Printed Circuit Board*; similar. |
| OWN | Found on our own board or in our own review. |

## Signal integrity and layout

| # | Practice | Source | Status | Rule / ticket | Notes |
| - | -------- | ------ | ------ | ------------- | ----- |
| SI-1 | Decoupling caps close to the IC power pin | DS | In PR | W-SYNTH-PLACE-003 (PR 577); [E-SYNTH-SCHEM-003](diagnostics/E-SYNTH-SCHEM-003.md), [E-SYNTH-POWER-001](diagnostics/E-SYNTH-POWER-001.md), [E-SYNTH-POWER-006](diagnostics/E-SYNTH-POWER-006.md) | Schematic rules (presence, value) are Covered. Placement distance moves to 3 mm pad-to-pad in PR 577, judged only on the capacitors the cluster recogniser binds to an IC. |
| SI-2 | Keep digital signals out of the analog area | BOOK | In PR | W-SYNTH-DRC-026 and inter-group link crossings (PR 577) | Placement only; says nothing about routed copper. [E-SYNTH-ANALOG-001](diagnostics/E-SYNTH-ANALOG-001.md) is the schematic pin-level check. |
| SI-3 | Isolation between RF channels | BOOK | Missing | none | PR 577 separation applies only if both channels are classified Noisy/Sensitive. No channel-to-channel rule or shield/keepout check. |
| SI-4 | Signal must not cross a gap or split in its reference plane | BOOK | Covered | [W-SYNTH-DRC-029](diagnostics/W-SYNTH-DRC-029.md) | [E-SYNTH-POWER-017](diagnostics/E-SYNTH-POWER-017.md) is the schematic-level ground-domain version. The routed check reads zone fills on declared plane layers and reports runs of 0.30 mm or more; a shorter run is treated as the pour's clearance around a via or pad. A pour whose net is not ground or an inferred rail is not a reference plane (noted, not measured). |
| SI-5 | Return via next to a layer-changing signal via | BOOK | Covered | [W-SYNTH-DRC-016](diagnostics/W-SYNTH-DRC-016.md) | |
| SI-6 | Prefer differential signalling on fast links; single-ended is more crosstalk-prone | BOOK | Missing | none | A rule would need an interface-speed notion (from the part or the net class). Open question. |
| SI-7 | Controlled impedance, with a reference plane | STD, DS | Covered | [E-SYNTH-IMPEDANCE-001](diagnostics/E-SYNTH-IMPEDANCE-001.md), [E-SYNTH-DRC-012](diagnostics/E-SYNTH-DRC-012.md), [E-SYNTH-STACKUP-004](diagnostics/E-SYNTH-STACKUP-004.md) | |
| SI-8 | Diff-pair skew and matched-bus skew within budget | STD, DS | Covered | [E-SYNTH-DRC-014](diagnostics/E-SYNTH-DRC-014.md), [E-SYNTH-DRC-019](diagnostics/E-SYNTH-DRC-019.md) | |
| SI-9 | Parallel traces spaced to limit crosstalk | BOOK | Covered | [W-SYNTH-DRC-013](diagnostics/W-SYNTH-DRC-013.md) | |
| SI-10 | Net length limits per class | DS | Covered | [E-SYNTH-DRC-018](diagnostics/E-SYNTH-DRC-018.md) | |
| SI-11 | Thermal reliefs off RF ground pads (solid connection) | DS | Covered | [W-SYNTH-DRC-030](diagnostics/W-SYNTH-DRC-030.md) | RF role by kind/id (balun, LNA, RF switch, RF filter, antenna, antenna matching); an `rf_feed` pin makes a part sensitive, not RF. Reads zone `connect_pads` (including `thru_hole_only`) and pad `zone_connect`. Known gap: a footprint-level `zone_connect` is not read. |
| SI-12 | RF feed has a keepout and a controlled impedance | DS | Covered | [E-SYNTH-RF-001](diagnostics/E-SYNTH-RF-001.md), [E-SYNTH-RF-003](diagnostics/E-SYNTH-RF-003.md) | |
| SI-13 | Noisy parts away from sensitive parts | BOOK | In PR | W-SYNTH-DRC-026 (PR 577) | Centre-to-centre distance, not courtyard clearance (known gap in the PR). |
| SI-14 | Parts spread over the board, not crammed beside unused area | OWN | Covered | [W-SYNTH-DRC-037](diagnostics/W-SYNTH-DRC-037.md) | Reported, not fixed: the placer does not spread parts by itself yet. |
| SI-15 | Parts near the connector they serve, `near:` hints honoured | OWN | Covered | [W-SYNTH-DRC-038](diagnostics/W-SYNTH-DRC-038.md) | Capacitors, regulators and level shifters by declared group; any part by hint. |
| SI-16 | Fast pairs kept clear of a converter's inductor and switching node | OWN | Covered | [W-SYNTH-DRC-039](diagnostics/W-SYNTH-DRC-039.md) | Under the inductor on any layer, or within 1 mm on its own layer. |
| SI-17 | Protection in line on a fast pair, not on a branch | DS | Covered | [W-SYNTH-DRC-042](diagnostics/W-SYNTH-DRC-042.md) | Declared pairs, routed copper. 2 mm is Synth's own limit. |

## Power

| # | Practice | Source | Status | Rule / ticket | Notes |
| - | -------- | ------ | ------ | ------------- | ----- |
| PW-1 | Trace width for the declared current | STD (IPC-2152) | Covered | [E-SYNTH-DRC-015](diagnostics/E-SYNTH-DRC-015.md), [W-SYNTH-DRC-020](diagnostics/W-SYNTH-DRC-020.md) | |
| PW-2 | IR drop within budget | OWN | Covered | [W-SYNTH-DRC-017](diagnostics/W-SYNTH-DRC-017.md) | |
| PW-3 | Regulator input and load within limits | DS | Covered | [E-SYNTH-POWER-009](diagnostics/E-SYNTH-POWER-009.md), [E-SYNTH-POWER-010](diagnostics/E-SYNTH-POWER-010.md) | |
| PW-4 | Feedback divider takes sense from the output, not the switch node | DS | Covered | [E-SYNTH-POWER-011](diagnostics/E-SYNTH-POWER-011.md) | |
| PW-5 | Part runs inside its declared operating envelope | DS | Covered | [E-SYNTH-POWER-012](diagnostics/E-SYNTH-POWER-012.md) | |
| PW-6 | Class-II ceramic derating at DC bias | DS | Covered | [E-SYNTH-CAP-001](diagnostics/E-SYNTH-CAP-001.md) | |
| PW-7 | Junction temperature estimate | DS | Partial | [W-SYNTH-THERMAL-001](diagnostics/W-SYNTH-THERMAL-001.md), [W-SYNTH-THERMAL-002](diagnostics/W-SYNTH-THERMAL-002.md) | Estimate only; no copper-area or via-array check under thermal pads (unverified). |
| PW-8 | Voltage clearance and creepage | STD (IPC-2221) | Covered | [E-SYNTH-DRC-025](diagnostics/E-SYNTH-DRC-025.md) | Not measured on an unfilled pour ([W-SYNTH-DRC-025](diagnostics/W-SYNTH-DRC-025.md)). |
| PW-9 | Heat sources away from temperature-sensitive parts | DS | In PR | W-SYNTH-DRC-027 (PR 577) | |
| PW-10 | Stress-sensitive parts away from edges, holes, connectors | DS | In PR | W-SYNTH-DRC-028 (PR 577) | |
| PW-11 | Surge clamp at the power input connector | OWN | Covered | [W-SYNTH-DRC-034](diagnostics/W-SYNTH-DRC-034.md) | Through fuses, polarity parts and ferrites. 25 mm is Synth's own limit. |
| PW-12 | Bulk capacitor near its input or load | OWN | Covered | [W-SYNTH-DRC-035](diagnostics/W-SYNTH-DRC-035.md) | 22 uF and up. 30 mm is Synth's own limit. |
| PW-13 | Switching node short, wide and on one layer | DS | Covered | [W-SYNTH-DRC-036](diagnostics/W-SYNTH-DRC-036.md) | Vias, inner layers and width; length is not judged. |
| PW-14 | No foreign signal under a switching converter | OWN | Covered | [W-SYNTH-DRC-040](diagnostics/W-SYNTH-DRC-040.md) | On the converter's own layer, between its pins. |
| PW-15 | Converter ground pin joined to its exposed pad under the chip | DS | Covered | [W-SYNTH-DRC-041](diagnostics/W-SYNTH-DRC-041.md) | Track or filled area on the converter's own layer. |

## Interfaces and pin handling

| # | Practice | Source | Status | Rule / ticket | Notes |
| - | -------- | ------ | ------ | ------------- | ----- |
| IF-1 | I2C pull-ups present, rail within device supply | DS | Covered | [E-SYNTH-I2C-002](diagnostics/E-SYNTH-I2C-002.md), [E-SYNTH-POWER-008](diagnostics/E-SYNTH-POWER-008.md) | |
| IF-2 | Open-drain nets have a pull-up | DS | Covered | [E-SYNTH-CONNECT-009](diagnostics/E-SYNTH-CONNECT-009.md) | |
| IF-3 | Reset and boot-mode pins not floating | DS | Covered | [E-SYNTH-RESET-001](diagnostics/E-SYNTH-RESET-001.md), [E-SYNTH-BOOT-001](diagnostics/E-SYNTH-BOOT-001.md) | |
| IF-4 | USB-C CC pull-downs; USB diff capability | DS | Covered | [E-SYNTH-USB-002](diagnostics/E-SYNTH-USB-002.md), [E-SYNTH-USB-001](diagnostics/E-SYNTH-USB-001.md) | |
| IF-5 | ESD protection on external connectors | DS | Covered | [E-SYNTH-ESD-001](diagnostics/E-SYNTH-ESD-001.md) | |
| IF-6 | RS-485 termination switchable, A/B protection | DS, OWN | Partial | [E-SYNTH-RS485-001](diagnostics/E-SYNTH-RS485-001.md) | Jumper and A/B TVS parts deferred (USB-UART board). |
| IF-7 | Clock inputs have a source; no two sources on one net | DS | Covered | [E-SYNTH-CLOCK-001](diagnostics/E-SYNTH-CLOCK-001.md), [E-SYNTH-CLOCK-002](diagnostics/E-SYNTH-CLOCK-002.md) | |
| IF-8 | Crystal load caps and trace length | DS | Missing | none | Datasheet-driven; candidate for the datasheet-rules stage. |
| IF-9 | Board can be programmed / debugged (header or pads reachable) | OWN | Missing | none | |

## Manufacturing and testing

| # | Practice | Source | Status | Rule / ticket | Notes |
| - | -------- | ------ | ------ | ------------- | ----- |
| MF-1 | Silk away from pads and holes; minimum silk width | FAB | Covered | `check_dfm` in `crates/synth-drc/src/dfm.rs` (silk_to_pad, silk_to_hole, silk_line_width) | |
| MF-2 | Pad-to-pad, PTH-to-trace, THT-to-SMD spacing | FAB | Covered | `check_dfm` (pad_to_pad, pth_to_trace, tht_to_smd) | |
| MF-3 | Solder mask opening size | FAB | Covered | `check_dfm` (solder_mask_opening), [E-SYNTH-DRC-010](diagnostics/E-SYNTH-DRC-010.md) | |
| MF-4 | Via geometry above the process floor | FAB | Covered | [E-SYNTH-PROCESS-003](diagnostics/E-SYNTH-PROCESS-003.md) | |
| MF-5 | Fab offers the required process / stackup | FAB | Covered | [E-SYNTH-PROCESS-002](diagnostics/E-SYNTH-PROCESS-002.md), [E-SYNTH-PROCESS-006](diagnostics/E-SYNTH-PROCESS-006.md) | |
| MF-6 | Parts in stock and not obsolete | OWN | Partial | [E-SYNTH-COMP-005](diagnostics/E-SYNTH-COMP-005.md), [W-SYNTH-SUPPLY-002](diagnostics/W-SYNTH-SUPPLY-002.md) | Obsolete flag and distributor identity are checked. Live stock and lifecycle at order time: unverified. |
| MF-7 | Test points reachable (back side, one per key net) | OWN | Missing | none | Today a qualification-review convention, not a rule. |
| MF-8 | Fiducials, panelisation, tooling holes | FAB | Missing | none | |
| MF-9 | Assembly yield feedback from the assembler into rules | OWN | Missing | none | Long term: each assembly review adds a rule. Needs a partner feed. |
| MF-10 | Thermal reliefs on power pads for hand and reflow soldering | STD | Partial | [W-SYNTH-DRC-030](diagnostics/W-SYNTH-DRC-030.md) | The exporter gives plated holes four spokes into ground and supply planes; cooling vias, RF parts and declared pours stay solid. Info note: a large exposed or power pad solid to a pour with one paste aperture is noted. No rule checks an edited board for a relief on a power pad. |

## Adding a row

1. Pick the next number in the section.
2. Fill Source with the tag and the document or practice it came from.
3. Status starts at Missing. Search `docs/diagnostics/` and `crates/synth-drc/src` before choosing otherwise.
4. If you build a rule, change Status in the same PR and link the diagnostic page.
5. Keep Notes to the gap, not the rationale.
