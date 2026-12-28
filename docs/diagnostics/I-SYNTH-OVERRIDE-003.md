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

Every override is reported with this note, so a design that has them never
reads as a plain pass. The owner of the board writes an override. A tool or an
agent may propose the line and must not add it.

`waive` is the lighter statement: it accepts a warning. See
`E-SYNTH-WAIVER-002`.
