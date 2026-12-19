# W-SYNTH-DRC-016 — signal via without a ground return via

**Severity:** warning
**Stage:** drc

## What this means

A via takes a signal to another copper layer, but there is no ground via within
the stackup's thickest dielectric of it. Return current follows the signal's
reference plane; when the signal changes layers that plane is interrupted, so
the return current has to change layers too. Without a nearby ground via it
takes the long way round, and the resulting loop is a discontinuity a fast edge
radiates from.

Ground is identified the same way the exporter's plane synthesis identifies it —
by power-domain topology, then by a `gnd`/`vss`/`0v` net or pin name — so the
rule judges a via against the same ground the planes are built from. A board
with no ground net is not checked, and a board without a declared `stackup` is
not checked either, because the distance is a property of the dielectric.

A supply rail, found by power-domain inference, is not checked and is not given
a return via: it is DC, and its return current is held by its decoupling, not by
a via beside each layer change. The same holds for what a supply feeds through a
fuse, ferrite bead or filter inductor, such as a PLL supply behind its bead. A
rail whose own pins prove a fast edge, such as
a regulator's switching node, keeps the requirement.

The router's return-via repair adds a ground via beside the layer change of
every signal net that needs one. It never holds a board back for a missing
return via. A layer change with no spot for a via, or one the repair rounds did
not place, is listed in the route report's `advisories`, with the net and the
position. A net the design declares slow (`edge_rate slow` on its `netclass`) is
not given a return via, even where there is room for one: the via would take
room from the nets that need it. The DRC pass still lists its layer change as
this warning.

A net class may instead declare `edge_rate medium`: edges no faster than 0.3 ns.
The net keeps the return-via requirement, but looks for the ground via within
6 mm of the signal via, not one dielectric height. Where no spot for one exists,
the layer change is listed as an advisory. The
6 mm is a twentieth of the wavelength at the knee of a 0.3 ns edge (0.35 / 0.3 ns, about 1.2 GHz, in
FR4 of relative permittivity 4.3, about 124 mm), a rule of thumb that PCB design
guides give as a tenth to a twentieth of the wavelength. The stackup's thickest
dielectric still sets the floor. The declaration is the design's claim: back it
with the datasheet figures of the drivers on the net. A net whose pins prove a
fast edge is never medium, with one exception: a declared `diff_pair` and a
differential pin type are inferred fast, and a class that declares `edge_rate
medium` replaces that inference for its nets. The declaration says the drivers
have edges no faster than 0.3 ns, and the design answers for it with their
datasheet figures. A clock, RF or analog pin, a crystal and a switching node are
physical evidence of a fast edge, and no declaration replaces them.

A `slow` declaration cannot downgrade a net whose own pins prove a fast edge: a
differential pin or declared `diff_pair` on a class that does not declare
`medium`, a clock pin, an RF or analog pin, a bare crystal's terminal, or a
switching node at an inductor keeps its return-via requirement.

The rule is advisory: whether a discontinuity matters depends on the edge rate
and the signalling scheme, which geometry alone cannot decide. As a `W-` code it
never blocks a release.

## Minimal reproduction

A board with a ground net and a `stackup`, routed with a signal that changes
layers where no ground via is placed nearby.

## Suggested fix

Place a ground via within a dielectric height of the signal via — the usual
"return via" beside every layer change — or keep the signal on one layer.
