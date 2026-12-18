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

Status: **not ready to close** as of 2026-12-18, Synth revision
`d0815646d5ddabe2c7932c00112a651fc31e3fc3`.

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
reference material, not Synth-generated route evidence. It is not yet a usable
C7 qualification fixture: the baseline import at
`d0815646d5ddabe2c7932c00112a651fc31e3fc3` reported 1,003 warnings and no
errors, including 675 unimported no-connect markers, 288 DNP parts treated as
populated, an unclosed board outline, and loss of the 8-layer stackup and
conditional length/skew rules. The current PR preserves a footprint's DNP
state in Synth source; an MCP import/export regression confirms it remains
marked DNP in the schematic and is omitted from the BOM. It now also imports
and re-exports an 8-layer stackup without dropping its copper and dielectric
entries. The unresolved no-connect markers, outline and scoped channel rules
could still change the design graph or invalidate its constraints. Do not route
or qualify the imported project until those remaining semantics are preserved
or a reviewed, rights-cleared reduced fixture is prepared from the source
schematic.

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
uses a `Fixture Vendor` and `vendor.example` source. It proves that a caller can
author a Tier-2 profile and that the manifest keeps it partial/unverified; it
does not prove external-source acquisition or a real Intel profile. The live
Intel gap query and the CM4 MCP run above still leave that cross-vendor
qualification open.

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

### Remaining C7 evidence

- Add rights-cleared, source-backed fixtures for PCIe channels and a complete
  documented processor mainboard with external expansion. The current CM4
  carrier is neither fixture.
- Preserve the remaining KiCad import semantics needed to make external
  references safe Synth inputs, including no-connects, board outline, and
  scoped channel constraints; DNP state and 8-layer stackup now have MCP
  import/export regressions. Alternatively extract and independently review a
  smaller fixture without relying on imported copper.
- Add exact platform profile data for the target CPU/socket, memory, and
  expansion interfaces before asking the planner to instantiate them. Do not
  invent pins, mappings, clearances, or power requirements to make a prompt
  compile.
- Exercise the same profile acquisition and capability-search path with a
  sourced non-AMD processor profile (the Intel MinnowBoard candidate above is
  still incomplete). Keep any undocumented pinout, topology, routing or power
  requirement as a named evidence gap rather than claiming motherboard support.
- Reproduce route, KiCad ERC/DRC, netlist comparison, BOM, schematic, and
  fabrication outputs from those inputs; bind every report to one source
  revision. Keep external SI/PI analysis and physical bring-up marked
  unverified until independently evidenced.
- Preserve negative acceptance cases for a missing subsystem, dummy part,
  disconnected high-speed lane, and stale report. A generated preview or the
  CM4 graph-preservation check is not a motherboard qualification pass.
