# Double-sided assembly

A board that needs parts on both sides declares it with `requires double_sided_assembly`.
Synth then splits the parts between the top and the bottom so each side carries the same
courtyard area, packs each side, and exports the bottom parts flipped.

## Declare it

Add the requirement to the board block:

```synth
board "node" {
  layers 6
  outline 60mm x 56mm
  manufacturer "jlc-advanced"
  requires double_sided_assembly
}
```

Choose a manufacturer whose assembly offers it. `jlc-standard`, `jlc-filled-via` and
`jlc-advanced` do, on the assumption that you order JLCPCB Standard PCBA. JLCPCB lists
double-sided placement for Standard PCBA and not for Economic PCBA. A profile that does not raises `E-SYNTH-PROCESS-002`. The
`profiles_offering_double_sided_assembly` field of the capability descriptor lists the
tiers.

> [!NOTE]
> A requirement is never a permission on its own. It states what your design needs. The
> `manufacturer` you declare decides whether the fab offers it.

## How parts are split

1. A mounting hole or fiducial has no body. It counts toward both sides' area.
2. A part you pin to a side in the sidecar stays on that side. It seeds that side's area
   before the rest are balanced.
3. These parts stay on the top, because the bottom is reflowed upside down:
   - inductors and electrolytic capacitors
   - parts with a through-hole pad (read from the footprint, not the part kind)
   - parts whose courtyard is 100 mm2 or larger (a proxy: the registry has no mass or
     body height)
4. A part with a `priority: hard` `near` hint goes to the side of its anchor, so a decoupling capacitor
   stays one hop from its IC.
5. The remaining parts go, largest first, to the side with the smaller total. A test
   point goes to the bottom.
6. Each side is packed on its own. Two courtyards collide only when they are on the same
   side or one of them has a through-hole pad.

> [!NOTE]
> An SMD connector is not drilled through, so it does not block the other side. A
> through-hole connector or pin header does.
>
> A position you pin yourself is judged more finely: a part on the other side only has
> to clear the drilled pads, not the whole body, so a clamp may sit under a USB socket
> between its pins. `E-SYNTH-DRC-008` uses the same rule.

A `placement_hint` still applies: `edge` and `region` fix a part's position, and `near`
puts a part next to its anchor. A connector with a hard `edge` hint slides along its edge
and never moves inboard. If its edge has no room, placement fails with
`NoLegalPosition`.

## What "equal" means

The two sides carry equal courtyard area as closely as the parts allow. A part larger
than everything else together makes exact equality impossible. A 144-pin FPGA can
outweigh every other part on the board; put the connectors on the other side and the
sides come out close.

Call `synth_place::two_sided::side_fill` to read the two areas.

## Flipped geometry

A part on the bottom is mirrored across its own X axis and its orientation is negated,
as in KiCad's top-bottom flip. The placer, the exporter, the DRC and the position file
all use the same mirrored offsets, so a part whose courtyard or pads are off its origin
lands in the right place on the back.

## Limits

- The pick-and-place file lists each bottom part with its negated rotation. A test
  checks this against `kicad-cli pcb export pos`. JLCPCB's own bottom-side rotation
  convention was not checked.
- A double-sided order is priced and set up per side by the fab. Check the quote before
  you commit the design.
- Silkscreen labels for bottom parts are placed by the same rules as the top. Check the
  bottom silkscreen in the 3D view.
