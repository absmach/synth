# E-SYNTH-QUAL-019 — the KiCad symbol a part names does not exist

**Severity:** error (blocking, not structural)
**Stage:** mfg — registry qualification

## What this means

The part names a `kicad_symbol` that KiCad's installed symbol library does
not have: `Regulator_Linear:LM1117-3.3` where KiCad ships
`LM1117MP-3.3` (SOT-223), `LM1117DT-3.3` (TO-252) and others. Nothing can
then check the part's pin names and numbers against the symbol, so a swapped
or invented pin goes unseen. Before this check that read as `unknown`, as if
KiCad were not installed; when the library is not installed it still does.

The finding lists the symbols the library does have that come closest: the
same name in another library first (`Transistor_Array:ULN2803A` for
`Driver_Motor:ULN2803A`), then the nearest names in the named one.

## Minimal reproduction

```toml
id = "subject"
kind = "regulator"
kicad_symbol = "Regulator_Linear:LM1117-3.3"
```

```console
$ synth registry qualify --only subject
E-SYNTH-QUAL-019: `Regulator_Linear:LM1117-3.3` is not there; the closest it has:
  `Regulator_Linear:LM1117S-3.3`, `Regulator_Linear:LM1117T-3.3`, ...
```

## Suggested fix

Name the symbol of the exact part and package, as KiCad spells it, or a
generic one whose pins are numbered the same (`Transistor_FET:Q_PMOS_GSD` for
a SOT-23 P-channel MOSFET). When KiCad has no such symbol, leave
`kicad_symbol` out: the exported schematic draws the part's own box, and its
pins are still checked against the footprint.

Blocking, not structural: the schematic symbol touches no copper, so it does
not refuse a fabrication export, but the part does not qualify.
