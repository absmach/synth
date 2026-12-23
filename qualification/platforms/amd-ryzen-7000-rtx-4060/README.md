# Ryzen 7000 / RTX 4060 Tier-2 platform intake

This directory is a source-backed Synth user-registry overlay for an explicit
starter configuration: Ryzen 7 7700X and PNY VCG40608DFXPB1 RTX 4060. It makes
the processor and card discoverable to capability search while keeping them
unverified. The profile files are **not** release-qualified parts and must not
be used to claim a functional motherboard.

The supplied data supports architecture selection only:

- AMD identifies the 7700X as an AM5, 105 W-TDP Ryzen 7000 processor with
  dual-channel DDR5, PCIe 5.0, and 24 usable CPU PCIe lanes (28 native total).
  AMD lists support for B650 and X670-family chipsets, among others. These are
  platform identity and capability facts, not an implementation schematic.
- PNY identifies the selected RTX 4060 as PCIe 4.0 x16 mechanical / x8 active,
  115 W, with one 8-pin auxiliary input and a 550 W minimum system PSU
  recommendation for its reference configuration.
- AMD's public AM5 platform overview gives chipset lane and I/O capabilities.
  The Commons pin-map file is only an unverified research lead; it is not
  treated as an authoritative socket land pattern.
- LOTES's public product page identifies the actual board-mounted socket as
  **AZIFS055** (distinct from the CPU), with 1,718 SMT contacts, 0.94 x
  0.81 mm pitch, 1.4 A contact rating, 650 VAC maximum, and a 245 C reflow
  limit. It does not publish the recommended PCB land pattern or complete
  contact coordinate map, so the profile remains unbuildable. No LCSC/JLCPCB
  catalog listing for AZIFS055 was found in web search; procurement should be
  through the socket supplier/distributor, not the CPU storefront.
- DEREN's public LGA1718 family sheet documents 1,718 contacts, 0.94 x
  0.81 mm pitch, a derated 1.4 A/contact rating, and up to 32 GT/s. It gives a
  part-number format but not a full contact-to-land drawing. These ratings cannot replace the missing
  package map or AMD board-level power and signal-integrity guidance.

## Hard gates still required before board generation can be called qualified

1. Resolve an orderable AM5 socket MPN and obtain its manufacturer-approved
   complete solder land pattern, mounting/backplate drawing, contact ratings,
   and keepout data. The public pin-map lead does not provide or validate all
   of these.
2. Obtain and independently verify the complete 7700X package pin-to-socket
   signal map and the board-level electrical constraints for power, DDR5,
   PCIe, clocks, resets, and low-speed interfaces. The current CPU profile has
   no pins and no PCB footprint by design.
3. Select an exact B650 chipset package/profile and its electrical/layout
   sources, or document a verified chipset-free architecture. A chipset name
   and a block diagram do not establish a routed interface.
4. Resolve a supported UEFI/AGESA boot path, SPI flash profile, and required
   programming/recovery access.
5. Add qualified DDR5 DIMM sockets, PCIe x16 connector, ATX/EPS power input,
   M.2 storage connector, and power-conversion/sequence parts with exact
   pin-to-pad maps and manufacturing footprints.
6. Generate a new motherboard from the Synth specification and this overlay,
   then pass independent netlist parity, placement, routing, ERC/DRC, power,
   and timing checks. No imported commercial-board layout or copper may be
   used as generated evidence.

Run the overlay as Tier-2 data with `--user-registry` pointing to this
directory. The capability query should return candidates below qualification
evidence; `synth registry qualify` and release checks must continue to reject
them until the missing source-backed maps and footprints are completed.

Example local checks from the Synth repository root:

```sh
synth registry --registry registry/parts \
  --user-registry qualification/platforms/amd-ryzen-7000-rtx-4060/user-registry \
  capabilities --role processor_socket --family amd_am5 --package AM5
synth registry --registry registry/parts \
  --user-registry qualification/platforms/amd-ryzen-7000-rtx-4060/user-registry \
  qualify --part amd_socket_am5
```

Expected today: capability search returns the socket candidate with
`status: partial`; qualification fails until a footprint and reviewer evidence
are supplied. That result is deliberate and must not be promoted to a generated
or manufacturable-board result.
