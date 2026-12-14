# E-SYNTH-PARSE-049 — nesting depth limit exceeded

**Severity:** error
**Stage:** parse

## What this means

`group`, `sheet` and `module` bodies may nest at most 64 deep
(`synth_parser::parser::MAX_NESTED_BLOCKS`). The parser reports this on the
65th nested block and skips that block's body without descending into it, so
a pathologically deep design gets a diagnostic instead of a stack overflow.

Real designs nest a handful of levels; the limit exists to bound the parser's
stack, not to constrain ordinary hierarchy.

## Minimal reproduction

```synth
board "deep" {
    group "g" {          // 1
        group "g" {      // 2
            // … 63 more nested bodies …
        }
    }
}
```

```bash
python3 -c "n=65;open('deep.synth','w').write('board \"deep\" {\n'+'group \"g\" {\n'*n+'layers 2\n'+'}\n'*n+'}\n')"
synth validate --parse-only deep.synth
```

The parser reports one error on the 65th body and skips it; 64 levels parse
clean.

## Suggested fix

Flatten the hierarchy: put the statements in fewer, wider `group` bodies, or
split the design into imported files. Each file starts its own depth budget,
so `import` is the supported way to express very deep structure.
