# Intel 9th-gen desktop platform intake

This is the next Tier-2 platform candidate for the #702 generated-board path:
Intel Core i5-9400 (Coffee Lake Refresh), LGA1151, Intel B360 PCH, two-channel
DDR4-2666, one PCIe x16 graphics slot, M.2 NVMe boot storage, and SATA storage.
The existing PNY RTX 4060 profile can be reused as an off-board card: the board
provides PCIe 3.0 x16 and the card's own auxiliary power comes from the PSU.

The repository now contains a single Synth-generated MicroATX topology
prototype and its routed KiCad board in [`prototype/`](prototype/README.md).
The exact-hash parity report matches the 230-part source and PCB, but KiCad
10.0.9 DRC currently reports 33 errors, including two shorts and three
unconnected ground-zone items, plus 54 warnings. ERC has one unconnected-pin
error and 28 warnings; the exported schematic still needs footprint-library
resolution and symbol review. There is no fabrication bundle. The board is
not power-safe, boot-verified, or fabrication-ready. It retains 27 Synth
differential-pair skew findings and is not high-speed SI qualified. Its CPU,
PCH, socket, and memory contact maps are conceptual prototype mappings, not
vendor-verified land maps. Intel's
combined 8th/9th-generation S-processor datasheet documents the LGA1151
package dimensions and signal definitions. A separate 8th-generation S-platform
datasheet contains an LGA1151 ball listing and land map, but its exact signal
assignments have not been verified for the 9th-generation i5-9400. The 300-series
PCH datasheet includes the BGA ballout, interfaces, electrical characteristics,
and platform requirements. CPU/PCH pin maps must be transcribed into Synth
parts and checked against applicable package and socket evidence before they
can be used to claim a buildable board.

## Alternate socket CAD intake

[TE Connectivity 2287402-1](https://www.te.com/en/product-2287402-1.html)
is an obsolete LGA1151 solder-ball socket with 1,151 positions and a
0.914 mm contact pitch. TE lists customer-view revision B in DXF, IGES,
STEP, and 3D PDF, product specification 108-78586 revision F, and a
SnapEDA symbol and footprint entry. [DigiKey's model page](https://www.digikey.com/en/models/5430730)
also lists CAD for this exact part.

Before selecting this socket, obtain the exact ECAD files and verify their
license, revision, and pad numbering. The customer-view files are mechanical
source candidates. Footprint qualification also needs the recommended
PCB land and mask dimensions, board-side orientation, the full pad map,
and socket retention and cooler keepouts. [TE's site terms](https://www.te.com/en/policies-agreements/terms-of-use-te-com.html)
and [SnapMagic's design-file terms](https://www.snapeda.com/about/terms/)
apply to different downloads. This intake records the links only. The
SnapMagic entry has not yielded a verified part-specific footprint for this
repository, and TE's catalog marks the part unavailable. Keep the Foxconn
candidate until an exact socket and its validated footprint can be sourced.

[Intel lists B360 for the i5-9400](https://www.intel.com/content/www/us/en/products/sku/134898/intel-core-i59400-processor-9m-cache-up-to-4-10-ghz/compatible.html)
and [documents the 9th-generation BIOS requirement](https://www.intel.com/content/www/us/en/support/articles/000033135/processors.html).
A new board still needs a firmware build and provisioning procedure for its
own memory topology and PCH configuration. The socket CAD does not resolve
the exact CPU land assignments or the board-specific firmware work.

## Selected target and evidence

| Role | Exact target | Public evidence |
|---|---|---|
| CPU | Intel Core i5-9400, tray MPN CM8068403875504, S-Spec SRELV, P0 stepping, FC-LGA14A | [Intel ordering and compliance](https://www.intel.com/content/www/us/en/products/sku/134898/intel-core-i59400-processor-9m-cache-up-to-4-10-ghz/ordering.html) and [Intel product specifications](https://www.intel.com/content/www/us/en/products/sku/134898/intel-core-i59400-processor-9m-cache-up-to-4-10-ghz/specifications.html) |
| CPU socket | Foxconn PE115127-4041-01H, LGA1151 H4 | [LCSC listing](https://www.lcsc.com/product-detail/C2761532.html) confirms the exact MPN, 1,151 contacts, 0.9144 mm pitch, and 47.1 × 42.5 mm package envelope. It does not publish a complete PCB contact-land drawing. |
| PCH | Intel B360, desktop 300-series | [Intel B360 specifications](https://www.intel.com/content/www/us/en/products/sku/133332/intel-b360-chipset/specifications.html), [300-series PCH datasheet volume 1](https://cdrdv2-public.intel.com/337347/337347_CNL_PCH_EDS_H_009.pdf) |
| Memory | Two DDR4 UDIMMs, dual channel, operate at CPU-supported DDR4-2666 | Intel i5-9400 product specification and CPU datasheet |
| Graphics | PCIe 3.0 x16 board slot; PNY RTX 4060 VCG40608DFXPB1 is an external card | Intel CPU datasheet and the existing PNY RTX 4060 Tier-2 profile in the AMD platform intake |
| Storage | One CPU/PCH-mapped M.2 NVMe socket and SATA ports from B360 | Intel 300-series PCH datasheets; exact lane allocation and connector maps remain to be authored |
| Board power | ATX 24-pin plus CPU EPS input; VRM sized to the exact CPU electrical limits | CPU and PCH datasheets; rails, controllers, sequencing, and protection remain to be designed |

The boxed order code BX80684I59400 covers more than one stepping. Intel's own
product change notices associate it with [SR3X5 (U0)](https://cdrdv2-public.intel.com/798513/PCN117079-00.pdf#page=5)
and [SRG0Y (R0)](https://cdrdv2-public.intel.com/799495/PCN117911-00.pdf#page=3).
Use the SRELV lid marking and tray order code to qualify P0. Intel lists U0
as FC-LGA14C and P0 and R0 as FC-LGA14A. Confirm the pin map, electrical
requirements and firmware for SRELV specifically before assigning pads or
qualifying another stepping.

## B360 resource limits and ballout intake

The Intel 300-series PCH datasheet identifies B360 as a desktop PCH with up to
12 PCIe Gen 3 lanes, six SATA 6 Gb/s ports, and one Intel RST PCIe storage
port. Its desktop SKU table also lists up to 12 USB ports, including up to six
USB 3.1 Gen 1 ports and four Gen 2 ports. The PCIe x16 graphics slot uses the
CPU's 16 PEG lanes; it must not be counted against B360's 12 lanes.

Table 11-1's PCH-H BGA ballout has been extracted to
[`source-data/intel-300-series-pch-h-ballout.tsv`](source-data/intel-300-series-pch-h-ballout.tsv):
645 unique signal-to-ball mappings from datasheet 337347-009, revision 009.
The file preserves the signal name and BGA ball identifier only. It does not
assign electrical pin types or establish the package pitch, pad dimensions,
symbol, footprint, or 3D model. Those still need independent package-level
verification before this PCH can be placed in a buildable design.

## Product qualification still required

1. Replace conceptual CPU/socket and PCH land maps with exact vendor mappings
   if the design is used beyond Synth workflow qualification.
2. Validate high-speed topology, channel timing, return paths, power integrity,
   socket/cooler keepouts, connector mechanics, and firmware provisioning.
3. Close the 27 differential-pair skew findings in the saved Synth audit before
   treating the routing as high-speed qualified. The current evidence and
   prototype limitations are in
   [`prototype/release/README.md`](prototype/release/README.md).

The i5-9400 is a 2019 desktop-class processor, so this target is materially
newer than the 486 fixture. Intel publishes processor package information and
the B360 PCH ballout. However, the linked Foxconn socket drawing identifies
itself as a customer drawing and restricts reproduction, duplication, and use
without written consent. LCSC independently confirms the exact socket MPN,
contact count, pitch, and body envelope, but not a complete PCB land pattern.
The supplier drawing is therefore **not** a rights-cleared source for a
committed footprint or derived land pattern. The socket footprint must come
from an independently rights-cleared CAD source (or explicit written
permission), and must be checked against the exact socket MPN and revision.
The processor ball/land map also needs an explicit applicability check for the
9th-gen i5-9400; 8th-gen LGA1151 documentation alone is not sufficient proof of
an exact CPU pin map. These are concrete intake blockers, not a board design or
routing result.
