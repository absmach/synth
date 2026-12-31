# W-SYNTH-KICAD-103 — a board object or setting was not imported exactly

**Severity:** warning
**Stage:** import — board

## What this means

The import carries what Synth's model can express and names everything it
cannot. This code is the one report entry per skipped or approximated object:
a pad whose net has no matching pin, a net nothing on the board touches, a
rule area, a net-class setting, a power net with no nominal voltage, a
missing `.kicad_pro`, or an outline it could not derive.

The import succeeds. The source and the report together say what is missing,
so nothing is lost silently.

Common cases and what each means:

| Detail starts with | What happened | What to do |
| --- | --- | --- |
| `no .kicad_pro beside the board` | Net classes were not imported; the exporter defaults apply | Copy the project file beside the board, or set the classes in the source |
| `netclass pattern(s) are not mapped` | Synth assigns classes per net, not by glob pattern | Add `class "NAME"` to the affected nets |
| `the netclass via geometry is below the … floor` | KiCad's stock via (0.889 mm over 0.635 mm) leaves a 0.127 mm ring, 3 µm under the `jlc-standard` floor Synth judges an imported board against | Nothing to do for a board with no vias: the class was raised to the nearest pair the floor plates, and the entry gives both values |
| `diff-pair width and gap are not mapped` | The board alone does not say which nets form a pair | Declare `diff_pair` in the source |
| `` `microvia_diameter` … is not part of Synth's net-class model`` | Microvias and bus widths have no Synth equivalent | Keep them in KiCad, or use the class values Synth can express |
| `the rule area's polygon is imported as a circle` | Synth keepouts are circular | Check the covered region, or re-draw the keepout |
| `the rule area also keeps out` | A Synth keepout only blocks tracks and vias | Keep the extra restriction in KiCad |
| `the rule area allows tracks or vias` | A Synth keepout always blocks both. A rule area with a name that forbids nothing is not reported this way: it is imported as an `area` | Give the area a name if rules refer to it, keep the rule in KiCad, or narrow it |
| `the condition has a part that is not a test of a named area` | A rule on a named area maps onto an `area` only where its whole condition is area tests joined by <code>&#124;&#124;</code> | Keep the rule in `.kicad_dru`, or state the limit in the `area` yourself |
| `the rule is held to` | A rule on a named area that applies to some layers only, or only warns | Keep the rule in `.kicad_dru` |
| `an area's limits cannot say` | A constraint an `area` has no limit for, or its `max` or `opt`; the entry says whether the rest of the rule was imported | Keep that constraint in `.kicad_dru` |
| `the rule names …, which is not a rule area` | The rule's limits were not imported for that name | Draw the rule area in KiCad, or remove the name from the rule |
| `a second rule area of this name` | A Synth area's name is its own; only the first was imported | Give each rule area its own name and name each in the rule |
| `no net is assigned to this class` | A `.kicad_dru` rule mapped onto a class no net belongs to | Assign the nets with `class "NAME"`, or keep the rule in KiCad |
| `the component is on the board but not in the schematic` | The board is ahead of the drawing | Review the imported part; it is still on the board |
| `the board declares no stackup` | The exporter's default thickness applies | Declare a `stackup` in the source if the real stack matters |
| `reference … is not a name Synth can write` | The part is on the board under the nearest name the source can hold: `REF**` is `REF`, `LED 1` is `LED_1`, `2R1` is `_2R1` | Nothing to do, or give the part a reference of its own in KiCad |
| `reference … is on the board more than once` | Each later footprint with that reference is imported under the next free name, such as `H1_2` | Give each footprint its own reference in KiCad |
| `the footprint has no reference` | The part is imported as `REF`, KiCad's placeholder | Give the footprint a reference in KiCad |
| `the footprint is marked do-not-populate` | Synth has no DNP attribute, so the part is imported as populated | Remove it from the BOM yourself, or leave it unplaced in KiCad |
| `the board has no Edge.Cuts` | No outline was imported; the export is auto-sized | Add a closed outline on Edge.Cuts |
| `Edge.Cuts chain(s) did not close` | No outline was imported; the export is auto-sized | Close the gap, or accept that only closed loops bound the board |
| `Edge.Cuts chain(s) did not close and were left out` | A closed boundary holds every part, so it is the outline; the open chains beside it are not on the exported board | Remove the stray lines from Edge.Cuts, or close them if they are meant as cutouts |
| `the board outline is not a rectangle at the origin` | Only a rectangle at the origin can be an `outline` statement; the polygon is in the placement sidecar | Nothing to do: a normal export reproduces the sidecar polygon |
| `clearance` is scoped by a condition Synth cannot express | Only `A.NetClass == 'NAME'` rules map onto a net class | Keep the rule in `.kicad_dru`, or apply it per class |
| `Synth stackups cover 2, 4 or 6 copper layers` | The board's layer count is outside the stackup rule | Keep the stackup in KiCad; Synth routes with its default |
| `pad ... is not a pin of part ...` | The registry part does not declare that pad | Add the pin to the registry part, or give the pad a generated part |

## Minimal reproduction

```json
{ "what": "kicad_pro", "name": "board",
  "detail": "no .kicad_pro beside the board; net classes were not imported and the exporter defaults apply" }
```

## Suggested fix

Read the import report at `<out>/<board>.import-report.json` and address each
entry that matters to the design. An entry that does not matter is safe to
ignore: it names something the imported source already reproduces by other
means (for example a keepout approximated by a covering circle).
