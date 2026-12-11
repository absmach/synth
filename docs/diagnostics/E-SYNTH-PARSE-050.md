# E-SYNTH-PARSE-050 — malformed requirement line

**Severity:** error
**Stage:** parse

## What this means

A line in a `requirements { … }` block is missing part of its value. The rest of the block is still read.

The lines are:

```synth
requirements {
  supply usb 4.75V to 5.25V
  ambient -20C to 70C
  size 50mm x 30mm
  layers 2
  must "ESD protection on the USB data lines"
}
```

Any line may end in `assumed`, marking a value that was inferred rather than stated.

## Minimal reproduction

```synth
board "x" {
  requirements {
    ambient 70C
  }
}
```

## Suggested fix

Give both ends of the range:

```synth
ambient -20C to 70C
```
