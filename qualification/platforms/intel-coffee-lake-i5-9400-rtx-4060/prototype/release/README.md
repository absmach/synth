# i5-9400 / B360 MicroATX prototype

This single 244 × 244 mm desktop board has 12 copper layers and 138 footprints: one LGA1151 i5-9400 socket, one B360 PCH, six-phase CPU VRM, two DDR4 UDIMM sockets, one PCIe x16 graphics slot, one M.2 NVMe socket, four SATA ports, ATX/EPS power, rear USB, HDMI, gigabit Ethernet, rear audio, and MicroATX mounting points. The populated support parts include 46 capacitors, 11 resistors, 24 protection diodes, seven inductors, and four fuses.

## Routed release candidate

The canonical artifacts are `i5_9400_b360_microatx_prototype.kicad_pcb`, `i5_9400_b360_microatx_prototype_routed.synth`, and its `.placement.layout.toml` and `.copper.toml` sidecars. The saved board has **434 nets and 1,138 assigned pad connections**; a pad-by-pad comparison between the Synth IR and KiCad board reports exact netlist parity. KRT’s GND pass connected 154/154 multipoint pads with no failed or open nets. KiCad 10.0.9, with zones refilled and the 12 V clearance rules aligned to the selected HDI process, reports **0 DRC violations and 0 unconnected items**.

The 12 V trace clearance is 0.10 mm and copper-to-hole clearance is 0.15 mm. JLCPCB’s current HDI capability sheet lists 0.09 mm multilayer line/space and a 0.15 mm hole-to-trace floor; via-in-pad must use a filled/capped process. This board uses 0.2/0.1 mm blind microvias and declares filled/capped via-in-pad in its fabrication notes. See [JLCPCB HDI capabilities](https://jlcpcb.com/help/article/hdi-pcb-capabilities-faq).

### Renders

![Top-side 3D render](motherboard-3d-top.png)

![Bottom-side 3D render](motherboard-3d-bottom.png)

![Top copper and silkscreen](motherboard-top-copper.png)

![Bottom copper and silkscreen](motherboard-bottom-copper.png)

Gerbers for all 12 copper layers, masks, paste, silkscreen, and board outline plus separate PTH/NPTH drills and maps are in `fabrication/`.

## Qualification limits

Synth MCP `synth_validate` reports no errors (557 warnings, mainly unverified imported parts and schematic consistency warnings). A full `synth_route` call on this source still has a tool-path issue: it rebuilds CPU escape fanout before merging the saved routed copper and fails 3 of 15 U1 escape requests. It produced no candidate, so the independently routed KiCad board above remains the saved candidate. The Synth copper analyzer also isolates J14.2 in its GND grouping even though that pad lies inside the refilled GND zone and KiCad/KRT report no unconnected copper; this is recorded as an analyzer discrepancy.

The independent ERC was rerun on a schematic freshly generated from the **138-component, 434-net** Synth source. KiCad 10.0.9 reports 4 errors and 0 warnings. The errors are unconnected ATX connector pins J9.8 (`PWR_OK`), J9.9 (`+5VSB`), J9.14 (`-12V`), and J9.16 (`PS_ON_N`). The source, generated schematic, ERC report, and SHA-256 provenance are under [`synth-source-erc/`](synth-source-erc/). The older top-level `.kicad_sch` is a 22-component J13 review schematic and its ERC result does not qualify the current source.

This is a topology and layout prototype, not a bootable or manufacturing-qualified motherboard. CPU, PCH, socket, memory, and several power-stage models are conceptual; power sequencing, DDR4 training, PCIe/HDMI signal integrity, thermal design, and component pin-map signoff remain unverified.
