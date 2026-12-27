# W-SYNTH-KICAD-108 — the project's accepted findings were not carried across

**Severity:** warning
**Stage:** import

The KiCad project beside the imported board sets a placement check to
`ignore` or `warning`: `courtyards_overlap`, `pth_inside_courtyard` or
`npth_inside_courtyard`. Its designer has accepted what that check finds.

Synth has no switch for a whole check. The import instead asks KiCad what the
check finds on the board and writes one `override` statement for each finding,
so the choice is kept and is written down. This time it could not: KiCad is
not installed, is too old, or did not finish the check. The message says
which.

Nothing was carried, so the board check will report those findings as errors.
Install KiCad 8 or later and import again, or write the `override` statements
yourself:

```synth
override "pth_inside_courtyard" "STITCH11 J5" "stitching via under the connector"
```
