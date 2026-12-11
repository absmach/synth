# E-SYNTH-QUAL-022 — LCSC sells the part in another package than the footprint draws

**Severity:** error (blocking)
**Stage:** mfg — registry qualification, with `synth registry qualify --lcsc`
and in `synth_author_part`

## What this means

The `lcsc_pn` orders a package the part's footprint does not draw: a
surface-mount part for through-hole copper, another package family, another
pin count, a wider body (`SOIC-8-208mil` on the 150 mil SOIC-8 pads), or
another outline (`LGA-8(2x2.5)` on 2.5 x 2.5 mm pads). The part arrives
and does not fit its pads.

Both names are read for what they say: mounting, family, pin count, body
width and outline. A name that says too little (`SMD`, a vendor footprint
name) is no evidence either way, and the check stays quiet.

## Minimal reproduction

The shipped `sn74hc595_shift` drew DIP-16 copper and ordered `C5948`,
which LCSC sells in TSSOP-16:

```toml
id = "sn74hc595_shift"
kind = "ic"
mpn = "SN74HC595DR"
lcsc_pn = "C5948"
kicad_footprint = "Package_DIP:DIP-16_W7.62mm"
```

## Suggested fix

Decide which package the board wants, then make the `mpn`, the `lcsc_pn`
and the footprint all name it: here `SN74HC595N`, `C78711` and the DIP-16
footprint, or `SN74HC595DR`, `C10092` and SOIC-16 copper.
