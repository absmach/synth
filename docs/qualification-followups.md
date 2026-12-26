# Qualification follow-ups

Status: accepted, 2026-11-13. Covers #396 and #423.

## Class B buck board (#396)

The buck board is an approved **experimental** contribution, not a Class B
release. Remaining release blockers:

1. ~~Eleven signal vias have no compliant ground return via.~~ No longer
   reproduces: with KiCadRoutingTools 9399bfb on this branch (2026-11-13) the
   routed package passes the release gate with no return-via findings, and
   the matrix row asserts the manufacturing stage as `pass`. The routed
   artifact should be regenerated and its DRC record refreshed from that
   route before a release.
2. The LMR38010 thermal-via array is 2x3; the manufacturer's example is 4x3.
   It needs the declared filled/capped process and a regenerated DRC record.
3. The final schematic needs the professional-readability pass (no
   wire-through-text, no ambiguous crossings).
4. Independent power/SI/PI review has not been recorded for surge, thermal,
   converter stability, derating, switch-node/EMI, grounding/feedback or
   power-good behaviour.

Until the rest close, the board stays `experimental` and its README says so.

## Class A I2C sensor node (#423)

The package is approved against its final Gerber hash. The remaining findings
are documented rather than hidden:

- twelve return-via advisories are accepted for slow nets (`edge_rate slow`);
- two dangling `U2` branches are removed by the post-route stub prune when the
  binding enables it, and the run record names them when it cannot;
- the BME680 SDO-to-ground warning is an intentional I2C address strap;
- footprint-library mismatch warnings are removed on new exports because the
  silkscreen pass now preserves library footprint bytes;
- the 0.127 mm stubs and the density remain a known limitation of the fitted
  outline on that board.

Each of these is machine-readable in the routing/ERC records, so a reviewer
does not have to trust prose.

## Rule

A qualification record is not a claim that a board is good. It is a list of
what was checked, on which commit, and what remains unverified.

## Complex-board qualification (#702)

Status: the desktop-board routing and independent KiCad checks are now complete
on the saved MicroATX prototype (2026-12-26). See the Intel platform's
[`prototype/release/README.md`](../qualification/platforms/intel-coffee-lake-i5-9400-rtx-4060/prototype/release/README.md)
for the board, fab files, and reports. All 336 nets are connected; KiCad ERC
has zero violations and DRC has zero errors/unconnected items. The Synth audit
still has 27 differential-pair skew errors and SI warnings, and the CPU/PCH
contact maps are conceptual. Treat this as a completed routed workflow
prototype, not a vendor-qualified desktop motherboard or high-speed signoff.

### Desktop motherboard prompt

The request “design a motherboard to support an AMD Ryzen 7000 processor and
NVIDIA RTX 4060” cannot yet be qualified by the core registry. Queries to
`synth registry capabilities` for `processor_socket/AM5`,
`installed_processor/Ryzen 7000`, `dimm_socket/DDR5`, and
`expansion_card_slot/PCIe` each return `status: gap` with
`PLATFORM-CAPABILITY-MISSING`. The missing entries must be for exact,
orderable, source-backed parts and interfaces; keyword matches are not
qualification evidence.

This is a gap in the current local platform data, not an AMD-only design
limit. A platform researcher may go beyond the installed registry: use
authoritative public sources for any vendor, then import or author exact
Tier-2 parts and platform mappings with source revisions and access/license
provenance. The resulting records remain unverified until their pin maps,
ratings, interfaces, and mechanical data are reviewed. If a vendor source does
not establish a required fact, report that specific gap rather than guessing
or substituting a different provider.

### Vendor-neutral source lead for C7

The qualification workflow must not encode AMD as the only supported processor
provider. The exact desktop Ryzen 7000 prompt is one target; platform
capabilities and source acquisition are profile-driven so a caller can research
and author an Intel or other vendor profile when the user asks for it. The MCP
caller is responsible for that research because `synth_synthesize` does not
browse. A profile created from external sources must retain source revision,
license/access notes and exact pin/interface mappings, and remain unverified
until reviewed. Qualification must show that a non-AMD profile can be added
and queried through the same workflow; it must not present an incomplete Intel
candidate as a completed or routable motherboard.

[Antmicro's COM Express 7 Baseboard](https://github.com/antmicro/com-express-7-baseboard)
is a public KiCad project under Apache-2.0. Its documented external interfaces
include an OCuLink PCIe x4 connector and two M.2 PCIe x4 sockets; the board file
identifies revision 1.1.2, dated 2025-02-04. This is a practical source for a
PCIe-channel fixture and an expanded compute baseboard graph beyond the CM4
design. A bounded local import of its schematic and 8-layer PCB completed in
under five seconds and produced 805 components and 1,000 nets, including the
four-lane OCuLink differential pairs. This confirms that Synth can ingest the
vendor-neutral source graph for research.

It is a baseboard for COM Express modules, not a complete processor module.
It does not by itself identify the installed CPU or prove the module's pin map,
memory topology, power sequencing, or firmware. Pairing it with an exact,
documented module and its authorized interface data is still required before
it can serve as the processor-mainboard fixture. Its checked-in routed PCB is
reference material, not Synth-generated route evidence. The baseline import at
`d0815646d5ddabe2c7932c00112a651fc31e3fc3` reported 1,003 warnings and no
errors, including 675 unimported no-connect markers, 288 DNP parts treated as
populated, an unclosed board outline, and loss of the 8-layer stackup and
conditional length/skew rules. The current importer preserves no-connects,
stores exact non-rectangular outlines in the placement sidecar, keeps DNP state
in Synth source, and imports/re-exports the 8-layer copper/dielectric stackup.
The DNP/stackup behavior have import/export regressions; no-connect and outline
preservation are now covered by the CLI+MCP integration test. Scoped length/skew
rules remain KiCad-only and are reported as unmapped. The Antmicro project has
not been re-imported against this branch, so it is not yet a qualified fixture.
Do not route or qualify it until its imported graph and channel constraints have
been independently reviewed.

[MinnowBoard Turbot B, dual-core F400_R302](https://github.com/MinnowBoard-org/design-files/tree/master/minnowboard-turbot-dual-core/pcb-F400_R302_Turbot-B)
is a second candidate with a distinct Intel platform. The board-specific
[license](https://github.com/MinnowBoard-org/design-files/blob/master/minnowboard-turbot-dual-core/pcb-F400_R302_Turbot-B/license.md)
is CC BY-SA 3.0; the product documentation identifies an Intel Atom E3826,
2 GB DDR3L memory, and HSE/LSE external expansion connectors. This is useful
evidence that a vendor-neutral workflow should support Intel parts and
platform mappings too. It is an embedded SBC, not an AM5/RTX desktop board,
and the published CAD source is Mentor Graphics Expedition rather than KiCad.
The source directory publishes a schematic PDF, BOM, Mentor database archive,
Gerber archive, and mechanical DXF under that board-specific license. Intel's
[E3826 product specification](https://www.intel.com/content/www/us/en/products/sku/78477/intel-atom-processor-e3826-1m-cache-1-46-ghz/specifications.html)
identifies the FCBGA1170 package and 25 x 27 mm dimensions. This is a useful
source lead for an Intel profile, but neither product-level facts nor the
vendor's pre-routed database establish a reviewed Synth pin map or a
Synth-generated board.

On 2026-12-18, the live MCP `synth_search_platform_capabilities` tool was
called for `installed_processor` / `Intel Atom E3826` and for `processor_socket` /
`FCBGA1170`, each with `min_evidence = datasheet_backed`. Both returned
`status: gap`, zero matches, and the `PLATFORM-CAPABILITY-MISSING`
remediation. The release MCP server's `tools/list` advertises the same
capability search, `synth_author_part`, and `synth_synthesize`; the latter
instructs its calling agent to consult authoritative external vendor sources,
author/import exact Tier-2 records with source URL, revision, license, pin map,
and interface data, and keep incomplete records unverified. It explicitly
does not browse itself. The tool path therefore permits the caller to go
beyond the installed registry, while this live Intel query confirms that no
reviewed Intel processor profile has yet been added. The connector pinout and
a conversion or re-authored Synth fixture still need independent review before
the Turbot can count as a C7 generation target.

The Rust test `an_agent_authored_platform_profile_becomes_searchable_without_claiming_review`
uses a `Fixture Vendor` and `vendor.example` source. It now covers author →
capability search → `synth_synthesize` with the same explicitly supplied
Tier-2 directory. The actual stdio MCP server was also called through those
three tools: the profile was authored, returned as one `partial` /
`unverified` capability, and compiled by `synth_synthesize` without a
host-wide `SYNTH_USER_REGISTRY_DIR`; generated source SHA-256 was
`31c410ce804bec7dc2519319942e13b4e99d145dedc40ce57d617fc6b9411631`.
This validates the extension path, not external-source acquisition or a real
Intel profile: the profile and source URL are deliberately synthetic. The
live Intel gap query and the CM4 MCP run above still leave that cross-vendor
qualification open.

### Intel processor mainboard source trial

The public [M8SBC-486 project](https://github.com/maniekx86/M8SBC-486) is a
documented Intel 486 mainboard with a PGA-168 CPU socket, a Spartan II FPGA
chipset, SRAM/ROM, and two external 16-bit ISA slots. Its PCB source directory
declares GPL-3.0; the separately contributed 486 socket library has its own
GPL-3.0 notice. The pinned board, hierarchical schematics, relevant libraries,
upstream documentation and both license texts now live in
`qualification/fixtures/m8sbc-486/`, with per-file hashes in
`SOURCE.SHA256SUMS`. The fixture remains under its upstream licenses rather
than the repository's Apache-2.0 license. At source commit
`9e0c9d987628b49decad9bfa9c32ed7bf34aecee`, the KiCad board SHA-256 is
`302e4bd6ce02d252c96f1f4a24d9e07da486488afc202f3fa7347bd743974d75` and the
top-level schematic SHA-256 is
`af157b6255b6cce71cebfecad03ed0020eca05dbe2ff4b9372243a38ae1d556d`.

The current importer produced a 4-layer Synth source with 127 components,
335 PCB nets (204 connected nets and 131 explicit no-connects), and 974
connections. The schematic does not provide MPN/LCSC properties for these
symbols, so all 127 parts were written as generated, unverified Tier-2 parts.
Independent `synth validate` reported zero errors but hundreds of warnings,
including unverified part identities and incomplete power evidence; that is a
structural import result, not a release pass. A regression prevents a TQFP-144
footprint alone from mapping the board's XC2S100 Spartan II to an unrelated
iCE40 registry part. Exact identity must include the board's actual footprint,
and an obsolete part's substitute must preserve that footprint too. When a
schematic supplies exact MPN/LCSC metadata, the importer now uses it before a
generic board value; conflicting board/schematic metadata stays unverified
with a warning.

At Synth commit `c867ba51fae10f8c72ba127a67f48aa0f4ae9d62`, the real stdio MCP
`synth_synthesize` workflow accepted the Intel motherboard-class prompt and
imported board after a fresh run through the updated KiCad importer. The run
retained 127 components, 204 connected nets, 974 connections, and 131
no-connects; all 127 imported parts remain generated/unverified because the
source has no MPN/LCSC properties. MCP generation and independent
`synth validate` reported zero errors, 310 warnings, and one info diagnostic,
with matching input/output topology. The MCP-generated source SHA-256 remains
`dca7e3fe8a549d5a6b6315477e05a4fd48e98d10164c4becf8d8b06ff7d8eaa3`. The
input spec was derived from the imported source IR, so this verifies
vendor-neutral source ingestion, MCP structured synthesis, and graph
preservation, not natural-language interpretation. It did not regenerate PCB
placement/copper, route, run KiCad ERC/DRC, produce fabrication outputs, or
establish reviewed pin maps or hardware operation. This Intel trial is useful
cross-vendor evidence, but it does not satisfy the mainboard release gate.

On the #702 branch at `075abe2e2`, the
qualification runner was extended to pass and hash an explicit Tier-2 registry
through `synth_synthesize`, and `synth dump-ir` now accepts the same
`--user-registry` option. A real local stdio MCP run used a newly imported
M8SBC-486 project and its generated Tier-2 parts: 127 components, 204 connected
nets, 974 connections, and 131 no-connects were preserved exactly. Independent
Synth validation passed with no errors. The generated source SHA-256 is
`831345e57ba4c95706037f366b4f7559f201754d26bd5cd3ade75c147575ccf1`; the
explicit Tier-2 tree SHA-256 is
`bea0a5154a24f64287b078eaa4091b82262b8500626f7548d45814fa5f881ef1`. This
proves the same MCP compile workflow can consume caller-supplied external
profiles for a non-AMD processor board without a host-wide registry
environment variable. The round-trip CI job now repeats the import into an
isolated Tier-2 directory and runs the same MCP qualification command. The
script derives its structured spec from the
imported board IR, so it does not prove natural-language architecture
inference. The generated parts remain unverified, and this dry-run did not
regenerate placement/copper, route, run KiCad ERC/DRC, produce fabrication
outputs, or prove hardware operation.

The importer integration test now runs this pinned board and its hierarchical
schematic in CI. It verifies the complete source hash manifest, four-layer
stackup, 335 physical nets, and all 127 parts remaining generated/unverified;
it separately confirms the 486 socket, FPGA chipset and ATmega configuration
controller are not confused with one another. Synth validation has zero errors
and still reports warnings for unresolved parts and power evidence. Its copper
sidecar preserves the board's 10,279 existing tracks and 1,150 vias; that is
source-board import fidelity, not Synth routing or release evidence.

The KiCad round-trip gate also independently exports the pinned schematic
netlist, imports the PCB through Synth, and compares connected pin groups by
reference and pad number. All 190 connected groups match; KiCad's synthetic
`unconnected-*` labels are excluded because these are not electrical
connections. An upstream-documented subsystem inventory separately checks the
486 socket, Spartan II chipset, eight SRAMs, ROM, 8254 timer, 8259 interrupt
controller, ATmega configuration controller, and both 16-bit ISA slots, plus
critical inter-block links, including all eight separate SRAM banks. Negative
mutations disconnect the second ISA slot and alter the imported netlist; both
must be rejected. CI uploads the resulting
JSON evidence and the raw KiCad reports. On KiCad 10.0.8, the pinned upstream
ISA connector symbol produced ERC output-to-output errors because all 15
contacts were marked as outputs. The fixture now retains the original sheet
and applies a hash-checked qualification overlay changing only these connector
contact types to passive; pin numbers, connectivity, footprint and copper are
unchanged. ERC then reports zero errors and 10 warnings. Independent DRC on
the source PCB reports zero errors, unconnected items, or schematic-parity
mismatches, plus 108 warnings (104 footprint-library mismatch warnings, three
footprint issues, and one silkscreen overlap). These are source-board results,
not a DRC pass for Synth-generated copper. The check compares source topology
only; it does not establish electrical correctness, routing, fabrication
readiness, or hardware operation.

The bounded real stdio-MCP `synth_export` path was then exercised with the
M8SBC prompt, generated structured source, and an explicit placement sidecar
from the imported reference PCB (source copper was not supplied). Auto-placement
without that sidecar exceeded a 45-second client response budget before a PCB
file appeared; that run is recorded as an export timeout, not a router timeout.
With the source placement sidecar, export returned in 21 seconds under a
20-second FastRoute budget. Synth emitted the generated schematic, PCB, BOM,
and PnP draft, then reported a FastRoute timeout with zero connected nets,
segments, or vias. Fabrication output was refused. Independent KiCad 10.0.8
checks on that generated draft found zero ERC errors and seven DRC warnings,
but 499 unconnected items and 199 schematic-parity issues. These results
confirm the export and refusal path while leaving full processor-board
placement and routing unqualified; the sidecar-based run reuses source
placement and is not proof of autonomous floorplanning.

AMD's public [AM5 platform overview](https://www.amd.com/en/products/processors/chipsets/am5.html)
and [Ryzen 7000 platform introduction](https://www.amd.com/en/partner/articles/amd-ryzen-7000-series-desktop-processors.html)
establish family-level socket, DDR5, and PCIe expectations. They do not
provide the exact socket pin map, board routing constraints, power sequence,
memory timing budget, or firmware requirements needed to create a qualified
motherboard graph. The prompt also does not select an exact Ryzen 7000 SKU.

The live MCP `synth_synthesize` tool also requires a structured `spec`. A
prompt-only call is rejected. The tool contract assigns prompt interpretation
and spec construction to its caller, so the CM4 MCP fixture demonstrates
generation and graph preservation from an already structured reference. It
does not demonstrate that a model inferred a desktop motherboard architecture
from the prose prompt.

The repository's `scripts/run_mcp_prompt_qualification.py` was rerun against
the CM4 prompt and reference using the release binary built from Synth commit
`889d5e599c583c4834eca195ad34f5e708319f3f`. The real stdio MCP server
accepted the structured spec, generated valid Synth source with no
diagnostics, and preserved the 178-component, 156-net topology (557
connections and one no-connect). The reference source SHA-256 was
`f61e6cd50ee36788533c2609fe23b4d3d0e16a2bed0dc00eba05f71641392c6c`; the
generated source SHA-256 was
`17e45b9fe8ccbfc3fc3fba61960a62352b7fbb689dab0de0d71bce536c9d9e24`.
The script derives the MCP spec from the reference IR, so it verifies the
MCP generation/compile path and graph preservation, not a model's natural
language interpretation. This is CM4-carrier evidence only; it deliberately
does not route the board or assert DRC, fabrication, or hardware behavior.

### Related CM4 route experiment

PR [#728](https://github.com/absmach/synth/pull/728) reworked the CM4 carrier
placement. With its latest source, placement sidecar, and four connector
definitions, Synth release validation reported zero errors (70 diagnostics,
69 warnings), and the current release CLI passed the placement/export gate.
The latest PR head `fa133faade106ca80e54490c78f1e871e434282c` was tested on
its 6-layer placement with the production `synth route` command and a temporary
Tier-2 overlay for the source's otherwise-missing 2x20 GPIO-header part. The
three locally available routing engines each timed out at 180 seconds with
zero connected nets, segments, and vias:

| Engine | Version | Peak process-tree RSS | Result |
| --- | --- | ---: | --- |
| FastRoute | 0.1.16 | 1.0 GiB | timeout; no copper |
| FreeRouting | 2.4.1 | 2.0 GiB | timeout; no copper |
| KiCadRoutingTools | 0.24.5 | 1.9 GiB | timeout; no copper |

KiCadRoutingTools' preserved run log explains one of the breakout failures at
the 0.4 mm-pitch DF40: its smallest attempted fabrication-floor via is 0.46 mm,
which cannot fit between those pads, and the attempted inner-ball escape on
`J_CM4A` failed. It also reports additional fine-pitch FFC and HDMI escape
warnings. The layout/placement checks do not establish a routable board. The
manually routed copper in #728 uses a different step-by-step process and is
not reproduced by this Synth command; it cannot count as Synth-generated route
evidence. The older 270-second FastRoute experiment likewise ended with zero
segments and vias. Neither result is a DRC or release pass, and #728's regular
CI run does not include the scheduled routing acceptance.

This shows the revised placement clears the earlier placement failure; the
route remains unreproduced. The committed manual route in #728 is not a
substitute for regenerating copper from the Synth inputs.

### Intel mainboard bounded routing probe

The M8SBC-486 Tier-2 MCP replay was also used for a bounded route probe. The
probe exported a fresh baseline PCB and supplied a converted placement
sidecar, but deliberately did not supply the imported board's copper sidecar.
It therefore tested whether Synth could route from the imported graph and
placement, rather than reusing the upstream route. FastRoute 0.1.16 was given
30 seconds with one Rayon worker. Both the `jlc-standard` and `jlc-advanced`
profiles timed out with zero connected nets, segments, or vias; neither
produced candidate copper. The standard profile reported escape gaps below
its 0.254 mm minimum-track requirement at U2 (TQFP-144, 0.5 mm pitch) and U22
(TQFP-64, 0.8 mm pitch). The advanced profile removed the U22 finding but
still reported U2, with a 0.217 mm minimum-track gap. These are router
feasibility diagnostics for a board whose 127 parts are unverified, not a
manufacturing assessment of the historical board. The profile change did not
make routing complete, and no route pass or DRC result is claimed.

A further diagnostic run used the pinned KiCadRoutingTools v0.24.5 helper,
`jlc-advanced`, an explicit `requires via_in_pad`, and the same fresh placement.
KRT fast mode was limited to a 60-second router budget and guarded by a
70-second outer process-tree monitor (4 GiB RSS ceiling, 8 GiB system-memory
floor). The monitor stopped the process at 70 seconds before Synth emitted a
route record or candidate copper. Sampled peak process-tree RSS was 1,999.7
MiB and system-available memory remained 14,407 MiB. This is inconclusive
router evidence; it does not establish that KRT cannot route the design.

### Remaining C7 evidence

- On 2026-12-23, the new `synth_route` resume input was exercised against the
  MNT Reform Next board using the pinned KRT checkout and `jlc-advanced`.
  Synth safely merged a saved `+5V` checkpoint onto a fresh export, retaining
  all 5,601 tracks, 306 vias and eight zones. A targeted `+3V3` KRT fast pass
  then connected 65 of 66 pads; J10 pad 2 remained open. The 5.4 MB candidate
  is retained under `/tmp/synth-mcp-route-mnt_reform_next_mainboard-12-1/`.
  Independent KiCad DRC reports 175 violations and 168 unconnected items, so
  this is resumable diagnostic copper, not release evidence. KRT completed
  its pass, but the stdio MCP caller exceeded a 135-second response bound
  before receiving the final tool result. The saved artifact and direct DRC
  result prove the partial route was written; they do not prove the MCP call
  completed successfully. Large-board route response latency remains open.
- A subsequent all-net MCP call allowed placement warnings for this imported
  diagnostic board and gave KRT 300 seconds. The ordinary KRT run timed out
  after its 159-second initial-pass budget while working through 62 open nets,
  before it wrote a candidate. Synth's KRT helper already supported bounded
  checkpoint batches, so the MCP route schema and adapter now expose that
  option. The first 32-name batch also timed out before KRT wrote a board; the
  helper retained the merged input PCB as a fallback checkpoint instead of
  losing the prior copper. MCP returned that candidate in 46 seconds with
  `state=review_required`, `route_complete=false`, and connectivity, KiCad
  DRC, and signal-integrity explicitly unverified. The route report records
  0/9 completed batches. The response and checkpoint manifest now also carry
  exact `completed_nets` and `remaining_nets` names, plus separate counts for
  batches that passed and batches that only saved a partial, so an agent can
  choose a targeted retry and review each saved batch. A focused timeout test
  confirms the unattempted net remains in the retry list. This improves the
  agent's next-step decision data; it does not improve route coverage or count
  as a motherboard route pass.
- The real stdio MCP flow now authors a source-derived Amphenol OCuLink x4
  Tier-2 profile, searches platform capabilities, and compiles an explicit
  channel coupon from a prompt. It returns a valid partial/unverified
  capability record; exact footprint linkage resolves, while electrical
  ratings, mating-part keepout, and datasheet revision remain gaps. The
  profile's pin map comes from the pinned COM Express schematic,
  and its body envelope comes from the separately pinned Apache-2.0 Antmicro
  hardware-components footprint. FastRoute completes the coupon's 19 nets
  with zero opens (233 segments, 40 vias) under a 30-second router budget.
  KiCad DRC then finds four pad-to-NPTH mounting-hole clearance blockers;
  `release_ready` is false and no fabrication outputs are emitted. This is
  candidate copper and end-to-end MCP/validation evidence, not a manufacturable
  route, SI/timing qualification, or processor mainboard. The artifact bundle
  records source/profile/PCB/BOM/route/DRC/quality hashes and a digest of the
  dirty-tree patch, and CI uploads it for inspection. The same qualification
  now also invokes `synth route --user-registry` with both host registry
  environment variables unset; it loads the caller's profile and footprint
  directly and reproduces the same routed-but-DRC-blocked result.
- A rights-cleared PCIe channel graph fixture now lives in
  `qualification/fixtures/com-express-7-pcie/`. Its pinned Apache-2.0
  Antmicro schematic source is netlisted by KiCad in CI; the check covers the
  OCuLink x4 TX/RX pairs and reference clock, and rejects a disconnected lane
  and swapped polarity. Its JSON evidence binds the source manifest and tool
  version and includes a normalized netlist digest; two consecutive local
  KiCad exports produced the same digest. The upstream fixture has no PCB
  layout and its routed copper is not reused. The separate coupon above is
  generated from Synth inputs and fails DRC, so it does not close physical
  PCIe or motherboard qualification.
- Complete the documented processor-mainboard fixture with reviewed parts and
  profiles. The M8SBC-486 source is present and its graph survives MCP
  round-trip, but the 127 imported parts remain unverified and no Synth route
  has completed. The current CM4 carrier is not a processor mainboard.
- On 2026-12-21, the pinned M8SBC-486 was freshly imported, passed through the
  real stdio MCP `synth_synthesize` prompt workflow, and independently
  validated. The regenerated source kept all 127 components, 204 connected
  nets, 974 connections and 131 no-connects (SHA-256
  `831345e57ba4c95706037f366b4f7559f201754d26bd5cd3ade75c147575ccf1`), but
  still had 310 warnings and an estimated 212.8 x 212.8 mm placement envelope
  versus the 150 x 150 mm reference board. FastRoute was then given 30 seconds;
  a 90-second outer guard ended `synth route` before it wrote a route record or
  copper. This is not proof the router itself failed: the command includes
  lowering and baseline PCB export before invoking it. It is direct evidence
  that the generated mainboard path did not finish within the bounded run and
  remains unqualified.
- The qualification runner now optionally continues through real MCP
  `synth_export`, records process-tree RSS, hashes each generated file, runs
  independent KiCad ERC/DRC, and captures client timeouts as evidence instead
  of dropping the result. Without placement input, the M8SBC export exceeded a
  45-second MCP response budget and produced no PCB. With the explicit
  source-derived placement sidecar and no imported copper, the call returned
  in 21 seconds under a 20-second FastRoute budget; sampled process-tree RSS
  peaked at 75.8 MiB in this run. It emitted a generated schematic, PCB, BOM,
  and PnP draft, but FastRoute timed out with zero connected nets, segments,
  or vias, and fabrication output was refused. Independent KiCad 10.0.8 checks
  found zero ERC errors and seven DRC warnings, but also 499 unconnected items
  and 199 schematic-parity issues. The MCP prompt's structured spec is still
  derived from the imported reference IR, and placement is source-derived, so
  this proves export/draft refusal and resource capture, not autonomous
  motherboard architecture or floorplanning. CI now uploads this artifact.
  A direct `synth place` replay on the imported 127-part design, with its
  explicit Tier-2 registry and two workers under a 6 GiB address-space cap,
  also exceeded a 90-second bound without emitting placement JSON. This
  confirms the timeout is already present in automatic placement; the
  source-derived sidecar bypasses that stage and is not a generated layout.
  A subsequent real stdio MCP export with no sidecar waited the full 150-second
  response budget under the same cap. It generated the 127-part Synth source
  and KiCad schematic, but no PCB appeared; the client killed the export before
  routing, fabrication checks, or independent KiCad PCB DRC. The longer run
  therefore confirms the timeout is in automatic placement/baseline export,
  before the five-second FastRoute budget can begin.
- The live PCIe-profile MCP workflow now runs `synth place` with its explicit
  Tier-2 overlay after authoring the external connector profile. Placement
  resolves both externally authored connectors without relying on
  `SYNTH_USER_REGISTRY_DIR` or `KICAD_FOOTPRINT_DIR`, and its JSON is hashed
  with the route evidence. This exposed and fixes a CLI parity gap:
  `synth place` previously ignored an explicit user registry while
  `synth route` and MCP export accepted it. The OCuLink coupon still routes
  all 19 nets with no opens but retains four connector-to-NPTH DRC errors;
  release and fabrication remain blocked.
- A follow-up used the explicit source-derived placement with a `jlc-hdi`
  process profile, isolating the route stage from lowering and baseline
  placement. FastRoute 0.1.16 timed out at 1, 5, and 30 seconds; the 30-second
  report has zero connected nets, segments, and vias and no candidate board.
  A FreeRouting 2.6.0 probe with Temurin Java 25 did not actually reach the
  router: applying a 6 GiB virtual-address-space limit prevented the JVM from
  mapping metaspace, and the wrapper later reported a timeout. The generated
  `hs_err` logs confirm startup failure. The 30- and 120-second FreeRouting
  results are invalid as route-performance evidence and must not be cited as
  proof that FreeRouting cannot route this board. A retry needs a bounded Java
  heap and process-tree RSS monitor without the incompatible virtual-address
  cap. The temporary JRE and router files are not part of the fixture. The
  [Synth-generated placement baseline](../qualification/fixtures/m8sbc-486/synth-generated-placement-unrouted.png)
  is a component-placement view; it contains no completed route and is not
  release evidence.
- The FreeRouting probe was then repeated without an `RLIMIT_AS` cap, using a
  3 GiB Java heap, four active processors, a process-tree RSS monitor with a
  6 GiB stop threshold, and fixed router budgets of 120 and 180 seconds. These
  runs did start the router; their preserved session log says it laid ground
  vias at 3 of 18 fine-pitch ground pins before routing the netlist. They
  still timed out without installing a candidate board. The 120-second run's
  measured peak process-tree RSS was 1,471 MiB; the 180-second run's was
  1,546 MiB, and neither reached the RSS stop threshold. The route reports
  contain zero connected nets, segments, or vias because no completed
  candidate was available for independent readback. This is valid evidence
  that FreeRouting began but did not complete under these budgets; it does not
  establish that longer routing cannot succeed.
- On 2026-12-21, the one-command mainboard runner was extended to call the real
  MCP `synth_place_with_hints` tool with an explicit 213 x 213 mm board outline,
  translate the returned footprint-origin coordinates into the layout sidecar,
  and pass that generated placement to `synth_export`. This addresses the
  prior no-outline placement timeout for this fixture: all 127 components were
  placed in 32.15 seconds, with sampled process-tree RSS of 65.3 MB. MCP export
  returned within its 90-second budget. FastRoute then timed out at 20 seconds
  with zero connected nets, segments, or vias; independent KiCad checks found
  zero ERC errors but 373 DRC errors, 63 warnings, 499 unconnected items, and
  199 schematic-parity issues. No fabrication outputs were written. The
  generated board image below is the current 213 x 213 mm placed baseline, not
  a routed or release-ready PCB. The runner and CI now require complete
  placement before accepting this expected-unqualified result.
- The placement tool's own review gate for this run is `fail` with
  `requires_revision=true`: all 22 external connectors are held away from the
  board edge by mounting-hole placements, 57 small/rail components are too far
  from the parts they serve, and multiple through-hole/SMD pairs violate the
  suggested 2.1 mm clearance. KiCad independently confirms the layout is not a
  usable routing baseline (373 DRC errors, including 114 shorts, 100 solder
  mask bridges, 81 through-hole pads inside courtyards and 74 clearances).
  The MCP qualification evidence now retains the placement review gate and
  findings, and the one-command runner reports `blocked_placement_review`.
  The FastRoute timeout on this layout is recorded only as an observation; it
  does not establish router performance on a validly placed board. The previous
  no-outline timeout is superseded for this explicit-outline run, while
  placement quality remains a blocking core issue.
- Follow-up repair probes used only findings from `placement_quality`:
  applying its 14 exact suggested coordinates (plus moving the four mounting
  holes inward) still failed review; J3 overlapped J10 and remained misaligned
  to the right edge. A 300 x 250 mm outline did not change the default layout
  or clear either connector review finding. Hard edge hints for the 21
  connector-like components refused placement with `E-SYNTH-PLACE-002`: C9 had
  no legal courtyard after 792 attempts on the 201 x 201 mm usable area. These
  are placement-tool limits, not evidence for or against routing after valid
  placement. No repaired layout passed review, so no router conclusion can be
  drawn from these probes. Tracked as
  [#745](https://github.com/absmach/synth/issues/745), which requires a bounded
  repair loop and a reviewed placement on this 127-part fixture before router
  qualification can be meaningful.
- On the same M8SBC source, `synth route --copper-out` was replayed with a
  1-second route budget. It emitted the timeout route record plus
  `copper_export_error`, returned exit code 1, and wrote no copper file. This
  end-to-end check confirms a failed route remains machine-readable while
  making no fabricated copper claim. A CLI regression test also verifies the
  helper rejects a report with no candidate board and leaves the requested
  copper path absent.
- Preserve the remaining KiCad import semantics needed to make external
  references safe Synth inputs, including no-connects, board outline, and
  scoped channel constraints; DNP state and 8-layer stackup now have MCP
  import/export regressions. Alternatively extract and independently review a
  smaller fixture without relying on imported copper.
- Add exact platform profile data for the target CPU/socket, memory, and
  expansion interfaces before asking the planner to instantiate them. Do not
  invent pins, mappings, clearances, or power requirements to make a prompt
  compile.
- Exercise the profile acquisition and capability-search path with a sourced
  non-AMD processor profile. The Intel M8SBC trial has an actual processor
  mainboard and prompt, but its 127 generated parts remain unverified and its
  structured spec came from the imported reference graph. The Intel
  MinnowBoard candidate also remains incomplete. Keep undocumented pinout,
  topology, routing, or power requirements as named evidence gaps rather than
  claiming motherboard support.
- Reproduce route, KiCad ERC/DRC, netlist comparison, BOM, schematic, and
  fabrication outputs from those inputs; bind every report to one source
  revision. Keep external SI/PI analysis and physical bring-up marked
  unverified until independently evidenced.
- Preserve negative acceptance cases for a missing subsystem, dummy part,
  disconnected high-speed lane, and stale report. A generated preview or the
  CM4 graph-preservation check is not a motherboard qualification pass.

### M8SBC targeted placement probe (2026-12-21)

- A targeted manual sidecar layout on the 127-part Intel 486 M8SBC MCP fixture
  raised visual placement review to score 100 with no visual findings. It
  still emitted 59 functional placement warnings, so this is not an
  autonomous placement or release pass.
- Exporting that exact layout through the one-command MCP qualification runner
  with a 2-second FastRoute budget produced no route segments or vias before
  timeout. KiCad 10.0.8 ERC reported 0 errors and 0 warnings; independent DRC
  reported 205 errors and 49 warnings, and netlist comparison reported 199
  schematic parity violations with 499 unconnected items. No fabrication
  outputs were produced. These results leave placement/graph integrity as a
  blocking core gap and do not characterize routing performance on a valid
  board.
- A placement-review bug was also reproduced: rotating an asymmetric edge
  connector recommendation converted the old courtyard centre using the new
  rotation, shifting its KiCad origin. `describe_placement_external` now
  preserves the existing origin for `rotate_connector_parallel_to_edge`; a
  focused regression test covers a 1x12 header. The full placement crate
  library suite then passed: 305 passed, 0 failed, 2 ignored (95.11 seconds).

### Rebased-main M8SBC MCP replay (2026-12-21)

- Replayed `scripts/run_m8sbc_mainboard_qualification.py` after rebasing onto
  `e450ec32e` (current `main` at replay time), using the real stdio MCP
  workflow, a 213 x 213 mm outline, a 20-second FastRoute budget, and a
  90-second MCP response budget. The run completed in 69 seconds, preserved
  all 127 components, and recorded the clean source revision and artifact
  hashes. Source import and subsystem graph checks passed.
- Generated placement took 32.0 seconds with 65.4 MB peak sampled process
  tree RSS, but visual review scored 60, required revision, and returned 46
  recommendations. It still found J10 7.7 mm and J3 13.1 mm from their nearest
  board edge. This confirms the latest merged main changes did not remove the
  large-board placement blocker.
- Independent KiCad 10.0.8 ERC passed with 0 errors and 0 warnings. DRC on the
  generated baseline reported 373 errors, 63 warnings, 499 unconnected items,
  and 199 schematic parity violations. FastRoute timed out at 20 seconds
  before producing a candidate (0 routed nets, segments, or vias), and no
  fabrication outputs were written. Routing performance remains inconclusive
  on this invalid placement.
- The strengthened real-MCP runner independently exported the generated
  schematic netlist with KiCad and compared it to the generated Synth IR by
  normalized net name and exact `(refdes, pin)` membership. All 190 connected
  multi-pin nets matched, with zero graph mismatches. The KiCad DRC report
  still contains 199 schematic-parity entries; no-connect placeholders and
  slash escaping in hierarchical names are distinct from this endpoint-set
  comparison and remain visible in the raw DRC report. The 373 physical DRC
  errors still block release.
- A footprint-kind regression found that the importer treated M8SBC's two
  `ultimateretro:ISA16` expansion slots as ICs. The import classifier now
  recognizes explicit ISA16, PCIe, and expansion-slot footprint names as
  connectors while leaving generic test-point slots and DIP ICs unchanged.
  The same real-MCP replay preserved the 127-part graph and 190/190 connected
  net groups; classifying the two ISA slots as connectors reduced independent
  DRC errors from 373 to 4 and warnings from 63 to 9. The four remaining
  errors are 0.3 mm copper-to-edge violations on pads 6 and 37 of J1 and J2:
  the generated placement seats these large through-hole slots too close to
  the right board edge. Placement review still fails, 499 pads remain
  unconnected in the generated draft, and FastRoute still times out without
  candidate copper. No fabrication outputs were produced. This is a concrete
  importer improvement, not a qualified motherboard result; placement and
  routing remain open core blockers.

### Required subsystem coverage and batched KRT route probe (2026-12-22)

- Tightened the M8SBC qualification prompt to require evidence for a processor,
  installed or socketed memory, graphics capability, persistent storage,
  firmware, clocks/reset, power, cooling, rear I/O, and case mounting. Every
  role must map to an installed part or a compatible, electrically connected
  interface with documented pin mapping. A generic ISA slot is not accepted as
  proof of graphics or storage support. Missing documented roles must fail
  complete-board qualification; the 486 fixture remains a legacy graph/import
  test and is not a desktop motherboard pass.
- A real MCP KRT batch selected `+5V` and `/CPU_RESET`. KRT routed both selected
  nets with zero failures and one via. The batch checker now receives the same
  net patterns so intentionally unselected nets do not invalidate a partial
  route batch. The enclosing MCP request exceeded its 150-second response
  deadline after writing an export candidate, so this is limited routing-tool
  evidence only, not an accepted route or a complete-board route result.
- Extended the independent M8SBC graph audit with a machine-readable
  motherboard-role matrix. A fresh run against the pinned KiCad source matched
  all 190 connected pin groups, passed ERC with 0 errors and DRC with 0 errors,
  and found U1 CPU socket, U11–U18 SRAM, J1/J2 ISA expansion sockets, U21 ROM,
  J3 ATX input, and J13 keyboard interface. It reported
  `storage_drive_interface` as missing, so the matrix correctly remains
  `incomplete`. The ISA slots are not treated as proof of a disk connector.
  The audit also retained its negative disconnected-slot and netlist-mismatch
  checks. This makes the missing motherboard role testable instead of relying
  on the fixture title or free-text prompt.

### AM5 user-registry socket sourcing (2026-12-24)

- Added `qualification/platforms/amd-ryzen-7000-rtx-4060` as an explicit
  source-backed Tier-2 intake package. It distinguishes the Ryzen 7 7700X CPU,
  the physical AM5 socket, and the selected RTX 4060 card.
- The CPU profile is sourced from AMD's exact 7700X product page. The socket
  profile now names the board-mounted LOTES **AZIFS055** (MPN confirmed on
  LOTES's product page), rather than leaving the socket supplier unresolved.
  LOTES lists 1,718 SMT contacts, 0.94 x 0.81 mm pitch, 1.4 A current rating,
  650 VAC maximum and a 245 C reflow process limit.
- JLCPCB/LCSC web search returned no AZIFS055 catalog listing. This is not
  treated as a proof of unavailability; the source package points to the socket
  manufacturer for procurement. The sourced product page still lacks a
  recommended PCB land pattern and complete contact coordinates. Therefore the
  profile remains `unverified` and `synth registry qualify --part amd_socket_am5`
  correctly fails for missing footprint and reviewer evidence. Capability
  search returns the exact LOTES MPN with `status: partial`; it does not claim a
  buildable socket or motherboard.
- Focused registry CLI capability and qualification checks completed. The
  router helper tests completed with 123 passed and 1 skipped under a 2 GiB
  process address-space cap; one toy-board KiCad DRC subprocess could not start
  under that cap, then passed when rerun alone without the cap. No full suite or
  motherboard route was run in this check.
- Memory inspection showed 4.5 GiB available and only the Codex process and its
  short-lived shell/tools in this session's process namespace. There were no
  idle background jobs here to kill. `/tmp` remains at approximately 1 GiB free.

### Intel platform intake and M8SBC PCB netlist replay (2026-12-24)

- [TE Connectivity 2287402-1](https://www.te.com/en/product-2287402-1.html)
  is an obsolete LGA1151 socket. TE lists revision-B DXF, STEP, IGES and
  3D PDF files and links to ECAD. The exact ECAD land map and its redistribution
  terms still need verification. The [i5-9400/B360 intake](../qualification/platforms/intel-coffee-lake-i5-9400-rtx-4060/README.md)
  retains Foxconn as the candidate and records the exact CPU land-map and
  board-specific firmware gaps. The routing replay uses M8SBC-486.
- KiCad's PCB readback initially found two extra PGA socket connections:
  U1 P2 had inherited N2's `/D1` net, and P3 had inherited N3's
  `Net-(U1-DP0)`. The exporter had reduced both grid rows to numeric aliases.
  It now preserves literal grid coordinates and limits numeric aliasing to
  legacy registry pin spellings. Qualification now compares the PCB's actual
  pad assignments from KiCad against the exported schematic netlist.
- A clean replay at `f120dec9d` used the actual stdio MCP server and KiCad
  10.0.9. It placed 127 parts on a 170 × 170 mm outline. The four exported
  4 mm mounting holes still used the drawing's bottom-left Y ordinates in
  KiCad's top-left frame. The fixture now converts the ordinates before export.
  Placement review for this replay
  returned 45 functional warnings. Both independent comparisons matched all
  190 connected nets, from Synth IR to the schematic and from that schematic
  to the PCB. The generated export took 75.5 seconds including placement,
  routing and independent checks, with about 1.9 GiB peak sampled process-tree
  RSS in that stage.
- FastRoute reached its 20-second limit without delivering a route. KiCad
  ERC reported zero errors and warnings. KiCad DRC reported zero layout-rule
  errors, two warnings, 499 unconnected items and 199 schematic-parity
  findings. The parity findings comprise 141 escaped literal-slash names and
  58 single-pad unconnected placeholders. They still block the strict KiCad
  gate even though the connected endpoint sets match. Synth refused
  fabrication output.
- A clean replay at `f064eaf1e` exported the corrected Mini-ITX coordinates.
  It again passed both 190-net comparisons and ERC. FastRoute reached its
  20-second limit. The independent DRC results remained two warnings,
  499 reported unconnected items, and 199 schematic-parity findings.
  Fabrication output was refused.
- KiCadRoutingTools v0.24.5 generated new copper on that export through the
  real MCP `synth_route` tool. The first bounded checkpoint contained 2,692
  track segments and 95 vias. Resuming the same design through MCP retained
  all 2,692 tracks and saved 4,797 segments and 221 vias. The resumed candidate
  preserved the 190 schematic pin groups. The independent DRC reported nine
  warnings, 499 unconnected items and 199 schematic-parity findings. The
  routing connectivity check found 151 issues, including 91 unrouted nets.
  The resumed call took 76.4 seconds with 150 MiB peak sampled process-tree
  RSS. A second resume retained all 4,797 tracks and saved 6,303 segments and
  332 vias. KiCad readback again matched all 190 connected pin groups.
  Independent DRC reported zero errors, 14 warnings, 499 unconnected items
  and 199 schematic-parity findings. The routing connectivity checker counted
  81 unrouted nets and 55 partially routed nets. The second resume used
  158 MiB peak sampled process-tree RSS over 94.1 seconds. Both resume calls
  returned `review_required`. All checkpoint copper originated in the latest
  Synth generation and routing workflow.
- A third full-board resume retained the generated copper and saved 7,942
  segments and 472 vias. KRT's copper check reported 104 incomplete nets,
  including 57 with no routed copper. A focused MCP continuation selected
  ten open power, clock and reset nets and saved 9,429 segments and 611 vias.
  The new checkpoint readback returned all ten as connected, and the
  full-board checker confirmed those ten nets cleared while reporting
  95 incomplete nets overall. The independent KiCad DRC recorded 450
  unconnected items, 31 warnings and zero layout-rule errors, with 199
  strict schematic-parity findings. The focused MCP call took 186.6 seconds
  at 180 MiB peak sampled process-tree RSS and returned `review_required`.
  Checkpoint retry lists identify whether they came from KRT copper readback
  or from batch results. The release gates still evaluate the full board.
  Retrying only the 95 named open nets saved 10,559 segments and 699 vias.
  KRT readback marked eight of the selected nets connected. The full-board
  check counted 90 incomplete nets, including 48 without routed copper.
  The full-board check also found `/CPU/CPU_CLK` open again after it had
  passed the focused batch. The other nine focused nets stayed connected.
  Independent KiCad readback still matched all 190 connected pin groups.
  KiCad DRC reported 41 warnings, 440 unconnected items, 199 strict parity
  findings and zero layout-rule errors. This call took 143.7 seconds with
  199 MiB peak sampled process-tree RSS.
- The qualification runner now saves a KiCad parity project alongside the
  Synth MCP export. It derives exact spellings from KiCad's native schematic
  netlist, checks the physical pad groups before encoding 160 literal-slash
  net names, and binds 145 schematic no-connect labels to unique unbound pads.
  A round-trip checks all 335 exact pad groups, net classes and copper
  geometry before independent DRC. A live MCP replay passed ERC, normalized
  netlist parity and strict KiCad schematic parity. DRC still reported 499
  unconnected items on the fresh placement after the route timed out.
  Applying the same parity export to the 10,559-segment checkpoint reported
  zero schematic-parity findings and zero layout-rule errors, with 440
  unconnected items. The original MCP PCB stays available for route resumption
  with its original net names.
- A scoped MCP checkpoint can now finish all requested nets while keeping
  whole-board qualification open. A live retry of `/CPU/CPU_CLK` returned
  `review_required` with that net completed and a resumable PCB containing
  10,574 segments and 712 vias. It took 87.1 seconds at approximately 204 MiB
  sampled process-tree RSS. A whole-board copper readback confirmed the clock
  connected and counted 89 incomplete nets, including 47 unrouted. Independent
  KiCad 10.0.9 DRC on the parity project reported 439 unconnected items,
  49 warnings, zero layout-rule errors and zero schematic-parity findings.
  A clean run of the qualification runner also passed ERC and both netlist
  comparisons. The routing and fabrication gates remain open.
- The next focused MCP retry saved 11,098 segments and 787 vias. Full-board
  readback confirmed the CPU clock remained connected and counted 78
  incomplete nets, including 35 unrouted. KiCad reported 426 unconnected
  items, 64 warnings, zero layout-rule errors and zero schematic-parity
  findings. The MCP call took 159.4 seconds and used approximately 201 MiB
  peak sampled process-tree RSS.
- KRT can now take a separate `krt_rip_existing_nets` list through Synth
  MCP so it can move selected existing tracks that block a requested net.
  A live retry saved `/CPU/~{M{slash}IO}` and exposed a reopened
  `/CPU/~{BE3}` connection. Whole-board readback found 78 incomplete nets,
  including 34 unrouted. Independent KiCad found 425 unconnected items,
  zero layout-rule errors and zero parity findings. The original checkpoint
  is retained. The MCP checkpoint also exposes nets KRT reported reopening
  during its passes, so the retry list can account for regressions outside
  the requested scope. A separate 0.05 mm grid retry left all eight
  selected nets open and produced no new completed batch.
- A compact placement probe translated the reference component coordinates
  into the Mini-ITX outline while preserving the new mounting pattern.
  The probe started without reference tracks or vias. Synth placement
  review flagged through-hole courtyard and connector conflicts. A
  diagnostic MCP run on this placement generated 1,750 segments and 101
  vias from scratch. Copper readback confirmed the CPU clock and the GND,
  +5V and +12V rails connected, with 161 incomplete nets overall.
  Independent KiCad reported zero layout-rule errors, zero parity findings
  and 499 unconnected items. A separate six-layer trial timed out before
  delivering any tracks.
- Inspecting the 78-incomplete-net checkpoint showed that 10,515 of 10,516
  segments used 0.20 mm width and 790 of 794 vias used 0.60/0.30 mm, matching
  the board's `Default` net class rather than the advanced manufacturing floor
  (`0.127 mm` track, `0.46/0.20 mm` via, `0.127 mm` clearance) recorded in
  `krt-fab-overrides.txt`. Running KRT directly from scratch on the unrouted
  Synth-generated PCB with `--track-width 0.127 --via-size 0.46 --via-drill
  0.2 --clearance 0.127 --fab-tier advanced --escalation off --ordering mps`
  generated 24,134 segments and 1,983 vias with zero fab-floor escalations
  and closest edge clearance 0.3365 mm (vs 0.30 mm min). Full-board
  connectivity fell from 78 incomplete nets to **52** (27 unrouted, 25
  partially routed, 953/977 multi-point pads connected). Independent KiCad
  10.0.9 DRC on the parity project dropped from 425 unconnected items to
  **65** (an 85% reduction), with **0 schematic-parity violations** and 7 DRC
  errors (6 `starved_thermal` zone-island errors and 1 `clearance` violation at
  `U2.32`, `/FPGA/TDI`, 0.0700 mm vs 0.1280 mm). KRT reported the remaining
  escape bottleneck on 0.50 mm pitch TQFP-144 `U2`: the 0.46 mm via is large
  for 0.50 mm pitch at 0.127 mm track/clearance, and the `GND` pour
  (0.15 mm clearance, 0.25 mm min width) creates isolated islands under `U2`.
  This four-layer, 52-incomplete-net / 65-unconnected-item route is now the
  most complete generated route tested; routing and fabrication gates remain
  open. A second KRT pass (`--escalation off`) over the 51 non-`GND` open nets
  routed 0/51 (`lost: []`, `gained: []`, `62` disconnected pads unchanged) and
  confirmed that nearly every remaining multi-point net (`/A0`, `/A1`, `/A3`,
  `/A4`, `/A6`, `/A9`, `/A18`–`/A20`, `/Bus transceivers/~{W{slash}R}`,
  `/DT5`, `/~{RAM_CS0}`, `/~{RAM_CS1}`) is missing only a single `U2` pad,
  while `/FPGA/~{RAM_WE_B2}` (`U13`/`U17`) and `/FPGA/~{RAM_OE_B0}`
  (`U11`/`U15`) each miss two pads. The `GND` refill contained 208 islands
  across the four layers (`F.Cu`: 58, `In2.Cu`: 56, `In1.Cu`: 48, `B.Cu`: 46).
  Closing the remaining 52 nets requires either narrower/smaller via geometry
  (or via-less escape) around 0.50 mm pitch `U2` and a lower `GND` pour
  clearance, or an alternative placement/layer stackup.
- The physical PCB pad coordinates expose an enclosure constraint. On the
  best routed draft, the two ISA sockets run parallel to the rear edge.
  On the compact probe they are perpendicular, with 20.828 mm between
  centerlines versus the standard 20.32 mm slot pitch. Neither placement
  has been demonstrated to fit a stock case with both cards installed.
  The separate Mini-ITX outline and four standoff measurements still pass.
  [ATX 2.2 connector layout, figure 3](https://analytika.sk/fileadmin/user_upload/developer_specs_atx2_2.PDF#page=12).
- The 486 draft has no onboard drive connector. The graph audit now checks
  38 ISA contacts per slot against the pinned KiCad netlist for a primary
  parallel ATA adapter. This covers all 16 data bits, 10 address bits, bus
  strobes, the 16-bit handshake, reset, clock, power and grounded AEN.
  Removing the second slot's I/O width signal fails the check. The board
  author reports booting DOS from a parallel ATA disk on the original hardware.
  [Original M8SBC BIOS and disk bring-up](https://maniek86.xyz/projects/m8sbc_486_bios.php).
- The Kentech IDEPLUS-V4L is a candidate adapter for the fallback. Its
  jumpers enable the 40-pin ATA interface at primary address `0x1f0` and
  let the user disable floppy and IRQ14. SeaPig polls the drive via
  `0x1f0–0x1f7` and `0x3f6` without DMA. The generated board still needs an
  assembled-card fit, primary-port decode and boot test. The storage role
  remains open. [IDEPLUS-V4L jumper settings](https://www.elhvb.com/mobokive/th99/c/U-Z/20784.htm),
  [SeaPig IDE driver](https://github.com/maniekx86/M8SBC-486/blob/9e0c9d987628b49decad9bfa9c32ed7bf34aecee/bios/drivers/ide.asm).
- SeaPig BIOS A2.03 built twice from the [pinned upstream source](https://github.com/maniekx86/M8SBC-486/tree/9e0c9d987628b49decad9bfa9c32ed7bf34aecee/bios)
  with identical results. The 256 KiB flash image has SHA-256
  `374518674d54ca3e576c7308789df295fa61801bab3d1f8269c66e64e117ced8`.
  The build used NASM 2.16.03, GCC 16.2.1 in 32-bit mode, GNU binutils 2.47,
  and the upstream commit timestamp to freeze embedded build dates.
  The ROM offset and reset-vector bytes were checked.
- The upstream `20260124` release at `0af2c89cfa35050be8608b9359cf4eeb726c3d9a`
  supplies a matched SeaPig A2.00 BIOS, chipset 0001 bitstream and ATmega128
  loader. All four downloaded artifacts, including the ISE reports, matched
  GitHub's release digests. The AVR HEX checksums and address ranges passed,
  and the loader embeds the full 97,652-byte FPGA payload at byte 140. All
  91 pin assignments in the XC2S100-TQ144-6 ISE pad report matched both
  revisions' UCF assignments. The pinned source PCB has the same Git blob
  as the release PCB, and the generated schematic assigns nets to all 91
  FPGA pads. The release timing report has no user constraints. The pinned
  revision adds timing constraints and changes FPGA and AVR source, so it
  still needs a fresh ISE 10.1 build and a matching loader. The release
  images are available for bring-up with their paired A2.00 BIOS. Case fit
  and hardware operation remain unverified. [Upstream firmware release](https://github.com/maniekx86/M8SBC-486/releases/tag/20260124).

Reproduce the BIOS build from the pinned upstream `bios/` directory with
NASM 2.16.03 and Python with Pillow installed.

```sh
SOURCE_DATE_EPOCH=1791678268 TZ=UTC make -j 1 \
  'CC=gcc -m32 -fcf-protection=none -Wa,-mx86-used-note=no' \
  'LD=ld -m elf_i386' PYTHON3=/usr/bin/python3
```

Reproduce the bounded replay with a built Synth CLI and KiCad 10. The runner
uses the KiCad Python bindings for direct pad readback.

```sh
python3 scripts/run_m8sbc_mainboard_qualification.py \
  --synth target/debug/synth --out /tmp/m8sbc-replay --expected-unqualified
```

### U2-first 486 routing follow-up

- Starting with the unrouted Synth PCB, a KRT pass escaped the 51 previously
  trapped U2 nets first. The second pass routed the remaining non-GND nets on
  top of that copper at 0.127 mm track and clearance, 0.46 mm vias, and
  0.20 mm drills. Whole-board copper readback counted 26 incomplete nets,
  including 7 unrouted. Independent KiCad reported 65 unconnected items,
  zero schematic-parity findings, and three isolated ground thermals.
- On a copy of the verified KiCad project, changing only U1 ground pads A9,
  A11 and M17 to solid zone connections cleared the three thermal errors.
  A fresh KiCad refill and DRC found zero errors and zero schematic-parity
  findings, with 65 unconnected items and 11 warnings. The solid connections
  need assembly review before release. The board remains a routing draft.
- A Synth MCP resume of the U2-first board returned `review_required`.
  Its scoped A31 pass kept the whole-board count at 26 incomplete nets.
  A separate fine-geometry KRT retry left the same 26 nets incomplete, with
  five completely unrouted, and reduced KiCad's unconnected items to 50.
  The bounded process stopped during cleanup after writing that checkpoint.
  The saved PCB matched the independently inspected snapshot by SHA-256.
  Making U1 ground pads A9, A11, M17 and M1 solid in the verification project
  cleared all four thermal errors. KiCad then reported zero DRC errors and
  zero schematic-parity findings, with 50 unconnected items and 19 warnings.

### Two-card microATX placement trial

- `scripts/prepare_m8sbc_microatx.py` takes the MCP-generated 486 source
  and the KiCad import's placement sidecar. It emits a fresh Synth source
  and a 243.84 × 243.84 mm placement with nine mounting holes and two
  rear-facing ISA slots on 20.32 mm centers. It uses reference component
  coordinates, without importing any reference-board copper. Its mating
  datums come from figures 2 and 3 of the
  [microATX Motherboard Interface Specification 1.2](https://doc.xdevs.com/doc/_PC_HW/Form_factors/matxspe1.2.pdf#page=12).
- The generated KiCad PCB measured 132 footprints, nine 4.0 mm NPTHs
  at the specified centers, and J1/J2 pin 1 at (3.81, 25.40) and
  (24.13, 25.40) mm. Repositioning three headers cleared standoff conflicts.
  The baseline export had zero tracks and two generated ground vias.
  KiCad reported zero ERC findings, zero layout-rule errors and zero
  schematic-parity findings. The placement remains an unrouted trial.
  The ATX I/O shield, card envelopes and assembled fit still need checks.
- A live MCP pass on the revised microATX placement saved 1,363 tracks and
  59 vias. Copper readback confirmed all 12 selected power, clock, reset and
  ISA control nets. KiCad retained zero layout-rule errors and zero parity
  findings. Its 499 reported unconnected items still block release.
- On the Mini-ITX checkpoint, selecting the advanced fabrication geometry as
  the Synth Default net class and retrying A11, A13 and A16 through MCP
  reduced KiCad's unconnected items from 50 to 48. All three requested nets
  remain partly open. Whole-board readback found 26 incomplete nets,
  including five unrouted. The same four solid socket-ground connections
  cleared the thermal errors in the independent copy, which reported zero
  DRC errors, zero parity findings and 18 warnings.
- The microATX layout also passed the U2-first diagnostic. KRT routed all 51
  requested nets and connected 191 of 191 multipoint pads on that selection.
  The saved PCB had 2,263 segments and 267 vias, with 20.32 mm ISA spacing
  still measured on the board. Independent KiCad retained zero layout-rule
  errors and zero parity findings. The whole-board result is still
  incomplete. The fixture's `krt-u2-first-nets.txt` records the exact first
  pass, using 0.127 mm track and clearance, 0.46/0.20 mm vias, advanced
  fabrication tier, and escalation off. In the next pass, protect those
  names and GND with KRT exclusion patterns.
- A separate saved-board connectivity invocation confirmed all 51 escape
  nets. The subsequent 138-net microATX pass reached multipoint routing but
  hit the 345-second limit before writing a candidate. The 51-net checkpoint
  remains the best saved microATX escape result. The 48-open Mini-ITX board
  remains the most complete route.

Use `/usr/bin/python3 scripts/prepare_m8sbc_microatx.py --verify-pcb <board>`
to read the microATX board datums directly with KiCad's Python bindings.
The check examines the four edge segments, the nine NPTH centers and drill
diameters, and both ends of the ISA connector pin rows. It passed on the
routed microATX checkpoint and rejected the Mini-ITX board on its outline.

The microATX trial positions both ISA connectors for stock expansion
brackets. The Mini-ITX checkpoint remains the routing target because the
saved copper is substantially closer to closure. Its standoff pattern
passes readback. The VGA and parallel ATA cards still need a mechanically
and electrically checked installation.

On microATX, dividing the 138-net second pass into groups of 18 saved seven
checkpoints while preserving the U2-first selection and GND as exclusions.
One group timed out before saving copper. Whole-board readback on the
seventh saved checkpoint found 57 incomplete nets, including 28 unrouted.
KiCad reported 186 unconnected items and zero parity findings. The only five
layout-rule errors were isolated U1 ground thermals. Narrowing the spokes
on the prior checkpoint did not clear the errors. Solid connections on the
four implicated pads cleared them in the verification copy. That copy
retained 186 unconnected items and eight warnings. The solid connections
require assembly review.
