# synth-mcp

Model Context Protocol (MCP) server exposing Synth's hardware-design
capabilities to AI agents and LLMs. It speaks JSON-RPC 2.0 over either
stdio (`synth mcp --stdio`) or SSE/HTTP (`synth mcp --sse --port 3000`,
endpoints `/rpc`, `/message`, `/sse`).

The server surfaces every compiler stage as a tool: validate, ERC/DRC,
fix, route, place, export, and — for growing the component library — the
**part import/author** tools described below.

## Running

```bash
# stdio transport (recommended for agent harnesses)
synth mcp --stdio

# HTTP + SSE transport
synth mcp --sse --port 3000 --registry registry/parts
```

All tools accept a `registry_path`, `workspace_root`, or fall back to the
default bundled registry. Import/author tools additionally honour
`SYNTH_USER_REGISTRY_DIR` (the Tier-2 per-user registry) or an explicit
`user_registry` argument.

## Design-language reference

| Tool                       | Purpose                                                                                                                                                                                                                                                                                                                                    |
| -------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `synth_language_reference` | Returns the SynthSpec (`.synth`) grammar — every statement form (`import`, `board`, `layers`, `manufacturer`, `component`, `connect`, `diff_pair`, `keepout`, `stackup`, `placement_hint`), the component-kind vocabulary, `placement_hint` attribute values, and engineering units — plus three complete worked example designs. Takes no arguments. |

Call `synth_language_reference` before drafting a `.synth` file from
scratch — an agent with no prior exposure to SynthSpec otherwise has to
guess the syntax from diagnostic messages alone. Pair it with
`synth_search_registry` to get real `(kind, part_id)` pairs and exact pin
names for the parts you reference in `component`/`connect` statements.

The three embedded examples (kept as real files under `examples/` so
they can't silently drift from what the parser accepts):

| Example                                  | Demonstrates                                                                                                                                                                                                      |
| ---------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `examples/env_logger/env_logger.synth`              | A realistic full board: MCU, LDO regulator, I2C sensor, reset circuit, debug header.                                                                                                                              |
| `examples/sensor_logger/sensor_logger.synth`           | A larger full board: USB-C power, dual I2C sensors, SPI flash, status LEDs.                                                                                                                                       |
| `examples/placement_and_diff_pair/placement_and_diff_pair.synth` | The syntax the other two don't use: a hard `placement_hint`, a `diff_pair` with `impedance` (resolved via the `<REFDES>_<pin>` endpoint convention — V1 has no separate net-naming syntax), and a `keepout` zone. |

```jsonrpc
--> { "jsonrpc": "2.0", "id": 0, "method": "tools/call",
      "params": { "name": "synth_language_reference", "arguments": {} } }

<-- { "jsonrpc": "2.0", "id": 0,
      "result": { "grammar": { "statements": [ ... ] },
                  "examples": [ { "file": "examples/env_logger/env_logger.synth", "source": "..." },
                                { "file": "examples/sensor_logger/sensor_logger.synth", "source": "..." },
                                { "file": "examples/placement_and_diff_pair/placement_and_diff_pair.synth", "source": "..." } ] } }
```

## Simulation

`synth_simulate` compiles a design and runs its `<design>.sim.toml`
testbench sidecar through ngspice.

| Tool             | Purpose                                                                                                                                                                                                                                                                                                                                                            |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `synth_simulate` | Simulate a design and return `schema_version`, `limits_checked`, each measured value with its limits, structured diagnostics and coverage. Requires `file_path`: the sidecar sits beside the design, so inline `source` is not supported. Optional `testbench_path`. The binary comes from `NGSPICE`, then `PATH`. A missing or failed measurement, a missing SPICE model, missing ngspice, a timeout or a simulation setup error returns `passed: false` with `E-SYNTH-SIM-*` diagnostics, never a silent pass. |

```jsonrpc
--> { "jsonrpc": "2.0", "id": 4, "method": "tools/call",
      "params": { "name": "synth_simulate",
                  "arguments": { "file_path": "examples/divider/divider.synth" } } }

<-- { "jsonrpc": "2.0", "id": 4,
      "result": { "schema_version": "synth.sim.v1",
                  "passed": true,
                  "limits_checked": 1,
                  "measures": [ { "name": "vmid", "value": 6.0,
                                  "min": 5.7, "max": 6.3, "passed": true } ],
                  "diagnostics": [ ... ],
                  "coverage": { "modelled": ["R1", "R2"],
                                "ignored": [], "unmodelled": [],
                                "measured": ["MID"] } } }
```

## Part-import & authoring tools

| Tool                        | Purpose                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `synth_search_registry`     | Keyword search the **local** Tier-1 + Tier-2 registries. Every word must match (against id, kind, description, MPN or LCSC number), kinds accept plurals/aliases, `limit`/`include_pins` bound the page. Falls back to the **embedded seed** when no on-disk registry is found (e.g. the server launched outside a checkout). |
| `synth_search_registry_web` | Keyword search **every source at once** and merge: local registries, a direct JLCPCB/LCSC catalogue search, and pcbparts' parametric `jlc_search`. Returns `parts` (stock, price tiers, library class, package, MPN, datasheet; `local_part_id` when the local registry already carries the part) and `local_parts`. A source that cannot be reached is reported under `sources`/`errors` — the call still answers from the rest. |
| `synth_get_part_web`        | Look up **one** part live by `lcsc_pn` or `mpn`: JLCPCB/LCSC directly plus pcbparts detail, or Mouser/DigiKey via pcbparts (`distributor`). |
| `synth_find_alternatives_web` | Compatibility-checked replacements for an LCSC number, via pcbparts `jlc_find_alternatives`. |
| `synth_part_pinout_web`     | Pin names/numbers from the part's EasyEDA symbol, via pcbparts `jlc_get_pinout` (`footprint: true` adds pads). |
| `synth_import_part`         | Import a part into the Tier-2 registry. `source: "lcsc"` converts an EasyEDA CAD JSON (pass `from_file`; live fetch is best-effort) into a `.kicad_mod` + unverified `.synth.toml`; `source: "kicad"` reads the physical pin inventory of an installed KiCad stock symbol and emits a pre-filled `.synth.toml`; `source: "kicad-zip"` reads a SnapEDA/UltraLibrarian "Export to KiCad" zip already downloaded to disk (pass `zip_path`) and does the same. |
| `synth_author_part`         | Validate a hand/agent-authored TOML part and persist it to the Tier-2 registry.                                                                                                                                                                                                                                                                                                                                                                            |

Imported/authored parts are tagged `provenance.source = imported|authored`
with an empty `reviewed_by`, so the `UnverifiedPartRule`
(`W-SYNTH-PART-UNVERIFIED`) still flags them until a human confirms the
pinout.

### Component sources: what's live vs. file-based, and why

| Source                                  | Path                                                         | Why                                                                                                                                                                                                                                                                                                                                                                                                      |
| --------------------------------------- | ------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| LCSC / EasyEDA                          | Live fetch or `from_file`                                    | LCSC's product-detail endpoint is publicly reachable; used directly.                                                                                                                                                                                                                                                                                                                                     |
| JLCPCB Parts Library (jlcpcb.com/parts) | Same as LCSC — use `source: "lcsc"` with the listed C-number | JLCPCB is LCSC's sister company; every JLCPCB Parts Library entry uses the identical C-number ("JLCPCB Part #, formerly also LCSC Part #" per their own docs). No separate API or import path exists or is needed.                                                                                                                                                                                       |
| pcbparts (pcbparts.dev)                 | Live, via `synth_search_registry_web` / `synth_get_part_web` / `synth_find_alternatives_web` / `synth_part_pinout_web`; CLI: `synth part search --web` | Synth speaks the pcbparts MCP protocol natively (`synth-supply`'s `PcbpartsClient`) instead of vendoring the Python server: parametric search over JLCPCB's catalogue, live stock, pinouts from EasyEDA symbols, compatibility-checked alternatives, and Mouser/DigiKey lookups — no API key against the hosted endpoint (its Mouser/DigiKey daily quota is shared). Point `SYNTH_PCBPARTS_MCP_URL` at a self-hosted instance, or set `SYNTH_PCBPARTS_DISABLED=1` to turn the source off; the direct JLCPCB search still runs. |
| KiCad stock libraries                   | Local install (`source: "kicad"`)                            | Reads the symbol already on the machine.                                                                                                                                                                                                                                                                                                                                                                 |
| SnapEDA (snapeda.com)                   | `source: "kicad-zip"`, file only                             | SnapEDA has no public API without a signed partnership, and its Terms of Service explicitly prohibit "any automated means—including robots, scrapers, crawlers, spiders" against the site, plus building "services substantially similar to the Site." Synth never contacts snapeda.com; the user downloads and exports to KiCad format through their own browser, and `kicad-zip` only reads that file. |
| UltraLibrarian (ultralibrarian.com)     | `source: "kicad-zip"`, file only                             | No public API; ToS: "You may not use any robot or other automated means to access or gather content from the Website." Same file-only path as SnapEDA.                                                                                                                                                                                                                                                   |

## The agent design loop

An agent grows the component library without leaving the tool surface:

```
1. synth_search_registry_web   → candidate parts + live stock/price
        (offline: falls back to synth_search_registry)
2. synth_import_part           → LCSC JSON, KiCad symbol, or a SnapEDA/
                                  UltraLibrarian export zip → Tier-2 .synth.toml
        (or) synth_author_part → persist a hand-authored .synth.toml
3. synth_validate / registry doctor → confirm the part parses, pins and
                                  physical assets are sane
4. synth_fix                   → apply any suggested patches
5. repeat until the board lowers clean, then synth_export
```

An unknown part is a recoverable dependency event. The agent may continue
after adding a Tier-2 draft, but the draft must carry provenance and remain
clearly unverified until its datasheet pinout, package, symbol and footprint
have been checked. A final export still requires zero blocking diagnostics;
the presence of generated KiCad files is not a successful gate.

### Platform research is not limited to the installed registry

The local capability manifest describes data Synth already knows; it is not a
vendor allowlist. When a platform query reports a gap, the calling agent can
use its available browser or research tools to consult official vendor
datasheets, legally accessible interface specifications, and documented
reference designs for any provider. Prefer primary sources and record exact
part numbers, document revisions, source URLs, and whether the data may be
redistributed. Do not copy restricted documents into a fixture without
authorization.

For newly researched hardware, author or import exact parts into the Tier-2
registry with the full package pin map, signal-to-pin mappings, electrical
limits, platform role and interfaces, and mechanical constraints supported by
the sources. Validate those records with Synth, then keep them unverified
until a qualified reviewer checks the mapping. Never infer missing pin maps,
power sequences, timing limits, or compatibility from a family name. If a
vendor source does not establish a required value, include it in the blocker
report and leave that design stage unqualified. Once the evidence-backed parts
are available, pass their exact IDs in the structured `synth_synthesize`
spec. That tool does not browse or choose a vendor on the agent's behalf.

### Example: import an ESP32 module from its KiCad symbol

```jsonrpc
--> { "jsonrpc": "2.0", "id": 1, "method": "tools/call",
      "params": { "name": "synth_import_part",
                  "arguments": { "source": "kicad",
                                 "lib_id": "Device:R",
                                 "user_registry": "/home/me/.synth/registry" } } }

<-- { "jsonrpc": "2.0", "id": 1,
      "result": { "status": "imported", "source": "kicad",
                  "part_id": "r", "pin_count": 2,
                  "part_path": "/home/me/.synth/registry/r.synth.toml" } }
```

### Example: author a part and validate it

```jsonrpc
--> { "jsonrpc": "2.0", "id": 2, "method": "tools/call",
      "params": { "name": "synth_author_part",
                  "arguments": { "part_toml": "id = \"led_red\"\nkind = \"diode\"\n[[pins]]\nname = \"A\"\nnumber = \"1\"\nelectrical_type = \"input\"\n[[pins]]\nname = \"C\"\nnumber = \"2\"\nelectrical_type = \"output\"\n",
                                 "user_registry": "/home/me/.synth/registry" } } }

<-- { "jsonrpc": "2.0", "id": 2,
      "result": { "status": "authored", "part_id": "led_red",
                  "path": "/home/me/.synth/registry/led_red.synth.toml",
                  "pin_count": 2 } }
```

### Example: live search with offline fallback

```jsonrpc
--> { "jsonrpc": "2.0", "id": 3, "method": "tools/call",
      "params": { "name": "synth_search_registry_web",
                  "arguments": { "query": "AMS1117" } } }

<-- { "jsonrpc": "2.0", "id": 3,
      "result": { "status": "ok", "query": "AMS1117",
                  "parts": [ { "lcsc_pn": "C6186", "mpn": "AMS1117-3.3",
                               "stock_qty": 12345, "in_stock": true,
                               "unit_price_usd": 0.08,
                               "library_type": "basic",
                               "sources": ["JLCPCB", "JLCPCB (via pcbparts)"],
                               "local_part_id": "ams1117_3v3" } ],
                  "local_parts": [ { "id": "ams1117_3v3", "...": "..." } ],
                  "sources": { "local_registry": { "status": "ok", "count": 1 },
                               "jlcpcb_direct": { "status": "ok", "count": 5 },
                               "pcbparts": { "status": "ok", "count": 5 } } } }
```

Plain words work as queries (`"32.768 crystal"`, `"micro usb"`,
`"SAMD21"`), not just exact C-numbers. When a network source is
unreachable the same call still returns the other sources' candidates
with the failure recorded under `errors`, instead of erroring.

The CLI mirror is `synth part search <words...> [--kind K] [--web]
[--limit N] [--json]`.
