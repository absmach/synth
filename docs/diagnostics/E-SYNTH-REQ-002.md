# E-SYNTH-REQ-002 — requirement stated twice

**Severity:** error
**Stage:** lowering

## What this means

A board has one `requirements` block, and states `ambient`, `size` and `layers` once each and every `supply` name once. A second value would leave two answers to the same question. The first one stands.

## Suggested fix

Keep one. Two power sources are two names:

```synth
requirements {
  supply usb 4.75V to 5.25V
  supply battery 3.0V to 4.2V
}
```
