# MicroATX review rework evidence

## Current canonical board, 2026-12-27

The authoritative design is
`release/i5_9400_b360_microatx_prototype.kicad_pcb`, generated from the parent
Synth source. Rechecks were run directly on that file after the connector and
outline corrections; no other motherboard copper is used as routing evidence.

- Independent copper connectivity: 430 routed nets, 7,002 segments, 1,905
  vias, 1,882 pads and 12 zones. Every routed net is connected; KiCad refill
  agrees with the independent copper grader. See
  `release/final-independent-connectivity.log`.
- KiCad 10.0.9 DRC after zone refill: 0 reported violations and 0 unconnected
  items. Five check families are explicitly ignored in the project report;
  this is a clean physical-layout check under the saved project rules, not a
  signoff of electrical function. See `release/verification-kicad-drc.json`.
- KiCad ERC: 0 reported violations; four check families are explicitly
  ignored. See `release/verification-kicad-erc.json`.
- Synth-to-PCB endpoint parity: pass, 434 Synth nets, 1,138 connected Synth
  endpoints and 1,138 connected PCB pads, with no missing or extra endpoints.
  See `release/verification-netlist-parity.json`.
- Current Synth MCP 0.1.8 validation: 0 errors, 168 warnings, and 0 missing
  support-circuit findings. The remaining warnings include unverified
  prototype parts and impedance advisories; this does not prove electrical
  operation. The exact result is in `release/verification-synth-mcp.json`.
- The board is a 244 mm square, 12-copper-layer HDI prototype. Current
  top/bottom/angled KiCad 3D renders and per-layer views are in `images/`.

## Mechanical and routing corrections

- The EPS12V footprint pin assignment is PSU-correct: pins 1, 3, 5 and 7 are
  ground; pins 2, 4, 6 and 8 are +12 V. The ATX 24-pin assignment follows the
  standard rails and control pins, with pin 20 NC.
- The CUI USB2 and Molex USB3 land patterns are through-hole. The three CUI
  SJ1-3525N audio footprints use five electrical contacts and five NPTH
  locating holes. Their construction guides were moved off Edge.Cuts so they
  no longer create internal board-outline edges. The audio jacks were moved
  to the rear edge with their mating faces outward.
- The USB, HDMI, Ethernet and audio connectors are clustered on one board
  edge. The RJ45 mating-face side was restored to the footprint’s library
  orientation. J12 was moved clear of the graphics slot and the stale J3
  position was corrected.
- The project-local library table resolves the custom DesktopProto, audio and
  RJ footprints used by the canonical board.
- Corrected registry pin semantics after checking the current Synth knowledge
  findings: TPS2561 PowerPAD is ground-referenced, ALC892 DVSS/AVSS pins and
  the prototype CPU/DrMOS grounds are ground references, and the DrMOS SW pin
  is a switching output rather than a supply rail. These corrections do not
  change board connectivity or routed copper. TI's TPS2561 data sheet states
  that its PowerPAD is internally connected to ground and connects to GND:
  [TPS2561 data sheet, pin functions](https://www.ti.com/lit/ds/symlink/tps2561.pdf).

## Remaining electrical and qualification gaps

The routing and physical checks do not make this a working or PSU-safe
motherboard. The source itself still shows these omissions:

- `DIMM_1V2` connects only the two DIMM socket power pins and C12; it has no
  regulator output. DDR4 VPP, VTT and reference support are also absent.
- The current 288-pin UDIMM registry mapping is not a valid DDR4 contact map.
  It maps `DQ0` to contact 1, which Micron identifies as NC; `VDD` to contact
  112, which Micron identifies as VSS; `GND` to contact 113, which Micron
  identifies as DQ46; and `VREFCA` to contact 110, which Micron identifies as
  DM5_n/DBI5_n. The current 430-net copper and 1,138-endpoint parity checks
  therefore prove connectivity against the synthetic names only, not a
  correctly wired DDR4 UDIMM interface. Correcting the package map will change
  physical pad endpoints and requires an isolated candidate plus focused
  memory-net rerouting before promotion.
- The isolated DDR4 candidate now contains all 288 distinct physical contact
  numbers from Micron MTA16ATF1G64AZ-2G1A1 Rev. C Table 4: 26 VDD, 94 VSS,
  five VPP, two VTT, one VDDSPD, one VREFCA and 128 signal contacts. The
  reviewed map has no contact-number mismatches. Its Synth-only prototype
  circuits define separate 1.2 V VDD, 2.5 V VPP/SPD, TPS51200 VTT/VREF and
  input/output passives. Revalidation reports 0 errors, 176 warnings and one
  informational diagnostic. The initial candidate was unrouted; a later
  Synth-generated placement and KRT checkpoint is now partially routed, but
  it is **not promoted**. Its second-rank controls, DM/DBI and SPD bus are not
  connected to the PCH model, and power sequencing and signal-integrity design
  remain incomplete. The candidate, pin-map audit and diagnostics are under
  `release/ddr4-pinmap-candidate/`.
- +5VSB, PS_ON_N and PWR_OK each terminate at the ATX connector. There is no
  standby/Super-I/O power-control path, power-button circuit or reset
  sequencing block. U3.ENABLE is no-connect.
- The CPU VRM and DrMOS packages are prototype stand-ins, not a verified
  controller/power-stage design. Several CPU/PCH/DDR contact maps and package
  definitions remain synthetic and unverified against the exact i5-9400 and
  B360 package revisions.
- The saved Synth diagnostics still include differential-pair skew and
  prototype-package advisories. DRC does not verify high-speed channel
  quality, memory timing, power integrity, firmware boot, thermal margins or
  actual device compatibility.
- The current assembly render has no exact public 3D model for the LGA1151
  socket, B360 package, DIMM sockets or PCIe slot. It intentionally leaves
  those solids absent rather than substituting a mismatched part. The CUI
  audio STEP is bundled; other installed exact models are used where their
  footprint definitions provide them.

This is a fully connected Synth/KiCad routing prototype, not a functionally
qualified or fabrication-ready motherboard. Do not attach an ATX PSU. The
next PCB work is to add and route documented DDR4 rails and startup/control
support, then refresh the exported board, checks and fabrication files.

## Public mechanical references

- [MicroATX Motherboard Interface Specification v1.2](https://xdevs.com/doc/_PC_HW/Form_factors/matxspe1.2.pdf)
- [Molex Mini-Fit Jr 5566 footprint family](https://kicad.github.io/footprints/Connector_Molex)
- [Same Sky UJ2-ADH-TH USB2 datasheet](https://www.cuidevices.com/product/resource/uj2-adh-th.pdf)
- [Same Sky SJ1-3525N footprint](https://www.sameskydevices.com/product/resource/pcbfootprint/sj1-3525n)
- [Same Sky SJ1-3525N 3D model](https://www.sameskydevices.com/product/resource/3dmodel/sj1-3525n)
- [KiCad Packages3D library and model guidance](https://gitlab.com/kicad/libraries/kicad-packages3D)
- [Micron 8GB x64 DDR4 UDIMM, Rev. C, Table 4 pin assignments](https://datasheet.octopart.com/MTA16ATF1G64AZ-2G1A1-Micron-datasheet-180658579.pdf#page=3)

## Copper-preservation experiment, 2026-12-27

To avoid replacing the routed board with an unrouted regeneration, I tested a
separate Synth import/export round trip from the canonical release PCB. The
candidate remained isolated under `release/copper-roundtrip/` and was not
promoted. Synth's import-sidecar format is not the same as the layout-pack
`copper.toml` format accepted by `build-board`; the direct build attempt
stopped at placement schema validation. The import/export route did read
imported copper, but the candidate failed validation with 373 connected nets
and 57 open nets (5,603 segments and 1,631 vias), while the canonical board
still verifies at 430 connected routed nets (7,002 segments and 1,905 vias).
The generated candidate also had 47 blocking signal/power-integrity findings.
The round trip is lossy for this board; the canonical PCB remains authoritative.

The same experiment confirmed that export needs the custom footprint search
root at `user-registry/prototype/parts/footprints` (`SYNTH_USER_FOOTPRINT_DIR`).
This resolves the checked-in prototype footprints but does not fix the copper
regression. Any future circuit or placement candidate must preserve and
re-verify the existing copper rather than use this round trip as a replacement.

The exact TE Connectivity LGA1151 socket candidate is TE 2287402-1. TE's
product page identifies it as an LGA1151, 1,151-position socket with 0.91 mm
grid pitch and lists a customer-view STEP archive. TE currently marks the part
obsolete. The exact STEP was not added to the repository in this pass, so the
current render still has no socket body model:
[TE 2287402-1 product and CAD page](https://www.te.com/en/product-2287402-1.html).

## DDR4 routing diagnostics, 2026-12-27

The isolated candidate adds the complete Micron Rev. C 288-contact UDIMM map,
separate 1.2 V VDD, 2.5 V VPP/SPD, TPS51200 VTT/VREF support, and their local
passives. It remains a candidate; its new routing has not passed connectivity
or physical DRC and has not replaced the routed release PCB.

- A 4 GiB-capped KRT single-net pass could not allocate an 8.81 MiB Boolean
  grid while building its 3,039 by 3,039 obstacle map. No route was added.
- On the under-pad checkpoint, U1.220 (`net_151`) is crossed on In1.Cu by an
  existing `net_240` track. The fanout helper correctly refused a blind via
  there (`via 0.000 mm from track`); forcing that via would create a short.
- `net_240` is U1.22 to J3.22. Removing its old track and adding a blind
  U1.22-to-In2 escape did not make the link routable. KRT reported blockers
  `net_233`, `net_257`, `net_246`, `net_149`, `net_138` and `net_228`.
  Routing `net_240` first after lifting those six still failed, with blockers
  `net_238`, `net_227` and `net_279`.
- These experiments were bounded to one selected net, used a 6 GiB process
  ceiling, and wrote separate candidate boards. They did not edit the
  canonical PCB. The diagnostics show that route order alone cannot solve the
  current dense DIMM-to-CPU escape; placement/escape geometry must change
  before the candidate is routed again.

## TE DDR4 socket checkpoint, 2026-12-27

Added a footprint-only package for orderable TE 1-2199188-1, using the
manufacturer's recommended 0.85 mm contact pitch, 2.2 mm row spacing, 0.66 mm
finished holes and split contact field. It has 288 plated contacts and two
non-plated retention holes. The exact STEP download was not available, so the
footprint intentionally has no 3D model. J1/J2 are placed vertically to the
right of the CPU in the sidecar.

Synth validates the source with 0 errors (176 warnings) and generated a
175-part checkpoint at
`release/ddr4-pinmap-candidate/i5_9400_b360_te_socket_layout_candidate.kicad_pcb`.
The changed through-hole contact positions invalidate the old DIMM escape
copper. The first layout checkpoint had zero tracks and was not promoted.

## TE DDR4 incremental routing checkpoint, 2026-12-27

The updated placement was routed incrementally on the Synth-generated board
using Kicad Routing Tools. The saved accepted checkpoint is
`release/ddr4-pinmap-candidate/i5_9400_b360_te_pch_bga_escape_ordered_retry.kicad_pcb`.
It contains 2,263 track segments and 487 vias over 12 copper layers. KRT
reports 69 connected nets and 376 unrouted nets; the GND net is still split
and the board has no copper zones. This is progress only, not a complete
routed motherboard or a replacement for the current release PCB.

The incremental route sequence closed the DDR rails (`DIMM_1V2`, VTT, VREF,
VPP, +12V, +3V3, VCORE and VCCSA), then VCCIO, VDDQ and +5V. A targeted
`+5V` repair connected U9.7 and passed the selected-net connectivity check.
The B360 pass connected 54 of 57 signal nets; a subsequent ordered retry
closed the remaining `net_333`, `net_342` and `net_343`. KRT's improvement
gate accepted each saved step with no previously connected net lost.

Two bounded attempts did not produce a checkpoint: a combined CPU/PCH pass
hit its 150-second cap, and a 0.025 mm-grid microvia retry failed allocation
after growing the obstacle map to about 2.2 GB. Neither changed the accepted
PCB. The normal-grid chipset retry is saved as the durable route result. The
CPU still has 301 open nets, so routing must continue in smaller observable
batches from this checkpoint. Independent KiCad DRC/ERC, netlist parity,
zone-fill, fab outputs and Synth MCP qualification have not yet been run on
this candidate.

CPU batch update: `net_10*` through `net_14*` connected 55/55 selected nets.
The saved checkpoint
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_100_149_checkpoint.kicad_pcb`
has 4,084 tracks and 873 vias; global connectivity reports 321 unrouted nets
and no disconnected copper among routed nets. KRT wrote the board before its
wrapper hit the 150-second timeout, so the independent `check_connected`
result verifies the batch and current board state.

The next CPU batch (`net_15*` through `net_19*`) closed 51 more nets and
passed KRT's improvement gate with no lost nets. Its checkpoint
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_150_199_checkpoint.kicad_pcb`
has 5,707 track segments and 1,357 vias, and independent connectivity reports
270 unrouted nets. Four open DIMM signals remain from this range (`net_15`, `net_16`,
`net_178`, `net_179`); all existing copper remains connected.

The third CPU batch (`net_20*` through `net_24*`) closed 35/55 nets and was
accepted by KRT with no lost connections. The checkpoint
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_200_249_checkpoint.kicad_pcb`
has 6,716 track segments and 1,751 vias; independent connectivity reports
235 unrouted nets. The remaining opens in this group terminate at J1/J2 DIMM
and J3 graphics-slot pads and are retained for targeted escape repair.

A second pass on that range closed `net_250`, `net_272` and the partial
`net_285`; independent checking now finds 219 unrouted nets and no split
copper. The current checkpoint is
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_250_299_retry_checkpoint.kicad_pcb`
with 7,098 track segments and 1,937 vias. Twenty-five nets in this range
remain open for later targeted routing.

The `net_30*` through `net_34*` pass connected 11 additional nets and was
accepted by KRT without losing existing connectivity. Its checkpoint
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_300_349_checkpoint.kicad_pcb`
has 7,264 track segments and 2,005 vias; independent connectivity reports
208 unrouted nets. Five opens in this numeric range remain, all with zero
partial copper; no already-routed net is split.

The `net_35*` through `net_39*` batch connected 30 nets, and a targeted retry
connected two more. The saved retry checkpoint
`release/ddr4-pinmap-candidate/i5_9400_b360_te_cpu_nets_350_399_retry_checkpoint.kicad_pcb`
has 7,956 track segments and 2,160 vias. Independent connectivity reports
174 unrouted nets plus two split nets (`net_35`, `net_377`); four more nets in
the range are still completely open. These are marked for targeted cleanup.

## Continued route checkpoint

The regenerated 175-footprint candidate had discarded most copper from the
earlier 138-footprint release. I resumed from its saved 12-layer checkpoints
and used `merge_same_board_copper.py --nets ...` to bring back only successful
routes from earlier checkpoints after confirming identical pad geometry and
placement. This avoided copying any unrelated board's copper.

The reordered CPU batches closed `net_0`–`net_15`, `net_20`, `net_21`,
`net_23`, `net_24`, `net_27`–`net_34`, `net_37`–`net_99`, the successful
higher-numbered CPU subsets, and `net_178`, `net_179`, `net_286`, `net_320`,
`net_377` and `net_383`. Later batches closed the HDMI DDC, Ethernet,
USB/audio support, DDR power and VRM phase nets. The latest candidate is
`release/ddr4-pinmap-candidate/resume_batch_025_buried_stitches.kicad_pcb`.
It contains the added component population, all non-GND nets routed, and an
In1/B.Cu ground-plane attempt with GND stitching.

KiCad 10 DRC on that checkpoint still reports **47 GND unconnected items and
1,469 DRC violations**. The residuals are ground-plane splits and spacing,
via and crossing violations; this is not a clean or fabrication-ready board.
No netlist parity or final Synth MCP qualification has been run on this
checkpoint. Keep the original release PCB unchanged as the fallback.

## All-net routing checkpoint (latest)

An incremental 12-layer KRT route from the 175-footprint candidate closed the
remaining GND breaks. Independent `check_connected.py` reports **all 445 nets
fully connected** on
`release/ddr4-pinmap-candidate/i5_9400_b360_microatx_all_nets_connected_checkpoint.kicad_pcb`.
The route uses a B.Cu GND plane; the route log and JSON are saved alongside
`resume_batch_037_u2_ground_rescue`.

This checkpoint is not yet DRC-clean: KiCad 10 reports 0 unconnected items,
but 1,467 DRC violations. The report is
`release/ddr4-pinmap-candidate/resume_batch_037.drc.json`; its major classes
include 199 track crossings, 199 shorts, 199 via-diameter violations (0.20 mm
microvias against a 0.30 mm board minimum), 499 clearances and several outline,
edge-clearance, hole and footprint-library findings. Do not describe this as
fabrication-ready. The latest copper is saved in-repository while the remaining
DRC work is investigated; the original release PCB remains unchanged.

## Best incremental clean-base route (current)

The latest route work starts from a same-board copper preservation merge. The
helper verified 186 unchanged nets and copied 2,929 track/via objects only
where placement and pad geometry still match; report:
`release/ddr4-pinmap-candidate/resume_batch_048_exact_baseline_copper.json`.
Three incremental KRT passes added more clean copper. The latest board is
`release/ddr4-pinmap-candidate/i5_9400_b360_microatx_best_incremental_checkpoint.kicad_pcb`.
Independent KiCad DRC reports **305 unconnected items and 203 violations**
(`resume_batch_055.drc.json`), so routing is still incomplete. This is a much
cleaner candidate than the all-connected experiment: that experiment had 0
unconnected items but 1,467 DRC violations, including 199 track crossings and
199 shorts. The legacy 138-part PCB remains the only clean DRC board (0 DRC
violations); the 175-part candidate still needs more routing and geometry work.


## Latest bounded HDI routing attempt

A KRT `quick 1` pass at 0.075 mm track/clearance on the 12-layer candidate
reduced KiCad's open count from 305 to **302**. The independent DRC report
for `resume_batch_058_hdi_escape.kicad_pcb` has **199 violations**, down from
203 on the previous best checkpoint. KRT routed four single-ended nets in
that pass; it did not close the board. Checkpoint, log and DRC report are
saved next to the route candidate.

A follow-up tested HDI microvia escapes for the CPU socket and B360 chipset.
KRT placed 494 F.Cu-to-In1.Cu microvia escapes (7 declined) at the project's
0.20/0.10 mm microvia floor, but KiCad then reported 302 unconnected items
and 546 violations because the escapes were not yet joined into complete
nets. That file is diagnostic only. Later scoped CPU attempts found the
remaining pads blocked by static existing copper; one 0.05 mm grid trial
failed due KRT's memory allocation, and one-net probes did not route. No
route from those attempts supersedes the 302-open checkpoint.
