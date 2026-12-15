# E-SYNTH-QUAL-021 — the LCSC number orders another part

**Severity:** error (blocking)
**Stage:** mfg — registry qualification, with `synth registry qualify --lcsc`
and in `synth_author_part`

## What this means

LCSC sells another part under the `lcsc_pn` than the one the part's `mpn`
names. The board would be assembled with whatever the number buys. In the
shipped registry it bought a tantalum capacitor for an LM1117 regulator,
an op-amp for an ESP32-C3 module, and a 33 nH inductor for a W5500.

Part numbers are compared without case or punctuation. A suffix is the
same part (`LM1117IMPX-3.3` and `LM1117IMPX-3.3/NOPB`). A long shared stem
is a variant (`E-SYNTH-QUAL-023`), unless what follows it is a value in
both: `AMS1117-1.8` and `AMS1117-ADJ` share a stem, and in a fixed-output
circuit the ADJ part gives 1.25 V.

## Minimal reproduction

```toml
id = "lm1117_3v3"
kind = "regulator"
mpn = "LM1117IMPX-3.3"
lcsc_pn = "C7227"   # LCSC sells TAJD476K016RNJ under it, a 47 uF capacitor
```

## Suggested fix

Name the LCSC number that sells the part the `mpn` names (here `C23984`,
`LM1117IMPX-3.3/NOPB`). If the `mpn` was the wrong one and the number is
right, correct the `mpn`, and check the pins and footprint against the
part the number buys.
