# M8SBC-486 processor-mainboard source fixture

This is a pinned, rights-cleared KiCad source fixture for an Intel 486
processor mainboard with two 16-bit ISA expansion slots. It comes from
[`maniekx86/M8SBC-486`](https://github.com/maniekx86/M8SBC-486), commit
`9e0c9d987628b49decad9bfa9c32ed7bf34aecee`. The upstream project describes a
5 V PGA-168 486 socket, a Xilinx Spartan II XC2S100 FPGA chipset, SRAM and ROM,
an 8254 timer, an 8259 PIC, PS/2 keyboard support, an RTC, and two ISA slots.
The upstream README also says the secondary PIC and DMA are missing; this is
an experimental homebrew computer, not a complete ATX-compatible PC.

The upstream `Bus_ISA_16bit` symbol marks 15 card-edge contacts as electrical
outputs. That causes KiCad ERC to report false output-to-output conflicts
between the two slots and the board clock. The fixture retains the exact
upstream ISA sheet at `upstream-original/isa.kicad_sch` and changes only those
15 pin types to passive in `source/isa.kicad_sch`, which represents a connector
boundary without asserting signal direction. The graph checker verifies this
overlay against the retained source before running. It changes no pin number,
net, footprint, or board copper. The overlay and both source files are covered
by `SOURCE.SHA256SUMS`.

The KiCad board is 150 x 150 mm and 4 layers. This fixture includes the board,
its hierarchical schematics, the project settings and symbol/footprint
libraries needed to inspect the source. It does not include the upstream
Gerber, drill, or ZIP outputs. The imported copper is source-board copper; it
must never be reported as Synth-generated routing evidence.

The MCP qualification targets the 170 x 170 mm Mini-ITX outline and C/F/H/J
mounting pattern. In the KiCad top view, the hole centers are at 6.35/163.83 mm
horizontally and 4.90 mm for C/F, 136.98 mm for H, and 159.84 mm for J from
the rear edge. These are the [Mini-ITX mechanical drawing](https://cdn.instructables.com/ORIG/FJD/TETT/GU59XBKK/FJDTETTGU59XBKK.pdf#page=9)
coordinates converted from the drawing's bottom-left datum to KiCad's
top-left datum. The runner checks them as hard placement constraints.
The outline is the smallest common PC case form factor
that satisfies the tested 127-part placement. Its extra gross area relative to
the 150 x 150 mm source is general physical growth room; it is not a contiguous
reserved footprint, routing capacity, or qualified design change. No
speculative components are added just to fill space. Placement review and
routing remain independent gates.

The upstream PCB source is GPL-3.0 as recorded by its `pcb/LICENSE`.
The separately contributed 486 socket symbol, footprint, and 3D model carry
their own GPL-3.0 license notice. Both license texts and the upstream README
files are retained here. Source file hashes are recorded in
[`SOURCE.SHA256SUMS`](SOURCE.SHA256SUMS); CI verifies those hashes.

## Qualification boundary

This fixture lets CI exercise import of a real non-AMD processor mainboard,
its 4-layer physical-net graph, and its hierarchical schematic. Its source
does not provide MPN/LCSC properties for the 127 board parts. Synth therefore
must keep them generated and unverified. A successful import or Synth
structural validation does not qualify the board: pin maps, power/timing
margins, a Synth-generated route, independent ERC/DRC, netlist comparison,
fabrication outputs, and hardware bring-up are still separate requirements.
