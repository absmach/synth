# E-SYNTH-DRC-031 — part reached from outside the product is not on a board edge

**Severity:** error (blocking)
**Stage:** drc — connector placement

## What this means

A cable, plug or card goes into this part through the product's enclosure:
a USB receptacle, an RJ45 jack, an HDMI receptacle, a microSD socket. It must
sit on a board edge with its opening facing out. This one sits inside the
board, where nothing can reach it.

`E-SYNTH-DRC-011` judges which way a connector on an edge faces, and
`E-SYNTH-DRC-024` how deep it sits there. Both only look at a connector that
is already on an edge, so a USB receptacle in the middle of the board passed
them. This rule covers that case.

## How the check works

A part opts in under `[footprint_dimensions]`:

```toml
mating_face = "bottom"
edge_mount = true
```

`edge_mount` needs `mating_face`; the registry refuses one without the other.
The rule fires for every `edge_mount` part that `E-SYNTH-DRC-011` does not
count as on an edge: not within its courtyard half-depth plus 6 mm of an
outline edge, and with no hard `edge:` hint. The message gives how far its
courtyard sits inside the edge its opening points at.

On a finished board (`synth drc --board`), an `edge_mount` part turned by an
angle that is not a quarter turn is reported under this code too: its
opening cannot face out of an edge.

Connectors a cable reaches inside the enclosure do not set `edge_mount`: a
battery JST, a flat-flex socket, a board-to-board connector. They may sit
anywhere.

| Part | Mating face |
|------|-------------|
| USB-C receptacle (HRO TYPE-C-31-M-12) | bottom |
| Micro-USB B receptacle | bottom |
| USB-A stacked receptacle (CUI UJ2-ADH-TH) | top |
| RJ45 jack (Hanrun HR911105A, UDE RB1-125B8G1A) | bottom |
| HDMI-A receptacle | bottom |
| microSD socket (Molex 47219-2001) | bottom |

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline 50mm x 40mm
  component J1: connector "usb_c_receptacle"
}
```

Place J1 at the centre of the board. The rule reports how far inside the
board it sits.

## Suggested fix

Move the part to the edge its product opening is on, with its mating face
pointing out of it; `E-SYNTH-DRC-024` then judges the depth.
