# E-SYNTH-PARSE-053 — polygon outline vertex is missing its comma

**Severity:** error
**Stage:** parse

## What this means

A polygon outline vertex is a coordinate pair written `(<x>, <y>)`. When
the comma between the two coordinates is missing, the parser cannot tell
where the x coordinate ends and the y coordinate begins.

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline polygon (0mm, 0mm) (40mm 0mm) (40mm, 20mm)
}
```

## Suggested fix

Write each vertex as a comma-separated pair:
`outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`.
