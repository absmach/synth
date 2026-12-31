Design a complete Intel 486 processor motherboard with external 16-bit ISA
expansion. Use the pinned M8SBC-486 project as the reference topology for this
structured qualification. Preserve its documented CPU socket, chipset, memory,
ROM, bus, and expansion interfaces, and keep unresolved identities and
electrical evidence explicit. For a complete usable system, account for the
processor, installed or socketed memory, graphics capability, and persistent
storage. Each role must be an installed component or a compatible, electrically
connected expansion/socket interface with documented pin mapping; a generic
claim that an ISA slot could accept a card is not enough. Also account for
boot/firmware, clock/reset, power conversion and input, cooling, rear I/O, and
case mounting. If the pinned reference does not provide a required role, report
the missing subsystem and fail complete-board qualification rather than
inventing undocumented circuitry. This run verifies MCP source generation and
graph preservation only; do not claim routing, fabrication readiness, or
hardware operation.

Use the Mini-ITX case form factor: a 170 x 170 mm outline and the C/F/H/J
mounting pattern. Preserve those standard standoff locations as exact hard
mechanical constraints, along with the board's rear-I/O and expansion-card
edge access. Keep component groups compact and leave only the natural open area
within the Mini-ITX outline for later, explicitly specified components. Do not
add speculative parts to fill space or call gross board area a reserved
electrical or routing capacity.
