# E-SYNTH-RESET-001 — reset pin floating

**Severity:** error
**Stage:** erc — reset

## What this means

A pin with `reset` capability that is *not* marked `required` on its part is left unconnected. The chip's reset state depends on this pin, so floating it is risky.

## Minimal reproduction

(intentionally omitted — most reset pins are required and covered by E-SYNTH-CONNECT-001 instead)

## Suggested fix

Tie the pin to a defined reset network — typically a pull-up resistor to VCC plus a reset cap to GND.

A reset pin the part pulls inside, by its datasheet, is not floating and is
not reported: the registry marks it `internal_pull = "up"` (or `"down"`). The
Quectel BG95's `RESET_N` is one: it is the module's `PWRKEY`, held at 1.5 V,
and its datasheet says to keep unused pins unconnected.
