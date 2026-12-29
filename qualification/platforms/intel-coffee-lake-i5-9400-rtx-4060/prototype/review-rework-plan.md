# MicroATX review rework plan

## Current pass status (2026-12-29)

The canonical candidate is the routed 14-layer board under
`draft/ddr4-pinmap-candidate/`. Synth source, placement sidecar, saved KiCad
board, and 3D/copper images are kept together there. Superseded root-level
source, placement, and old board renders have been removed so they cannot be
mistaken for the current design. Current evidence is in
`review-rework-evidence.md` and `draft/README.md`.

The saved route is topologically complete (476 nets, 1,608 assigned endpoints;
Synth-to-PCB parity 1,608/1,608) and independent KiCad DRC reports 0 errors
and 0 unconnected items. Static source inspection confirms the SATA pin map,
DIMM VDDQ sharing, SPD nets, and listed rear-I/O edge placements. This is not
electrical signoff: the `+12V` track has a 0.99 mm pad-entry neck below its
0.60 mm target, controller sequencing and CPU/PCH/DIMM pin maps remain
unverified, and no schematic/ERC result or current fabrication bundle exists.
The branch head `2489959c1fd08248240e56e60a70d987d343c80f` is pushed and based
on current `main` at `516255da7cd84e8223a3db9a9448b3ce3d3801a4`.
The next pass must preserve the 14-layer saved board, add or correct only
reviewed circuits, and route changed nets incrementally. Do not replace it
with a fresh unrouted board or claim PSU-safe operation.

This rework is driven by the two supplied review captures. The listed defects
are audit leads; each one must be verified against the checked-in source,
KiCad pin assignments, footprints, and a cited standard or component document
before it is treated as resolved. Do not route until the power and connector
tables agree.

## Order of work

1. **Audit connector pin maps and power safety.** Build explicit pin tables for
   the ATX 24-pin, EPS12V 8-pin, USB, RJ45, audio and HDMI parts. Correct any
   supply-to-ground collision; expose +5VSB, PS_ON#, PWR_OK and reset
   sequencing; provide named, separately regulated CPU, PCH, DDR4 and I/O
   rails. Check DIMM VDD/VPP/VTT/VREF and slot power against standards and
   component documentation. Record sources beside the tables.
2. **Replace power stand-ins with real circuits.** Use orderable regulator or
   PWM controller parts with declared footprints, power stages/inductors,
   feedback, enable and power-good nets. Add the required input/output
   capacitors and local IC decoupling. Add CPU/PCIe/HDMI coupling and level
   translation where the selected interface requires them. Add firmware,
   RTC, clock, Super-I/O or equivalent startup/control, front-panel power
   switch, reset and standby path.
3. **Correct package geometry and rear I/O.** Use the actual mating-face and
   insertion directions for J13/J15 and the correct through-hole footprints
   for USB and SJ1-3525N audio jacks. Keep the complete rear I/O inside the
   MicroATX/ATX shield aperture. Verify four mounting locations and screw/drill
   clearances against the form-factor drawing.
4. **Re-floorplan for a desktop case.** Place DIMMs parallel to and close to
   the CPU, EPS and VRM next to the CPU power edge, and the PCIe x16 bracket at
   the rear expansion-slot edge. Reserve the CPU cooler, full-length GPU, M.2,
   SATA cables, DIMM latches and mounting screw keepouts. Use both PCB sides
   for suitable passives only when assembly and service clearances remain
   credible.
5. **Improve 3D coverage.** Prefer matching official KiCad or manufacturer
   models. For custom parts, add a dimensioned package model only when a
   datasheet/mechanical drawing supports its body and connector shape. Attach
   models to the correct footprint orientation and render top, bottom and
   angled views for inspection.
6. **Route and qualify the revised board.** Preserve existing copper only
   where endpoint/net identity is unchanged. Route in bounded, observable
   passes with a memory ceiling; save each accepted checkpoint in this
   release directory. After this board pass, verify all nets, pad/net parity,
   independent ERC/DRC and fabrication plots, then return to CI and update the
   PR description with the reviewed 3D images.

## Review findings to close

- ATX and EPS pin assignments must match their PSU-side pin tables; specifically
  verify J10's alternating power pins and J9 pin 12 before any route is reused.
- The DIMM `DIMM_1V2` net must reach a real regulated source and the required
  DDR4 auxiliary/termination rails.
- A 5 V standby source, power-switch path, PWR_OK/reset sequencing and control
  circuitry must be represented as connected nets and fitted components.
- CPU/PCH/graphics/DDR rails must not be outputs of a generic multi-output
  placeholder without controller, power stage, inductor and feedback path.
- Populate realistic decoupling and high-speed support parts, not just a small
  handful of generic capacitors/resistors.
- Fix rear connector directions, audio/USB through-hole land patterns, I/O
  shield width, expansion-slot alignment and MicroATX mounting geometry.
- Keep prototype status explicit anywhere CPU/PCH contact mapping or electrical
  data cannot be substantiated. DRC pass alone is not proof of functional power
  or signal integrity.

## Stop conditions

- Never connect the board to a PSU while the connector tables are unresolved.
- Do not report full motherboard functionality while CPU/PCH pin maps or power
  sequencing remain synthetic or unsupported by evidence.
- Do not start another whole-board route if a focused pass can repair changed
  nets; retain the current release board and prior successful route checkpoints.

## Current implementation constraint

A prior import/export experiment produced an unrouted candidate and lost
connectivity; it is historical evidence only. The bounded 2026-12-29 export
recorded in `review-rework-evidence.md` also failed quality and changed
KiCad project rules. Neither temporary candidate replaced the saved 14-layer
checkpoint. Keep that routed board as the baseline; do not run a fresh
whole-board route or replace its copper. A safe board edit must change reviewed
endpoints and route only affected nets.

TE's 2287402-1 is an exact LGA1151 socket with an official customer-view STEP
archive listed on the manufacturer page, but TE marks it obsolete. Add that
model only after retrieving the exact archive and checking its dimensions and
orientation against the existing CPU footprint.

## Latest reviewer-tool changes

The pushed head makes the filled-via process explicit, carries selected
differential pairs as positive/negative tuples, and removes priority-stage
flags that Synth never forwarded. Focused profile tests pass; the router tool
suite passes 92 tests (one skipped). One review thread remains open for
independent KiCad setup/netclass/project-rule parity. A bounded import/export
confirmed that the current DRC gate's temporary normalization hides concrete
rule differences; see `review-rework-evidence.md`. Do not mark this review item
resolved or treat the temporary export as the routed checkpoint.
