# E-SYNTH-PARSE-049 — unknown requirement

**Severity:** error
**Stage:** parse

## What this means

A `requirements { … }` block contained something other than a `supply`, `ambient`, `size`, `layers` or `must` line. The block states what the board must meet (ADR 0003), and those are the lines Synth can hold it to.

## Minimal reproduction

```synth
board "x" {
  requirements {
    voltage usb 5V
  }
}
```

## Suggested fix

```synth
requirements {
  supply usb 4.75V to 5.25V
}
```

A requirement Synth cannot express as a number goes in `must "<sentence>"`.
