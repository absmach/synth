# I-SYNTH-OVERRIDE-003 — the author overrides a board finding

**Severity:** info
**Stage:** validate

The source accepts one blocking finding of the board check with an `override`
statement:

```synth
override "courtyards_overlap" "J1 H102" "the mounting hole sits in the socket's cut-out"
```

The three strings are the finding's code, the parts it is between and the
reason. One statement accepts one finding between those parts and nothing
else: a second overlap of `J1` with another part is still an error, and no
statement switches a whole check off.

An override can also accept copper of the board under a limit the board
states for itself, down to a size. The limit and the size take the place of
the parts:

```synth
override "drill_out_of_range" "min_drill 0.2mm" "the fan-out under U1 was built with 0.2 mm vias"
```

Copper smaller than that size is still an error, and the limit still holds
for everything drawn from here on. See `E-SYNTH-OVERRIDE-001` for which
findings and when, and `W-SYNTH-KICAD-110` for the import that points at
them.

Every override is reported with this note, so a design that has them never
reads as a plain pass. The owner of the board writes an override. A tool or an
agent may propose the line and must not add it.

`waive` is the lighter statement: it accepts a warning. See
`E-SYNTH-WAIVER-002`.
