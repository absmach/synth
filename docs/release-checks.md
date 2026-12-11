# Release checks

For CI and agent workflows, `synth check DESIGN.synth --json` is the single deterministic gate for compiler validation, DRC, and simulation when a testbench exists. Add `--fab` to require a complete KiCad manufacturing export and receive SHA-256 hashes for the emitted files. `--router <engine>` selects the engine the DRC and manufacturing stages route with, so a gate run names the engine behind its DRC counts; when it is omitted the stages resolve their own engine. A timed-out or unavailable physical stage is reported as `unknown` and blocks the command; it is never treated as a pass.

## Simulation stage

A design with a `<design>.sim.toml` sidecar gets a `simulation` stage alongside `source`, `drc` and `manufacturing`. The statuses and blocking rules are in [SPICE simulation](spice-sim.md#check-integration); in short, a missing sidecar or a failed source gate is `skipped`, a simulator that cannot run (missing, timed out, an ngspice error, unreadable, or setup failed) is `unknown`, and any other blocking simulation diagnostic is `fail`. The stage carries `testbench_sha256` so a pass is tied to the sidecar revision.

`synth check --fab` uses the same stage. `synth sim` and `synth sim --json` remain available on their own; `validate`, `export` and `place` never run ngspice.

## Requirements stage

A design with a `requirements` block ([ADR 0003](adr/0003-design-requirements.md)) gets a `requirements` stage carrying the report `synth requirements DESIGN.synth --json` prints: each line `met`, `violated` or `unverified`, with the evidence, and whether the brief is `complete`. Under `--fab` the size line is held to the board the export produced.

A violated line makes the stage `fail` (and is an `E-SYNTH-REQ-*` error, so it also fails `source`). An unverified line makes it `warn`: it stays in the report, but stating a requirement never makes a board harder to release than leaving it out. A design without the block is `skipped`.

The report carries a `verdict` folded from its `gates` (precedence `empty > blocked > fail > warn > pass`), and the exit code follows it:

| Exit | Verdict | Meaning |
|---|---|---|
| 0 | `READY` | Every gate ran and passed. |
| 1 | `NOT_READY` | A gate ran and failed (`verdict_detail.failing_gates`). |
| 3 | `INCOMPLETE` | A gate could not be evaluated: an `unknown` stage, a missing router or `kicad-cli` (`verdict_detail.blocked_gates`). |
| 4 | `EMPTY` | The design has no components or no nets. |

A stage skipped only because the source stage failed is `blocked` with `blocked_by: "source"` and does not lift the verdict above `NOT_READY`.

Every report also carries `design_hash`, a SHA-256 over the `.synth` source and its imports, both layout sidecars, the registry parts the design uses, and the manufacturer profile and stackup, with `design_hash_files` listing each covered input. `synth export-kicad` and the `synth_export` MCP tool write `evidence.json` beside the artefacts (hash, tool version, verdict, gates). `synth check DESIGN.synth --evidence out/evidence.json` refuses with exit 3 when the design has changed since that evidence was recorded, and lists the changed, added and removed inputs. Writing evidence never changes the hash.

## Tri-state native stages

Stages that shell out to `kicad-cli` are tri-state, because a check that could not run is neither a pass nor a failure:

| Status    | Meaning                                                                                                                           |
| --------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `pass`    | The tool ran and reported no blocking violations.                                                                                 |
| `fail`    | The tool ran and rejected the design.                                                                                             |
| `unknown` | No evidence. Missing or unsupported `kicad-cli`, a missing symbol/footprint library, a crash, a timeout, or an unreadable report. |

`unknown` blocks exactly as `fail` does, and `--force` does not override it — it overrides Synth's own findings, not the absence of verification. Likewise, unconnected pads and KiCad DRC errors block a release export, and `--force` does not override that. Each `unknown` reports the tool, its version, the exact command, its stderr, and a machine-stable reason (`not_installed`, `timeout`, `command_failed`, `report_malformed`, `unsupported_version`, ...). `synth check --fab` embeds that evidence under `stages.manufacturing.native`; `synth export-kicad --verification-report FILE` writes it directly.

A plain `synth export-kicad` still works with no KiCad installed: it records the `unknown` and sets `release_ready: false`, but does not block, since nothing about that output claims to have been verified. Requesting verification — `--validate-erc`, or any of `--gerbers`/`--drill`/`--step` — makes an `unknown` blocking. Set `KICAD_CLI` to point at a specific build, and `SYNTH_KICAD_CLI_TIMEOUT_SECS` to change the per-run budget (default 300s).

## Export overrides

`--force` and `--allow-unverified-parts` let development proceed past findings that would otherwise stop an export. Every use is recorded in `<out>/release.json` with the exact flag, the diagnostic it suppressed, the affected parts, and the reviewer state of every part on the board:

| Field               | Meaning                                                             |
| ------------------- | ------------------------------------------------------------------- |
| `release_ready`     | `false` whenever any override was used. Derived, not settable.      |
| `production_status` | `production` or `untrusted`.                                        |
| `overrides[]`       | flag, code, affected parts, and the consequence in plain words.     |
| `reviewer_state[]`  | per part: `reviewed_by`, `reviewed_at`, and whether it is reviewed. |

Human output on these paths leads with `UNTRUSTED / NOT FOR FABRICATION`.

`synth check --fab` reads that manifest and refuses a package carrying overrides. To proceed, record who authorized it and why:

```bash
synth check DESIGN.synth --fab \
  --override-exception "prototype run, not customer hardware" \
  --authorized-by "a release manager"
```

An exception authorizes the run; it does not clean the package. `release_ready` stays `false` and `production_status` stays `untrusted`, because an authorization is a decision about risk rather than evidence the risk is gone.

For CI and release gates, `synth export-kicad --safe` is the mode with no override path: it refuses to sit beside `--force` or `--allow-unverified-parts`, and then checks that the package it produced is actually clean.
