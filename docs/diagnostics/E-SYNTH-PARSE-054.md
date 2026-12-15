# E-SYNTH-PARSE-054 — polygon outline vertex is not closed

**Severity:** error
**Stage:** parse

## What this means

A polygon outline vertex is written `(<x>, <y>)` and must end with `)`.
Without the closing parenthesis the parser does not know where the vertex
ends and the next one begins.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline polygon (0mm, 0mm) (40mm, 0mm (40mm, 20mm)
}
```

## Suggested fix

Close every vertex: `outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`.
