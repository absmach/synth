# E-SYNTH-QUAL-020 — the LCSC number orders no part

**Severity:** error (blocking)
**Stage:** mfg — registry qualification, with `synth registry qualify --lcsc`
and in `synth_author_part`

## What this means

A part names an `lcsc_pn` that neither LCSC's product records nor JLC's
parts catalogue lists. The number was made up, mistyped, or is no longer
sold. An assembly order with it fails, or worse, it is corrected by hand
to whatever looks close.

LCSC's own record is empty for some numbers JLC still sells, so a number
is only called missing when JLC does not list it either.

## Minimal reproduction

The shipped `npn_bjt_2n3904` named `C20505`, which no distributor lists:

```toml
id = "npn_bjt_2n3904"
kind = "transistor"
mpn = "2N3904"
lcsc_pn = "C20505"
kicad_footprint = "Package_TO_SOT_THT:TO-92_Inline"
```

## Suggested fix

Look the part up by its MPN (LCSC, JLC's parts search, or
`synth_search_registry_web`) and name the number that sells it in the
package the footprint draws. If no number sells it, leave `lcsc_pn` out.
