# E-SYNTH-QUAL-018 — the KiCad footprint a part names does not exist

**Severity:** error (blocking, structural)
**Stage:** mfg — registry qualification

## What this means

The part names a `kicad_footprint` that KiCad's installed footprint library
does not have, and no footprint of the user's own has that name either. A
board using the part would get copper nobody drew: a footprint synthesized
from `footprint_dimensions`, not the package the part is made in. It is the
commonest mistake in a part written from memory, by a person or a language
model: a plausible name, close to a real one.

Before this check such a name turned every check against the footprint
(`pin_pad_coverage`, `pad_pin_coverage`, `footprint_side`,
`package_dimensions`) into `unknown`, which read as "KiCad is not installed".
When the library is not installed the check is still `unknown`: absence
proves nothing then.

The finding lists the names the library does have that come closest: the
same name in another library first, then the nearest names in the named one.

## Minimal reproduction

```toml
id = "subject"
kind = "diode"
kicad_footprint = "Diode_THT:Diode_Bridge_DIP-4_W7.62mm"
```

```console
$ synth registry qualify --only subject
E-SYNTH-QUAL-018: `Diode_THT:Diode_Bridge_DIP-4_W7.62mm` is not there; the closest it has:
  `Diode_THT:Diode_Bridge_DIP-4_W7.62mm_P5.08mm`, ...
```

## Suggested fix

Name the footprint the part is really made in, as KiCad spells it. Check its
pads against the datasheet: the qualification then compares every declared
pin with them. A package KiCad does not ship belongs in the user's footprint
directory, under the name the part gives it.

Structural: like a wrong pin map, it refuses a fabrication export with no
override.
