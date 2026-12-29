// SPDX-License-Identifier: Apache-2.0

//! MCP Tool handlers exposing Synth hardware design capabilities to LLMs and agents.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use synth_diagnostics::{Gate, GateReport};

use crate::outcome::{Outcome, hash_written, refusal, write_verified};

thread_local! {
    /// Test-only override for the ngspice binary. The MCP schema deliberately
    /// has no such argument, so a remote caller cannot choose a command.
    static TEST_NGSPICE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Point `synth_simulate` at a specific binary for this test thread. Test
/// hook only: it is not part of the tool schema.
#[doc(hidden)]
pub fn set_test_ngspice(path: Option<PathBuf>) {
    TEST_NGSPICE.with(|slot| *slot.borrow_mut() = path);
}

/// Tool description metadata exposed in `tools/list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub name: String,
    pub description: String,
    /// Serialized as `inputSchema` to conform to the MCP JSON-RPC spec.
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

/// List all available MCP tools supported by Synth.
#[allow(clippy::too_many_lines)]
pub fn list_tools() -> Vec<McpToolInfo> {
    vec![
        McpToolInfo {
            name: "synth_language_reference".into(),
            description: "Get the SynthSpec (.synth) design-language grammar — every statement form, component-kind vocabulary, placement_hint attributes, engineering units — plus three complete worked example designs. Call this before drafting a .synth file from scratch; call synth_search_registry alongside it to find real (kind, part_id) pairs and pin names.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {}
            }),
        },
        McpToolInfo {
            name: "synth_search_registry".into(),
            description: "Search by keyword, kind, MPN or LCSC; all query words must match. Uses embedded and per-user registries. Returns IDs, descriptions, pins and decoupling.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Part ID, description, MPN or LCSC; all words must match" },
                    "kind": { "type": "string", "description": "Part kind (mcu, sensor, regulator, connector, etc.)" },
                    "limit": { "type": "integer", "description": "Max results; default 30, max 100" },
                    "include_pins": { "type": "boolean", "description": "Include pins (default true); false returns pin_count only" },
                    "registry_path": { "type": "string", "description": "Optional registry path" },
                    "workspace_root": { "type": "string", "description": "Optional workspace root" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_search_platform_capabilities".into(),
            description: "Find parts by explicit platform role (compute-module/processor/DIMM socket, card slot, off-board device); returns a revisioned manifest with interface pins and evidence gaps. Keyword matches never count.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "role": { "type": "string", "enum": ["compute_module_socket", "processor_socket", "installed_processor", "dimm_socket", "installed_memory", "expansion_card_slot", "off_board_device"] },
                    "family": { "type": "string" },
                    "lanes": { "type": "integer" },
                    "package": { "type": "string" },
                    "pitch_mm": { "type": "number" },
                    "min_evidence": { "type": "string", "enum": ["unverified", "reviewed", "datasheet_backed"] },
                    "limit": { "type": "integer" },
                    "registry_path": { "type": "string" },
                    "workspace_root": { "type": "string", "description": "Optional workspace root" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_search_modules".into(),
            description: "Search the vetted reference-subcircuit library (registry/modules): circuits copied 1:1 from a data sheet or application note, each with provenance and a fixture that validates clean. Returns id, title, tags and the reference each one copies. Prefer a reference module over drawing a power stage, USB port or crystal circuit by hand.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words to match against id, title, description and tags; every word must match. Empty lists every module." },
                    "modules_path": { "type": "string", "description": "Optional module library directory" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_get_module".into(),
            description: "Get one reference module: ports, parameters (which are fixed by the reference and which may vary, with ranges), validated values, notes, provenance, and the .synth source. Overriding a fixed parameter needs a recorded deviation.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "module_id": { "type": "string", "description": "Module id from synth_search_modules" },
                    "modules_path": { "type": "string", "description": "Optional module library directory" }
                },
                "required": ["module_id"]
            }),
        },
        McpToolInfo {
            name: "synth_instantiate_module".into(),
            description: "Instantiate a reference module in a design: adds the module declaration once (stamped with its id and version) and a `use` block binding every port to a net. Refuses an unbound or unknown port, an unknown parameter, and a fixed parameter overridden without a deviation reason. Writes the file when file_path is given; returns the new source either way. Every deviation then appears in synth_validate as E-SYNTH-MODULE-009.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "module_id": { "type": "string" },
                    "label": { "type": "string", "description": "Instance label; also the refdes prefix (`LDO1_`)" },
                    "bindings": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Port name to net name, for every port" },
                    "params": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Parameter overrides, e.g. {\"c_in\": \"22uF\"}" },
                    "deviations": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Reason per overridden fixed parameter, e.g. {\"c_out\": \"polymer part\"}" },
                    "instance_deviation": { "type": "string", "description": "A deviation of the instance as a whole, such as a changed topology" },
                    "source": { "type": "string", "description": "Design source, when not reading file_path" },
                    "file_path": { "type": "string", "description": "Design file to read and rewrite" },
                    "dry_run": { "type": "boolean", "description": "Return the new source without writing file_path" },
                    "modules_path": { "type": "string", "description": "Optional module library directory" }
                },
                "required": ["module_id", "label", "bindings"]
            }),
        },
        McpToolInfo {
            name: "synth_validate".into(),
            description: "Compile and validate a SynthSpec design file or string. Returns structured diagnostics with byte spans and patch suggestions.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" },
                    "placement_preflight": { "type": "boolean", "description": "Run the real placer through its bounded ladder and report the board (minutes on a dense board; default false)" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_erc_report".into(),
            description: "Run Electrical Rules Checking (ERC) on a SynthSpec design. Returns structured ERC violations (power, i2c, spi, decoupling, etc.) with byte spans and suggested fixes.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "user_registry": { "type": "string" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_query_knowledge".into(),
            description: "Query the circuit-design knowledge graph: production support circuits (switch debounce, pull-ups, LED current limiting, IC decoupling, relay flyback, I2C pull-ups, crystal load caps, USB ESD) with rationale, severity, and — given a design — which ones are missing (E-SYNTH-KG-001 findings with insertion patches).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "description": "Optional component kind (e.g. 'switch', 'led', 'relay') to list applicable templates for" },
                    "source": { "type": "string", "description": "Optional SynthSpec source code string to check against the knowledge graph" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk to check" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_drc_report".into(),
            description: "Run Physical Design Rule Checking (DRC) on a placed and routed PCB design. It first checks the sidecar-adjusted placement review and returns placement_requires_revision without rerouting an invalid layout; set allow_placement_warnings=true only for deliberate manual/debug validation. Validates trace clearances, widths, drill sizes, and courtyard overlaps against manufacturer profile.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional agent or human placement sidecar" },
                    "allow_placement_warnings": { "type": "boolean", "description": "Allow DRC routing despite visual-review findings; use only for deliberate manual/debug validation (default false)" },
                    "profile": { "type": "string", "description": "Manufacturer profile name ('jlcpcb_standard', 'jlcpcb_advanced') or path to custom .toml profile" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_fix".into(),
            description: "Apply the highest-confidence suggested_fix for each blocking diagnostic in one pass. Mirrors `synth fix [--smt]`. Returns the patched source code and a detailed per-diagnostic patch application report. Agents should call this in a loop until `is_clean` is true.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "enable_smt": { "type": "boolean", "description": "If true, solve SolveSmt quantitative constraint patches using the built-in SMT solver (default: false)" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_apply_patch".into(),
            description: "Apply structured patch primitives (replace_range, insert_at, delete_range, solve_smt) directly to source text.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "Original source string" },
                    "patches": {
                        "type": "array",
                        "items": { "type": "object" },
                        "description": "List of Patch objects to apply"
                    },
                    "enable_smt": { "type": "boolean", "description": "Enable SMT constraint solving for SolveSmt patch kinds (default: false)" }
                },
                "required": ["source", "patches"]
            }),
        },
        McpToolInfo {
            name: "synth_route".into(),
            description: "Route and qualify PCB copper. Stage KRT with krt_nets; on partial results resume from resume_board_path and target only remaining nets. Saved copper merges only when nets, pads, parts, and placement match. Partial results remain drafts.".into(),
            input_schema: {
                let mut schema = serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional agent or human placement sidecar" },
                    "board_width_mm": { "type": "number", "description": "Optional fixed board width in mm; provide with board_height_mm" },
                    "board_height_mm": { "type": "number", "description": "Optional fixed board height in mm; provide with board_width_mm" },
                    "hints": { "type": "array", "description": "Optional placement guidance applied by the placer before routing. target_x_mm/target_y_mm are soft KiCad footprint-origin positions; the legalizer can move components to avoid collisions. Rotation is retained.", "items": { "type": "object", "properties": {
                        "component": { "type": "string" },
                        "components": { "type": "array", "items": { "type": "string" } },
                        "region": { "type": "string", "enum": ["top_left","top_right","bottom_left","bottom_right","centre","top_edge","bottom_edge","left_edge","right_edge"] },
                        "edge": { "type": "string", "enum": ["top","bottom","left","right"] },
                        "near": { "type": "string" },
                        "side": { "type": "string", "enum": ["above","below","left","right"] },
                        "priority": { "type": "string", "enum": ["hard","soft"] },
                        "target_x_mm": { "type": "number" },
                        "target_y_mm": { "type": "number" },
                        "rotation": { "type": "integer", "enum": [0,90,180,270] }
                    } } },
                    "allow_placement_warnings": { "type": "boolean", "description": "Route despite visual-review findings; use only for deliberate manual/debug routing (default false)" },
                    "resume_from_pcb_path": { "type": "string", "description": "Optional saved KiCad PCB from an earlier partial synth_route run. Its copper is merged onto the freshly exported board only where nets, pads, parts, and placement still match; pass the previous response's resume_board_path to continue a partial route." },
                    "router": { "type": "string", "description": "Optional external engine; by default Tau is selected when available, otherwise FastRoute is used. Other choices: kicad-routing-tools, freerouting, oxitrace, trouting, pcb-router" },
                    "freerouting_jar": { "type": "string", "description": "Path to the FreeRouting JAR" },
                    "freerouting_java": { "type": "string", "description": "Java executable for FreeRouting" },
                    "fastroute_binary": { "type": "string", "description": "FastRoute binary" },
                    "oxitrace_binary": { "type": "string", "description": "Oxitrace binary" },
                    "tau_binary": { "type": "string", "description": "Tau binary" },
                    "trouting_repo": { "type": "string", "description": "Trouting checkout" },
                    "trouting_python": { "type": "string", "description": "Trouting Python (pcbnew)" },
                    "pcb_router_binary": { "type": "string", "description": "pcb-router binary" },
                    "pcb_router_python": { "type": "string", "description": "pcb-router Python (pcbnew)" },
                    "kicad_routing_tools_repo": { "type": "string" },
                    "kicad_routing_tools_python": { "type": "string" },
                    "krt_escalation": { "type": "string", "enum": ["off", "board", "fab"], "description": "Rule floor." },
                    "krt_fab_tier": { "type": "string", "enum": ["auto", "standard", "advanced"], "description": "Fabrication tier." },
                    "krt_ordering": { "type": "string", "enum": ["mps", "inside_out", "original", "bus"], "description": "Net ordering." },
                    "krt_grid_step_mm": { "type": "number", "minimum": 0.025, "maximum": 1, "description": "KRT maze search grid in mm. Use a finer grid such as 0.05 for off-grid pads; fabrication clearances and track widths remain unchanged." },
                    "krt_nets": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "KRT net patterns for this batch; omit to route all nets" },
                    "krt_rip_existing_nets": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "Existing KRT net patterns whose copper may be rerouted if they block a selected net. The result still requires whole-board validation." },
                    "krt_checkpoint_batch_size": { "type": "integer", "minimum": 1, "description": "Optional checkpoint mode for large KRT runs: route selected nets in groups of this size and return the latest saved partial PCB if a later group cannot finish. The board remains a draft until all release gates pass." },
                    "krt_via_cost": { "type": "integer", "minimum": 0, "description": "Fixed via cost." },
                    "krt_fast": { "type": "boolean", "description": "Single diagnostic pass; no release evidence." },
                    "router_timeout_secs": { "type": "number", "description": "Wall-clock budget for the whole external run" },
                    "allow_via_in_pad": { "type": "boolean", "description": "Permit via-in-pad in the fabrication gate (default false)" },
                    "fine_pitch_return_via_advisory": { "type": "boolean", "description": "Breakout wording for a missing return via by a fine-pitch pad row (wording only; default false)" },
                    "log_routing_outcomes": { "type": "string", "description": "Directory to append a routing outcome record to; later runs read it as retry advice" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "user_registry": { "type": "string" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
                });
                schema["properties"]["krt_same_net_pad_clearance_mm"] = serde_json::json!({
                    "type": "number", "minimum": 0,
                    "description": "Same-net pad clearance passed to KRT (mm)."
                });
                schema["properties"]["krt_strict_sizes"] = serde_json::json!({
                    "type": "boolean",
                    "description": "Refuse KRT routes that require size escalation."
                });
                schema
            },
        },
        McpToolInfo {
            name: "synth_router_capabilities".into(),
            description: "Report which external routing engines are installed and usable on this machine, with the version each would run at and, when unavailable, the reason and the remediation. Read-only: it probes Tau, FastRoute, FreeRouting, KiCadRoutingTools and the other supported engines. Run this before `synth_route` on a new machine, or whenever a route reports router_unavailable.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "freerouting_jar": { "type": "string", "description": "Path to the FreeRouting JAR to probe" },
                    "freerouting_java": { "type": "string", "description": "Java executable to probe" },
                    "fastroute_binary": { "type": "string", "description": "FastRoute binary" },
                    "oxitrace_binary": { "type": "string", "description": "Oxitrace binary" },
                    "tau_binary": { "type": "string", "description": "Tau binary" },
                    "trouting_repo": { "type": "string", "description": "Trouting checkout" },
                    "trouting_python": { "type": "string", "description": "Trouting Python" },
                    "pcb_router_binary": { "type": "string", "description": "pcb-router binary" },
                    "pcb_router_python": { "type": "string", "description": "pcb-router Python" },
                    "kicad_routing_tools_repo": { "type": "string", "description": "KiCadRoutingTools checkout to probe" },
                    "kicad_routing_tools_python": { "type": "string", "description": "Python interpreter to probe" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_routers_setup".into(),
            description: "Install routing engines under ~/.local/share/synth. Idempotent; a fresh setup clones/builds tools and may take time. Pass engine for one, or confirm=true for all. Check results with synth_router_capabilities.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "engine": { "type": "string", "enum": ["freerouting", "kicad-routing-tools", "fastroute", "oxitrace", "trouting", "pcb-router"], "description": "Provision only this engine" },
                    "confirm": { "type": "boolean", "description": "Required (true) to provision every engine when no engine is named" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_preview_schematic".into(),
            description: "Generate auto-layout and visual schematic placement for a SynthSpec design.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code" },
                    "file_path": { "type": "string", "description": "Path to source file" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_mutate_layout".into(),
            description: "Apply one structured edit to a schematic layout: move/rotate a component, group components beside an anchor, force a net to labels, or re-route a net. Visual only, never connectivity. Set persist=true (or pass layout_file_path) to write <design>.schematic.layout.toml (sheet mm, survives recompile); PCB placement is <design>.placement.layout.toml (board mm).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code" },
                    "file_path": { "type": "string", "description": "Path to source file" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" },
                    "layout_file_path": { "type": "string", "description": "Sidecar TOML to persist into (implies persist=true)" },
                    "persist": { "type": "boolean", "description": "Write the op's effect through to the sidecar (default false unless layout_file_path is given)" },
                    "op": {
                        "type": "object",
                        "description": "Layout edit operation. Ops: move_component, rotate_component, group_components, set_net_style, reroute_net, fit_sheet (shrink page to content; fixes low fill / E-SYNTH-SCHEM-012), distribute_row (parts left-to-right in signal order), spread_region (scale offsets about the centroid)."
                    },
                    "grow": { "type": "boolean", "description": "fit_sheet: also enlarge the sheet if content overflows it (default false)" },
                    "ids": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "For distribute_row / spread_region: the component ids to arrange, in signal order. For spread_region, empty means every placed component."
                    },
                    "y_mm": { "type": "number", "description": "distribute_row: vertical centre of the row (defaults to the ids' current centroid y)" },
                    "x_mm": { "type": "number", "description": "distribute_row: left edge of the row (defaults to the ids' current minimum x)" },
                    "scale": { "type": "number", "description": "spread_region: offset multiplier about the centroid; >1 spreads, <1 compacts (default 1.4)" }
                },
                "required": ["op"]
            }),
        },
        McpToolInfo {
            name: "synth_export".into(),
            description: "Export a validated design to KiCad schematic/PCB and BOM CSV (fab_outputs=true also writes Gerbers and drill files for a release-ready export). Copper comes from the `router` engine (Tau by default when available, otherwise FastRoute) and installs only on independent validation; an imported project's `<design>.copper.toml` is merged and validated the same way instead of routing (the result's `copper` object reports kept/dropped); the un-routed export is kept as <design>.synth.kicad_pcb. Release export by default; allow_incomplete=true makes explicitly draft artifacts, never release-ready. Sidecars: layout_file_path = board mm, schematic_layout_file_path = sheet mm — not interchangeable. Schematic findings return as aesthetic_violations (40-sample) with aesthetic_violation_counts, aesthetic_violations_truncated, aesthetic_violations_omitted and aesthetic_findings_path (JSON with all of them).".into(),
            input_schema: {
                let mut schema = serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code" },
                    "file_path": { "type": "string", "description": "Path to source file" },
                    "out_dir": { "type": "string", "description": "Output directory path (accepts 'out' or 'out_dir')" },
                    "out": { "type": "string", "description": "Alias for out_dir" },
                    "layout_file_path": { "type": "string", "description": "Optional agent or human PCB placement sidecar (<design>.placement.layout.toml; board millimetres); exact component positions and rotations are applied to placement and routing. Omit for auto-placement." },
                    "schematic_layout_file_path": { "type": "string", "description": "Optional schematic layout sidecar (<design>.schematic.layout.toml; sheet mm). Omit for auto-layout. Not interchangeable with layout_file_path: the wrong file silently misplaces parts." },
                    "allow_incomplete": { "type": "boolean", "description": "Export a clearly labelled draft even when routing is incomplete or DRC has violations. Defaults to false; never use this output for fabrication." },
                    "fab_outputs": { "type": "boolean", "description": "Gerbers and drill files too (release-ready only)" },
                    "allow_unverified_parts": { "type": "boolean", "description": "fab_outputs despite unreviewed parts" },
                    "place_route_budget_secs": { "type": "integer", "minimum": 0, "description": "Whole number of seconds for place_route_iterate (0 or absent: 900), a share kept for the final route; placement_search reports whether it ran out. router_timeout_secs under 30 starts no candidate." },
                    "place_route_iterate": { "type": "boolean", "description": "Route each placement candidate and keep the best, instead of the route-free estimate. Opt-in: one extra route per candidate. Falls back to the normal choice with one candidate or no engine." },
                    "router": { "type": "string", "description": "Optional external engine; by default Tau is selected when available, otherwise FastRoute is used. Other choices: kicad-routing-tools, freerouting, oxitrace, trouting, pcb-router" },
                    "freerouting_jar": { "type": "string", "description": "Path to the FreeRouting JAR" },
                    "freerouting_java": { "type": "string", "description": "Java executable for FreeRouting" },
                    "fastroute_binary": { "type": "string", "description": "FastRoute binary" },
                    "oxitrace_binary": { "type": "string", "description": "Oxitrace binary" },
                    "tau_binary": { "type": "string", "description": "Tau binary" },
                    "trouting_repo": { "type": "string", "description": "Trouting checkout" },
                    "trouting_python": { "type": "string", "description": "Trouting Python (pcbnew)" },
                    "pcb_router_binary": { "type": "string", "description": "pcb-router binary" },
                    "pcb_router_python": { "type": "string", "description": "pcb-router Python (pcbnew)" },
                    "kicad_routing_tools_repo": { "type": "string", "description": "KiCadRoutingTools checkout directory" },
                    "kicad_routing_tools_python": { "type": "string", "description": "Python interpreter with KiCadRoutingTools dependencies" },
                    "krt_ordering": { "type": "string", "enum": ["mps", "inside_out", "original", "bus"], "description": "KiCadRoutingTools net order" },
                    "krt_grid_step_mm": { "type": "number", "minimum": 0.025, "maximum": 1, "description": "KRT maze search grid in mm. Finer grids help route off-grid pads without relaxing fabrication floors." },
                    "krt_nets": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "KRT net patterns for this batch; omit to route all nets" },
                    "krt_rip_existing_nets": { "type": "array", "minItems": 1, "items": { "type": "string" }, "description": "Existing KRT net patterns whose copper may be rerouted if they block a selected net. The result still requires whole-board validation." },
                    "router_timeout_secs": { "type": "number", "description": "Wall-clock budget for the whole external run" },
                    "allow_via_in_pad": { "type": "boolean", "description": "Permit via-in-pad in the fabrication gate (default false)" },
                    "fine_pitch_return_via_advisory": { "type": "boolean", "description": "Breakout wording for a missing return via by a fine-pitch pad row (wording only; default false)" },
                    "log_routing_outcomes": { "type": "string", "description": "Directory to append a routing outcome record to; later runs read it as retry advice" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
                });
                schema["properties"]["krt_escalation"] = serde_json::json!({
                    "type": "string", "enum": ["off", "board", "fab"],
                    "description": "KRT size escalation policy."
                });
                schema["properties"]["krt_fab_tier"] = serde_json::json!({
                    "type": "string", "enum": ["auto", "standard", "advanced"],
                    "description": "KRT fabrication tier."
                });
                schema["properties"]["krt_same_net_pad_clearance_mm"] = serde_json::json!({
                    "type": "number", "minimum": 0,
                    "description": "Same-net pad clearance passed to KRT (mm)."
                });
                schema["properties"]["krt_strict_sizes"] = serde_json::json!({
                    "type": "boolean",
                    "description": "Refuse KRT routes that require size escalation."
                });
                schema
            },
        },
        McpToolInfo {
            name: "synth_render_schematic".into(),
            description: "Compile and render the schematic to PNG using its layout sidecar. Returns image paths and, by default, inline images. Inspect labels, crossings, group bounds, and page fit; use synth_schematic_baseline to detect visual drift.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Path to source file on disk (also determines the default PNG output location)" },
                    "layout_file_path": { "type": "string", "description": "Optional layout sidecar whose placement overrides are applied before rendering" },
                    "width_px": { "type": "integer", "description": "Rendered image width in pixels (default 1600, range 1..=8192)" },
                    "inline": { "type": "boolean", "description": "Return each sheet as an MCP image content block (default true)" },
                    "out_dir": { "type": "string", "description": "Optional directory to write the PNG files into (default: alongside file_path)" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_schematic_baseline".into(),
            description: "Set, compare, or clear a schematic visual baseline. Compare re-renders and reports PASS or DRIFT with the changed region; no_baseline is a normal result. Drift measures drawing pixels, not blank page area.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["set", "compare", "clear"], "description": "Baseline operation (default 'set')" },
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Path to source file on disk (baseline is stored beside it)" },
                    "layout_file_path": { "type": "string", "description": "Optional layout sidecar applied before rendering" },
                    "baseline_path": { "type": "string", "description": "Optional explicit baseline PNG path (required when file_path is absent)" },
                    "width_px": { "type": "integer", "description": "Rendered image width in pixels (default 1600, range 1..=8192)" },
                    "inline_diff": { "type": "boolean", "description": "For compare: also return the current render as an MCP image content block" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_review_schematic".into(),
            description: "Compile, run ERC and schematic readability checks, render the sheet, and summarize layout counts and group boxes. Optionally compare a visual baseline. Fix reported issues with synth_fix or source edits, then review again.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Path to source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional layout sidecar applied before review" },
                    "width_px": { "type": "integer", "description": "Rendered image width in pixels (default 1600, range 1..=8192)" },
                    "inline": { "type": "boolean", "description": "Return each sheet as an MCP image content block (default true)" },
                    "compare_baseline": { "type": "boolean", "description": "Also diff against the stored visual baseline if one exists (default false)" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_predict_patch_consequence".into(),
            description: "Predict downstream diagnostic creation consequences for proposed patches using the learned Patch-Consequence MLP model.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source": { "type": "string", "description": "SynthSpec source code string" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "diagnostic_code": { "type": "string", "description": "Optional ERC diagnostic code filter (e.g. 'E-SYNTH-POWER-001')" },
                    "registry_path": { "type": "string", "description": "Custom component registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_cloud_mcp_endpoint".into(),
            description: "Cloud MCP Endpoint extension (under active local development).".into(),
            input_schema: serde_json::json!({ "type": "object" }),
        },
        McpToolInfo {
            name: "synth_live_supply_chain".into(),
            description: "Query real-time stock availability, MOQ, pricing, and lifecycle status for a single part number or an entire design BOM across LCSC and Nexar/Mouser/DigiKey APIs.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "part_number": { "type": "string", "description": "Single part number (LCSC C-number or MPN)" },
                    "mpn": { "type": "string", "description": "Alias for part_number" },
                    "lcsc_pn": { "type": "string", "description": "Alias for part_number" },
                    "source": { "type": "string", "description": "SynthSpec source code string to query entire BOM" },
                    "file_path": { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "registry_path": { "type": "string", "description": "Custom component registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_cost_report".into(),
            description: "Calculate a deterministic manufacturing cost report from frozen supplier offers and dated PCB, assembly, and delivery inputs. Set input.budget to evaluate a target budget: the response includes budget_outcome (within_budget, over_budget, indeterminate, or no_budget). Returns complete_total=null and explicit unresolved lines when evidence is stale or incomplete; agents must not claim a final cost in that state.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "input": { "type": "object", "description": "A synth.cost-input.v1 JSON object containing only frozen, revision-bound evidence. Optional budget is a money object such as {currency: \"Usd\", micros: 250000000}; use budget_outcome to decide whether the target can be met." }
                },
                "required": ["input"]
            }),
        },
        McpToolInfo {
            name: "synth_cost_budget_plan".into(),
            description: "Evaluate a bounded set of frozen synth.cost-input.v1 candidates against their optional target budgets and rank the results. Complete candidates within budget rank first, then complete candidates over budget, then unresolved candidates; unresolved evidence is never treated as a budget pass.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "inputs": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 32,
                        "items": { "type": "object" },
                        "description": "Frozen synth.cost-input.v1 candidates, usually one per reviewed part/rate-card alternative"
                    }
                },
                "required": ["inputs"]
            }),
        },
        McpToolInfo {
            name: "synth_multi_agent_synthesize".into(),
            description: "World Model multi-agent board synthesis engine (under active local development).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "High-level board synthesis prompt" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_compact_layout".into(),
            description: "Try one compaction step on a pinned placement sidecar and check all release gates. Call again until done; the best passing layout is saved and the original is kept as .pre-compact. Connectors stay flush.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the .synth source file" },
                    "layout_file_path": { "type": "string", "description": "The PCB placement sidecar to compact (<design>.placement.layout.toml; board millimetres)" },
                    "out_dir": { "type": "string", "description": "Working directory; holds compact.json and one export per attempt" },
                    "step_percent": { "type": "number", "description": "Scale step in percent before the first failure, 0.1 to 50 (default 3)" },
                    "min_scale_percent": { "type": "number", "description": "Never scale below this (default 60)" },
                    "mode": { "type": "string", "enum": ["scale", "gap"], "description": "scale (default) shrinks every distance by a share; gap slides each part toward the top-left until the next one is `gap` away, closing lanes of empty space. In gap mode an attempt's name step_<n> is the gap in hundredths of a millimetre (1000 is the layout as pinned) and step_mm, min_gap_mm and dense_gap_mm replace step_percent and min_scale_percent." },
                    "step_mm": { "type": "number", "description": "Gap mode: how much the target gap shrinks between attempts, 0.1 to 9 mm (default 1)" },
                    "min_gap_mm": { "type": "number", "description": "Gap mode: never go below this gap, 0.5 to 10 mm (default 2)" },
                    "dense_gap_mm": { "type": "number", "description": "Gap mode: the gap kept next to a part with many pins, 0.5 to 10 mm (default 3.5)" },
                    "toward": { "type": "string", "description": "Where the layout is pulled to: center (default), a side (left, right, top, bottom) or a corner (bottom_right, top_left, ...). The side or corner named stays put and the opposite side comes in, so empty space against one side is taken from that side. Use a fresh out_dir when you change it." },
                    "router": { "type": "string", "description": "External engine, as synth_export" }
                },
                "required": ["file_path", "layout_file_path", "out_dir"]
            }),
        },
        McpToolInfo {
            name: "synth_place_with_hints".into(),
            description: "Place PCB parts from region, edge, proximity, or soft-origin hints without editing the source. Targets may move to satisfy bounds and collisions. Review hints and visual findings with run_routing=false before routing; warning overrides are for debugging.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source":           { "type": "string", "description": "SynthSpec source code string" },
                    "file_path":        { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional path to the PCB placement sidecar (<design>.placement.layout.toml; board millimetres). Do not point this at the schematic sidecar — its coordinates are sheet millimetres." },
                    "profile":          { "type": "string", "description": "Optional manufacturer DRC profile ('jlcpcb_standard' or path to toml)" },
                    "board_width_mm":   { "type": "number", "description": "Optional explicit board width in millimetres; must be provided with board_height_mm" },
                    "board_height_mm":  { "type": "number", "description": "Optional explicit board height in millimetres; must be provided with board_width_mm" },
                    "board_family":    { "type": "string", "description": "Optional compiler-owned fixed-form-factor profile; cannot be combined with explicit dimensions" },
                    "allow_placement_warnings": { "type": "boolean", "description": "Allow combined routing despite visual-review findings; use only for deliberate manual/debug routing (default false)" },
                    "registry_path":    { "type": "string", "description": "Custom component registry" },
                    "workspace_root":   { "type": "string", "description": "Optional workspace root path" },
                    "hints": {
                        "type": "array",
                        "description": "List of placement hints",
                        "items": {
                            "type": "object",
                            "properties": {
                                "component":  { "type": "string", "description": "Component refdes e.g. 'U1'" },
                                "components": { "type": "array", "items": { "type": "string" }, "description": "List of component refdes" },
                                "region":     { "type": "string", "enum": ["top_left","top_right","bottom_left","bottom_right","centre","top_edge","bottom_edge","left_edge","right_edge"] },
                                "edge":       { "type": "string", "enum": ["top","bottom","left","right"] },
                                "near":       { "type": "string", "description": "Anchor component refdes" },
                                "side":       { "type": "string", "enum": ["above","below","left","right"] },
                                "priority":   { "type": "string", "enum": ["hard","soft"] },
                                "target_x_mm": { "type": "number", "description": "Optional soft target footprint-origin X in board millimetres; pair with target_y_mm. The legalizer may adjust it." },
                                "target_y_mm": { "type": "number", "description": "Optional soft target footprint-origin Y in board millimetres; pair with target_x_mm. The legalizer may adjust it." },
                                "rotation":   { "type": "integer", "enum": [0, 90, 180, 270], "description": "Orientation in degrees the placer keeps, e.g. the suggested angle from a rotate_connector_parallel_to_edge review finding" }
                            }
                        }
                    }
                }
            }),
        },
        McpToolInfo {
            name: "synth_resolve_footprints".into(),
            description: "Find installed KiCad footprints for unresolved kicad_footprint names and rank candidates. With apply=true, only a confident, clearly best match is written to the Tier-2 registry and remains unverified. Ambiguous matches are reported; pin numbers are never changed. Validate pin maps separately.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source":        { "type": "string", "description": "SynthSpec source code string" },
                    "file_path":     { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "apply":         { "type": "boolean", "description": "Write confident, unambiguous matches into the Tier-2 user registry (default false: report only)" },
                    "part_id":       { "type": "string", "description": "Restrict to a single part id; default every part the design uses" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root":{ "type": "string", "description": "Workspace root; locates the registry" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_describe_placement".into(),
            description: "Get a human-readable semantic summary of the current PCB placement — which functional clusters are in which board regions, density warnings, structural visual-review findings, and DRC status. Pass layout_file_path so the review evaluates the agent/human sidecar arrangement rather than only the automatic placement.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source":        { "type": "string", "description": "SynthSpec source code string" },
                    "file_path":     { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional placement sidecar; review the overridden arrangement when provided" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root":{ "type": "string", "description": "Optional workspace root path" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_read_layout_overrides".into(),
            description: "Read all persisted component placement overrides and forced net labels from a sidecar file. Same schema, different coordinate spaces: <design>.schematic.layout.toml is sheet mm, <design>.placement.layout.toml is board mm. Pass layout_file_path to choose. Includes provenance (human_drag vs agent), priority, and timestamp.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "layout_file_path": { "type": "string", "description": "Path to the sidecar TOML. Use <design>.placement.layout.toml for PCB footprints (board mm) or <design>.schematic.layout.toml for schematic positions (sheet mm)." }
                },
                "required": ["layout_file_path"]
            }),
        },
        McpToolInfo {
            name: "synth_write_layout_override".into(),
            description: "Write a placement override or forced net label to a PCB sidecar (board mm) or schematic sidecar (sheet mm). Choose the matching layout_file_path; existing overrides are preserved. Prefer relative_to with dx_mm/dy_mm for revisions.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "layout_file_path": { "type": "string", "description": "Path to the sidecar TOML. Use <design>.placement.layout.toml for PCB footprints (board mm) or <design>.schematic.layout.toml for schematic positions (sheet mm)." },
                    "refdes":           { "type": "string", "description": "Component refdes e.g. 'U1'" },
                    "x_mm":             { "type": "number", "description": "Absolute X position in mm; omit when using relative_to. In a placement sidecar this is the footprint origin, as component_placements reports it" },
                    "y_mm":             { "type": "number", "description": "Absolute Y position in mm; omit when using relative_to. In a placement sidecar this is the footprint origin, as component_placements reports it" },
                    "relative_to":     { "type": "string", "description": "Optional anchor refdes; position becomes the anchor's position plus dx_mm/dy_mm (footprint origins in a placement sidecar)" },
                    "dx_mm":            { "type": "number", "description": "Relative X offset from relative_to in mm" },
                    "dy_mm":            { "type": "number", "description": "Relative Y offset from relative_to in mm" },
                    "rotation":         { "type": "integer", "description": "Rotation in degrees (0, 90, 180, 270)" },
                    "layer":            { "type": "string", "enum": ["top", "bottom"], "description": "Board side, placement sidecar only. Only a single-pad part on its origin (a test point) can go on the bottom; any other part stays on top. Omit to keep the side the entry already has" },
                    "sheet":            { "type": "string", "description": "Optional sheet the component was placed on; recorded so a later sheet move invalidates the stale override" },
                    "source":           { "type": "string", "enum": ["human_drag", "agent", "imported"], "description": "Provenance tag. 'imported' pins a part exactly: legalization never slides it (the whole sidecar is transcribed verbatim only when every part carries it)" },
                    "priority":         { "type": "string", "enum": ["soft", "hard"], "description": "Override priority" }
                },
                "required": ["layout_file_path", "refdes"]
            }),
        },
        McpToolInfo {
            name: "synth_set_board_shape".into(),
            description: "Declare/replace the board outline in .synth: rectangle|circle|rounded_rect|polygon (points [[x_mm,y_mm],...]). The placer, DRC and exporter judge the declared shape, unlike a sidecar-only [[outline]] polygon they cannot see. Writes file_path unless dry_run; syncs a neighbouring placement sidecar's [[outline]] (update_sidecar). reason suppresses W-SYNTH-BOARD-004.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "shape":           { "type": "string", "enum": ["rectangle", "circle", "rounded_rect", "polygon"], "description": "Shape to declare" },
                    "file_path":     { "type": "string", "description": ".synth path (written unless dry_run)" },
                    "source":        { "type": "string", "description": "Source to rewrite; returned, not written" },
                    "width_mm":      { "type": "number", "description": "Width mm (rectangle, rounded_rect)" },
                    "height_mm":     { "type": "number", "description": "Height mm (rectangle, rounded_rect)" },
                    "diameter_mm":   { "type": "number", "description": "Diameter mm (circle)" },
                    "radius_mm":     { "type": "number", "description": "Corner radius mm (rounded_rect)" },
                    "points":        { "type": "array", "description": "Polygon [[x,y],...] path order", "items": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2 } },
                    "reason":        { "type": "string", "description": "Why fixed, e.g. 'fits the enclosure'" },
                    "dry_run":       { "type": "boolean", "description": "Return source, write nothing" },
                    "update_sidecar":{ "type": "boolean", "description": "Sync neighbouring sidecar [[outline]] (default true)" }
                },
                "required": ["shape"]
            }),
        },
        McpToolInfo {
            name: "synth_build_board".into(),
            description: "MCP form of `synth build-board`: build .kicad_pcb from placement.toml (+ optional copper.toml), then refill zones so KiCad reports the board connected. Refusals return built:false with per-file errors; a zone-refill failure returns built:false with board_written:true and a partial outcome (the file exists but is not KiCad-connected).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_path":     { "type": "string", "description": ".synth path" },
                    "placement_path":{ "type": "string", "description": "placement.toml (exact positions)" },
                    "copper_path":   { "type": "string", "description": "Optional copper.toml (tracks/vias/zones)" },
                    "out_path":      { "type": "string", "description": ".kicad_pcb to write" },
                    "registry_path": { "type": "string", "description": "Optional custom registry" },
                    "workspace_root":{ "type": "string", "description": "Optional workspace root" }
                },
                "required": ["file_path", "placement_path", "out_path"]
            }),
        },
        McpToolInfo {
            name: "synth_build".into(),
            description: "Compile and try release exports across installed routers and a layer ladder up to max_layers/max_attempts. Reports every router, layer count and verdict; router fallback is explicit. If no engine is available, returns a labelled incomplete draft.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_path":     { "type": "string", "description": ".synth path (or source)" },
                    "source":        { "type": "string", "description": "SynthSpec source (layers ladder rewrites its layers statement per attempt)" },
                    "out_dir":       { "type": "string", "description": "Base output dir; attempts land in L<layers>-<router> subdirs" },
                    "router":        { "type": "string", "description": "Preferred engine; tried first when available" },
                    "max_layers":  { "type": "integer", "description": "Layer ladder ceiling, snapped to 2/4/6/8 (default 8)" },
                    "max_attempts":{ "type": "integer", "description": "Attempt budget across ladder x routers (default 6, max 12)" },
                    "place_route_iterate": { "type": "boolean", "description": "Pass through to synth_export placement search" },
                    "router_timeout_secs": { "type": "integer", "description": "Per-attempt router budget seconds" },
                    "layout_file_path": { "type": "string", "description": "Placement sidecar (board mm)" },
                    "schematic_layout_file_path": { "type": "string", "description": "Schematic sidecar (sheet mm)" },
                    "registry_path": { "type": "string", "description": "Optional custom registry" },
                    "user_registry": { "type": "string", "description": "Optional Tier-2 registry containing externally researched/authored parts" },
                    "workspace_root":{ "type": "string", "description": "Optional workspace root" },
                    "freerouting_jar": { "type": "string", "description": "FreeRouting JAR path" },
                    "fastroute_binary": { "type": "string", "description": "FastRoute binary path" },
                    "oxitrace_binary": { "type": "string", "description": "Oxitrace binary path" }
                },
                "required": ["out_dir"]
            }),
        },
        McpToolInfo {
            name: "synth_synthesize".into(),
            description: "Build a PCB from exact part IDs, pins, outline and power. Search the registry first. For missing parts, agents may consult authoritative public vendor datasheets/reference designs and author Tier-2 parts with source URLs, revisions, license and full pin maps. Never invent pins/ratings or silently substitute. This tool does not browse; unknown data stays unverified. dry_run validates without building.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "prompt":    { "type": "string", "description": "Design brief" },
                    "spec":      { "type": "object", "description": "Name/layers/manufacturer/outline/power/parts/connections. Optional stackup, netclasses, requires, and per-component escape controls preserve fabrication and routing intent." },
                    "out_dir":   { "type": "string", "description": "Design written to <out_dir>/<name>.synth; build under <out_dir>/build" },
                    "file_path": { "type": "string", "description": "Explicit design path (overrides out_dir naming)" },
                    "dry_run":   { "type": "boolean", "description": "Generate+validate only, no build, nothing written" },
                    "router":    { "type": "string", "description": "Preferred router passed to synth_build" },
                    "max_layers": { "type": "integer", "description": "Layer ladder ceiling for the build" },
                    "max_attempts": { "type": "integer", "description": "Attempt budget for the build" },
                    "registry_path": { "type": "string", "description": "Optional custom Tier-1 registry" },
                    "user_registry": { "type": "string", "description": "Optional Tier-2 registry for source-backed parts authored/imported during platform research" },
                    "workspace_root": { "type": "string", "description": "Optional workspace root" },
                    "kicad_routing_tools_repo": { "type": "string", "description": "KiCadRoutingTools checkout used for this build's routing" },
                    "kicad_routing_tools_python": { "type": "string", "description": "Python interpreter containing KiCadRoutingTools dependencies" }
                },
                "required": ["prompt", "spec"]
            }),
        },
        McpToolInfo {
            name: "synth_render_board".into(),
            description: "Render a .kicad_pcb to PNG (kicad-cli SVG + pinned rasterizer, inline by default) so placement can be inspected visually like synth_render_schematic. Export or build the board first (synth_export/synth_build_board).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "board_path": { "type": "string", "description": ".kicad_pcb to render" },
                    "layers":     { "type": "array", "items": { "type": "string" }, "description": "Layers e.g. ['F.Cu','Edge.Cuts'] (default F.Cu,B.Cu,F.SilkS,B.SilkS,Edge.Cuts)" },
                    "width_px":   { "type": "integer", "description": "PNG width px (default 1600)" },
                    "out_dir":    { "type": "string", "description": "PNG/SVG output dir (default beside PCB)" },
                    "inline":     { "type": "boolean", "description": "Return png_base64 (default true)" }
                },
                "required": ["board_path"]
            }),
        },
        McpToolInfo {
            name: "synth_route_with_constraints".into(),
            description: "Route with explicit per-net constraints (width, clearance, layer, diff pair) and optional sidecar overrides. Same placement visual gate as synth_route (allow_placement_warnings=true is debug-only); returns segments, vias, unrouted nets and DRC reports.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source":           { "type": "string", "description": "SynthSpec source code string" },
                    "file_path":        { "type": "string", "description": "Optional path to .synth source file on disk" },
                    "layout_file_path": { "type": "string", "description": "Optional path to the PCB placement sidecar (<design>.placement.layout.toml; board millimetres). Do not point this at the schematic sidecar — its coordinates are sheet millimetres." },
                    "allow_placement_warnings": { "type": "boolean", "description": "Allow routing despite visual-review findings; use only for deliberate manual/debug routing (default false)" },
                    "router": { "type": "string", "description": "Optional router override; otherwise use the design's recommendation" },
                    "profile":          { "type": "string", "description": "Optional manufacturer DRC profile ('jlcpcb_standard' or path to toml)" },
                    "log_routing_outcomes": { "type": "string", "description": "Directory to append a routing outcome record to; later runs read it as retry advice" },
                    "registry_path":    { "type": "string", "description": "Custom component registry" },
                    "workspace_root":   { "type": "string", "description": "Optional workspace root path" },
                    "net_constraints": {
                        "type": "array",
                        "description": "Per-net routing rules",
                        "items": {
                            "type": "object",
                            "properties": {
                                "net":             { "type": "string", "description": "Net name e.g. 'VBUS' or 'D+'" },
                                "width_mm":        { "type": "number", "description": "Trace width in mm" },
                                "clearance_mm":    { "type": "number", "description": "Clearance in mm" },
                                "preferred_layer": { "type": "string", "description": "Preferred layer e.g. 'top' or 'bottom'" },
                                "diff_pair":       { "type": "boolean", "description": "Differential pair flag" }
                            },
                            "required": ["net"]
                        }
                    }
                }
            }),
        },
        McpToolInfo {
            name: "synth_import_part".into(),
            description: "Import a part into the Tier-2 registry (lands unverified, reviewed_by empty). 'lcsc': EasyEDA CAD JSON via `from_file` (live fetch best-effort) → .kicad_mod + generated .synth.toml. 'kicad': pin inventory from an installed stock symbol → imported .synth.toml; also pass `footprint` (size is measured from it). 'kicad-zip': parse a SnapEDA/UltraLibrarian KiCad zip on disk (`zip_path`); never contacts those sites.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "source":        { "type": "string", "description": "Import source: 'lcsc', 'kicad', or 'kicad-zip'" },
                    "code":          { "type": "string", "description": "LCSC product code, e.g. 'C2040' (source='lcsc')" },
                    "from_file":     { "type": "string", "description": "Path to a cached EasyEDA CAD JSON (source='lcsc')" },
                    "lib_id":        { "type": "string", "description": "KiCad lib_id, e.g. 'Device:R' (source='kicad')" },
                    "zip_path":      { "type": "string", "description": "Path to a downloaded SnapEDA/UltraLibrarian KiCad-format export .zip (source='kicad-zip')" },
                    "id":            { "type": "string", "description": "Override the generated PartId (filename stem)" },
                    "footprint":     { "type": "string", "description": "kicad_footprint reference, e.g. 'Resistor_SMD:R_0603_1608Metric'. Required for source='kicad': the part's size is measured from this footprint" },
                    "footprint_dir": { "type": "string", "description": "Directory to write generated .kicad_mod (source='lcsc')" },
                    "user_registry": { "type": "string", "description": "Tier-2 registry directory (defaults to SYNTH_USER_REGISTRY_DIR)" }
                },
                "allOf": [{
                    "if": { "properties": { "source": { "const": "kicad" } }, "required": ["source"] },
                    "then": { "required": ["lib_id", "footprint"] }
                }]
            }),
        },
        McpToolInfo {
            name: "synth_import_project".into(),
            description: "Import a KiCad board into Synth source. Writes source, a placement sidecar, a copper sidecar and a report. Unknown footprints become unverified parts. `out_dir` must be empty. A non-board is refused (E-SYNTH-KICAD-101).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "board_path":    { "type": "string", "description": "Path to the `.kicad_pcb`" },
                    "sch_path":      { "type": "string", "description": "Optional `.kicad_sch`: adds groups, properties and no-connects" },
                    "out_dir":       { "type": "string", "description": "Empty or absent output directory (required)" },
                    "registry_path": { "type": "string", "description": "Optional Tier-1 registry" },
                    "user_registry": { "type": "string", "description": "Tier-2 directory for generated parts" }
                },
                "required": ["board_path", "out_dir"]
            }),
        },
        McpToolInfo {
            name: "synth_search_registry_vector".into(),
            description: "Search the Synth component registry using natural language intent via 384-D dense semantic vector embeddings. Returns similarity-ranked parts matching free-form natural language prompts.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query":        { "type": "string", "description": "Natural language intent query (e.g., '3.3V LDO regulator with enable pin in SOT-23')" },
                    "top_k":        { "type": "integer", "description": "Number of top matching results to return (default: 5)" },
                    "registry_path":{ "type": "string", "description": "Custom component registry" },
                    "workspace_root":{ "type": "string", "description": "Optional workspace root path" }
                },
                "required": ["query"]
            }),
        },
        McpToolInfo {
            name: "synth_evaluate_thermal_si".into(),
            description: "Run sub-millisecond Signal Integrity (SI) transmission line characteristic impedance (Z0), propagation delay, and component thermal temperature rise physics calculations.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "trace_width_mm":       { "type": "number", "description": "Trace width in mm (default: 0.20)" },
                    "dielectric_height_mm": { "type": "number", "description": "Substrate height in mm (default: 0.16)" },
                    "trace_thickness_mm":  { "type": "number", "description": "Copper thickness in mm (default: 0.035)" },
                    "er":                   { "type": "number", "description": "Substrate relative permittivity (default: 4.3 for FR-4)" },
                    "power_watts":          { "type": "number", "description": "Component power dissipation in Watts (default: 0.5)" },
                    "r_theta_ja":           { "type": "number", "description": "Thermal resistance Junction-to-Ambient in deg C / W (default: 50.0)" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_author_part".into(),
            description: "Write a human/agent-authored `.synth.toml` part into the Tier-2 (per-user) registry after validating it. Accepts a TOML string in `part_toml` (the same format as shipped registry parts) and persists it as `<id>.synth.toml`. The part is first qualified against the installed KiCad libraries and refused, with the closest real names, when its kicad_symbol or kicad_footprint does not exist or its pins disagree with them; `qualification` in the result lists what could not be checked. A part with an `lcsc_pn` is checked against what LCSC sells under that number, and refused when the number orders no part, another part than its `mpn`, or the part in another package than its footprint draws; `lcsc_record` in the answer says whether the check ran. Marks `provenance.source = authored`; the part stays unverified until `reviewed_by` is set.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "part_toml":     { "type": "string", "description": "Part definition as TOML (must include id and pins[].name/number)" },
                    "user_registry": { "type": "string", "description": "Tier-2 registry directory (defaults to SYNTH_USER_REGISTRY_DIR)" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_export_multiboard".into(),
            description: "Validate a multi-board hardware system (mainboard, daughtercards), verify inter-board header pin connections, and check cross-board signal continuity and voltage domain isolation.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "project_name": { "type": "string", "description": "Multi-board system project name (default: 'multi_board_system')" },
                    "boards": {
                        "type": "array",
                        "description": "Boards the mappings name: {name (default: its own), path or inline source}",
                        "items": {
                            "type": "object",
                            "properties": {
                                "name":   { "type": "string" },
                                "path":   { "type": "string" },
                                "source": { "type": "string" }
                            }
                        }
                    },
                    "interboard_mappings": {
                        "type": "array",
                        "description": "List of inter-board header pin mappings",
                        "items": {
                            "type": "object",
                            "properties": {
                                "from_board":  { "type": "string" },
                                "from_refdes": { "type": "string" },
                                "from_pin":    { "type": "string" },
                                "to_board":    { "type": "string" },
                                "to_refdes":   { "type": "string" },
                                "to_pin":      { "type": "string" }
                            }
                        }
                    }
                }
            }),
        },
        McpToolInfo {
            name: "synth_search_registry_web".into(),
            description: "Search all sources and merge: local registries (`local_parts`), direct JLCPCB/LCSC catalogue search, and pcbparts parametric JLCPCB search (`parts`, deduplicated by LCSC number with stock, price tiers, library class, package, MPN, datasheet). Candidates already local gain `local_part_id`. Plain words work, not just C-numbers. Unreachable sources go to `sources`/`errors`; partial results are returned (offline: local only).".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keyword/part number, e.g. 'AMS1117' or '32.768 crystal'" },
                    "limit": { "type": "integer", "description": "Max candidates per source (default 20, max 100)" },
                    "include_pins": { "type": "boolean", "description": "Include local_parts pins (default false; web candidates have none)" },
                    "registry_path": { "type": "string", "description": "Optional custom registry path for local search" },
                    "workspace_root": { "type": "string", "description": "Optional workspace root for local search" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_get_part_web".into(),
            description: "Look up ONE part live by LCSC/JLCPCB number (`lcsc_pn`) or MPN (`mpn`). Default \"jlcpcb\": direct JLCPCB/LCSC search enriched with pcbparts detail (price tiers, datasheet, specs). \"mouser\"/\"digikey\" (needs an MPN) return live price/stock/datasheet via pcbparts (shared quota). Not-found returns structured `status: \"not_found\"` with per-source errors, not a tool error.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "lcsc_pn": { "type": "string", "description": "LCSC/JLCPCB part number, e.g. \"C8734\"" },
                    "mpn": { "type": "string", "description": "Manufacturer part number, e.g. \"STM32F103C8T6\" (required for mouser/digikey)" },
                    "distributor": { "type": "string", "description": "\"jlcpcb\" (default), \"lcsc\", \"mouser\" or \"digikey\"" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_find_alternatives_web".into(),
            description: "Find compatibility-checked replacements for an LCSC/JLCPCB number via pcbparts `jlc_find_alternatives` (same-package, in-stock first; no-assembly-fee preferred) — use for out-of-stock or extended-type parts.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "lcsc_pn": { "type": "string", "description": "LCSC/JLCPCB part number, e.g. \"C8734\"" },
                    "limit": { "type": "integer", "description": "Maximum alternatives (default 20, max 100)" }
                },
                "required": ["lcsc_pn"]
            }),
        },
        McpToolInfo {
            name: "synth_part_pinout_web".into(),
            description: "Get pin names/numbers from a part's EasyEDA symbol via pcbparts `jlc_get_pinout` — author/import against this instead of guessing. `footprint: true` adds footprint pads.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "lcsc_pn": { "type": "string", "description": "LCSC/JLCPCB part number, e.g. \"C8734\"" },
                    "footprint": { "type": "boolean", "description": "Also return footprint pads (default false)" }
                },
                "required": ["lcsc_pn"]
            }),
        },
        McpToolInfo {
            name: "synth_simulate".into(),
            description: "Compile a design and run its `<design>.sim.toml` testbench sidecar through ngspice. The result carries `schema_version`, `passed`, `limits_checked`, measured values with their limits, structured diagnostics and `coverage` (`modelled`, `ignored`, `unmodelled`, `measured`). A design path is required because the sidecar sits beside it; inline `source` is not supported. A missing measurement, a failed measurement, a missing SPICE model, missing ngspice, a timeout, or a simulation setup error returns `passed: false` with `E-SYNTH-SIM-*` diagnostics, never a silent pass.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Path to the .synth design file; its testbench sidecar is `<design>.sim.toml` beside it" },
                    "testbench_path": { "type": "string", "description": "Optional explicit testbench sidecar path (defaults to `<design>.sim.toml`)" },
                    "registry_path": { "type": "string", "description": "Custom component registry" },
                    "workspace_root": { "type": "string", "description": "Workspace root; locates the registry" }
                },
                "required": ["file_path"]
            }),
        },
        McpToolInfo {
            name: "synth_recent_calls".into(),
            description: "List the most recent tool calls from the server audit log, newest first. Use it to see which call failed and why before you retry. Each entry has call_id, tool, timestamp, duration_ms, status (ok, error or refused), error_kind and a short message. Returns an empty list with a note when the audit log is missing or disabled. Malformed log lines are skipped and counted.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Number of calls to return. Default 20, maximum 200." },
                    "tool": { "type": "string", "description": "Only return calls to this tool name" },
                    "status": { "type": "string", "enum": ["ok", "error", "refused"], "description": "Only return calls with this status" }
                }
            }),
        },
        McpToolInfo {
            name: "synth_server_stats".into(),
            description: "Report cheap server statistics from the audit log: server version, uptime, audit log path, total, error and refused call counts, per-tool call and error counts, and the time since the last call. Returns zero counts with a note when the audit log is missing or disabled.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {}
            }),
        },
        McpToolInfo {
            name: "synth_load_tools".into(),
            description: "Load a specialised tool group on demand. `core` is the design workflow (validate, ERC, DRC, export, render, layout, route, registry); `sourcing` adds cost, supply-chain and web/vector registry search; `advanced` adds simulation, thermal/SI, multiboard, multi-agent synthesis and cloud. Returns the group's tool schemas; list tools again after loading.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "group": { "type": "string", "enum": ["core", "sourcing", "advanced"], "description": "Tool group to load" }
                },
                "required": ["group"]
            }),
        },
    ]
}

/// Tool groups, smallest workflow first.
pub const TOOL_GROUPS: [&str; 3] = ["core", "sourcing", "advanced"];

/// Which group a tool belongs to. Core is the default workflow; sourcing and
/// advanced tools are loaded on demand.
#[must_use]
pub fn tool_group(name: &str) -> &'static str {
    match name {
        "synth_cost_report"
        | "synth_cost_budget_plan"
        | "synth_live_supply_chain"
        | "synth_search_registry_vector"
        | "synth_search_registry_web"
        | "synth_get_part_web"
        | "synth_find_alternatives_web"
        | "synth_part_pinout_web" => "sourcing",
        "synth_simulate"
        | "synth_evaluate_thermal_si"
        | "synth_export_multiboard"
        | "synth_multi_agent_synthesize"
        | "synth_cloud_mcp_endpoint" => "advanced",
        _ => "core",
    }
}

/// The tools in `group`, or an error naming the valid groups.
///
/// # Errors
///
/// `group` is not one of [`TOOL_GROUPS`].
pub fn tools_in_group(group: &str) -> Result<Vec<McpToolInfo>, String> {
    if !TOOL_GROUPS.contains(&group) {
        return Err(format!(
            "unknown tool group '{group}'; use one of: {}",
            TOOL_GROUPS.join(", ")
        ));
    }
    Ok(list_tools()
        .into_iter()
        .filter(|tool| tool_group(&tool.name) == group)
        .collect())
}

fn execute_load_tools(args: &Value) -> Result<Value, String> {
    let group = args["group"]
        .as_str()
        .ok_or_else(|| "missing required 'group'".to_string())?;
    let tools = tools_in_group(group)?;
    Ok(serde_json::json!({
        "group": group,
        "tools": tools,
        "count": tools.len(),
        "note": "Tools are now available; call tools/list again to refresh the catalogue.",
    }))
}

/// Execute a named tool with arguments.
pub fn call_tool(
    name: &str,
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let started = std::time::Instant::now();
    let result = dispatch_tool(name, args, default_registry);
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let (success, metadata) = match &result {
        Ok(_) => (
            true,
            serde_json::json!({ "status": "ok", "arg_keys": arg_keys(args) }),
        ),
        Err(error) => {
            let refused = error.contains("\"status\":\"refused\"")
                || error.starts_with('{') && error.contains("refused");
            (
                false,
                serde_json::json!({
                    "status": if refused { "refused" } else { "error" },
                    "error_kind": classify_error(error),
                    "message": audit_message(error),
                    "arg_keys": arg_keys(args),
                }),
            )
        }
    };
    if let Err(error) =
        crate::audit::AuditLogger::log_event("mcp", name, duration_ms, success, None, metadata)
    {
        eprintln!("audit log write failed: {error}");
    }
    result
}

fn audit_message(message: &str) -> String {
    message.chars().take(500).collect()
}

fn arg_keys(args: &Value) -> Vec<String> {
    args.as_object()
        .map_or_else(Vec::new, |object| object.keys().cloned().collect())
}

/// Stable error taxonomy an agent can branch on.
fn classify_error(message: &str) -> &'static str {
    let lower = message.to_ascii_lowercase();
    if lower.contains("parse") || lower.contains("expected") || lower.contains("unexpected token") {
        "parse_error"
    } else if lower.contains("unknown part")
        || lower.contains("not found in registry")
        || lower.contains("unknown tool")
    {
        "unknown_part"
    } else if lower.contains("engine")
        || lower.contains("router")
        || lower.contains("unavailable")
        || lower.contains("kicad-cli")
    {
        "missing_engine"
    } else if lower.contains("missing")
        || lower.contains("invalid")
        || lower.contains("must be")
        || lower.contains("required")
    {
        "invalid_argument"
    } else {
        "io_error"
    }
}

fn dispatch_tool(
    name: &str,
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    if matches!(name, "synth_route" | "synth_export") {
        validate_krt_options(args)?;
    }
    match name {
        "synth_language_reference" => Ok(execute_language_reference(args)),
        "synth_search_registry" => execute_search_registry(args, default_registry),
        "synth_search_platform_capabilities" => {
            execute_search_platform_capabilities(args, default_registry)
        }
        "synth_validate" => execute_validate(args, default_registry),
        "synth_search_modules" => execute_search_modules(args, default_registry),
        "synth_get_module" => execute_get_module(args, default_registry),
        "synth_instantiate_module" => execute_instantiate_module(args, default_registry),
        "synth_recent_calls" => crate::call_log::execute_recent_calls(args),
        "synth_server_stats" => crate::call_log::execute_server_stats(args),
        "synth_load_tools" => execute_load_tools(args),
        "synth_erc_report" => execute_erc_report(args, default_registry),
        "synth_query_knowledge" => execute_query_knowledge(args, default_registry),
        "synth_drc_report" => execute_drc_report(args, default_registry),
        "synth_fix" => execute_fix(args, default_registry),
        "synth_apply_patch" => execute_apply_patch(args, default_registry),
        "synth_route" => execute_route(args, default_registry),
        "synth_router_capabilities" => execute_router_capabilities(args),
        "synth_routers_setup" => execute_routers_setup(args),
        "synth_preview_schematic" => execute_preview_schematic(args, default_registry),
        "synth_mutate_layout" => execute_mutate_layout(args, default_registry),
        "synth_render_schematic" => execute_render_schematic(args, default_registry),
        "synth_schematic_baseline" => execute_schematic_baseline(args, default_registry),
        "synth_review_schematic" => execute_review_schematic(args, default_registry),
        "synth_export" => execute_export(args, default_registry),
        "synth_compact_layout" => execute_compact_layout(args, default_registry),
        "synth_predict_patch_consequence" => {
            execute_predict_patch_consequence(args, default_registry)
        }
        "synth_live_supply_chain" => execute_live_supply_chain(args, default_registry),
        "synth_cost_report" => execute_cost_report(args),
        "synth_cost_budget_plan" => execute_cost_budget_plan(args),
        "synth_place_with_hints" => execute_place_with_hints(args, default_registry),
        "synth_describe_placement" => execute_describe_placement(args, default_registry),
        "synth_resolve_footprints" => execute_resolve_footprints(args, default_registry),
        "synth_read_layout_overrides" => execute_read_layout_overrides(args),
        "synth_write_layout_override" => execute_write_layout_override(args),
        "synth_set_board_shape" => execute_set_board_shape(args),
        "synth_build_board" => execute_build_board(args, default_registry),
        "synth_build" => execute_build(args, default_registry),
        "synth_synthesize" => execute_synthesize(args, default_registry),
        "synth_render_board" => execute_render_board(args),
        "synth_route_with_constraints" => execute_route_with_constraints(args, default_registry),
        "synth_search_registry_vector" => execute_search_registry_vector(args, default_registry),
        "synth_evaluate_thermal_si" => execute_evaluate_thermal_si(args),
        "synth_cloud_mcp_endpoint" => execute_cloud_mcp_endpoint(args),
        "synth_import_part" => execute_import_part(args, default_registry),
        "synth_import_project" => execute_import_project(args, default_registry),
        "synth_author_part" => execute_author_part(args, default_registry),
        "synth_search_registry_web" => execute_search_registry_web(args, default_registry),
        "synth_get_part_web" => execute_get_part_web(args),
        "synth_find_alternatives_web" => execute_find_alternatives_web(args),
        "synth_part_pinout_web" => execute_part_pinout_web(args),
        "synth_export_multiboard" => execute_export_multiboard(args, default_registry),
        "synth_simulate" => execute_simulate(args, default_registry),
        "synth_multi_agent_synthesize" => Ok(serde_json::json!({
            "status": "dev_stub",
            "message": format!("Tool '{name}' is under active local development.")
        })),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

/// Refuse malformed KiCadRoutingTools options before a handler can silently
/// substitute defaults or hand invalid values to the external process.
fn validate_krt_options(args: &Value) -> Result<(), String> {
    let present = |field: &str| !args[field].is_null();
    if present("krt_grid_step_mm") {
        let valid = args["krt_grid_step_mm"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && (0.025..=1.0).contains(&value));
        if !valid {
            return Err(refusal(
                Some("krt_grid_step_mm"),
                "krt_grid_step_mm must be a number in 0.025..=1.0",
            ));
        }
    }
    if present("krt_same_net_pad_clearance_mm") {
        let valid = args["krt_same_net_pad_clearance_mm"]
            .as_f64()
            .is_some_and(|value| value.is_finite() && value >= 0.0);
        if !valid {
            return Err(refusal(
                Some("krt_same_net_pad_clearance_mm"),
                "krt_same_net_pad_clearance_mm must be a finite non-negative number",
            ));
        }
    }
    for (field, allowed) in [
        ("krt_escalation", &["off", "board", "fab"][..]),
        ("krt_fab_tier", &["auto", "standard", "advanced"][..]),
        (
            "krt_ordering",
            &["mps", "inside_out", "original", "bus"][..],
        ),
    ] {
        if present(field)
            && !args[field]
                .as_str()
                .is_some_and(|value| allowed.contains(&value))
        {
            return Err(refusal(
                Some(field),
                format!("{field} must be one of {}", allowed.join(", ")),
            ));
        }
    }
    for field in ["krt_nets", "krt_rip_existing_nets"] {
        if present(field) {
            let patterns = args[field].as_array().ok_or_else(|| {
                refusal(
                    Some(field),
                    format!("{field} must be a non-empty string array"),
                )
            })?;
            if patterns.is_empty()
                || patterns
                    .iter()
                    .any(|pattern| pattern.as_str().is_none_or(|value| value.trim().is_empty()))
            {
                return Err(refusal(
                    Some(field),
                    format!("{field} must be a non-empty string array"),
                ));
            }
        }
    }
    if present("krt_strict_sizes") && args["krt_strict_sizes"].as_bool().is_none() {
        return Err(refusal(
            Some("krt_strict_sizes"),
            "krt_strict_sizes must be a boolean",
        ));
    }
    for field in ["krt_fast", "allow_via_in_pad"] {
        if present(field) && args[field].as_bool().is_none() {
            return Err(refusal(Some(field), format!("{field} must be a boolean")));
        }
    }
    if present("krt_checkpoint_batch_size")
        && !args["krt_checkpoint_batch_size"]
            .as_u64()
            .is_some_and(|value| value > 0 && usize::try_from(value).is_ok())
    {
        return Err(refusal(
            Some("krt_checkpoint_batch_size"),
            "krt_checkpoint_batch_size must be a positive integer",
        ));
    }
    if present("krt_via_cost")
        && !args["krt_via_cost"]
            .as_u64()
            .is_some_and(|value| u32::try_from(value).is_ok())
    {
        return Err(refusal(
            Some("krt_via_cost"),
            "krt_via_cost must be an integer in 0..=4294967295",
        ));
    }
    Ok(())
}

fn execute_cost_report(args: &Value) -> Result<Value, String> {
    let input = args
        .get("input")
        .ok_or_else(|| "missing required input: synth.cost-input.v1".to_string())?;
    let parsed: synth_cost::CostInput = serde_json::from_value(input.clone())
        .map_err(|error| format!("invalid synth.cost-input.v1: {error}"))?;
    let report = synth_cost::calculate(&parsed).map_err(|error| error.to_string())?;
    let unresolved: Vec<Value> = report
        .lines
        .iter()
        .filter(|line| line.status == synth_cost::CostLineStatus::Unknown || line.uncertain)
        .map(|line| {
            serde_json::json!({
                "category": line.category,
                "item": line.item,
                "reason": line.reason,
                "expires_at": line.expires_at,
            })
        })
        .collect();
    let mut value = serde_json::to_value(report).map_err(|error| error.to_string())?;
    value["review_status"] = if unresolved.is_empty() {
        serde_json::json!("complete")
    } else {
        serde_json::json!("unresolved")
    };
    value["unresolved"] = Value::Array(unresolved);
    Ok(value)
}

fn execute_cost_budget_plan(args: &Value) -> Result<Value, String> {
    let inputs = args
        .get("inputs")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "missing required inputs array: synth.cost-input.v1 candidates".to_string()
        })?;
    if inputs.is_empty() || inputs.len() > 32 {
        return Err("inputs must contain between 1 and 32 candidates".into());
    }

    let mut candidates = inputs
        .iter()
        .enumerate()
        .map(|(index, input)| {
            let parsed: Result<synth_cost::CostInput, _> = serde_json::from_value(input.clone());
            match parsed {
                Ok(parsed) => match synth_cost::calculate(&parsed) {
                    Ok(report) => {
                        let unresolved = report
                            .lines
                            .iter()
                            .filter(|line| {
                                line.status == synth_cost::CostLineStatus::Unknown || line.uncertain
                            })
                            .count();
                        let rank = match report.budget_outcome {
                            synth_cost::BudgetOutcome::WithinBudget => 0,
                            synth_cost::BudgetOutcome::OverBudget => 1,
                            synth_cost::BudgetOutcome::NoBudget => 2,
                            synth_cost::BudgetOutcome::Indeterminate => 3,
                        };
                        serde_json::json!({
                            "candidate_index": index,
                            "snapshot_id": report.snapshot_id,
                            "budget_outcome": report.budget_outcome,
                            "complete_total": report.complete_total,
                            "known_subtotal": report.known_subtotal,
                            "review_status": if unresolved == 0 { "complete" } else { "unresolved" },
                            "unresolved_count": unresolved,
                            "_rank": rank
                        })
                    }
                    Err(error) => serde_json::json!({
                        "candidate_index": index,
                        "review_status": "rejected",
                        "error": error.to_string(),
                        "_rank": 4
                    }),
                },
                Err(error) => serde_json::json!({
                    "candidate_index": index,
                    "review_status": "rejected",
                    "error": format!("invalid synth.cost-input.v1: {error}"),
                    "_rank": 4
                }),
            }
        })
        .collect::<Vec<_>>();

    candidates.sort_by(|left, right| {
        left["_rank"]
            .as_u64()
            .cmp(&right["_rank"].as_u64())
            .then_with(|| compare_complete_totals(left, right))
            .then_with(|| {
                left["candidate_index"]
                    .as_u64()
                    .cmp(&right["candidate_index"].as_u64())
            })
    });
    for candidate in &mut candidates {
        if let Some(map) = candidate.as_object_mut() {
            map.remove("_rank");
        }
    }
    // Selection is an eligibility query, not an assumption about sort order:
    // a plan may contain only rejected, over-budget, or indeterminate inputs.
    let selected_candidate_index = candidates.iter().find_map(|candidate| {
        (candidate["review_status"] == "complete" && candidate["budget_outcome"] == "within_budget")
            .then(|| candidate["candidate_index"].as_u64())
            .flatten()
    });
    Ok(serde_json::json!({
        "schema_version": "synth.cost-budget-plan.v1",
        "candidates": candidates,
        "selected_candidate_index": selected_candidate_index
    }))
}

/// Compare totals only when both values are typed Money in the same currency.
/// A raw `micros` comparison across currencies would produce a false ranking.
fn compare_complete_totals(left: &Value, right: &Value) -> Ordering {
    let left_money = left
        .get("complete_total")
        .cloned()
        .and_then(|value| serde_json::from_value::<synth_cost::Money>(value).ok());
    let right_money = right
        .get("complete_total")
        .cloned()
        .and_then(|value| serde_json::from_value::<synth_cost::Money>(value).ok());

    match (left_money, right_money) {
        (Some(left), Some(right)) if left.currency == right.currency => {
            left.micros.cmp(&right.micros)
        }
        _ => Ordering::Equal,
    }
}

/// Attempt to find workspace root containing `registry/parts`.
fn find_workspace_root() -> Option<PathBuf> {
    if let Ok(exe_path) = std::env::current_exe() {
        let mut curr = exe_path.parent();
        while let Some(dir) = curr {
            if dir.join("registry").join("parts").is_dir() {
                return Some(dir.to_path_buf());
            }
            curr = dir.parent();
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let mut curr = Some(cwd.as_path());
        while let Some(dir) = curr {
            if dir.join("registry").join("parts").is_dir() {
                return Some(dir.to_path_buf());
            }
            curr = dir.parent();
        }
    }

    None
}

/// Resolve the registry path from args, default_registry, or workspace_root.
/// Mirrors the CLI's `resolve_tier1` order minus the embedded seed (the
/// caller falls back to it when the returned directory does not exist):
/// `registry_path` arg, `SYNTH_REGISTRY`, server `--registry`, an explicit
/// `workspace_root`, a checkout found from the executable or cwd, then the
/// installed XDG seed. The returned path may not exist — distinguishing
/// "explicitly given" from "guessed" is `load_registry_tiered`'s job.
fn resolve_registry(args: &Value, default_registry: Option<&Path>) -> PathBuf {
    if let Some(p) = args["registry_path"].as_str() {
        return PathBuf::from(p);
    }

    if let Ok(env) = std::env::var("SYNTH_REGISTRY")
        && !env.is_empty()
    {
        return PathBuf::from(env);
    }

    if let Some(p) = default_registry {
        return p.to_path_buf();
    }

    if let Some(ws_root) = args["workspace_root"].as_str() {
        let candidate = PathBuf::from(ws_root).join("registry").join("parts");
        if candidate.is_dir() {
            return candidate;
        }
    }

    if let Some(ws_root) = find_workspace_root() {
        let candidate = ws_root.join("registry").join("parts");
        if candidate.is_dir() {
            return candidate;
        }
    }

    if let Some(shipped) = synth_registry::shipped_registry_dir()
        && shipped.join("parts").is_dir()
    {
        return shipped.join("parts");
    }

    PathBuf::from("registry").join("parts")
}

/// Whether the tier-1 path was given explicitly (tool argument, server
/// flag or `SYNTH_REGISTRY`) rather than guessed. An explicit path that
/// does not exist is a hard error — a typo must fail loudly instead of
/// silently searching the embedded seed — while a guessed path that
/// misses falls back to the seed the binary ships.
fn registry_path_is_explicit(args: &Value, default_registry: Option<&Path>) -> bool {
    args["registry_path"].as_str().is_some()
        || default_registry.is_some()
        || std::env::var("SYNTH_REGISTRY").is_ok_and(|v| !v.is_empty())
}

/// A flat directory of bare `*.synth.toml` files (no subdirectories) is
/// a Tier-2 user registry being passed where Tier-1 was expected —
/// agent harnesses do this habitually. The CLI treats that shape as an
/// overlay over the embedded seed so ordinary shipped parts stay
/// visible; mirror it here. (Same heuristic as `synth-cli`.)
fn is_flat_user_registry(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut has_toml = false;
    let mut has_subdirectory = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            has_subdirectory = true;
        } else if path.extension().is_some_and(|ext| ext == "toml") {
            has_toml = true;
        }
    }
    has_toml && !has_subdirectory
}

/// Resolve the Tier-2 (per-user) registry directory from args or
/// environment, without requiring one to be configured. Read-side
/// counterpart of `resolve_user_registry` (which errors when absent,
/// since the write tools need somewhere to write).
fn resolve_user_registry_opt(args: &Value) -> Option<PathBuf> {
    if let Some(p) = args["user_registry"].as_str() {
        return Some(PathBuf::from(p));
    }
    synth_registry::user_registry_dir()
}

/// Load the merged Tier-1 + Tier-2 registry, the same way `synth-cli`
/// does (`load_registry` in `main.rs`). Every tool that resolves parts
/// must go through this, not bare `load_dir` on Tier-1 alone — otherwise
/// a part just written by `synth_import_part` / `synth_author_part`
/// (Tier-2) is invisible to the very next `synth_validate` call, breaking
/// the unknown-part design loop (§18.8.4). Falls back to Tier-1-only when
/// no Tier-2 dir is configured or it doesn't exist yet.
///
/// When no Tier-1 directory can be found (the MCP server launched from
/// outside a synth checkout — the normal agent-harness case, where the
/// executable and cwd have no `registry/parts` ancestor) the embedded
/// seed registry is used instead of erroring, with the Tier-2 overlay
/// on top. Before this fallback every registry search failed outright
/// in that configuration. An *explicitly given* registry path still
/// errors when missing.
fn load_registry_tiered(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<synth_registry::Registry, synth_registry::LoadError> {
    synth_layout::kicad_footprint_loader::clear_cache();
    let tier1 = resolve_registry(args, default_registry);
    let tier2 = resolve_user_registry_opt(args);
    let explicit = registry_path_is_explicit(args, default_registry);
    load_registry_from(&tier1, explicit, tier2.as_deref())
}

/// Load the merged registry from already-resolved paths: on-disk
/// Tier-1 (or a flat Tier-2 handed over as Tier-1) when present, an
/// explicit-but-missing Tier-1 as an error, otherwise the embedded
/// seed with the Tier-2 overlay. Split from `load_registry_tiered` so
/// the fallback decision is unit-testable without depending on where
/// the test binary happens to sit.
fn load_registry_from(
    tier1: &Path,
    explicit: bool,
    tier2: Option<&Path>,
) -> Result<synth_registry::Registry, synth_registry::LoadError> {
    if let Some(user) = tier2 {
        synth_layout::kicad_footprint_loader::register_user_footprint_dir(user.join("footprints"));
    }
    let overlay = |base: synth_registry::Registry| match tier2 {
        Some(user) if user.exists() => {
            synth_registry::load_user_overlay(base, user, false).map(|res| res.registry)
        }
        _ => Ok(base),
    };

    if tier1.is_dir() {
        if is_flat_user_registry(tier1) {
            // A Tier-2 directory handed over as Tier-1: overlay it (and
            // the configured Tier-2, when different) on the seed.
            let seeded = overlay(
                synth_registry::load_user_overlay(
                    synth_registry::embedded_registry().clone(),
                    tier1,
                    false,
                )?
                .registry,
            )?;
            return Ok(seeded);
        }
        return match tier2 {
            Some(user) if user.exists() => {
                synth_registry::load_tiered(tier1, user, false).map(|r| r.registry)
            }
            _ => synth_registry::load_dir(tier1),
        };
    }

    if explicit {
        // Honoured verbatim: surface the read-directory error.
        return synth_registry::load_dir(tier1);
    }

    overlay(synth_registry::embedded_registry().clone())
}

/// Serialize one registry part for search results. `include_pins`
/// trades size for completeness: a 200-pin FPGA's pin list dwarfs the
/// rest of a search page, so callers picking candidates can drop it
/// and re-search with the id to get pins.
fn part_summary_json(part: &synth_registry::Part, include_pins: bool) -> serde_json::Value {
    let mut value = serde_json::json!({
        "id": part.id.as_str(),
        "kind": part.kind,
        "description": part.description,
        "mpn": part.mpn,
        "lcsc_pn": part.lcsc_pn,
        "kicad_symbol": part.kicad_symbol,
        "kicad_footprint": part.kicad_footprint,
        "pin_count": part.pins.len(),
        "required_decoupling": part.required_decoupling
    });
    if include_pins {
        let pins: Vec<serde_json::Value> = part
            .pins
            .iter()
            .map(|p| {
                serde_json::json!({
                    "name": p.name,
                    "number": p.number.0,
                    "electrical_type": format!("{:?}", p.electrical_type),
                    "required": p.required
                })
            })
            .collect();
        value["pins"] = serde_json::json!(pins);
    }
    value
}

/// Filter an already-loaded registry by keyword/kind. Matching and
/// ranking live in `synth_registry::search_parts` (tokenized,
/// LCSC-number aware, deterministic) so the CLI's `part search` and
/// this tool agree.
fn filter_registry_matches(
    registry: &synth_registry::Registry,
    query: &str,
    kind_filter: &str,
    include_pins: bool,
) -> Vec<serde_json::Value> {
    synth_registry::search_parts(registry, query, kind_filter)
        .into_iter()
        .map(|part| part_summary_json(part, include_pins))
        .collect()
}

/// Clamp an agent-supplied `limit` to 1..=100, defaulting when absent
/// or not a number.
fn search_limit(args: &Value, default: usize) -> usize {
    args["limit"].as_u64().map_or(default, |n| {
        usize::try_from(n).unwrap_or(default).clamp(1, 100)
    })
}

/// Static SynthSpec grammar reference + worked examples, for
/// `synth_language_reference`. No filesystem/registry access, so it
/// needs no `default_registry` and can't fail.
// The body is a single static JSON grammar + example document; splitting
// it would scatter the documentation without simplifying anything.
#[allow(clippy::too_many_lines)]
fn execute_language_reference(_args: &Value) -> Value {
    serde_json::json!({
        "language": "SynthSpec (.synth)",
        "note": "This is the .synth design-input language grammar. It is distinct from the diagnostic JSON wire format documented in docs/protocol-v1.0.md (that covers synth_validate's output shape, not this input syntax).",
        "grammar": {
            "top_level": "[import \"relative/path.synth\"]*  board \"<name>\" { <statement>* }",
            "comments": "// line comment to end of line. No block comments.",
            "statements": [
                {
                    "form": "import \"<relative/path.synth>\"",
                    "where": "zero or more, before the `board { ... }` block",
                    "description": "Inlines another .synth file's statements at this point. Path must be relative with no `..` segments, resolved from the importing file's directory. Import cycles are rejected."
                },
                {
                    "form": "layers <integer>",
                    "description": "Copper layer count (commonly 2 or 4). At most one per board.",
                    "example": "layers 4"
                },
                {
                    "form": "outline <width><unit> x <height><unit>",
                    "description": "Fixes the board rectangle: the exported Edge.Cuts is exactly this size, with its bottom-left corner at board coordinate (0, 0). At most one per board; omit it and the exporter fits the edge round the placed parts. Placement-sidecar x/y are millimetres from that origin. A mounting hole may sit on the edge (its drill must stay inside), and a part that does not fit is a placement diagnostic, not a larger board. Shaped forms of the same statement: `outline circle <diameter>` (a disc), `outline rounded_rect <w> x <h> radius <r>`, and `outline polygon (<x>, <y>) (<x>, <y>) ...` for any closed shape (vertices in path order, normalised to the bounding-box origin). Placement containment and DRC judge parts against the shape, not its bounding box. synth_set_board_shape declares or replaces any of these forms without hand-editing source.",
                    "example": "outline 60mm x 30mm"
                },
                {
                    "form": "manufacturer \"<name>\"",
                    "description": "Selects whose manufacturing limits the board is held to. At most one per board. The name is looked up among the manufacturers the source defines, then among the built-in profiles. A named manufacturer always wins over a `limits` block (W-SYNTH-PROCESS-002 names each limit that is looser). With no manufacturer and no `limits`, `jlc-standard` is the default.",
                    "example": "manufacturer \"jlcpcb\""
                },
                {
                    "form": "manufacturer \"<name>\" { <limit> <length> ... }",
                    "description": "Defines a manufacturer by its limits; it selects nothing, a plain `manufacturer \"<name>\"` does. Limits: min_trace_width, min_clearance, min_via_diameter, min_drill, min_annular_ring, min_pth_annular_ring, min_hole_clearance, min_edge_clearance; each optional, one left out is the default profile's. Usually kept in a file of its own that designs `import`. Two definitions of one name are E-SYNTH-BOARD-016; a built-in profile's name is E-SYNTH-PROCESS-007.",
                    "example": "manufacturer \"MyFab\" { min_via_diameter 0.4mm min_drill 0.2mm min_annular_ring 0.1mm }"
                },
                {
                    "form": "limits { <limit> <length> ... }",
                    "description": "The manufacturing limits the board states for itself, used where it names no manufacturer: they replace the default profile's figures, stricter or looser, in the exported KiCad rules, the router and every check. Same limit names as a manufacturer definition. At most one per board. `synth import kicad` writes one from the project's design rules. Distinct from `minimum`, which only ever raises a limit.",
                    "example": "limits { min_via_diameter 0.4mm min_annular_ring 0.1mm }"
                },
                {
                    "form": "area \"<name>\" { polygon (<x>, <y>) (<x>, <y>) ... [layers \"<layer>\", ...] [limits { <limit> <length> ... }] }",
                    "description": "A named part of the board with limits of its own, such as the ground under a fine-pitch ball grid. `polygon` is the outline, three vertices or more in board millimetres (the frame of the part placements and of a keepout's `at`). `layers` are the copper layers it covers; left out, all of them. Inside the area each limit it states replaces the board's, looser or stricter: min_trace_width, min_clearance, min_via_diameter, min_drill, min_annular_ring. Copper with any part in the area takes them; where two areas overlap the later one holds. Exported as a KiCad rule area of the same name that forbids nothing, with scope-specific `.kicad_dru` rules: clearance tests either item against the area, track width tests A, and via drill/diameter/annular limits test A only when `A.Type == 'Via'`. Area drill and annular limits therefore apply only to vias, not plated through-hole pads. `synth import kicad` imports only conditions with these matching scopes; `enclosedByArea` and legacy `insideArea` conditions remain unmapped. Each area has its own name (E-SYNTH-BOARD-018); share limits by repeating them. On a board that names a manufacturer, an area limit looser than the manufacturer's is E-SYNTH-AREA-002; with the board's own `limits` or the default profile it is allowed.",
                    "example": "area \"underFPGA\" { polygon (10mm, 10mm) (20mm, 10mm) (20mm, 20mm) (10mm, 20mm) limits { min_clearance 0.1mm min_drill 0.2mm min_via_diameter 0.4mm } }"
                },
                {
                    "form": "requires <process>",
                    "description": "Declares a fabrication process the board cannot be built without. `via_in_pad` is the only one today: the process must fill and cap a via drilled inside an SMD pad, which at fine pitch is the only escape the geometry leaves. A requirement is not a permission — it is matched against the `manufacturer` profile's capability, and a tier that does not offer the process is an error rather than a silent downgrade. Layer count does not select an optional process: choose `jlc-filled-via`, `jlc-advanced`, or `jlc-hdi` explicitly when filled/capped via-in-pad is required. `jlcpcb` alone does not imply it. `pcbway` and `oshpark` do not offer it. Repeat the statement for several processes; declaring one twice is one requirement.",
                    "example": "requires via_in_pad"
                },
                {
                    "form": "revision \"<tag>\"",
                    "description": "Board revision tag (e.g. \"A\", \"1.2\") carried into the schematic title block's Revision field. At most one per board; optional.",
                    "example": "revision \"A\""
                },
                {
                    "form": "waive \"<code>\" \"<target>\" \"<reason>\"",
                    "description": "Records that the design accepts one warning-class diagnostic on one target, with the reason. `synth validate` still reports the finding, marked `waived`; it never converts a blocking error into a pass, and W-SYNTH-PART-UNVERIFIED (an unreviewed part) stays unwaivable. A waiver that matches nothing is reported as stale. The target is a component refdes, a net or group name, or the board name for a board-level finding.",
                    "example": "waive \"W-SYNTH-BOARD-004\" \"gateway\" \"the 180 x 120 mm rectangle is the enclosure\""
                },
                {
                    "form": "override \"<code>\" \"<parts>\" \"<reason>\"",
                    "description": "Records that the owner of the board accepts one blocking finding of the board check between the parts named, with the reason. It is the heavier sibling of `waive`: one statement accepts one finding, never a whole check, and the board then passes with that many overrides, never as a plain pass. Only findings that are a judgement about how parts sit can be overridden: courtyards_overlap, pth_inside_courtyard and npth_inside_courtyard. A short, an open connection or a clearance cannot. <parts> is the parts the finding is between, by refdes, separated by spaces. One more kind: on a board that names no manufacturer, copper of the board under a limit of its own `limits` block may be accepted down to a size, written with the limit and the size in place of the parts: `override \"drill_out_of_range\" \"min_drill 0.2mm\" \"<reason>\"` (also via_diameter with min_via_diameter, annular_width with min_annular_ring for vias or min_pth_annular_ring for PTH pads, track_width with min_trace_width). Smaller copper still blocks, and a named manufacturer's limit is never overridden. A person who owns the board writes an override; a tool or an agent may propose one and must not add it.",
                    "example": "override \"courtyards_overlap\" \"J1 H102\" \"the mounting hole sits in the socket's cut-out\""
                },
                {
                    "form": "component <REFDES>: <kind> \"<part_id>\" [value \"<display>\"]",
                    "description": "Declares a component. <REFDES> is a unique designator (U1, C3, R12, ...). <kind> is a coarse category — see component_kinds_seen_in_registry below. <part_id> is a registry part id; call synth_search_registry to find valid (kind, part_id) pairs and the part's real pin names before writing `connect` lines. `value \"...\"` is an optional display value (e.g. \"10k\") for the schematic Value field and BOM.",
                    "example": "component R1: resistor \"r_generic_0603\" value \"10k\""
                },
                {
                    "form": "component <REFDES>: <kind> \"<part_id>\" { voltage_clearance_approval \"<datasheet-based reason>\" }",
                    "description": "Explicitly approves omitting voltage-clearance checks between distinct-net pads on this component only. This is a human sign-off that the selected component's datasheet supports the working voltage and creepage for its exposed pad spacing; Synth does not infer that rating. The reason must be non-empty. Without this attribute, same-footprint pad pairs remain checked. Approval never exempts pads on another component, tracks, holes, or the board edge.",
                    "example": "component K1: relay \"relay_12v\" { voltage_clearance_approval \"datasheet specifies 3 kV isolation and 8 mm creepage between coil and contact pins\" }"
                },
                {
                    "form": "component <REFDES>: <kind> \"<part_id>\" { escape { [method <channel|underpad|connector_dogbone>] [layers \"<layer>\", …] [off] } }",
                    "description": "How this package's pins leave it. A dense grid array — three pad rows and three columns, at or below 1.3 mm pitch — is escaped before routing whether or not it says so, because a fine-pitch array left to a general router comes back with a stub on every lane. This block overrides that: `method` picks the engine (`underpad` drops a via inside each pad, the only method a fully populated array leaves open; `channel` routes out between the pads, `connector_dogbone` gives each pad of a two-row fine-pitch connector a stub into the channel between the rows and a one-pair laser microvia on a staggered grid there, landing on the layer next to the pads (In1.Cu under F.Cu, the last inner layer over B.Cu), so `layers` must list that layer), `layers` limits which copper the escape may use, and `off` leaves the package to the general router. `off` wins over a method on the same package. The escape via is sized from the declared manufacturer's floor, not from this block.",
                    "example": "component U1: fpga \"ice40hx4k_bg121\" { escape { method underpad layers \"In1.Cu\", \"In2.Cu\" } }"
                },
                {
                    "form": "component <REFDES>: <kind> \"<part_id>\" { placement_hint { region: <region> edge: <edge> near: <REFDES> side: <side> priority: <hard|soft> } }",
                    "description": "Same as the plain component form, plus a placement_hint block. All attrs inside placement_hint are optional and independent; include only the ones you need.",
                    "example": "component U1: mcu \"stm32h743\" { placement_hint { region: top_left priority: hard } }"
                },
                {
                    "form": "connect <REFDES>.<pin> -> <REFDES>.<pin> [as \"<NET_NAME>\"] [class \"<netclass>\"]",
                    "description": "Wires two component pins onto the same net. Pin names come from the part's registry entry. Repeat `connect` lines that share an endpoint to fan a net out to more than two pins. `as \"<NET_NAME>\"` joins a named net instead of an auto-named one. `class \"<netclass>\"` joins the declared netclass; without it the net is auto-classified.",
                    "example": "connect U1.vout -> C3.p1"
                },
                {
                    "form": "diff_pair <NET_P> <NET_N> { impedance <value><unit> }",
                    "description": "Marks two already-connected nets as a differential pair for routing, with a target characteristic impedance.",
                    "example": "diff_pair USB_DP USB_DN { impedance 90ohm }"
                },
                {
                    "form": "keepout <name> { radius <value><unit> [anchor \"<REFDES>\"] [at <x><unit> <y><unit>] [layers \"<layer>\", …] [allow \"<NET>\", …] }",
                    "description": "Declares a circular routing rule area. Centre it on a component with `anchor \"REFDES\"` or on an explicit `at x y` board coordinate; without either, the keepout name must match a component's refdes or kind or it cannot be exported (E-SYNTH-KEEPOUT-003). `layers` limits the copper. `allow` makes it a corridor: the listed nets' tracks and vias may pass, every other net is excluded by the exported `.kicad_dru` rules.",
                    "example": "keepout antenna { radius 15mm anchor \"U3\" layers \"F.Cu\", \"B.Cu\" }"
                },
                {
                    "form": "ground_domain <net> { [join <REFDES>] [crossing <net> stitch <join | REFDES>]* }",
                    "description": "Declares a ground domain of a split ground: the domain is its ground net, `join` names the one net tie or 0 ohm link that bridges it to another ground, and each `crossing` names a signal that runs to another domain and how its return current crosses, over the join or through a stitching capacitor between the two grounds. Copper is unchanged. Validation reports a declaration that does not hold together, or two or more domains not joined into one ground, as E-SYNTH-POWER-016, and a signal between parts on two domains with no declared crossing as E-SYNTH-POWER-017.",
                    "example": "ground_domain AGND { join R_GND crossing ADC_SCLK stitch C20 }"
                },
                {
                    "form": "pour \"<net>\" { around <REFDES>, ... [layers \"<copper layer>\", ...] [margin <length>] }",
                    "description": "A copper fill on one net, for a high-current path the router would otherwise neck down (a FET source to its current-sense shunt). The fill covers the bounding box of the named parts' pads on that net, grown by `margin` (default 0.4 mm), on each listed layer (default F.Cu). It is poured after routing, solidly connected to every pad of the net inside it, at a priority above the ground pours. Board level only. Validation reports an unknown net, a part that is missing or has no pin on the net, or a layer the board lacks as E-SYNTH-POUR-001.",
                    "example": "pour \"SHUNT_V\" { around Q_VL, R_SH_V layers \"F.Cu\" margin 0.4mm }"
                },
                {
                    "form": "stackup { copper <thickness><unit> | insulator <thickness><unit> er <number> [material \"<name>\"] ... }",
                    "description": "Declares the board's physical layers from the top of the board to the bottom: copper and insulator entries that alternate, starting and ending with copper. The number of copper entries must equal `layers`, and `layers` must be an even count from 2 through 32 (E-SYNTH-STACKUP-001). Thicknesses are lengths (mm or mil); `er` is the insulator's dielectric constant, a plain number. The exporter writes it to the .kicad_pcb stackup section and sets the board thickness to the stack total. Synth has no fabricator presets and no default stack: omit the block and the board exports the exporter's default thickness with no stackup section.",
                    "example": "stackup { copper 0.035mm insulator 1.5mm er 4.4 material \"FR4\" copper 0.035mm }"
                },
                {
                    "form": "group \"<title>\" [color \"#rrggbb\"] [title \"<display>\"] [region <region>] { <statement>* }",
                    "description": "Declares a sub-circuit region. THE most important statement for schematic readability: a group becomes a titled, coloured, dashed box on the sheet, its members are placed together inside it, and nets that stay inside it are drawn as wires while nets crossing out of it become labels. Components keep board-unique refdes and may be connected across groups. Prefer 3-6 groups naming the functional blocks (power input, MCU, sensor, ...). `color` overrides the deterministic palette hue; `title` sets a display title different from the identifier; `region` steers which page quadrant it packs toward.",
                    "example": "group \"3V3 LDO\" color \"#c2410c\" { component U2: regulator \"ap2112k_3v3\" value \"AP2112K-3.3\" }"
                },
                {
                    "form": "notes \"<title>\" { \"<line>\"* }",
                    "description": "Free prose rendered on the sheet. Inside a `group` the block is drawn at the bottom of that group's box; at board level it stacks below all content. Use it for the intent the netlist cannot carry: I2C addresses, strap choices, current budgets, assembly notes. Pass an empty title (\"\") for an untitled block.",
                    "example": "notes \"\" { \"I2C address 0x76 (SDO tied low).\" \"4.7k pull-ups sized for 400 kHz at 3.3 V.\" }"
                },
                {
                    "form": "power \"<RAIL>\" <value><unit> [class \"<netclass>\"] [{ <REFDES>.<pin>* }]",
                    "description": "Declares a named power rail with a nominal voltage. Rails become power symbols on the schematic instead of drawn wires, and the declared voltage feeds the voltage-domain ERC rules rather than being guessed from pin names. A bare declaration still materialises the net so later `connect ... as \"<RAIL>\"` lines join it.",
                    "example": "power \"+3V3\" 3.3v"
                },
                {
                    "form": "net \"<NAME>\" [class \"<netclass>\"] [{ <REFDES>.<pin>* }]",
                    "description": "Names a net explicitly. A named net renders its name as the schematic label; an unnamed net is auto-named (net_7) and `E-SYNTH-SCHEM-014` flags it if it reaches the sheet. Names should be UPPERCASE and <= 16 characters (`E-SYNTH-SCHEM-008/009`).",
                    "example": "net \"I2C_SCL\" { U1.scl U2.pb6 }"
                },
                {
                    "form": "netclass \"<name>\" { [trace_width <value><unit>] [clearance <value><unit>] [impedance <value><unit>] [current <value><unit>] [plane [\"<layer>\", …]] [max_length <value><unit>] [max_skew <value><unit>] [via_diameter <value><unit>] [via_drill <value><unit>] [edge_rate <slow|medium|fast>] [layers \"<layer>\", …] [voltage <value><unit>] [protected|unprotected] [color \"#rrggbb\"] }",
                    "description": "Routing, signal-integrity and colour class. Nets are auto-classified (Power, Ground, I2C, SPI, UART, USB, Clock, Reset) and coloured from a fixed palette; a declared class joined with `class \"<name>\"` overrides both. `color` sets the schematic wire/label hue and the PCB net colour. `layers` pins the class's nets to KiCad copper layers (`\"F.Cu\"`, `\"In1.Cu\"`, `\"B.Cu\"`): the router keeps them there, the export writes it as a KiCad custom rule, and copper elsewhere is E-SYNTH-DRC-023. `plane` asks for a copper pour, `impedance` sets the target characteristic impedance, `current` the current budget, `max_length`/`max_skew` the routed-length budgets, `edge_rate` the return-via tier, and `voltage` the working voltage voltage-aware clearance (E-SYNTH-DRC-025) spaces the nets by. `unprotected` marks an unfused input rail for the extra clearance margin; `protected` clears it from a connector rail that is fused off-board. Use `class \"<name>\"` on `connect`, `net` or `power` to join the class.",
                    "example": "netclass \"PWR\" { trace_width 0.4mm clearance 0.25mm color \"#d55e00\" }"
                },
                {
                    "form": "connect <REFDES>.<pin> -> <REFDES>.<pin> as \"<NET_NAME>\"",
                    "description": "Same as plain `connect`, but joins the named net instead of an auto-named one. This is the usual way to put a connection on a declared `power` rail or a semantic signal name.",
                    "example": "connect U1.vout -> U2.vdd as \"+3V3\""
                },
                {
                    "form": "legends <on|off>",
                    "description": "Connector pin legends, default off. When on, each external connector gets a compact pin:net list beside it. Off is usually right: a one-line `notes` block reads better than a generated table, and no-connect crosses already mark unused pins.",
                    "example": "legends on"
                },
                {
                    "form": "labels <on|off>",
                    "description": "Board-level silkscreen labels, default on. When off, the exported PCB carries none of the reference-designator or value text the exporter itself adds; text the library footprint owns (silk lines, courtyards) is untouched. Use off for boards whose silkscreen is drawn by hand or whose assembly wants a clean top.",
                    "example": "labels off"
                },
                {
                    "form": "company \"<name>\"",
                    "description": "Design-authority name for the schematic title block's Company field. Distinct from `manufacturer`, which names who builds the board.",
                    "example": "company \"Acme Robotics\""
                },
                {
                    "form": "sheet \"<name>\" { <statement>* }",
                    "description": "A hierarchical-sheet boundary. Statements lower exactly as in a `group` (refdes stay board-unique, cross-sheet `connect` is allowed), but the name is also a split point: a board whose single-sheet content overflows A2 and which has two or more populated boundaries exports as a KiCad hierarchy, one file per sheet. Small boards stay on one page.",
                    "example": "sheet \"Power\" { component U1: regulator \"ams1117_3v3\" }"
                },
                {
                    "form": "variant \"<name>\" [description \"<text>\"] { dnp <REFDES>* }",
                    "description": "A build variant sharing one schematic and layout but leaving the listed refdes unpopulated. Exports as KiCad 10 native variants plus one bom.<variant>.csv per variant. ERC still checks DNP parts.",
                    "example": "variant \"lite\" description \"No radio\" { dnp U3 U4 }"
                },
                {
                    "form": "module <Name> [( <param> = <default>, ... )] { port <Port>: <interface> ... <statement>* }",
                    "description": "A reusable parameterised sub-circuit definition. Instantiate with `use`. Ports are typed by a declared `interface`; bind them at the instantiation site with `bind`.",
                    "example": "module LedBank(count = 3) { port ctrl: Gpio component R1: resistor \"r_generic_0603\" value \"1k\" }"
                },
                {
                    "form": "interface <Name> { <signal>* }   |   bus <Name> { <member>* }   |   use <Module> as <Prefix> [( <param> = <value> )]   |   bind <Prefix>.<Port> -> <target>",
                    "description": "Module plumbing. `interface` names a signal bundle a port can carry, `bus` groups member nets under one name, `use` instantiates a module under a refdes prefix, and `bind` wires an instance port to a net or interface. A module `param` marked `fixed` (`param c_out: capacitance = 22uF fixed`) is part of the reference it copies: overriding it needs `deviation \"<reason>\"` after the value (`use \"LdoAms1117\" as LDO1 (c_out = 47uF deviation \"polymer part\")`), and a bare `deviation \"<reason>\"` records an instance-level exception. synth_validate lists every deviation as E-SYNTH-MODULE-009. Vetted modules: synth_search_modules / synth_instantiate_module.",
                    "example": "use LedBank as LB1 ( count = 4 )"
                }
            ],
            "component_kinds_seen_in_registry": [
                "antenna", "buzzer", "capacitor", "charger", "connector", "crystal", "diode",
                "display", "filter", "fuse", "ic", "inductor", "led", "level_shifter", "mcu",
                "memory", "modem", "opamp", "regulator", "resistor", "secure_element", "sensor",
                "switch", "transistor"
            ],
            "placement_hint_attrs": {
                "region": ["top_left", "top_right", "bottom_left", "bottom_right", "centre", "top_edge", "bottom_edge", "left_edge", "right_edge"],
                "edge": ["top", "bottom", "left", "right"],
                "near": "another component's REFDES",
                "side": ["above", "below", "left", "right"],
                "priority": ["hard", "soft"]
            },
            "units": ["mm", "mil", "ohm", "kohm", "mohm", "v", "mv", "a", "ma", "mhz", "ghz", "pf", "nf", "uf"]
        },
        "examples": [
            {
                "file": "examples/env_logger/env_logger.synth",
                "description": "2-layer USB-C environmental sensor logger: STM32F103 MCU, BME680 sensor, AMS1117 LDO regulator, I2C bus with pull-ups, hardware reset circuit, UART debug header.",
                "source": include_str!("../../../examples/env_logger/env_logger.synth")
            },
            {
                "file": "examples/sensor_logger/sensor_logger.synth",
                "description": "4-layer sensor logger: ATmega328P MCU, USB-C with ESD protection diodes, two I2C environmental sensors, SPI NOR flash, status LEDs.",
                "source": include_str!("../../../examples/sensor_logger/sensor_logger.synth")
            },
            {
                "file": "examples/placement_and_diff_pair/placement_and_diff_pair.synth",
                "description": "Compact board isolating features the other two examples don't exercise: a hard placement_hint pinning the MCU to a board region, a diff_pair with a target impedance resolved via the <REFDES>_<pin> endpoint convention, and a keepout zone.",
                "source": include_str!("../../../examples/placement_and_diff_pair/placement_and_diff_pair.synth")
            }
        ],
        "workflow_tip": "1) synth_search_registry to find real (kind, part_id) pairs and exact pin names. 2) Draft the .synth source using the grammar above. Put every component inside a `group` and give each group a `notes` block - grouping is what makes the generated sheet readable, and an ungrouped board lays out as one flat band. Give every generic passive a `value` (a missing one is an error, E-SYNTH-VALUE-001). 3) synth_validate it: this returns electrical ERC *and* the readability rules (E-SYNTH-SCHEM-*). 4) synth_fix in a loop over diagnostics with suggested_fixes until clean. 5) synth_preview_schematic to inspect group_boxes/annotations before exporting. 6) synth_export.",
        "report_contract": {
            "gates": {
                "fields": "synth_validate, synth_erc_report, synth_drc_report, synth_route, synth_route_with_constraints, synth_place_with_hints, synth_describe_placement, synth_schematic_baseline (compare) and synth_export return `verdict`, `verdict_detail` {failing_gates, blocked_gates, summary} and `gates` [{name, status, reason, evidence_ref, coverage, blocked_by}].",
                "statuses": "pass | warn | fail | blocked | empty. `blocked` means the check was skipped, a prerequisite (router, kicad-cli, stackup, ngspice) is missing, or its evidence is incomplete. `empty` means the design has no components or no nets.",
                "fold": "Precedence empty > blocked > fail > warn > pass: a check that did not run can never read as a pass, and outranks a failure. Exception: a gate whose `blocked_by` names a gate that failed in the same report folds in behind that failure, so a design whose compile gate fails is NOT_READY rather than INCOMPLETE.",
                "verdicts": "READY (every gate passed; warnings allowed), NOT_READY (a gate failed), INCOMPLETE (a gate could not be evaluated; see blocked_gates), EMPTY (nothing to evaluate). Only READY is a pass. Partial coverage (`coverage.checked < coverage.total`) is blocked, never a pass.",
                "cli": "`synth check` exits 0 READY, 1 NOT_READY, 3 INCOMPLETE (or stale --evidence), 4 EMPTY."
            },
            "design_hash": {
                "fields": "Every gate-producing report carries `design_hash` (SHA-256) and `design_hash_files` [{path, sha256}] naming what it covers: the .synth source and imported modules, both layout sidecars, every registry part the design uses (registry/<id>.synth.toml), and the manufacturer profile and stackup (fabrication.json).",
                "portability": "Text is normalised to LF; entries are hashed in sorted relative-path order, each framed as path, NUL, content, NUL. Output directories, evidence.json and .synth/ state are never inputs, so recording evidence does not change the hash.",
                "evidence": "synth_export (and `synth export-kicad`) write evidence.json beside the artefacts: design hash, covered files, tool version, verdict and gates. `synth check --evidence evidence.json` refuses (exit 3) when the design has changed since, listing the changed, added and removed inputs."
            },
            "outcome": {
                "tools": "synth_apply_patch, synth_fix, synth_mutate_layout, synth_write_layout_override, synth_place_with_hints, synth_author_part, synth_import_part, synth_set_board_shape, synth_build_board and synth_export return `outcome` {kind, applied, failed[{item, reason}], unattempted, written_paths[{path, sha256}], verified, refused_field}.",
                "kinds": "complete (every item applied, every write verified) | partial (some applied; the rest are in failed/unattempted) | refused (nothing written; refused_field names the offending input) | uncertain (a write may have happened but readback could not confirm it).",
                "retry_contract": "Retry only the items in `failed` and `unattempted`, never the whole request: an applied patch applied twice is a second edit. After `uncertain`, re-read the files in written_paths (or the target) before retrying. A refusal is returned as a tool error whose message is a JSON document with `status: refused`, `field` and `outcome`; it guarantees no file was touched.",
                "writes": "Sidecar and registry writes are atomic (temp file, fsync, rename) and verified by re-parsing the written file. A sidecar that exists but does not parse is refused, never silently reset."
            },
            "deprecated_fields": "Kept for one release, superseded by `verdict`/`gates`: `status` on synth_validate (ok/error), `erc_clean`, `drc_clean`/`drc_performed`, `routing_status`/`drc_status` (not_run), `status: placement_requires_revision`, the baseline `status` (pass/drift/no_baseline) and synth_export's `release_ready`. Superseded by `outcome`: `applied_count`/`skipped_count`/`total_patches` and per-item `status: applied|skipped`. `synth check`'s top-level `status` (pass/fail) is superseded by `verdict`."
        }
    })
}

fn execute_search_registry(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| format!("Could not load registry: {e}"))?;
    let include_pins = args["include_pins"].as_bool().unwrap_or(true);
    let mut matches = filter_registry_matches(
        &registry,
        args["query"].as_str().unwrap_or(""),
        args["kind"].as_str().unwrap_or(""),
        include_pins,
    );

    let total_matches = matches.len();
    let limit = search_limit(args, 30);
    matches.truncate(limit);

    Ok(serde_json::json!({
        "total_matches": total_matches,
        "returned_matches": matches.len(),
        "parts": matches
    }))
}

fn execute_search_platform_capabilities(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| format!("Could not load registry: {e}"))?;
    let role = args["role"]
        .as_str()
        .map(str::parse::<synth_registry::PlatformRole>)
        .transpose()?;
    let min_evidence = args["min_evidence"]
        .as_str()
        .map(str::parse::<synth_registry::EvidenceLevel>)
        .transpose()?;
    let lanes = args["lanes"].as_u64();
    if lanes.is_some_and(|value| value == 0 || value > u64::from(u16::MAX)) {
        return Err("lanes must be between 1 and 65535".into());
    }
    let pitch_mm = args["pitch_mm"].as_f64();
    if pitch_mm.is_some_and(|value| !value.is_finite() || value <= 0.0) {
        return Err("pitch_mm must be a finite positive number".into());
    }
    let query = synth_registry::PlatformQuery {
        role,
        family: args["family"].as_str().map(str::to_owned),
        min_lanes: lanes.map(|n| n as u16),
        package: args["package"].as_str().map(str::to_owned),
        pitch_mm,
        min_evidence,
    };
    let limit = search_limit(args, 30);
    let manifest = synth_registry::search_platform_capabilities(&registry, query, limit);
    serde_json::to_value(manifest)
        .map_err(|e| format!("Could not serialize platform manifest: {e}"))
}

/// The reference-module library: `modules_path`, else `modules/` beside the
/// part registry, else the library this build ships.
fn load_reference_modules(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Vec<synth_registry::reference_modules::ReferenceModule>, String> {
    use synth_registry::reference_modules::{default_modules_dir, load_modules};
    let dir = args["modules_path"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| {
            default_registry
                .and_then(Path::parent)
                .map(|root| root.join("modules"))
                .filter(|d| d.is_dir())
        })
        .unwrap_or_else(default_modules_dir);
    load_modules(&dir).map_err(|e| format!("Could not load the module library: {e}"))
}

fn module_summary(m: &synth_registry::reference_modules::ReferenceModule) -> Value {
    serde_json::json!({
        "id": m.id,
        "module": m.module,
        "version": m.version,
        "title": m.title,
        "tags": m.tags,
        "reference": format!("{}, {}", m.provenance.source, m.provenance.section),
    })
}

fn execute_search_modules(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let modules = load_reference_modules(args, default_registry)?;
    let hits =
        synth_registry::reference_modules::search(&modules, args["query"].as_str().unwrap_or(""));
    Ok(serde_json::json!({
        "total_matches": hits.len(),
        "modules": hits.iter().map(|m| module_summary(m)).collect::<Vec<_>>(),
    }))
}

fn execute_get_module(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let id = args["module_id"]
        .as_str()
        .ok_or_else(|| "Missing required parameter 'module_id'".to_string())?;
    let modules = load_reference_modules(args, default_registry)?;
    let module = modules
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| format!("No reference module `{id}`; call synth_search_modules"))?;
    serde_json::to_value(module).map_err(|e| e.to_string())
}

/// Read the object argument `name` as string pairs. Absent or `null` is
/// empty; anything else that is not an object of strings is an error, so a
/// value like `{"c_out": 47}` is refused rather than silently dropped.
fn string_map(args: &Value, name: &str) -> Result<Vec<(String, String)>, String> {
    let value = &args[name];
    if value.is_null() {
        return Ok(Vec::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("'{name}' must be an object of strings, got {value}"))?;
    object
        .iter()
        .map(|(k, v)| {
            v.as_str()
                .map(|s| (k.clone(), s.to_string()))
                .ok_or_else(|| {
                    format!(
                        "'{name}.{k}' must be a string, got {v}; quote it, e.g. \"{k}\": \"{}\"",
                        v.to_string().trim_matches('"')
                    )
                })
        })
        .collect()
}

fn execute_instantiate_module(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    use synth_registry::reference_modules::{Instantiation, instantiate};
    let id = args["module_id"]
        .as_str()
        .ok_or_else(|| "Missing required parameter 'module_id'".to_string())?;
    let label = args["label"]
        .as_str()
        .ok_or_else(|| "Missing required parameter 'label'".to_string())?;
    let modules = load_reference_modules(args, default_registry)?;
    let module = modules
        .iter()
        .find(|m| m.id == id)
        .ok_or_else(|| format!("No reference module `{id}`; call synth_search_modules"))?;
    let design = get_source_from_args(args)?;
    let mut deviations = string_map(args, "deviations")?;
    if let Some(reason) = args["instance_deviation"].as_str() {
        deviations.push((String::new(), reason.to_string()));
    }
    let request = Instantiation {
        label: label.to_string(),
        bindings: string_map(args, "bindings")?,
        params: string_map(args, "params")?,
        deviations,
    };
    let source = instantiate(&design, module, &request).map_err(|e| e.to_string())?;
    let written = match args["file_path"].as_str() {
        Some(path) if !args["dry_run"].as_bool().unwrap_or(false) => {
            std::fs::write(path, &source).map_err(|e| format!("Could not write '{path}': {e}"))?;
            Some(path.to_string())
        }
        _ => None,
    };
    Ok(serde_json::json!({
        "status": "ok",
        "module": module_summary(module),
        "label": label,
        "written_to": written,
        "source": source,
    }))
}

fn execute_validate(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    let mut diagnostics = parse.diagnostics;
    // Each stage's findings are graded as their own gate; a stage that never
    // ran is `blocked`, not silently absent.
    let mut gates: Vec<Gate> = Vec::new();
    let mut board_for_hash: Option<synth_ir::Board> = None;

    if let Some(ast) = parse.ast.as_ref() {
        let import_root = Path::new(file_name)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, file_name);
        diagnostics.extend(resolved.diagnostics);

        if let Ok(registry) = load_registry_tiered(args, default_registry) {
            let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
            diagnostics.extend(lowered.diagnostics);
            let compile = diagnostics_gate("compile", &diagnostics);
            gates.push(compile.clone());
            if let Some(board) = lowered.board.as_ref() {
                gates.push(design_gate(board));
                let erc = synth_validate::run_erc(board, file_name);
                gates.push(diagnostics_gate("erc", &erc));
                diagnostics.extend(erc);
                // Readability rules (E-SYNTH-SCHEM-*) alongside the
                // electrical ones, matching what `synth validate` does
                // on the CLI. Without these an agent iterating on
                // `synth_validate` gets no feedback on layout quality
                // until it exports, by which point the sheet is built.
                let global = synth_layout::layout(board);
                let sheets = synth_layout::sheets::layout_sheets(board, global, None);
                let mut schem = synth_kicad::check_schem_erc_sheets(board, &sheets);
                synth_kicad::attach_schem_erc_locations(&mut schem, board, file_name);
                gates.push(diagnostics_gate("schematic_readability", &schem));
                diagnostics.extend(schem);
                if args["placement_preflight"].as_bool().unwrap_or(false) {
                    let options = synth_validate::PreflightOptions::default();
                    let preflight = if args["file_path"].as_str().is_some() {
                        synth_validate::placement_preflight(
                            board,
                            file_name,
                            Path::new(file_name),
                            &options,
                        )
                    } else {
                        synth_validate::placement_preflight_unsaved(board, file_name, &options)
                    };
                    gates.push(diagnostics_gate("placement_preflight", &preflight));
                    diagnostics.extend(preflight);
                }
            } else {
                gates.extend(after_compile_gates(
                    &compile,
                    &["erc", "schematic_readability"],
                    "compilation produced no board",
                ));
            }
            board_for_hash = lowered.board;
        } else {
            let registry_dir = resolve_registry(args, default_registry);
            diagnostics.push(
                synth_diagnostics::DiagnosticBuilder::new(
                    "E-SYNTH-REGISTRY-001",
                    synth_diagnostics::Severity::Error,
                    format!(
                        "Component registry not found at path '{}'",
                        registry_dir.display()
                    ),
                )
                .build(),
            );
            gates.push(Gate::blocked(
                "registry",
                format!(
                    "component registry not found at '{}'",
                    registry_dir.display()
                ),
            ));
            gates.extend(not_run_gates(
                &["compile", "erc", "schematic_readability"],
                "no component registry",
            ));
        }
    } else {
        let compile = diagnostics_gate("compile", &diagnostics);
        gates.extend(after_compile_gates(
            &compile,
            &["erc", "schematic_readability"],
            "the source did not parse",
        ));
        gates.insert(0, compile);
    }

    let is_clean = !diagnostics.iter().any(|d| d.severity.is_blocking());
    let mut payload = serde_json::json!({
        "status": if is_clean { "ok" } else { "error" },
        "diagnostics": diagnostics,
        "error_count": diagnostics.iter().filter(|d| d.severity.is_blocking()).count(),
        "warning_count": diagnostics.iter().filter(|d| d.severity == synth_diagnostics::Severity::Warning).count()
    });
    attach_requirements_report(&mut payload, board_for_hash.as_ref(), file_name, &source)?;
    let hash = design_hash_for(args, file_name, &source, board_for_hash.as_ref());
    attach_gates(&mut payload, gates, &hash);
    Ok(payload)
}

fn attach_requirements_report(
    payload: &mut Value,
    board: Option<&synth_ir::Board>,
    file_name: &str,
    source: &str,
) -> Result<(), String> {
    if let Some(board) = board {
        let mut report = synth_validate::requirements::report(board, file_name, None);
        synth_validate::requirements::bind_source(&mut report, source);
        payload["requirements_report"] = serde_json::to_value(report).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn execute_erc_report(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        let mut payload = serde_json::json!({
            "erc_clean": false,
            "error": "Parse phase produced blocking errors",
            "violations": parse.diagnostics,
            "diagnostics": parse.diagnostics.clone()
        });
        let compile = diagnostics_gate("compile", &parse.diagnostics);
        let mut gates = after_compile_gates(&compile, &["erc"], "the source did not parse");
        gates.insert(0, compile);
        attach_gates(
            &mut payload,
            gates,
            &design_hash_for(args, file_name, &source, None),
        );
        return Ok(payload);
    }

    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);

    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;

    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let mut diagnostics = resolved.diagnostics;
    diagnostics.extend(lowered.diagnostics);
    if diagnostics.iter().any(|d| d.severity.is_blocking()) {
        let mut payload = serde_json::json!({
            "erc_clean": false,
            "error": "Compilation produced blocking diagnostics; ERC was not run",
            "violations": diagnostics,
            "diagnostics": diagnostics.clone()
        });
        let compile = diagnostics_gate("compile", &diagnostics);
        let mut gates = after_compile_gates(&compile, &["erc"], "compilation failed");
        gates.insert(0, compile);
        attach_gates(
            &mut payload,
            gates,
            &design_hash_for(args, file_name, &source, lowered.board.as_ref()),
        );
        return Ok(payload);
    }
    let board = lowered.board.ok_or("Lowering failed")?;
    let compile_gate = diagnostics_gate("compile", &diagnostics);

    let erc_diagnostics = synth_validate::run_erc(&board, file_name);
    let erc_clean = !erc_diagnostics.iter().any(|d| d.severity.is_blocking());

    let error_count = erc_diagnostics
        .iter()
        .filter(|d| d.severity.is_blocking())
        .count();
    let warning_count = erc_diagnostics
        .iter()
        .filter(|d| d.severity == synth_diagnostics::Severity::Warning)
        .count();
    let mut payload = serde_json::json!({
        "erc_clean": erc_clean,
        "violations": erc_diagnostics,
        "diagnostics": erc_diagnostics.clone(),
        "error_count": error_count,
        "warning_count": warning_count
    });
    let gates = vec![
        compile_gate,
        design_gate(&board),
        diagnostics_gate("erc", &erc_diagnostics),
    ];
    attach_gates(
        &mut payload,
        gates,
        &design_hash_for(args, file_name, &source, Some(&board)),
    );
    Ok(payload)
}

/// `synth_query_knowledge` — serve the circuit-design knowledge
/// graph: the template catalog (optionally filtered by component
/// kind), and — when a design is given — which enforced templates it
/// violates, including insertion patches.
fn execute_query_knowledge(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let kg = synth_knowledge::KnowledgeGraph::embedded();

    // Catalog (optionally filtered by kind).
    let templates: Vec<Value> = if let Some(kind) = args["kind"].as_str() {
        kg.templates_for_kind(kind)
    } else {
        kg.templates().iter().collect()
    }
    .into_iter()
    .map(|t| {
        serde_json::json!({
            "id": t.id,
            "description": t.description,
            "rationale": t.rationale,
            "severity": t.severity.to_string(),
            "applies_to_kinds": t.applies_to_kinds,
            "enforced_by": if t.enforced_by.is_empty() { "E-SYNTH-KG-001 (this server)" } else { t.enforced_by.as_str() },
        })
    })
    .collect();

    // Optional board check. A malformed design is a tool error, not
    // a catalog result.
    let check = if args["source"].as_str().is_some() || args["file_path"].as_str().is_some() {
        let violations = check_board_against_kg(args, default_registry, &kg)?;
        serde_json::json!({ "violations": violations })
    } else {
        serde_json::json!(null)
    };

    Ok(serde_json::json!({
        "templates": templates,
        "check": check,
    }))
}

/// Lower the design (if given) and run the knowledge-graph checker,
/// returning one JSON object per violation.
fn check_board_against_kg(
    args: &Value,
    default_registry: Option<&Path>,
    kg: &synth_knowledge::KnowledgeGraph,
) -> Result<Vec<Value>, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        return Err("Parse phase produced blocking errors".to_string());
    }
    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;

    Ok(synth_knowledge::check_board(&board, kg)
        .into_iter()
        .map(|v| {
            serde_json::json!({
                "template": v.template_id,
                "severity": v.severity.to_string(),
                "component": v.refdes,
                "detail": v.detail,
                "patch_available": v.suggested_fix.is_some(),
            })
        })
        .collect())
}

/// Resolve the external engine named by a tool's `router` argument.
///
/// An unrecognised name is an error rather than a default. Defaulting would
/// route a board with an engine the caller did not ask for, which is the
/// silent substitution the contract exists to prevent.
fn router_tool_paths(args: &Value) -> synth_router::ToolPaths {
    let mut tools = synth_router::ToolPaths::from_env();
    apply_tool_args(&mut tools, args);
    tools
}

fn resolve_router(args: &Value) -> Result<synth_router::RouterEngine, String> {
    let tools = router_tool_paths(args);
    let requested = args["router"]
        .as_str()
        .unwrap_or_else(|| synth_router::default_engine_with_tools(&tools).as_str());
    synth_router::RouterEngine::parse(requested).ok_or_else(|| {
        format!(
            "unknown router `{requested}`; expected `freerouting`, `fastroute`, `oxitrace`, `trouting`, `tau`, `pcb-router` or `kicad-routing-tools`. \
             Call synth_router_capabilities to see which engines are installed."
        )
    })
}

/// Router selection for a compiled board: an explicit `router` argument
/// always wins; without one, the design chooses — Tau by default (FastRoute
/// where Tau is not installed), KiCadRoutingTools when a component asks for
/// an escape method or layers.
fn resolve_router_for(
    args: &Value,
    board: &synth_ir::Board,
) -> Result<synth_router::RouterEngine, String> {
    if args["router"].as_str().is_some() {
        return resolve_router(args);
    }
    Ok(
        synth_router::RouterEngine::recommended_for_board_with_tools(
            board,
            &router_tool_paths(args),
        )
        .0,
    )
}

/// Read the routing arguments a tool accepts.
///
/// The explicit arguments win because they arrive from the caller; the
/// environment is the fallback that lets a machine configure its own
/// checkout once instead of at every call site.
fn routing_request(args: &Value, engine: synth_router::RouterEngine) -> synth_router::RouteRequest {
    let mut request =
        synth_router::RouteRequest::new(Path::new("board.kicad_pcb"), Path::new("."), engine);
    apply_tool_args(&mut request.tools, args);
    if let Some(secs) = args["router_timeout_secs"].as_u64() {
        request.limits = request.limits.with_wall_clock(secs);
    }
    request.policy.allow_via_in_pad = args["allow_via_in_pad"].as_bool().unwrap_or(false);
    if engine == synth_router::RouterEngine::KiCadRoutingTools {
        let krt = &mut request.kicad_routing_tools;
        krt.escalation = match args["krt_escalation"].as_str() {
            Some("off") => synth_router::KrtEscalation::Off,
            Some("fab") => synth_router::KrtEscalation::Fab,
            _ => synth_router::KrtEscalation::Board,
        };
        if let Some(tier) = args["krt_fab_tier"].as_str() {
            krt.fab_tier = tier.to_string();
        }
        if let Some(ordering) = args["krt_ordering"].as_str() {
            krt.ordering = Some(ordering.to_string());
        }
        if let Some(step) = args["krt_grid_step_mm"].as_f64()
            && step.is_finite()
            && (0.025..=1.0).contains(&step)
        {
            krt.grid_step_mm = Some(step);
        }
        if let Some(patterns) = args["krt_nets"].as_array() {
            krt.net_patterns = patterns
                .iter()
                .map(|pattern| pattern.as_str().unwrap_or("\0").to_string())
                .collect();
        }
        if let Some(patterns) = args["krt_rip_existing_nets"].as_array() {
            krt.rip_existing_net_patterns = patterns
                .iter()
                .map(|pattern| pattern.as_str().unwrap_or("\0").to_string())
                .collect();
        }
        if let Some(batch_size) = args["krt_checkpoint_batch_size"].as_u64()
            && let Ok(batch_size) = usize::try_from(batch_size)
            && batch_size > 0
        {
            krt.checkpoint_batch_size = batch_size;
        }
        if let Some(cost) = args["krt_via_cost"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
        {
            krt.via_cost = Some(cost);
        }
        if let Some(clearance) = args["krt_same_net_pad_clearance_mm"].as_f64() {
            krt.same_net_pad_clearance_mm = clearance;
        }
        if let Some(strict) = args["krt_strict_sizes"].as_bool() {
            krt.strict_sizes = strict;
        }
        krt.fast = args["krt_fast"].as_bool().unwrap_or(false);
    }
    request.fine_pitch_return_via_advisory = args["fine_pitch_return_via_advisory"]
        .as_bool()
        .unwrap_or(false);
    request
}

/// Overlay a tool call's tool-location arguments on the locations its request
/// read from the environment.
///
/// They apply to that request only. Writing them into the process environment
/// instead would leak one call's paths into every later call, and race with a
/// concurrent one.
fn apply_tool_args(tools: &mut synth_router::ToolPaths, args: &Value) {
    let arg = |key: &str| {
        args[key]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(jar) = arg("freerouting_jar") {
        tools.freerouting_jar = Some(jar);
    }
    if let Some(java) = arg("freerouting_java") {
        tools.freerouting_java = Some(java);
    }
    if let Some(repo) = arg("kicad_routing_tools_repo") {
        tools.krt_repo = Some(repo);
    }
    if let Some(python) = arg("kicad_routing_tools_python") {
        tools.krt_python = Some(python);
    }
    if let Some(binary) = arg("fastroute_binary") {
        tools.fastroute_bin = Some(binary);
    }
    if let Some(binary) = arg("tau_binary") {
        tools.tau_bin = Some(binary);
    }
    if let Some(binary) = arg("oxitrace_binary") {
        tools.oxitrace_bin = Some(binary);
    }
    if let Some(repo) = arg("trouting_repo") {
        tools.trouting_repo = Some(repo);
    }
    if let Some(python) = arg("trouting_python") {
        tools.trouting_python = Some(python);
    }
    if let Some(binary) = arg("pcb_router_binary") {
        tools.pcb_router_bin = Some(binary);
    }
    if let Some(python) = arg("pcb_router_python") {
        tools.pcb_router_python = Some(python);
    }
}

/// Append a Dataset 6 outcome record when a caller asked for one.
///
/// Honours the per-call argument first, then `SYNTH_ROUTING_OUTCOMES_DIR`, so
/// an agent can log one run explicitly and a deployment can log every run
/// without the agent mentioning it. A logging failure never fails the route.
fn log_routing_outcome(args: &Value, report: &synth_router::RouteReport) {
    let dir = args["log_routing_outcomes"]
        .as_str()
        .map(PathBuf::from)
        .or_else(synth_router::outcomes::configured_dir);
    if let Some(dir) = dir {
        let record = synth_router::outcomes::OutcomeRecord::from_report(report);
        let _ = synth_router::outcomes::append(&dir, &record);
    }
}

/// Report whether external routing engines are installed and usable.
// Kept as `Result<Value, String>` to match every other tool handler's
// signature in the dispatch table, even though discovery cannot fail.
#[allow(clippy::unnecessary_wraps)]
fn execute_router_capabilities(args: &Value) -> Result<Value, String> {
    let out_dir = std::env::temp_dir().join(format!("synth-routers-{}", std::process::id()));
    let mut request = synth_router::RouteRequest::new(
        Path::new("board.kicad_pcb"),
        &out_dir,
        synth_router::RouterEngine::default(),
    );
    apply_tool_args(&mut request.tools, args);
    let capabilities = synth_router::capability::discover_all(&request);
    Ok(serde_json::json!({
        "engines": capabilities,
        "default_engine": synth_router::default_engine_with_tools(&request.tools).as_str(),
        "hint": "Select an engine with the `router` argument on synth_route and synth_export. An unavailable engine is reported as router_unavailable; it is never silently replaced."
    }))
}

/// `synth_routers_setup`: provision the engines (see
/// `synth_router::setup`), then report fresh capability discovery so the
/// caller sees the solved state, not just the install log.
fn execute_routers_setup(args: &Value) -> Result<Value, String> {
    // Provisioning downloads, clones and builds — never something a bare
    // tool dispatch (or an accidental empty call) should trigger. Require
    // either a named engine or an explicit `confirm: true` for all.
    let engine_arg = args["engine"].as_str();
    if engine_arg.is_none() && args["confirm"].as_bool() != Some(true) {
        return Err(refusal(
            Some("engine"),
            "Refusing to provision all routing engines without confirmation. \
             Pass 'engine' to install one (freerouting, kicad-routing-tools, \
             fastroute, oxitrace, trouting, pcb-router), or 'confirm': true to \
             install every engine (downloads/clones/builds pinned revisions into \
             ~/.local/share/synth).",
        ));
    }
    let only = match engine_arg {
        None => None,
        Some(name) => Some(match name {
            "freerouting" => synth_router::RouterEngine::Freerouting,
            "kicad-routing-tools" => synth_router::RouterEngine::KiCadRoutingTools,
            "fastroute" => synth_router::RouterEngine::Fastroute,
            "oxitrace" => synth_router::RouterEngine::Oxitrace,
            "trouting" => synth_router::RouterEngine::Trouting,
            "pcb-router" => synth_router::RouterEngine::PcbRouter,
            other => {
                return Err(refusal(Some("engine"), format!("unknown engine '{other}'")));
            }
        }),
    };
    let mut tools = synth_router::ToolPaths::from_env();
    apply_tool_args(&mut tools, args);
    let report = synth_router::setup::install_all(&tools, only);
    let out_dir = std::env::temp_dir().join(format!("synth-routers-{}", std::process::id()));
    let mut request = synth_router::RouteRequest::new(
        Path::new("board.kicad_pcb"),
        &out_dir,
        synth_router::RouterEngine::default(),
    );
    request.tools = tools;
    let capabilities = synth_router::capability::discover_all(&request);
    Ok(serde_json::json!({
        "setup": report,
        "engines": capabilities,
        // Tau is optional and not provisioned by setup, so it is not counted.
        "all_available": setup_engines_available(&capabilities),
    }))
}

/// Tau is eligible for routing but intentionally is not installed by setup.
fn setup_engines_available(capabilities: &[synth_router::RouterCapability]) -> bool {
    capabilities
        .iter()
        .filter(|c| {
            c.engine != synth_router::RouterEngine::Tau
                && synth_router::RouterEngine::portfolio().contains(&c.engine)
        })
        .all(|c| c.available)
}

/// Compile, place, export, and route a design through the external router.
///
/// Shared by `synth_route`, `synth_drc_report`, and `synth_export` so all
/// three evaluate the identical board through the identical pipeline and
/// cannot report different routers or different terminal states.
/// Grant the board's declared fabrication processes, and say which the
/// declared profile does not offer.
///
/// The CLI prints these to stderr. An MCP tool has no stderr the agent reads,
/// and the three routing entry points do not run ERC — `run_erc` is reached
/// only from `validate`, `erc_report`, `fix` and `predict_patch_consequence` —
/// so a discarded requirement here is neither granted nor reported, and an
/// incapable tier reads as an ordinary routing failure.
fn grant_processes(
    request: &mut synth_router::RouteRequest,
    board: &synth_ir::Board,
) -> Vec<String> {
    let unmet = request.use_board_process_requirements(board);
    let profile = request.profile_name.clone();
    unmet
        .into_iter()
        .map(|requirement| {
            format!(
                "board requires `{}`, which profile `{profile}` does not offer \
                 [E-SYNTH-PROCESS-002]; declare `manufacturer \"{}\"` to use it",
                requirement.as_source(),
                synth_drc::ManufacturerProfile::OFFERING_VIA_IN_PAD.join("\"` or `manufacturer \"")
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Gates, verdicts and design identity (#475, #476).
// ---------------------------------------------------------------------------

/// Every sidecar a design's identity covers, resolved the way the tools
/// resolve them: explicit arguments first, then the canonical and legacy
/// files beside the design. Missing files are dropped by the hash.
fn hash_sidecars(args: &Value, file_name: &str) -> Vec<PathBuf> {
    use synth_layout::sidecar::SidecarKind;
    let mut paths: Vec<PathBuf> = ["layout_file_path", "schematic_layout_file_path"]
        .iter()
        .filter_map(|key| args.get(*key).and_then(Value::as_str))
        .map(PathBuf::from)
        .collect();
    for kind in [SidecarKind::Schematic, SidecarKind::Placement] {
        paths.extend(kind.canonical_path_str(file_name));
        paths.extend(kind.resolve_str(file_name));
    }
    paths
}

/// The design-state hash for a tool call.
fn design_hash_for(
    args: &Value,
    file_name: &str,
    source: &str,
    board: Option<&synth_ir::Board>,
) -> crate::evidence::DesignHash {
    crate::evidence::design_hash(file_name, source, board, &hash_sidecars(args, file_name))
}

/// Whether there is anything to evaluate. A design with no components or no
/// nets folds every report to `EMPTY` rather than to a vacuous pass.
fn design_gate(board: &synth_ir::Board) -> Gate {
    if board.components.is_empty() || board.nets.is_empty() {
        Gate::empty(
            "design",
            format!(
                "the design has {} component(s) and {} net(s)",
                board.components.len(),
                board.nets.len()
            ),
        )
    } else {
        Gate::pass("design")
    }
}

/// Grade a diagnostic set: any blocking one fails, warnings warn.
fn diagnostics_gate(name: &str, diagnostics: &[synth_diagnostics::Diagnostic]) -> Gate {
    let blocking: Vec<&str> = diagnostics
        .iter()
        .filter(|d| d.severity.is_blocking())
        .map(|d| d.code.as_str())
        .collect();
    let warnings = diagnostics
        .iter()
        .filter(|d| d.severity == synth_diagnostics::Severity::Warning)
        .count();
    let gate = if blocking.is_empty() {
        if warnings == 0 {
            Gate::pass(name)
        } else {
            Gate::warn(name, format!("{warnings} warning(s)"))
        }
    } else {
        let mut codes = blocking.clone();
        codes.sort_unstable();
        codes.dedup();
        Gate::fail(
            name,
            format!(
                "{} blocking diagnostic(s): {}",
                blocking.len(),
                codes.join(", ")
            ),
        )
    };
    gate.with_evidence("diagnostics")
}

/// Stamp a report with its gates, the verdict they fold to, and the
/// design-state hash it evaluated.
fn attach_gates(
    payload: &mut Value,
    gates: Vec<Gate>,
    hash: &crate::evidence::DesignHash,
) -> GateReport {
    let report = GateReport::new(gates);
    if payload.is_object() {
        payload["verdict"] = serde_json::json!(report.verdict);
        payload["verdict_detail"] = serde_json::json!({
            "failing_gates": report.failing_gates,
            "blocked_gates": report.blocked_gates,
            "summary": report.summary,
        });
        payload["gates"] = serde_json::json!(report.gates);
        payload["design_hash"] = serde_json::json!(hash.sha256);
        payload["design_hash_files"] = serde_json::json!(hash.files);
    }
    report
}

/// The routing, DRC and signal-integrity gates of a routing run record.
///
/// Shared with the CLI so `export-kicad` grades a run exactly as `synth_export` does.
///
/// A router that is not installed leaves every downstream check `blocked`,
/// with the engine named, so "DRC never ran" can never read as "DRC found
/// nothing".
pub fn route_gates(
    report: &synth_router::RouteReport,
    si: Option<&[synth_drc::Violation]>,
) -> Vec<Gate> {
    use synth_router::RouteState;
    let engine = report.engine.as_str();
    let validation = report.validation.as_ref();
    let unavailable_checks = validation
        .map(|v| v.unavailable_checks.join(", "))
        .filter(|s| !s.is_empty());

    let routing = match report.state {
        RouteState::Routed => Gate::pass("routing"),
        RouteState::RouterUnavailable => Gate::blocked(
            "routing",
            report.failure.as_ref().map_or_else(
                || format!("router '{engine}' is not installed"),
                |f| {
                    format!(
                        "router '{engine}' is unavailable: {} ({})",
                        f.detail, f.remediation
                    )
                },
            ),
        ),
        RouteState::ReviewRequired => Gate::blocked(
            "routing",
            format!(
                "copper from '{engine}' exists but required checks could not run: {}",
                unavailable_checks.as_deref().unwrap_or("see validation")
            ),
        ),
        RouteState::ValidationFailed => Gate::fail(
            "routing",
            validation
                .map(|v| v.blocking_reasons.join("; "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "independent validation rejected the routed board".into()),
        ),
    }
    .with_evidence("state");
    let routing = match validation {
        Some(v) => {
            let c = &v.connectivity;
            routing.with_coverage(c.connected_nets, c.connected_nets + c.open_nets)
        }
        None => routing,
    };

    let kicad_drc = match validation.and_then(|v| v.kicad_drc) {
        Some(c) if c.blocking_count() > 0 => Gate::fail(
            "kicad_drc",
            format!(
                "{} error(s), {} unconnected item(s)",
                c.errors, c.unconnected
            ),
        ),
        Some(c) if c.warnings > 0 => Gate::warn("kicad_drc", format!("{} warning(s)", c.warnings)),
        Some(_) => Gate::pass("kicad_drc"),
        None if report.state == RouteState::RouterUnavailable => Gate::blocked(
            "kicad_drc",
            format!("not run: there is no routed board because router '{engine}' is unavailable"),
        ),
        None => Gate::blocked(
            "kicad_drc",
            format!(
                "not run: `kicad-cli pcb drc` could not be performed{}",
                unavailable_checks
                    .as_deref()
                    .map_or_else(String::new, |c| format!(" ({c})"))
            ),
        ),
    }
    .with_evidence("validation.kicad_drc");

    let si_blocking = si.map_or(0, |si| si.iter().filter(|v| v.is_blocking()).count());
    let signal_integrity = if report.state == RouteState::ValidationFailed {
        Gate::after_failure("signal_integrity", "routing")
    } else if !matches!(
        report.state,
        RouteState::Routed | RouteState::ReviewRequired
    ) {
        Gate::blocked(
            "signal_integrity",
            format!(
                "not run: no routed copper (state {})",
                report.state.as_str()
            ),
        )
    } else if si.is_none() {
        Gate::blocked("signal_integrity", "not run on this board")
    } else if si_blocking > 0 {
        Gate::fail(
            "signal_integrity",
            format!("{si_blocking} blocking finding(s)"),
        )
    } else if si.is_some_and(<[_]>::is_empty) {
        Gate::pass("signal_integrity")
    } else {
        Gate::warn(
            "signal_integrity",
            format!("{} advisory finding(s)", si.map_or(0, <[_]>::len)),
        )
    }
    .with_evidence("signal_integrity");

    vec![routing, kicad_drc, signal_integrity]
}

/// The placement visual-review gate.
fn placement_review_gate(review_requires_revision: bool, functional_warnings: usize) -> Gate {
    if review_requires_revision {
        Gate::fail(
            "placement_review",
            "the placement visual review requires revision",
        )
    } else if functional_warnings > 0 {
        Gate::warn(
            "placement_review",
            format!("{functional_warnings} functional warning(s)"),
        )
    } else {
        Gate::pass("placement_review")
    }
    .with_evidence("placement_quality.visual_review")
}

/// Gates for a stage that was deliberately not run.
fn not_run_gates(names: &[&str], why: &str) -> Vec<Gate> {
    names
        .iter()
        .map(|n| Gate::blocked(*n, format!("not run: {why}")))
        .collect()
}

/// Gates that did not run because `upstream` failed.
fn after_failure_gates(names: &[&str], upstream: &str) -> Vec<Gate> {
    names
        .iter()
        .map(|n| Gate::after_failure(*n, upstream))
        .collect()
}

/// Gates that did not run because the compile gate stopped them: behind the
/// failure when it failed, plainly blocked otherwise.
fn after_compile_gates(compile: &Gate, names: &[&str], why: &str) -> Vec<Gate> {
    if compile.status == synth_diagnostics::GateStatus::Fail {
        after_failure_gates(names, &compile.name)
    } else {
        not_run_gates(names, why)
    }
}

/// An external routing run and what was established on the way to it.
struct ExternalRoute {
    report: synth_router::RouteReport,
    out_dir: PathBuf,
    signal_integrity: Option<synth_drc::Findings>,
    process_warnings: Vec<String>,
    /// The gates established before routing: the design and placement review.
    pre_gates: Vec<Gate>,
    design_hash: crate::evidence::DesignHash,
    /// Copper that was safely carried forward from a prior partial run.
    resumed_copper: Option<synth_kicad::copper::CopperMergeReport>,
}

impl ExternalRoute {
    /// The run record as a payload with its gates and verdict.
    fn payload(&self) -> Value {
        let mut payload =
            with_process_warnings(route_report_payload(&self.report), &self.process_warnings);
        if let Some(signal_integrity) = &self.signal_integrity {
            attach_signal_integrity(&mut payload, signal_integrity);
        } else {
            payload["signal_integrity_status"] = serde_json::json!("not_run_checkpoint_incomplete");
        }
        if let Some(report) = &self.resumed_copper {
            payload["resumed_copper"] = serde_json::json!({
                "source": "resume_from_pcb_path",
                "merge_report": report,
                "hint": "Only copper compatible with the current nets, pads, parts, and placement was retained."
            });
        }
        let findings = &self.report.statistics.engine_findings;
        if findings
            .get("checkpointed")
            .is_some_and(|value| value == "true")
            && findings
                .get("checkpoint_complete")
                .is_none_or(|value| value != "true")
        {
            let completed_nets = findings
                .get("checkpoint_completed_nets")
                .and_then(|value| serde_json::from_str::<Value>(value).ok())
                .unwrap_or(Value::Null);
            let remaining_nets = findings
                .get("checkpoint_remaining_nets")
                .and_then(|value| serde_json::from_str::<Value>(value).ok())
                .unwrap_or(Value::Null);
            let reported_reopened_nets = findings
                .get("checkpoint_reported_reopened_nets")
                .and_then(|value| serde_json::from_str::<Value>(value).ok())
                .unwrap_or(Value::Null);
            payload["route_complete"] = serde_json::json!(false);
            payload["statistics"]["connected_nets"] = Value::Null;
            payload["statistics"]["open_nets"] = Value::Null;
            payload["statistics"]["open_net_names"] = Value::Null;
            payload["routing_checkpoint"] = serde_json::json!({
                "completed_batches": findings.get("checkpoint_completed_batches"),
                "saved_batches": findings.get("checkpoint_saved_batches"),
                "total_batches": findings.get("checkpoint_total_batches"),
                "requested_nets": findings.get("checkpoint_requested_nets"),
                "selected_nets_complete": findings
                    .get("checkpoint_selected_nets_complete")
                    .is_some_and(|value| value == "true"),
                "completed_nets": completed_nets,
                "remaining_nets": remaining_nets,
                "reported_reopened_nets": reported_reopened_nets,
                "retry_net_source": findings.get("checkpoint_retry_net_source"),
                "connectivity_status": "unverified",
                "release_checks_status": "not_run_until_whole_board_checkpoint_complete"
            });
        }
        let resume_path = self
            .report
            .artifacts
            .candidate
            .as_ref()
            .filter(|path| path.is_file())
            .or_else(|| {
                self.report
                    .artifacts
                    .delivered
                    .as_ref()
                    .filter(|path| path.is_file())
            });
        if let Some(path) = resume_path {
            payload["resume_board_path"] = serde_json::json!(path);
            payload["resume_hint"] = serde_json::json!(
                "For a targeted KRT continuation, pass this path as resume_from_pcb_path and select only remaining nets with krt_nets. The route remains a draft until connectivity, KiCad DRC, and signal-integrity gates pass."
            );
        }
        let mut gates = self.pre_gates.clone();
        gates.extend(route_gates(
            &self.report,
            self.signal_integrity
                .as_ref()
                .map(|findings| findings.violations.as_slice()),
        ));
        attach_gates(&mut payload, gates, &self.design_hash);
        payload
    }
}

fn route_design_externally(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<ExternalRoute, String> {
    route_design_externally_with(args, default_registry, None)
}

/// A folder of its own for one route of the design `stem`.
///
/// The answer names files in it, and another client may route a design of the
/// same name at the same time, so no two routes share one.
fn route_folder(stem: &str) -> Result<PathBuf, String> {
    static ROUTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    loop {
        let route = ROUTES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "synth-mcp-route-{stem}-{}-{route}",
            std::process::id()
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("could not create route folder: {error}")),
        }
    }
}

/// As [`route_design_externally`], with a caller-supplied request used
/// instead of one built from the arguments.
///
/// `synth_route_with_constraints` needs this so it can tighten the
/// fabrication floor before the run, rather than after.
#[allow(clippy::too_many_lines)] // one linear validate-then-write pipeline
fn route_design_externally_with(
    args: &Value,
    default_registry: Option<&Path>,
    prepared: Option<synth_router::RouteRequest>,
) -> Result<ExternalRoute, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    let ast = parse.ast.ok_or("Parse failed")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    if resolved
        .diagnostics
        .iter()
        .any(|d| d.severity.is_blocking())
    {
        return Err("Compilation failed during import resolution; routing aborted".into());
    }
    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    if lowered.diagnostics.iter().any(|d| d.severity.is_blocking()) {
        return Err("Compilation produced blocking diagnostics; routing aborted".into());
    }
    let board = lowered.board.ok_or("Lowering failed")?;

    let hints: Vec<synth_place::ExternalHint> = match args.get("hints") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|e| refusal(Some("hints"), format!("Invalid 'hints': {e}")))?,
    };
    for (index, hint) in hints.iter().enumerate() {
        if hint.target_x_mm.is_some() != hint.target_y_mm.is_some() {
            return Err(refusal(
                Some("hints"),
                format!("hint {index}: target_x_mm and target_y_mm must be provided together"),
            ));
        }
        if hint.target_x_mm.is_some_and(|value| !value.is_finite())
            || hint.target_y_mm.is_some_and(|value| !value.is_finite())
        {
            return Err(refusal(
                Some("hints"),
                format!("hint {index}: target coordinates must be finite numbers"),
            ));
        }
    }
    let dimensions = match (
        args.get("board_width_mm").and_then(Value::as_f64),
        args.get("board_height_mm").and_then(Value::as_f64),
    ) {
        (Some(width), Some(height))
            if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 =>
        {
            Some((width, height))
        }
        (None, None) => None,
        (Some(_), None) => {
            return Err(refusal(
                Some("board_height_mm"),
                "board_width_mm and board_height_mm must be supplied together",
            ));
        }
        (None, Some(_)) => {
            return Err(refusal(
                Some("board_width_mm"),
                "board_width_mm and board_height_mm must be supplied together",
            ));
        }
        _ => {
            return Err(refusal(
                Some("board_width_mm"),
                "board dimensions must be finite positive numbers",
            ));
        }
    };

    // A prepared request (synth_route_with_constraints) already resolved
    // its engine against this board; otherwise resolve now that the
    // design is known, so an unnamed router follows the design.
    let engine = match &prepared {
        Some(request) => request.engine,
        None => resolve_router_for(args, &board)?,
    };

    let placement_sidecar = resolve_placement_sidecar(args, file_name);
    let compact = !placement_sidecar
        .as_deref()
        .is_some_and(std::path::Path::exists);
    let mut placement = match dimensions {
        Some((width, height)) => {
            synth_place::place_with_hints_and_dimensions(&board, &hints, width, height)
                .map(|(placement, _)| placement)
        }
        None if !hints.is_empty() => {
            synth_place::place_with_hints_compacting(&board, &hints, compact)
                .map(|(placement, _)| placement)
        }
        None => synth_place::place_with_sidecar(&board, placement_sidecar.as_deref()),
    }
    .map_err(|e| format!("Placement failed: {e}"))?;
    if let Some(sc_path) = placement_sidecar.as_deref()
        && let Some(sidecar) = synth_layout::sidecar::SidecarLayout::load_from_file(sc_path)
            .map_err(|e| e.to_string())?
    {
        synth_place::apply_sidecar_overrides(&board, &mut placement, &sidecar);
    }
    let description = synth_place::describe_placement_external(&board, &placement);
    let design_hash = design_hash_for(args, file_name, &source, Some(&board));
    let pre_gates = vec![
        design_gate(&board),
        placement_review_gate(
            description.visual_review.requires_revision,
            description.functional_warnings.len(),
        ),
    ];
    if description.visual_review.requires_revision
        && !args["allow_placement_warnings"].as_bool().unwrap_or(false)
    {
        let mut payload = serde_json::json!({
            "status": "placement_requires_revision",
            "routing_status": "not_run",
            "reason": "Placement visual review requires revision before routing",
            "placement_quality": {
                "visual_review": description.visual_review,
                "functional_warnings": description.functional_warnings,
                "dense_regions": description.dense_regions
            },
            "hint": "Revise the placement sidecar or hints, rerun synth_place_with_hints, then retry."
        });
        let mut gates = pre_gates;
        gates.extend(after_failure_gates(
            &["routing", "kicad_drc", "signal_integrity"],
            "placement_review",
        ));
        attach_gates(&mut payload, gates, &design_hash);
        return Err(payload.to_string());
    }

    let stem = synth_router::sanitize_stem(&board.name);
    let out_dir = route_folder(&stem)?;
    let schematic_sidecar =
        resolve_schematic_sidecar_with(args, file_name, "schematic_layout_file_path");
    let res = synth_kicad::export_with_placement(
        &board,
        &out_dir,
        &synth_kicad::Sidecars {
            schematic: schematic_sidecar,
            placement: placement_sidecar,

            copper: None,
        },
        &placement,
        false,
    )
    .map_err(|e| format!("Export failed: {e}"))?;

    // A partial route is useful only if the next MCP call can continue from
    // its copper. Import the prior board as a checked copper snapshot, then
    // merge it onto this call's fresh export. CopperSidecar::merge drops any
    // geometry whose net endpoints, component identity, or placement changed.
    let resume_report = if let Some(path) = args["resume_from_pcb_path"].as_str() {
        let saved_text = std::fs::read_to_string(path)
            .map_err(|error| format!("could not read saved route board `{path}`: {error}"))?;
        let saved_board = synth_drc::pcb_read::PcbBoard::parse(&saved_text)
            .map_err(|error| format!("saved route board `{path}` is invalid: {error}"))?;
        let exported_parts: std::collections::BTreeMap<String, String> = board
            .components
            .iter()
            .filter_map(|component| {
                component
                    .part
                    .as_ref()
                    .map(|part| (component.refdes.clone(), part.id.as_str().to_string()))
            })
            .collect();
        let sidecar = synth_kicad::copper::CopperSidecar::from_board(&saved_board, &exported_parts);
        let fresh_text = std::fs::read_to_string(&res.pcb_path)
            .map_err(|error| format!("could not read fresh export: {error}"))?;
        let merged = sidecar
            .merge(&fresh_text, &exported_parts)
            .map_err(|error| format!("could not resume saved route copper: {error}"))?;
        std::fs::write(&res.pcb_path, merged.text)
            .map_err(|error| format!("could not write resumed route board: {error}"))?;
        Some(merged.report)
    } else {
        None
    };

    let mut request = prepared.unwrap_or_else(|| routing_request(args, engine));
    request.ground_nets = synth_drc::ground_net_names(&board);
    request.return_via_critical_nets = Some(synth_drc::return_path_critical_net_names(&board));
    request.return_via_medium_nets = synth_drc::return_path_medium_net_names(&board);
    request.engine = engine;
    request.board_path.clone_from(&res.pcb_path);
    request.out_dir.clone_from(&res.out_dir);
    request.stem = stem;
    request.use_board_floor(&board);
    request.use_board_layers(board.layers);
    request.use_board_escapes(&board);
    request.use_board_overrides(&board);
    request.use_board_layer_pins(&board);
    request.use_board_diff_pairs(&board);
    request.routing_rules = Some(synth_router::RoutingRules::for_board(&board));
    let process_warnings = grant_processes(&mut request, &board);
    request.input_hash = sha256_of(&res.pcb_path);
    request.preserve_baseline().map_err(|f| f.to_string())?;

    let report = synth_router::route(&request);
    // Read the delivered copper, not the input path: the router may deliver its
    // board elsewhere, and reading the un-routed baseline would make these rules
    // silently no-op. Fall back to the request path only when nothing was
    // delivered (a failed route leaves the baseline there).
    let delivered = report
        .artifacts
        .delivered
        .clone()
        .unwrap_or_else(|| request.board_path.clone());
    let checkpoint_incomplete = report
        .statistics
        .engine_findings
        .get("checkpointed")
        .is_some_and(|value| value == "true")
        && report
            .statistics
            .engine_findings
            .get("checkpoint_complete")
            .is_some_and(|value| value != "true");
    let signal_integrity =
        (!checkpoint_incomplete).then(|| routed_signal_integrity(&board, &delivered));
    Ok(ExternalRoute {
        report,
        out_dir: res.out_dir,
        signal_integrity,
        process_warnings,
        pre_gates,
        design_hash,
        resumed_copper: resume_report,
    })
}

fn sha256_of(path: &Path) -> String {
    match std::fs::read(path) {
        Ok(bytes) => sha256_hex(&bytes),
        Err(_) => String::new(),
    }
}

/// Hex-encode a SHA-256 digest. `Sha256::digest` returns a byte array that does
/// not implement `LowerHex`, so the hex has to be written byte by byte.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for byte in sha2::Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The routing run record as an MCP payload.
///
/// The same document the CLI prints and the release gate reads, so a
/// consumer cannot be told one terminal state here and another there.
///
/// The independent-check summary is always present, even when the router never
/// ran. An agent has to be able to tell "DRC ran and was clean" from "DRC could
/// not run", and an absent field cannot carry that distinction — so
/// `drc_performed` is reported alongside `drc_clean`, which is only true when
/// DRC actually ran and found nothing blocking.
/// Attach the board's unmet process requirements to a tool payload.
///
/// Omitted when there are none, so a clean run's payload is unchanged.
fn with_process_warnings(mut payload: Value, warnings: &[String]) -> Value {
    if !warnings.is_empty() {
        payload["process_warnings"] = serde_json::json!(warnings);
    }
    payload
}

fn route_report_payload(report: &synth_router::RouteReport) -> Value {
    let mut payload = serde_json::to_value(report).unwrap_or(Value::Null);
    // Alias for the trace-length field, under the name every consumer of this
    // payload has always read. `statistics.wire_length_mm` stays canonical.
    payload["total_trace_length_mm"] = serde_json::json!(report.statistics.wire_length_mm);
    let performed = report
        .validation
        .as_ref()
        .is_some_and(|v| v.kicad_drc.is_some());
    payload["drc_performed"] = serde_json::json!(performed);
    payload["drc_clean"] = serde_json::json!(
        performed
            && report
                .validation
                .as_ref()
                .is_some_and(|v| v.blocking_count() == 0)
    );
    payload["violations"] = serde_json::json!(
        report
            .validation
            .as_ref()
            .map_or_default(|v| v.blocking_reasons.clone())
    );
    payload
}

/// Attach the routed signal/power-integrity findings to a route payload.
///
/// A blocking finding clears `drc_clean`, so a consumer reading only that flag
/// cannot be told the board is clean when a rail is over its IR budget or a
/// net exceeds its length. The rules' notes (a 2-layer skip, an unfilled pour,
/// a pour that is not a reference plane, an exposed-pad stencil note) travel
/// beside the findings: they are the difference between "checked and clean"
/// and "not measured".
fn attach_signal_integrity(payload: &mut Value, findings: &synth_drc::Findings) {
    let blocking = findings
        .violations
        .iter()
        .filter(|violation| violation.is_blocking())
        .count();
    payload["signal_integrity"] = serde_json::json!(findings.violations);
    payload["signal_integrity_notes"] = serde_json::json!(findings.notes);
    payload["signal_integrity_blocking"] = serde_json::json!(blocking);
    if blocking > 0 {
        payload["drc_clean"] = serde_json::json!(false);
    }
}

/// Report the independent physical checks over an externally routed board.
///
/// The verdict comes from re-reading the routed board — topology against
/// the baseline, connectivity derived from copper, and `kicad-cli pcb drc`
/// with zones refilled — so it cannot be satisfied by the router's own
/// opinion of its work.
fn execute_drc_report(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let routed = route_design_externally(args, default_registry)?;
    let mut payload = routed.payload();
    let report = &routed.report;

    // A structurally poor floorplan never reaches the router at all, so
    // the placement gate keeps its own early return.
    let Some(validation) = &report.validation else {
        return Ok(payload);
    };
    payload["status"] = serde_json::json!(match report.state {
        synth_router::RouteState::Routed => "ok",
        synth_router::RouteState::RouterUnavailable => "router_unavailable",
        _ => "blocked",
    });
    payload["route_complete"] = serde_json::json!(validation.connectivity.open_nets == 0);
    payload["blocking_count"] = serde_json::json!(validation.blocking_count());
    Ok(payload)
}

/// Route a design with the external router and return the run record.
///
/// The four terminal states are returned as-is. `router_unavailable` in
/// particular is a first-class answer rather than an error the agent has
/// to decode: it means the engine is not installed here, and the payload
/// says what to install.
fn execute_route(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let routed = route_design_externally(args, default_registry)?;
    log_routing_outcome(args, &routed.report);
    let mut payload = routed.payload();
    payload["out_dir"] = serde_json::json!(routed.out_dir);
    Ok(payload)
}

#[allow(clippy::too_many_lines)] // one linear validate-then-write pipeline
fn execute_fix(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let source = get_source_from_args(args).map_err(|e| refusal(Some("source"), e))?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");
    let enable_smt = args["enable_smt"].as_bool().unwrap_or(false);

    let parse = synth_parser::parse(&source, file_name.to_string());
    let original_parses = !parse.has_errors();
    let mut diagnostics = parse.diagnostics;

    if let Some(ast) = parse.ast.as_ref() {
        let import_root = Path::new(file_name)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, file_name);
        diagnostics.extend(resolved.diagnostics);

        if let Ok(registry) = load_registry_tiered(args, default_registry) {
            let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
            diagnostics.extend(lowered.diagnostics);
            if let Some(board) = lowered.board.as_ref() {
                diagnostics.extend(synth_validate::run_erc(board, file_name));
            }
        }
    }

    let diag_patches: Vec<(&synth_diagnostics::Diagnostic, synth_diagnostics::Patch)> = diagnostics
        .iter()
        .filter(|d| d.severity.is_blocking())
        .filter_map(|d| d.suggested_fixes.first().cloned().map(|p| (d, p)))
        .collect();

    // A blocking diagnostic with no machine-applicable fix is never tried, so
    // it is `unattempted`, not silently dropped.
    let mut outcome = Outcome::new();
    for d in diagnostics
        .iter()
        .filter(|d| d.severity.is_blocking() && d.suggested_fixes.is_empty())
    {
        outcome.skip(serde_json::json!({ "code": d.code, "reason": "no machine-applicable fix" }));
    }

    let mut current = source;
    let mut applied_count = 0;
    let mut skipped_count = 0;
    let mut report = Vec::new();

    let mut sorted_patches = diag_patches;
    sorted_patches.sort_by_key(|(d, p)| std::cmp::Reverse(diag_patch_anchor_offset(d, p)));
    synth_diagnostics::rename_colliding_parts(&current, sorted_patches.iter_mut().map(|(_, p)| p));

    for (diag, patch) in &sorted_patches {
        let res = match &patch.kind {
            synth_diagnostics::PatchKind::SolveSmt { .. } => {
                if enable_smt {
                    patch.apply(&current)
                } else {
                    Err(synth_diagnostics::PatchError::Unsupported(
                        "smt disabled".into(),
                    ))
                }
            }
            _ => patch.apply(&current),
        };

        match res {
            Ok(next) => {
                current = next;
                applied_count += 1;
                outcome.apply(serde_json::json!({ "code": diag.code }));
                report.push(serde_json::json!({
                    "code": diag.code,
                    "status": "applied",
                    "kind": format!("{:?}", patch.kind)
                }));
            }
            Err(e) => {
                skipped_count += 1;
                outcome.fail(serde_json::json!({ "code": diag.code }), e.to_string());
                report.push(serde_json::json!({
                    "code": diag.code,
                    "status": "skipped",
                    "reason": format!("{e}"),
                    "kind": format!("{:?}", patch.kind)
                }));
            }
        }
    }

    let re_parse = synth_parser::parse(&current, file_name.to_string());
    let patched_parses = !re_parse.has_errors();
    let mut re_diags = re_parse.diagnostics;
    if let Some(ast) = re_parse.ast.as_ref() {
        let loader = synth_ir::FsImportLoader {
            root: PathBuf::from("."),
        };
        let resolved = synth_ir::resolve_imports(ast, &loader, file_name);
        re_diags.extend(resolved.diagnostics);
        if let Ok(registry) = load_registry_tiered(args, default_registry) {
            let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
            re_diags.extend(lowered.diagnostics);
            if let Some(board) = lowered.board.as_ref() {
                re_diags.extend(synth_validate::run_erc(board, file_name));
            }
        }
    }
    let is_clean = !re_diags.iter().any(|d| d.severity.is_blocking());
    // Nothing is written: the readback is the re-parse of the patched text.
    if original_parses && !patched_parses && applied_count > 0 {
        outcome.unverified();
    }

    Ok(serde_json::json!({
        "patched_source": current,
        "applied_count": applied_count,
        "skipped_count": skipped_count,
        "is_clean": is_clean,
        "remaining_blocking_count": re_diags.iter().filter(|d| d.severity.is_blocking()).count(),
        "report": report,
        "outcome": outcome.finish().to_value()
    }))
}

fn execute_apply_patch(args: &Value, _default_registry: Option<&Path>) -> Result<Value, String> {
    let mut source = args["source"]
        .as_str()
        .ok_or_else(|| refusal(Some("source"), "Missing required parameter 'source'"))?
        .to_string();

    let patches_val = args["patches"]
        .as_array()
        .ok_or_else(|| refusal(Some("patches"), "Missing required array 'patches'"))?;

    let enable_smt = args["enable_smt"].as_bool().unwrap_or(false);
    let original_parses = !synth_parser::parse(&source, "patched.synth".to_string()).has_errors();

    // Validate the whole batch before touching anything: one malformed patch
    // refuses the call, naming it, rather than applying the rest.
    let mut patches = Vec::new();
    for (index, val) in patches_val.iter().enumerate() {
        let p: synth_diagnostics::Patch = serde_json::from_value(val.clone()).map_err(|e| {
            refusal(
                Some(&format!("patches[{index}]")),
                format!("Invalid patch object: {e}"),
            )
        })?;
        patches.push((index, p));
    }

    // Sort reverse byte order
    patches.sort_by_key(|(_, p)| std::cmp::Reverse(patch_anchor_offset(p)));

    let mut outcome = Outcome::new();
    let mut applied_count = 0;
    for (index, patch) in &patches {
        let res = match &patch.kind {
            synth_diagnostics::PatchKind::SolveSmt { .. } => {
                if enable_smt {
                    patch.apply(&source)
                } else {
                    Err(synth_diagnostics::PatchError::Unsupported(
                        "smt disabled".into(),
                    ))
                }
            }
            _ => patch.apply(&source),
        };
        match res {
            Ok(next) => {
                source = next;
                applied_count += 1;
                outcome.apply(serde_json::json!({ "index": index }));
            }
            Err(e) => outcome.fail(serde_json::json!({ "index": index }), e.to_string()),
        }
    }
    // Report items in request order, whatever order they were applied in.
    let by_index = |v: &Value| v["index"].as_u64().unwrap_or(u64::MAX);
    outcome.applied.sort_by_key(by_index);
    outcome.failed.sort_by_key(|f| by_index(&f.item));
    if applied_count > 0
        && original_parses
        && synth_parser::parse(&source, "patched.synth".to_string()).has_errors()
    {
        outcome.unverified();
    }

    Ok(serde_json::json!({
        "patched_source": source,
        "applied_count": applied_count,
        "total_patches": patches.len(),
        "outcome": outcome.finish().to_value()
    }))
}

fn execute_predict_patch_consequence(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");
    let filter_code = args["diagnostic_code"].as_str().unwrap_or("");

    let parse = synth_parser::parse(&source, file_name.to_string());
    let ast = parse.ast.ok_or("Parse failed")?;
    let loader = synth_ir::FsImportLoader {
        root: PathBuf::from("."),
    };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;

    let erc_diagnostics = synth_validate::run_erc(&board, file_name);

    let mut predictions = Vec::new();
    for diag in &erc_diagnostics {
        if !filter_code.is_empty() && diag.code != filter_code {
            continue;
        }
        for patch in &diag.suggested_fixes {
            if let Some(preview) = &patch.patch_consequence_preview {
                predictions.push(serde_json::json!({
                    "diagnostic_code": diag.code,
                    "patch_kind": format!("{:?}", patch.kind),
                    "confidence": patch.confidence,
                    "preview": preview
                }));
            }
        }
    }

    Ok(serde_json::json!({
        "predictions_count": predictions.len(),
        "predictions": predictions
    }))
}

fn execute_preview_schematic(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());

    if let Some(ast) = parse.ast.as_ref() {
        let loader = synth_ir::FsImportLoader {
            root: PathBuf::from("."),
        };
        let resolved = synth_ir::resolve_imports(ast, &loader, file_name);
        let registry = load_registry_tiered(args, default_registry).ok();
        if let Some(reg) = registry {
            let lowered = synth_ir::lower(&resolved.program, &reg, file_name);
            if let Some(board) = lowered.board.as_ref() {
                // Honour the sidecar like every other consumer
                // (`synth_review_schematic`, `synth_render_schematic`,
                // `synth_mutate_layout`, the exporter). Returning the bare
                // auto-layout here made `preview` disagree with the render
                // and export about both dragged positions and `fit_sheet`.
                let layout = synth_layout::layout_with_sidecar(
                    board,
                    resolve_schematic_sidecar(args, file_name).as_deref(),
                )
                .map_err(|e| e.to_string())?;
                return serde_json::to_value(&layout).map_err(|e| e.to_string());
            }
        }
    }

    Err("Could not generate layout: AST or board lowering failed".into())
}

/// `synth_mutate_layout`: compile `source`/`file_path` to a `Board`,
/// compute the auto-layout, apply one `LayoutOp` from `args["op"]`,
/// and return the mutated layout as JSON. See
/// `synth_layout::ops::LayoutOp` for the op contract and
/// `crates/synth-layout/tests/ops.rs` for the exact wire shape.
///
/// With `persist=true` (or an explicit `layout_file_path`) the op's effect
/// is written through to the `<design>.schematic.layout.toml` sidecar so it
/// survives a recompile and is honoured by rendering and export.
/// Fold the tool-level convenience args (`ids`, `y_mm`, `x_mm`, `scale`)
/// into the `op` object, so a caller can write either
/// `op: {kind: "distribute_row", ids: [...]}` or pass `ids` at the top
/// level. Explicit keys inside `op` always win.
fn normalize_layout_op(args: &Value) -> Value {
    let mut op = args.get("op").cloned().unwrap_or(Value::Null);
    let Some(obj) = op.as_object_mut() else {
        return op;
    };
    for key in ["ids", "y_mm", "x_mm", "scale", "grow"] {
        if !obj.contains_key(key)
            && let Some(v) = args.get(key)
            && !v.is_null()
        {
            obj.insert(key.to_string(), v.clone());
        }
    }
    op
}

fn execute_mutate_layout(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let op_value = normalize_layout_op(args);
    let op: synth_layout::ops::LayoutOp = serde_json::from_value(op_value.clone())
        .map_err(|e| refusal(Some("op"), format!("Invalid 'op': {e}")))?;

    let source = get_source_from_args(args).map_err(|e| refusal(Some("source"), e))?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    let ast = parse
        .ast
        .ok_or_else(|| refusal(Some("source"), "Parse failed"))?;
    let loader = synth_ir::FsImportLoader {
        root: PathBuf::from("."),
    };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry = load_registry_tiered(args, default_registry).map_err(|e| {
        refusal(
            Some("registry_path"),
            format!("Could not load registry: {e}"),
        )
    })?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or_else(|| {
        refusal(
            Some("source"),
            "Could not generate layout: board lowering failed",
        )
    })?;

    // Start from the sheet the caller actually sees — sidecar overrides and
    // a persisted `fit_sheet` included — so op coordinates and the positions
    // persisted below are in the same page space as the render. Starting
    // from the bare auto-layout made the op's result disagree with the very
    // next reload by the page-fit delta.
    let sidecar_path = resolve_schematic_sidecar(args, file_name);
    let mut layout = synth_layout::layout_with_sidecar(&board, sidecar_path.as_deref())
        .map_err(|e| e.to_string())?;
    let before = layout.clone();
    synth_layout::ops::apply_op(&mut layout, &board, op.clone())
        .map_err(|e| refusal(Some("op"), format!("Could not apply layout op: {e}")))?;

    let mut outcome = Outcome::new();
    outcome.apply(serde_json::json!({ "op": op_value }));
    let persisted =
        persist_layout_op(args, &board, &before, &layout, &op, file_name, &mut outcome)?;

    // A page fit is owned by `layout_with_sidecar`; the op's in-place
    // approximation of it can differ by a few millimetres because it ran on
    // a different starting layout. Return the reloaded sheet, which is what
    // every later render and export will show.
    if let (synth_layout::ops::LayoutOp::FitSheet { .. }, Some(saved)) = (&op, persisted.as_ref())
        && let Some(path) = saved["saved_path"].as_str()
    {
        layout = synth_layout::layout_with_sidecar(&board, Some(Path::new(path)))
            .map_err(|e| e.to_string())?;
    }

    let mut response = serde_json::to_value(&layout).map_err(|e| e.to_string())?;
    response["persisted"] = persisted.unwrap_or(Value::Null);
    response["outcome"] = outcome.finish().to_value();
    Ok(response)
}

/// A tool error after the write phase began, carrying the outcome so the
/// caller can tell what changed on disk.
fn write_phase_error(outcome: Outcome, error: impl Into<String>) -> String {
    let outcome = outcome.finish();
    serde_json::json!({
        "status": outcome.kind,
        "error": error.into(),
        "outcome": outcome.to_value(),
    })
    .to_string()
}

/// Load the sidecar a write will merge into.
///
/// A file that exists but does not parse is refused rather than replaced
/// with an empty sidecar: silently resetting it would discard every override
/// in it.
fn load_sidecar_for_write(
    path: &Path,
    field: &str,
) -> Result<synth_layout::sidecar::SidecarLayout, String> {
    if !path.exists() {
        return Ok(synth_layout::sidecar::SidecarLayout::default());
    }
    match synth_layout::sidecar::SidecarLayout::load_from_file(path) {
        Ok(Some(sidecar)) => Ok(sidecar),
        Ok(None) => Err(refusal(
            Some(field),
            format!(
                "existing sidecar '{}' does not parse; refusing to overwrite it",
                path.display()
            ),
        )),
        Err(error) => Err(refusal(
            Some(field),
            format!(
                "existing sidecar '{}' is invalid: {error}; refusing to overwrite it",
                path.display()
            ),
        )),
    }
}

/// Serialise a sidecar with its keys in sorted order, so the same overrides
/// always produce the same bytes (and the same design hash).
fn sidecar_bytes(sidecar: &synth_layout::sidecar::SidecarLayout) -> Result<Vec<u8>, String> {
    let value = toml::Value::try_from(sidecar).map_err(|e| e.to_string())?;
    toml::to_string_pretty(&value)
        .map(String::into_bytes)
        .map_err(|e| e.to_string())
}

/// Write a sidecar atomically and confirm, by re-parsing the file, that each
/// override in `expected` is what it now holds.
fn write_sidecar_verified(
    outcome: &mut Outcome,
    path: &Path,
    sidecar: &synth_layout::sidecar::SidecarLayout,
    expected: &[(String, synth_layout::sidecar::SidecarPlacement)],
) -> Result<(), String> {
    let bytes = sidecar_bytes(sidecar)
        .map_err(|e| refusal(None, format!("Failed to serialise sidecar TOML: {e}")))?;
    if !write_verified(outcome, path, &bytes) {
        return Err(write_phase_error(
            std::mem::take(outcome),
            format!("Failed to save sidecar TOML at '{}'", path.display()),
        ));
    }
    let reread = synth_layout::sidecar::SidecarLayout::load_from_file(path);
    let confirmed = matches!(reread, Ok(Some(ref r)) if expected
        .iter()
        .all(|(refdes, placement)| r.components.get(refdes) == Some(placement)));
    if !confirmed {
        outcome.unconfirmed(
            path,
            "re-parsed sidecar does not hold the requested override",
        );
    }
    Ok(())
}

/// Write a layout op's *effect* through to the sidecar. Returns `None` when
/// persistence was not requested.
///
/// Component ops persist the resulting absolute x/y/rotation; a
/// `ReplaceWireWithLabel` op persists the net name. `RerouteNet` has no
/// persistent form (routing is derived), so it persists nothing.
///
/// An override a human drag outranks is reported as `failed`, not as
/// updated: the sidecar keeps the human position.
#[allow(clippy::too_many_lines)] // one linear validate-then-write pipeline
fn persist_layout_op(
    args: &Value,
    board: &synth_ir::Board,
    before: &synth_layout::Layout,
    layout: &synth_layout::Layout,
    op: &synth_layout::ops::LayoutOp,
    file_name: &str,
    outcome: &mut Outcome,
) -> Result<Option<Value>, String> {
    use synth_layout::ops::LayoutOp;
    use synth_layout::sidecar::{
        ForcedNetLabel, OverridePriority, OverrideSource, SidecarPlacement,
    };

    let explicit = args.get("layout_file_path").and_then(Value::as_str);
    let persist = args
        .get("persist")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || explicit.is_some();
    if !persist {
        return Ok(None);
    }

    // Layout ops are schematic-sheet edits, so they persist to the
    // schematic sidecar. Writing them anywhere else either loses them or
    // reinterprets sheet millimetres as board millimetres.
    let path = explicit.map_or_else(
        || {
            synth_layout::sidecar::SidecarKind::Schematic
                .canonical_path_str(file_name)
                .unwrap_or_else(|| PathBuf::from(format!("{file_name}.schematic.layout.toml")))
        },
        PathBuf::from,
    );
    let mut sidecar = load_sidecar_for_write(&path, "layout_file_path")?;
    // `Default` yields 0; the sidecar schema version is a real contract,
    // so stamp the current one before writing.
    sidecar.schema_version = synth_layout::sidecar::SIDECAR_SCHEMA_VERSION;

    let ids: Vec<synth_ir::ComponentId> = match op {
        LayoutOp::MoveComponent { id, .. } | LayoutOp::Rotate { id, .. } => vec![*id],
        LayoutOp::GroupBlock { ids, anchor } => {
            let mut v = ids.clone();
            if !v.contains(anchor) {
                v.push(*anchor);
            }
            v
        }
        // Both repair ops may move many components; persist every one that
        // actually changed position, resolved by diffing against the layout
        // the op started from rather than re-deriving its target set.
        LayoutOp::DistributeRow { .. } | LayoutOp::SpreadRegion { .. } => before
            .components
            .iter()
            .filter(|p| {
                layout
                    .components
                    .iter()
                    .find(|q| q.id == p.id)
                    .is_some_and(|q| q.center_mm != p.center_mm)
            })
            .map(|p| p.id)
            .collect(),
        _ => Vec::new(),
    };

    let now = chrono::Utc::now().to_rfc3339();
    let mut updated_components: Vec<String> = Vec::new();
    let mut expected: Vec<(String, SidecarPlacement)> = Vec::new();
    for id in ids {
        let Some(comp) = board.component(id) else {
            continue;
        };
        let Some(placement) = layout.components.iter().find(|p| p.id == id) else {
            continue;
        };
        let intended = SidecarPlacement {
            layer: None,
            x: placement.center_mm.0,
            y: placement.center_mm.1,
            rotation: placement.rotation,
            sheet: comp.sheet.clone(),
            source: OverrideSource::Agent,
            priority: OverridePriority::Soft,
            timestamp: Some(now.clone()),
            relative_to: None,
            dx: 0.0,
            dy: 0.0,
        };
        sidecar.merge_override(comp.refdes.clone(), intended.clone());
        let item = serde_json::json!({ "refdes": comp.refdes });
        if sidecar.components.get(&comp.refdes) == Some(&intended) {
            outcome.apply(item);
            updated_components.push(comp.refdes.clone());
            expected.push((comp.refdes.clone(), intended));
        } else {
            outcome.fail(
                item,
                "a human_drag override of equal or higher priority takes precedence",
            );
        }
    }

    let mut forced_net_labels: Vec<String> = Vec::new();
    if let LayoutOp::ReplaceWireWithLabel { net } = op
        && let Some(n) = board.net(*net)
    {
        if !sidecar.forced_net_labels.iter().any(|f| f.net == n.name) {
            sidecar.forced_net_labels.push(ForcedNetLabel {
                net: n.name.clone(),
                source: OverrideSource::Agent,
            });
        }
        forced_net_labels.push(n.name.clone());
        outcome.apply(serde_json::json!({ "forced_net_label": n.name }));
    }

    if matches!(op, LayoutOp::FitSheet { .. }) {
        sidecar.fit_sheet = true;
        outcome.apply(serde_json::json!({ "fit_sheet": true }));
    }

    write_sidecar_verified(outcome, &path, &sidecar, &expected)?;

    Ok(Some(serde_json::json!({
        "saved_path": path.display().to_string(),
        "updated_components": updated_components,
        "forced_net_labels": forced_net_labels,
    })))
}

/// A lowered design plus every non-ERC diagnostic produced on the way.
struct CompiledDesign {
    board: synth_ir::Board,
    file_name: String,
    diagnostics: Vec<synth_diagnostics::Diagnostic>,
}

/// Shared compile step for the schematic review tools: parse, resolve
/// imports, lower, and collect diagnostics. Unlike `execute_export`, this
/// does *not* reject on blocking diagnostics — the caller decides, so a
/// render can still explain what failed.
fn compile_design(args: &Value, default_registry: Option<&Path>) -> Result<CompiledDesign, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"]
        .as_str()
        .unwrap_or("board.synth")
        .to_string();
    let parse = synth_parser::parse(&source, file_name.clone());
    let mut diagnostics = parse.diagnostics;
    let ast = parse.ast.ok_or("Parse failed; no AST to lay out")?;

    let import_root = Path::new(&file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, &file_name);
    diagnostics.extend(resolved.diagnostics.clone());

    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| format!("Could not load registry: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file_name);
    diagnostics.extend(lowered.diagnostics);

    let board = lowered.board.ok_or("Board lowering failed")?;
    Ok(CompiledDesign {
        board,
        file_name,
        diagnostics,
    })
}

/// `synth_simulate`: a thin wrapper over [`synth_sim::simulate`]. Deck
/// emission, process control and sentinel parsing stay in `synth-sim`; this
/// only maps MCP arguments onto that seam.
fn execute_simulate(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    if args["source"].as_str().is_some() {
        return Err(
            "synth_simulate needs a `file_path`; inline `source` is not supported because the \
             `<design>.sim.toml` testbench sidecar must sit beside the design file"
                .to_string(),
        );
    }
    let design_path = PathBuf::from(args["file_path"].as_str().ok_or_else(|| {
        "synth_simulate needs a `file_path`; its `<design>.sim.toml` testbench sidecar \
         must sit beside the design file"
            .to_string()
    })?);
    let CompiledDesign {
        board,
        diagnostics: mut compile_diagnostics,
        ..
    } = compile_design(args, default_registry)?;
    if compile_diagnostics.iter().any(|d| d.severity.is_blocking()) {
        return Ok(synth_sim::report_json(
            false,
            &[],
            &compile_diagnostics,
            &synth_sim::SimCoverage::default(),
        ));
    }

    let testbench_path = args["testbench_path"]
        .as_str()
        .map_or_else(|| synth_sim::sidecar_path(&design_path), PathBuf::from);
    let testbench = match synth_sim::Testbench::from_path(&testbench_path) {
        Ok(testbench) => testbench,
        Err(diagnostic) => {
            return Ok(synth_sim::report_json(
                false,
                &[],
                std::slice::from_ref(&diagnostic),
                &synth_sim::SimCoverage::default(),
            ));
        }
    };

    let mut registry_dirs = Vec::new();
    let tier1 = resolve_registry(args, default_registry);
    if tier1.is_dir() {
        registry_dirs.push(tier1);
    }
    if let Some(user) = resolve_user_registry_opt(args)
        && user.is_dir()
        && !registry_dirs.contains(&user)
    {
        registry_dirs.push(user);
    }

    let report = synth_sim::simulate(
        &board,
        &testbench,
        &synth_sim::SimOptions {
            ngspice: TEST_NGSPICE.with(|slot| slot.borrow().clone()),
            design_path: Some(design_path),
            testbench_path: Some(testbench_path),
            registry_dirs,
            deadline: None,
        },
    );
    let passed = report.passed();
    compile_diagnostics.extend(report.diagnostics);
    Ok(synth_sim::report_json(
        passed,
        &report.measures,
        &compile_diagnostics,
        &report.coverage,
    ))
}

/// Resolve the schematic-side sidecar from an explicit path or the
/// `<file_name>.schematic.layout.toml` convention.
///
/// `explicit_key` is the argument name holding an explicit path. For most
/// tools that is `layout_file_path`; `synth_export` checks
/// `schematic_layout_file_path` first because it has one parameter per
/// coordinate space.
///
/// Sheet-local millimetres, applied by `layout_with_sidecar`. An explicit
/// path is always honoured — the caller knows what it holds. Implicit
/// discovery never falls back to the deprecated shared
/// `<file_name>.layout.toml`: those are board millimetres, and applying them
/// to the sheet silently wrecks the layout (see [`synth_layout::SidecarKind`]).
fn resolve_schematic_sidecar(args: &Value, file_name: &str) -> Option<PathBuf> {
    resolve_schematic_sidecar_with(args, file_name, "layout_file_path")
}

/// [`resolve_schematic_sidecar`] with the explicit-path argument named by the
/// caller.
fn resolve_schematic_sidecar_with(
    args: &Value,
    file_name: &str,
    explicit_key: &str,
) -> Option<PathBuf> {
    if let Some(p) = args.get(explicit_key).and_then(Value::as_str) {
        return Some(PathBuf::from(p));
    }
    // `layout_file_path` is not a fallback here. On `synth_export` it is the
    // placement sidecar, in board millimetres; read as a sheet layout it put
    // every symbol of a 92-part board at its PCB coordinates, in a pile in the
    // corner of an A4 page. The two files are separate arguments because they
    // are separate coordinate spaces, so a missing schematic path means
    // auto-layout, as the tool's description says.
    synth_layout::sidecar::SidecarKind::Schematic.resolve_str(file_name)
}

/// Resolve the PCB-placement sidecar from an explicit path or the
/// `<file_name>.placement.layout.toml` convention (with the deprecated
/// shared file as fallback).
///
/// Board millimetres, applied by `synth_place::place_with_sidecar`.
fn resolve_placement_sidecar(args: &Value, file_name: &str) -> Option<PathBuf> {
    if let Some(p) = args.get("layout_file_path").and_then(Value::as_str) {
        return Some(PathBuf::from(p));
    }
    synth_layout::sidecar::SidecarKind::Placement.resolve_str(file_name)
}

/// Migration notice for a design still carrying a deprecated shared
/// sidecar, if any. Returned to the agent so a schematic sidecar that is
/// being ignored is reported rather than silently dropped.
fn sidecar_migration_notice(file_name: &str) -> Option<String> {
    synth_layout::sidecar::SidecarKind::Schematic.migration_notice(Path::new(file_name))
}

/// Validate the render width, defaulting to 1600 px.
fn parse_width_px(args: &Value) -> Result<u32, String> {
    match args.get("width_px") {
        None => Ok(1600),
        Some(v) => v
            .as_u64()
            .filter(|w| (1..=8192).contains(w))
            .map(|w| w as u32)
            .ok_or_else(|| "width_px must be an integer in 1..=8192".to_string()),
    }
}

/// Where PNGs are written. `out_dir` wins; otherwise a real `file_path`
/// puts them beside the design. A source-only call writes no files and
/// relies on the inline image.
fn render_out_dir(args: &Value, file_name: &str) -> Option<PathBuf> {
    if let Some(d) = args.get("out_dir").and_then(Value::as_str) {
        return Some(PathBuf::from(d));
    }
    args.get("file_path").and_then(Value::as_str)?;
    let parent = Path::new(file_name)
        .parent()
        .filter(|p| !p.as_os_str().is_empty());
    Some(parent.unwrap_or_else(|| Path::new(".")).to_path_buf())
}

/// One rasterized schematic sheet.
struct RenderedSheet {
    name: String,
    width_px: u32,
    height_px: u32,
    png: Vec<u8>,
    png_path: Option<PathBuf>,
    visible_text: usize,
}

/// Export the schematic, plot it with `kicad-cli`, and rasterize every
/// sheet with the pinned deterministic renderer.
fn render_schematic(
    board: &synth_ir::Board,
    sidecar: Option<&Path>,
    width_px: u32,
    out_dir: Option<&Path>,
) -> Result<Vec<RenderedSheet>, String> {
    let export_dir = tempfile::tempdir().map_err(|e| format!("Could not create temp dir: {e}"))?;
    let svg_dir = tempfile::tempdir().map_err(|e| format!("Could not create temp dir: {e}"))?;

    let export = synth_kicad::export_schematic_only(board, export_dir.path(), sidecar)
        .map_err(|e| format!("Schematic export failed: {e}"))?;
    let svgs = synth_kicad::run_kicad_svg_export(&export.schematic_path, svg_dir.path())
        .map_err(|e| format!("{e}"))?;

    let mut sheets = Vec::with_capacity(svgs.len());
    for svg_path in svgs {
        let svg_bytes =
            std::fs::read(&svg_path).map_err(|e| format!("Could not read plotted SVG: {e}"))?;
        let rendered = synth_render::svg_to_png(&svg_bytes, width_px)
            .map_err(|e| format!("Rasterization failed: {e}"))?;
        let name = svg_path
            .file_stem()
            .map_or_else(|| "root".to_string(), |s| s.to_string_lossy().into_owned());
        let png_path = out_dir.and_then(|dir| {
            std::fs::create_dir_all(dir).ok()?;
            let p = dir.join(format!("{name}.schematic.png"));
            std::fs::write(&p, &rendered.png).ok()?;
            Some(p)
        });
        sheets.push(RenderedSheet {
            name,
            width_px: rendered.width_px,
            height_px: rendered.height_px,
            png: rendered.png,
            png_path,
            visible_text: synth_render::visible_text_count(&svg_bytes),
        });
    }
    Ok(sheets)
}

/// Serialize rendered sheets. With `inline`, each carries its PNG as base64;
/// `server.rs` promotes those into real MCP image content blocks.
fn sheets_to_json(sheets: &[RenderedSheet], inline: bool) -> Vec<Value> {
    use base64::Engine as _;
    sheets
        .iter()
        .map(|s| {
            let mut v = serde_json::json!({
                "name": s.name,
                "width_px": s.width_px,
                "height_px": s.height_px,
                "png_bytes": s.png.len(),
                "png_path": s.png_path.as_ref().map(|p| p.display().to_string()),
            });
            if inline {
                v["png_base64"] =
                    serde_json::json!(base64::engine::general_purpose::STANDARD.encode(&s.png));
            }
            v
        })
        .collect()
}

fn render_warnings(sheets: &[RenderedSheet]) -> Vec<String> {
    let omitted: usize = sheets.iter().map(|s| s.visible_text).sum();
    if omitted == 0 {
        Vec::new()
    } else {
        vec![format!(
            "{omitted} visible <text> element(s) were omitted: the renderer consults no fonts, \
             and KiCad draws schematic text as stroke-font paths, so this usually means a \
             non-KiCad element."
        )]
    }
}

fn is_blocking(d: &synth_diagnostics::Diagnostic) -> bool {
    d.severity.is_blocking()
}

fn execute_render_schematic(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let compiled = compile_design(args, default_registry)?;
    if let Some(d) = compiled.diagnostics.iter().find(|d| is_blocking(d)) {
        return Err(format!(
            "Cannot render: blocking diagnostic {} — {}",
            d.code,
            d.message.as_deref().unwrap_or("(no message)")
        ));
    }

    let width_px = parse_width_px(args)?;
    let sidecar = resolve_schematic_sidecar(args, &compiled.file_name);
    let out_dir = render_out_dir(args, &compiled.file_name);
    let sheets = render_schematic(
        &compiled.board,
        sidecar.as_deref(),
        width_px,
        out_dir.as_deref(),
    )?;
    let inline = args.get("inline").and_then(Value::as_bool).unwrap_or(true);

    Ok(serde_json::json!({
        "status": "ok",
        "renderer": synth_render::RENDERER_ID,
        "width_px": width_px,
        "sheets": sheets_to_json(&sheets, inline),
        "warnings": render_warnings(&sheets),
    }))
}

/// Baseline PNG + sidecar-JSON paths: an explicit `baseline_path`, else
/// `<design>.schematic-baseline.{png,json}` beside the design.
fn baseline_paths(args: &Value, file_name: &str) -> Result<(PathBuf, PathBuf), String> {
    if let Some(p) = args.get("baseline_path").and_then(Value::as_str) {
        let png = PathBuf::from(p);
        let json = png.with_extension("json");
        return Ok((png, json));
    }
    if args.get("file_path").and_then(Value::as_str).is_none() {
        return Err(
            "Provide 'baseline_path' (or 'file_path') so the baseline has a location".into(),
        );
    }
    let dir = Path::new(file_name)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let stem = Path::new(file_name)
        .file_stem()
        .map_or_else(|| "board".to_string(), |s| s.to_string_lossy().into_owned());
    Ok((
        dir.join(format!("{stem}.schematic-baseline.png")),
        dir.join(format!("{stem}.schematic-baseline.json")),
    ))
}

/// Drift above this percentage of changed *content* pixels is reported as
/// DRIFT. Comparing against content (the drawing) rather than the page keeps
/// a small real change from being diluted by blank paper.
const BASELINE_DRIFT_PCT: f64 = 2.0;

fn layout_fingerprint(board: &synth_ir::Board, sidecar: Option<&Path>) -> Result<String, String> {
    let layout = synth_layout::layout_with_sidecar(board, sidecar).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(&layout).unwrap_or_default();
    Ok(sha256_hex(&bytes))
}

fn source_fingerprint(source: &str) -> String {
    sha256_hex(source.as_bytes())
}

/// Compare the first rendered sheet against a stored baseline. Returns a
/// structured value in every case; "no_baseline" is a normal result.
fn compare_baseline(
    sheets: &[RenderedSheet],
    png_path: &Path,
    json_path: &Path,
) -> Result<Value, String> {
    if !png_path.exists() || !json_path.exists() {
        return Ok(serde_json::json!({
            "status": "no_baseline",
            "detail": "No stored baseline for this design; call synth_schematic_baseline with action=set first.",
        }));
    }
    let Some(current) = sheets.first() else {
        return Err("No rendered sheet to compare".into());
    };
    let before = std::fs::read(png_path)
        .map_err(|e| format!("Could not read baseline PNG '{}': {e}", png_path.display()))?;
    let meta: Value = std::fs::read_to_string(json_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);

    let diff = synth_render::diff_pngs(&before, &current.png)
        .map_err(|e| format!("Baseline diff failed: {e}"))?;
    let drift = diff.changed_pct_of_content > BASELINE_DRIFT_PCT;

    let baseline_renderer = meta["renderer"].as_str().unwrap_or("");
    let renderer_matches =
        baseline_renderer.is_empty() || baseline_renderer == synth_render::RENDERER_ID;

    Ok(serde_json::json!({
        "status": if drift { "drift" } else { "pass" },
        "changed_pct": diff.changed_pct,
        "changed_pct_of_content": diff.changed_pct_of_content,
        "changed_pixels": diff.changed_pixels,
        "content_pixels": diff.content_pixels,
        "changed_bbox": diff.changed_bbox,
        "threshold_pct_of_content": BASELINE_DRIFT_PCT,
        "baseline_png": png_path.display().to_string(),
        "baseline_renderer": baseline_renderer,
        "current_renderer": synth_render::RENDERER_ID,
        "renderer_matches": renderer_matches,
        "baseline_layout_fingerprint": meta["layout_fingerprint"].as_str(),
        "baseline_design_hash": meta["design_hash"].as_str(),
        "baseline_captured_at": meta["captured_at"].as_str(),
    }))
}

#[allow(clippy::too_many_lines)] // one linear validate-then-write pipeline
fn execute_schematic_baseline(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let action = args.get("action").and_then(Value::as_str).unwrap_or("set");
    let compiled = compile_design(args, default_registry)?;
    let (png_path, json_path) = baseline_paths(args, &compiled.file_name)?;

    if action == "clear" {
        let removed_png = std::fs::remove_file(&png_path).is_ok();
        let removed_json = std::fs::remove_file(&json_path).is_ok();
        return Ok(serde_json::json!({
            "status": "cleared",
            "removed_png": removed_png,
            "removed_json": removed_json,
        }));
    }

    if let Some(d) = compiled.diagnostics.iter().find(|d| is_blocking(d)) {
        return Err(format!(
            "Cannot baseline: blocking diagnostic {} — {}",
            d.code,
            d.message.as_deref().unwrap_or("(no message)")
        ));
    }

    let width_px = parse_width_px(args)?;
    let sidecar = resolve_schematic_sidecar(args, &compiled.file_name);
    let sheets = render_schematic(&compiled.board, sidecar.as_deref(), width_px, None)?;
    let source = get_source_from_args(args)?;
    let hash = design_hash_for(args, &compiled.file_name, &source, Some(&compiled.board));

    match action {
        "set" => {
            let Some(first) = sheets.first() else {
                return Err("No rendered sheet to store".into());
            };
            if let Some(parent) = png_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Could not create baseline dir: {e}"))?;
            }
            std::fs::write(&png_path, &first.png)
                .map_err(|e| format!("Could not write baseline PNG: {e}"))?;
            let meta = serde_json::json!({
                "schema_version": 1,
                "renderer": synth_render::RENDERER_ID,
                "width_px": first.width_px,
                "height_px": first.height_px,
                "sheet_name": first.name,
                "sheet_count": sheets.len(),
                "layout_fingerprint": layout_fingerprint(&compiled.board, sidecar.as_deref())?,
                "source_fingerprint": source_fingerprint(&source),
                "design_hash": hash.sha256,
                "captured_at": chrono::Utc::now().to_rfc3339(),
            });
            std::fs::write(
                &json_path,
                format!(
                    "{}\n",
                    serde_json::to_string_pretty(&meta).unwrap_or_default()
                ),
            )
            .map_err(|e| format!("Could not write baseline metadata: {e}"))?;
            let mut response = serde_json::json!({
                "status": "stored",
                "baseline_png": png_path.display().to_string(),
                "baseline_meta": json_path.display().to_string(),
                "width_px": first.width_px,
                "height_px": first.height_px,
                "sheet_count": sheets.len(),
                "warnings": render_warnings(&sheets),
                "design_hash": hash.sha256,
            });
            if sheets.len() > 1 {
                response["note"] = serde_json::json!(
                    "Baseline stored for the first sheet only; multi-sheet baselines are not tracked per sheet yet."
                );
            }
            Ok(response)
        }
        "compare" => {
            let mut result = compare_baseline(&sheets, &png_path, &json_path)?;
            let gate = match result["status"].as_str() {
                Some("pass") => Gate::pass("schematic_baseline"),
                Some("drift") => Gate::fail(
                    "schematic_baseline",
                    format!(
                        "{:.2}% of the drawing changed (threshold {BASELINE_DRIFT_PCT}%)",
                        result["changed_pct_of_content"]
                            .as_f64()
                            .unwrap_or(f64::NAN)
                    ),
                ),
                _ => Gate::blocked(
                    "schematic_baseline",
                    "no stored baseline to compare against",
                ),
            }
            .with_evidence(json_path.display().to_string());
            attach_gates(&mut result, vec![design_gate(&compiled.board), gate], &hash);
            if args
                .get("inline_diff")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                && let Some(first) = sheets.first()
            {
                use base64::Engine as _;
                result["png_base64"] =
                    serde_json::json!(base64::engine::general_purpose::STANDARD.encode(&first.png));
            }
            Ok(result)
        }
        other => Err(format!(
            "Unknown baseline action '{other}'; expected 'set', 'compare', or 'clear'"
        )),
    }
}

/// Inspect the layout for the failure modes the rendered image exposes and
/// return ready-to-apply `synth_mutate_layout` ops for them.
///
/// The readability rules (`E-SYNTH-SCHEM-011`/`012`) already detect a blank
/// sheet and colliding text, but a rule code is not an action. This turns
/// each detectable defect into the op that fixes it, so an agent that *sees*
/// a bad sheet can repair it without inventing coordinates.
fn repair_hints(layout: &synth_layout::Layout, board: &synth_ir::Board) -> Vec<Value> {
    let mut hints = Vec::new();

    // --- E-SYNTH-SCHEM-012: content covers only a corner of the page. -----
    // The correct repair is a smaller sheet, not a stretched layout: a
    // three-part design on A4 is a page-size mismatch. The auto-layout
    // already knows which sheet fits (`fit_sheet_size`), so the hint is the
    // op that applies it. Spreading parts to fill the page only pushes
    // wires across blank paper.
    // The drawing, including Reference/Value fields and what parts draw past
    // their bodies, sizes both the ratio and the target page, the way the ERC
    // rule and `fit_sheet` do.
    if let Some((min_x, max_x, min_y, max_y)) = synth_layout::drawing_bounds(board, layout) {
        let (sheet_w, sheet_h) = layout.sheet_size.dims_mm();
        let content_w = (max_x - min_x).max(0.0);
        let content_h = (max_y - min_y).max(0.0);
        if sheet_w > 0.0 && sheet_h > 0.0 {
            let ratio = content_w * content_h / (sheet_w * sheet_h);
            let fitted = synth_layout::fit_sheet_size_any(min_x, max_x, min_y, max_y);
            let (fit_w, fit_h) = fitted.dims_mm();
            if ratio < 0.45 && (fit_w < sheet_w || fit_h < sheet_h) {
                hints.push(serde_json::json!({
                    "finding": "E-SYNTH-SCHEM-012",
                    "problem": format!(
                        "content covers only {:.0}% of the {sheet_w:.0}×{sheet_h:.0} mm sheet \
                         and would fit {fitted:?} ({fit_w:.0}×{fit_h:.0} mm)",
                        ratio * 100.0
                    ),
                    "suggested_op": { "kind": "fit_sheet", "grow": false }
                }));
            }
        }
    }

    // --- Signal flow: a chain of 3+ parts in a narrow x band reads as a
    // pile, not as input → chain → output. Suggest the left-to-right row.
    if let Some(hint) = row_flow_hint(layout) {
        hints.push(hint);
    }

    hints
}

/// Row tolerance (mm) for [`row_flow_hint`]: parts whose centres are this
/// close in y read as sharing a row.
const ROW_ALIGN_TOL_MM: f64 = 2.54;
/// [`row_flow_hint`] only fires for small designs: putting a large board's
/// every part into one row is not a repair.
const ROW_HINT_MAX_PARTS: usize = 8;
/// Below this vertical spread (mm) the parts already read as one band.
const ROW_HINT_MIN_Y_SPAN_MM: f64 = 25.0;

/// Suggest `distribute_row` when a small design's parts do not share rows
/// — a column, a diagonal staircase, or any scatter where no row holds more
/// than half the parts. That is the visual signature of a pile rather than a
/// left-to-right signal path.
///
/// Measuring row sharing, not the x/y span ratio, is what catches the
/// diagonal case: a staircase is as wide as it is tall, so a
/// "narrow-and-tall" test never saw it.
fn row_flow_hint(layout: &synth_layout::Layout) -> Option<Value> {
    let placed: Vec<(u32, f64, f64)> = layout
        .components
        .iter()
        .map(|p| (p.id.0, p.center_mm.0, p.center_mm.1))
        .collect();
    if placed.len() < 3 || placed.len() > ROW_HINT_MAX_PARTS {
        return None;
    }
    let span = |axis: fn(&(u32, f64, f64)) -> f64| {
        placed.iter().map(axis).fold(f64::NEG_INFINITY, f64::max)
            - placed.iter().map(axis).fold(f64::INFINITY, f64::min)
    };
    let x_span = span(|p| p.1);
    let y_span = span(|p| p.2);
    if y_span < ROW_HINT_MIN_Y_SPAN_MM {
        return None;
    }
    // Largest set of parts sharing a row with any one part.
    let max_row = placed
        .iter()
        .map(|a| {
            placed
                .iter()
                .filter(|b| (a.2 - b.2).abs() <= ROW_ALIGN_TOL_MM)
                .count()
        })
        .max()
        .unwrap_or(0);
    if max_row * 2 > placed.len() {
        return None;
    }

    // Signal order follows the arrangement's dominant axis: a column reads
    // top to bottom, a wide staircase left to right; the other axis breaks
    // ties.
    let mut ordered = placed.clone();
    if y_span > x_span {
        ordered.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)));
    } else {
        ordered.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)));
    }
    let ids: Vec<u32> = ordered.iter().map(|p| p.0).collect();
    // A schematic never has the 2^53 components f64 conversion would need to
    // be lossy; the count is bounded by the drawing.
    #[allow(clippy::cast_precision_loss)]
    let count = placed.len() as f64;
    let centroid_y = placed.iter().map(|p| p.2).sum::<f64>() / count;
    Some(serde_json::json!({
        "finding": "signal-flow",
        "problem": format!(
            "{} components span {:.0} mm vertically and {:.0} mm horizontally with at most \
             {max_row} sharing a row — a pile rather than a left-to-right signal path",
            placed.len(), y_span, x_span
        ),
        "suggested_op": {
            "kind": "distribute_row",
            "ids": ids,
            "y_mm": (centroid_y * 100.0).round() / 100.0,
        }
    }))
}

fn execute_review_schematic(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let compiled = compile_design(args, default_registry)?;
    let file_name = compiled.file_name.clone();

    let mut diagnostics = compiled.diagnostics;
    diagnostics.extend(synth_validate::run_erc(&compiled.board, &file_name));

    let sidecar_path = resolve_schematic_sidecar(args, &file_name);
    let layout = synth_layout::layout_with_sidecar(&compiled.board, sidecar_path.as_deref())
        .map_err(|e| e.to_string())?;
    let sheets_layout = synth_layout::sheets::layout_sheets(
        &compiled.board,
        layout.clone(),
        sidecar_path.as_deref(),
    );
    let mut schem = synth_kicad::check_schem_erc_sheets(&compiled.board, &sheets_layout);
    synth_kicad::attach_schem_erc_locations(&mut schem, &compiled.board, &file_name);
    diagnostics.extend(schem);

    let error_count = diagnostics.iter().filter(|d| is_blocking(d)).count();
    let warning_count = diagnostics
        .iter()
        .filter(|d| d.severity == synth_diagnostics::Severity::Warning)
        .count();
    let readability: Vec<&synth_diagnostics::Diagnostic> = diagnostics
        .iter()
        .filter(|d| d.code.starts_with("E-SYNTH-SCHEM-"))
        .collect();

    let width_px = parse_width_px(args)?;
    let sidecar = resolve_schematic_sidecar(args, &file_name);
    let out_dir = render_out_dir(args, &file_name);
    let inline = args.get("inline").and_then(Value::as_bool).unwrap_or(true);
    let sheets = render_schematic(
        &compiled.board,
        sidecar.as_deref(),
        width_px,
        out_dir.as_deref(),
    )?;

    let baseline = if args
        .get("compare_baseline")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let (png_path, json_path) = baseline_paths(args, &file_name)?;
        Some(compare_baseline(&sheets, &png_path, &json_path)?)
    } else {
        None
    };

    Ok(serde_json::json!({
        "status": if error_count == 0 { "ok" } else { "error" },
        "is_clean": error_count == 0,
        "error_count": error_count,
        "warning_count": warning_count,
        "readability_findings": readability,
        "repair_hints": repair_hints(&layout, &compiled.board),
        // Every recorded exception to a reference module, in one list the
        // reviewer reads first (also E-SYNTH-MODULE-009 in `diagnostics`).
        "module_deviations": compiled
            .board
            .modules
            .iter()
            .flat_map(|m| m.deviations.iter().map(move |d| serde_json::json!({
                "module": m.name,
                "instance": d.instance,
                "param": d.param,
                "value": d.value,
                "reason": d.reason,
            })))
            .collect::<Vec<_>>(),
        "diagnostics": diagnostics,
        "layout": {
            "sheet_size": format!("{:?}", layout.sheet_size),
            "sheet_dims_mm": layout.sheet_size.dims_mm(),
            "components": layout.components.len(),
            "wires": layout.wires.len(),
            "net_labels": layout.net_labels.len(),
            "power_flags": layout.power_flags.len(),
            "junctions": layout.junctions.len(),
            "groups": layout.group_boxes.iter().map(|g| g.group.clone()).collect::<Vec<_>>(),
        },
        "render": {
            "renderer": synth_render::RENDERER_ID,
            "width_px": width_px,
            "sheets": sheets_to_json(&sheets, inline),
            "warnings": render_warnings(&sheets),
        },
        "baseline": baseline,
    }))
}

/// Lower-is-better route-quality key (`RouteReport::layout_cost`).
type RouteCost = (u8, usize, usize, usize, u64);

/// The placement search's budget in seconds, from the call. Absent, null or `0`
/// is the default, as `router_timeout_secs: 0` is "no override"; anything that
/// is not a whole, non-negative number of seconds is refused instead of being
/// quietly replaced by the default.
fn place_route_budget_secs(args: &Value) -> Result<u64, String> {
    match &args["place_route_budget_secs"] {
        Value::Null => Ok(0),
        value => value.as_u64().ok_or_else(|| {
            format!("place_route_budget_secs must be a whole number of seconds, not {value}")
        }),
    }
}

/// What the placement search did, for the export result, so a search the budget
/// cut short is not mistaken for one that routed every candidate.
fn placement_search_report(
    routed: usize,
    total: usize,
    truncated_by_budget: bool,
    hard_net_pass: &str,
    budget: &synth_router::search_budget::SearchBudget,
) -> Value {
    serde_json::json!({
        "candidates_routed": routed,
        "candidates_total": total,
        "truncated_by_budget": truncated_by_budget,
        "hard_net_pass": hard_net_pass,
        "budget_secs": budget.total().as_secs(),
        "elapsed_secs": budget.elapsed().as_secs(),
    })
}

/// Route each candidate placement and return the one that routes best, with a
/// report of what the search did.
///
/// `None` means "keep the export's own choice": there is one candidate, or the
/// engine is unavailable, so the opt-in flag never turns a valid export into a
/// failure. Every routing run is capped at what is left of `budget`, with the
/// final route's share kept back. Mirrors the CLI's `--place-route-iterate`.
fn select_placement_by_route(
    board: &synth_ir::Board,
    sidecars: &synth_kicad::Sidecars,
    args: &Value,
    engine: synth_router::RouterEngine,
    budget: &mut synth_router::search_budget::SearchBudget,
) -> Result<(Option<synth_place::Placement>, Value), String> {
    let candidates = synth_kicad::placement_candidates(board, sidecars)
        .map_err(|e| format!("could not enumerate placement candidates: {e}"))?;
    if candidates.len() < 2 {
        let report = placement_search_report(0, candidates.len(), false, "not_needed", budget);
        return Ok((None, report));
    }
    // A run is never given longer than the router's own timeout.
    let requested = routing_request(args, engine).limits.wall_clock;
    let Some(search) = synth_router::search_budget::route_candidates(
        &candidates,
        budget,
        requested,
        |candidate, index, clock| {
            evaluate_candidate_mcp(board, sidecars, args, engine, candidate, index, clock)
        },
    )?
    else {
        let report = placement_search_report(0, candidates.len(), false, "not_run", budget);
        return Ok((None, report));
    };
    let (routed, total, mut truncated) = (search.routed, search.total, search.cut_short);
    let mut best = search.best;

    // Hardest-net grouping, as the CLI loop does: pull each hard net's parts
    // toward the component carrying most of its pins and keep it if better. It
    // is one more routing run, so it gets what is left, or is skipped.
    let mut hard_net_pass = "not_needed";
    if let Some((best_cost, _, order)) = best.clone()
        && !order.is_empty()
    {
        let hints = synth_place::hard_net_proximity_hints(board, &order);
        if !hints.is_empty() {
            if let Some(limit) = budget.candidate_limit(requested) {
                hard_net_pass = "run";
                let hinted = synth_place::with_hard_net_hints(board, &hints);
                if let Ok(grouped) = synth_kicad::placement_candidates(&hinted, sidecars)
                    && let Some(candidate) = grouped.into_iter().next()
                {
                    let began = std::time::Instant::now();
                    let evaluated = evaluate_candidate_mcp(
                        board,
                        sidecars,
                        args,
                        engine,
                        &candidate,
                        usize::MAX,
                        budget.run_clock(limit),
                    )?;
                    budget.note_run(began.elapsed());
                    match evaluated {
                        synth_router::search_budget::Attempt::Routed(evaluated) => {
                            if evaluated.cost < best_cost {
                                best = Some((evaluated.cost, candidate, order));
                            }
                        }
                        synth_router::search_budget::Attempt::NoTime => {
                            hard_net_pass = "skipped_for_budget";
                            truncated = true;
                        }
                        synth_router::search_budget::Attempt::EngineUnavailable => {}
                    }
                }
            } else {
                hard_net_pass = "skipped_for_budget";
                truncated = true;
            }
        }
    }
    let report = placement_search_report(routed, total, truncated, hard_net_pass, budget);
    Ok((best.map(|(_, placement, _)| placement), report))
}

/// Export `candidate` to a scratch directory and route it, returning the route
/// cost and the report's recommended net order, or says that the engine is
/// unavailable or that the export left no time to route.
fn evaluate_candidate_mcp(
    board: &synth_ir::Board,
    sidecars: &synth_kicad::Sidecars,
    args: &Value,
    engine: synth_router::RouterEngine,
    candidate: &synth_place::Placement,
    index: usize,
    clock: synth_router::search_budget::RunClock,
) -> Result<synth_router::search_budget::Attempt<RouteCost>, String> {
    // The clock started before this export, so the router gets what the export
    // left of the run's limit, and is not started when too little is left.
    let scratch = std::env::temp_dir().join(format!(
        "synth-mcp-place-route-{}-{index}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    let res = synth_kicad::export_with_placement(board, &scratch, sidecars, candidate, false)
        .map_err(|e| format!("candidate export failed: {e}"))?;
    let Some(router_secs) = clock.router_timeout_secs() else {
        let _ = std::fs::remove_dir_all(&scratch);
        return Ok(synth_router::search_budget::Attempt::NoTime);
    };
    let mut request = routing_request(args, engine);
    request.ground_nets = synth_drc::ground_net_names(board);
    request.return_via_critical_nets = Some(synth_drc::return_path_critical_net_names(board));
    request.return_via_medium_nets = synth_drc::return_path_medium_net_names(board);
    request.limits = request.limits.with_wall_clock(router_secs);
    request.board_path.clone_from(&res.pcb_path);
    request.out_dir.clone_from(&res.out_dir);
    request.stem = synth_router::sanitize_stem(&board.name);
    request.use_board_floor(board);
    request.use_board_layers(board.layers);
    // Each candidate is scored by routing it, so it has to be routed the way
    // the board asked: without the escape intent a declared `escape { off }`
    // or a chosen method would change the winner.
    request.use_board_escapes(board);
    request.use_board_overrides(board);
    request.use_board_layer_pins(board);
    request.use_board_diff_pairs(board);
    request.routing_rules = Some(synth_router::RoutingRules::for_board(board));
    // Granting only. Reporting belongs to the run the caller keeps: this is
    // reached from `select_placement_by_route` inside `execute_export`, which
    // grants again for the chosen placement and puts any unmet requirement in
    // its own payload. Saying it once per candidate would say it N times.
    let _ = request.use_board_process_requirements(board);
    request.input_hash = sha256_of(&res.pcb_path);
    request.preserve_baseline().map_err(|f| f.to_string())?;
    let report = synth_router::route(&request);
    let _ = std::fs::remove_dir_all(&scratch);
    if report.state == synth_router::RouteState::RouterUnavailable {
        return Ok(synth_router::search_budget::Attempt::EngineUnavailable);
    }
    Ok(synth_router::search_budget::Attempt::Routed(
        synth_router::search_budget::Evaluated {
            cost: report.layout_cost(),
            order: report.recommended_routing_order.clone(),
        },
    ))
}

/// Signal/power-integrity rules run on the routed board, read back from disk.
fn routed_signal_integrity(board: &synth_ir::Board, pcb_path: &Path) -> synth_drc::Findings {
    // A delivered board that cannot be read must not look clean: a consumer
    // reading `signal_integrity_blocking`/`drc_clean` cannot tell "checked,
    // nothing found" from "never checked" if the failure is swallowed. Report
    // it as a blocking finding so it clears `drc_clean` and blocks a release.
    let text = match std::fs::read_to_string(pcb_path) {
        Ok(text) => text,
        Err(error) => {
            return synth_drc::Findings {
                violations: vec![synth_drc::unreadable_routed_board(
                    pcb_path,
                    &error.to_string(),
                )],
                notes: Vec::new(),
            };
        }
    };
    let routed = match synth_router::pcb_read::PcbBoard::parse(&text) {
        Ok(routed) => routed,
        Err(error) => {
            return synth_drc::Findings {
                violations: vec![synth_drc::unreadable_routed_board(
                    pcb_path,
                    &error.to_string(),
                )],
                notes: Vec::new(),
            };
        }
    };
    let net_of = |code: Option<u32>| -> Option<synth_ir::NetId> {
        let name = routed.nets.get(&code?)?;
        board
            .nets
            .iter()
            .find(|net| net.name == *name)
            .map(|net| net.id)
    };
    // Every copper layer Synth writes, In5/In6 included (see the CLI's
    // `pcb_layer`).
    let layer =
        |name: &str| synth_geometry::Layer::from_name(name).unwrap_or(synth_geometry::Layer::Top);
    let segments = routed
        .segments
        .iter()
        .filter_map(|segment| {
            Some(synth_pcb::Segment {
                net: net_of(segment.net)?,
                layer: layer(&segment.layer),
                start: synth_geometry::Point::new(segment.start.x_nm, segment.start.y_nm),
                end: synth_geometry::Point::new(segment.end.x_nm, segment.end.y_nm),
                width_nm: segment.width_nm,
            })
        })
        .collect();
    let vias = routed
        .vias
        .iter()
        .filter_map(|via| {
            Some(synth_pcb::Via {
                net: net_of(via.net)?,
                at: synth_geometry::Point::new(via.at.x_nm, via.at.y_nm),
                drill_nm: via.drill_nm,
                pad_diameter_nm: via.size_nm,
            })
        })
        .collect();
    let routing = synth_pcb::Routing {
        segments,
        vias,
        ..synth_pcb::Routing::default()
    };
    let profile = synth_drc::ManufacturerProfile::for_board(board);
    let stackup = synth_geometry::StackupProfile::for_board(board);
    let mut findings = synth_drc::Findings {
        violations: synth_drc::check_signal_integrity(board, &routing, &profile, Some(&stackup)),
        notes: Vec::new(),
    };
    findings
        .violations
        .extend(synth_drc::voltage_clearance::check_voltage_clearance(
            board, &routed, &profile,
        ));
    let plane = synth_drc::plane_split::check_plane_split(board, &routed);
    findings.violations.extend(plane.violations);
    findings.notes.extend(plane.notes);
    let relief = synth_drc::thermal_relief::check_thermal_reliefs(board, &routed);
    findings.violations.extend(relief.violations);
    findings.notes.extend(relief.notes);
    findings
}

/// Whether an export is a release: routed, no blocking signal-integrity
/// finding, and no part exported with a synthesized footprint. A draft
/// export (`allow_incomplete`) may carry any of these, and says so.
fn export_release_ready(
    route_complete: bool,
    si_blocking: usize,
    unfootprinted: &[String],
) -> bool {
    route_complete && si_blocking == 0 && unfootprinted.is_empty()
}

fn execute_export(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    // Long by design: one linear arg-parse + compile + export
    // pipeline per tool keeps the MCP surface reviewable in one
    // place (same rationale as `list_tools` below).
    #![allow(clippy::too_many_lines)]
    let source = get_source_from_args(args).map_err(|e| refusal(Some("source"), e))?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");
    let out_dir_str = args["out_dir"]
        .as_str()
        .or_else(|| args["out"].as_str())
        .ok_or_else(|| {
            refusal(
                Some("out_dir"),
                "Missing required parameter 'out_dir' (or 'out')",
            )
        })?;
    let out_dir = PathBuf::from(out_dir_str);

    // An imported project carries the board's copper beside its source.
    // Reading it before the export refuses a bad sidecar before anything
    // is written.
    let copper_path = synth_kicad::copper::sidecar_path_for(Path::new(file_name));
    let copper_sidecar = copper_path
        .is_file()
        .then(|| synth_kicad::copper::CopperSidecar::load(&copper_path))
        .transpose()
        .map_err(|e| refusal(Some("file_path"), e.to_string()))?;

    // Everything up to the export call is validation: a failure there is a
    // refusal, and nothing has been written to `out_dir`.
    let parse = synth_parser::parse(&source, file_name.to_string());
    let ast = parse
        .ast
        .ok_or_else(|| refusal(Some("source"), "Parse failed"))?;
    let loader = synth_ir::FsImportLoader {
        root: PathBuf::from("."),
    };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    if resolved
        .diagnostics
        .iter()
        .any(|d| d.severity.is_blocking())
    {
        return Err(refusal(
            Some("source"),
            "Compilation failed during import resolution; export aborted",
        ));
    }
    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| refusal(Some("registry_path"), format!("Registry error: {e}")))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    if lowered.diagnostics.iter().any(|d| d.severity.is_blocking()) {
        return Err(refusal(
            Some("source"),
            "Compilation produced blocking diagnostics; export aborted",
        ));
    }
    let board = lowered
        .board
        .ok_or_else(|| refusal(Some("source"), "Lowering failed"))?;
    let design_hash = design_hash_for(args, file_name, &source, Some(&board));

    // Copper comes from the external router and is installed only when it
    // passes independent validation. A board that is not fabrication-ready
    // is emitted only as an explicitly requested draft; the default is a
    // release gate.
    let allow_incomplete = args["allow_incomplete"].as_bool().unwrap_or(false);
    // R15.9, as in the CLI: a part whose footprint is not in the KiCad library
    // would export with a bounding-box guess for its pads, which is not
    // fabricable. Only an explicit draft may carry one.
    let unfootprinted = synth_layout::kicad_footprint_loader::parts_without_real_footprint(&board);
    let footprints_gate = if unfootprinted.is_empty() {
        Gate::pass("footprints")
    } else {
        Gate::fail(
            "footprints",
            format!("no real KiCad footprint for: {}", unfootprinted.join(", ")),
        )
    }
    .with_evidence("parts_without_real_footprint");
    if !unfootprinted.is_empty() && !allow_incomplete {
        let mut payload = serde_json::json!({
            "error_code": "E-SYNTH-EXPORT-001",
            "parts_without_real_footprint": unfootprinted,
            "hint": format!(
                "These parts have no real .kicad_mod footprint and would export with a synthesized \
                 bounding-box footprint: {}. Run synth_resolve_footprints and name a footprint the \
                 KiCad library ships, import a real one, or set allow_incomplete=true for an \
                 explicitly labelled draft.",
                unfootprinted.join(", ")
            ),
            "outcome": Outcome::refused(
                Some("allow_incomplete"),
                "parts without a real footprint; nothing was written",
            )
            .to_value(),
        });
        let mut gates = vec![design_gate(&board), footprints_gate];
        gates.extend(after_failure_gates(
            &["routing", "kicad_drc", "signal_integrity"],
            "footprints",
        ));
        attach_gates(&mut payload, gates, &design_hash);
        return Ok(payload);
    }
    // Two sidecars, two coordinate spaces: board millimetres drive the PCB
    // placer, sheet millimetres drive the schematic. Resolving one file for
    // both is what made an exported PDF disagree with the rendered preview,
    // so they are resolved independently here.
    let placement_sidecar = resolve_placement_sidecar(args, file_name);
    let schematic_sidecar =
        resolve_schematic_sidecar_with(args, file_name, "schematic_layout_file_path");

    let sidecars = synth_kicad::Sidecars {
        schematic: schematic_sidecar.clone(),
        placement: placement_sidecar.clone(),
        copper: copper_path.is_file().then_some(copper_path.clone()),
    };
    let engine = resolve_router_for(args, &board).map_err(|e| refusal(Some("router"), e))?;

    // Opt-in place→route→re-place: route the candidate placements and keep the
    // one that routes best, then install it for the real export. Falls back to
    // the normal choice when there is one candidate or the engine is down.
    // The budget is checked for a bad value whether or not the search runs, so a
    // typo is not silently ignored; it starts when the search does.
    let budget_secs =
        place_route_budget_secs(args).map_err(|e| refusal(Some("place_route_budget_secs"), e))?;
    let mut search_budget = None;
    let mut placement_search = None;
    let chosen = if args["place_route_iterate"].as_bool().unwrap_or(false) {
        let mut budget = synth_router::search_budget::SearchBudget::start(budget_secs);
        let (placement, report) =
            select_placement_by_route(&board, &sidecars, args, engine, &mut budget)
                .map_err(|e| refusal(None, e))?;
        placement_search = Some(report);
        search_budget = Some(budget);
        placement
    } else {
        None
    };

    // synth_export has no PnP switch; keep pnp.csv in the package it returns.
    let res = match &chosen {
        Some(placement) => {
            synth_kicad::export_with_placement(&board, &out_dir, &sidecars, placement, true)
        }
        None => synth_kicad::export_with_sidecars(&board, &out_dir, &sidecars, true),
    }
    .map_err(|e| {
        // The exporter may have written some files before it failed.
        let mut outcome = Outcome::new();
        outcome.unconfirmed(&out_dir, format!("export failed part-way: {e}"));
        write_phase_error(outcome, format!("Export failed: {e}"))
    })?;

    // From here on files exist in `out_dir`; every exit reports them.
    let mut outcome = Outcome::new();
    record_export_artifacts(&mut outcome, &res);
    outcome.apply(serde_json::json!({ "item": "kicad_project" }));
    let mut gates = vec![design_gate(&board), footprints_gate];

    let mut request = routing_request(args, engine);
    request.ground_nets = synth_drc::ground_net_names(&board);
    request.return_via_critical_nets = Some(synth_drc::return_path_critical_net_names(&board));
    request.return_via_medium_nets = synth_drc::return_path_medium_net_names(&board);
    // The final route counts against the search budget: it gets what is left, or
    // is not started when nothing is.
    if let Some(budget) = &search_budget {
        let Some(limit) = budget.final_limit(request.limits.wall_clock) else {
            let mut payload = serde_json::json!({
                "status": "placement_search_out_of_budget",
                "routing_status": "not_run",
                "reason": "The placement search used the whole place_route_budget_secs, so the final route was not started",
                "placement_search": placement_search,
                "hint": "Raise place_route_budget_secs or use fewer candidates, then retry."
            });
            gates.extend(not_run_gates(
                &["routing", "kicad_drc", "signal_integrity"],
                "the placement search used the whole budget",
            ));
            outcome.fail(
                serde_json::json!({ "item": "routing" }),
                "not started: the placement search used the whole budget",
            );
            outcome.skip(serde_json::json!({ "item": "signal_integrity" }));
            outcome.skip(serde_json::json!({ "item": "aesthetic_findings" }));
            finish_export_payload(&mut payload, gates, &design_hash, &out_dir, outcome);
            return Err(payload.to_string());
        };
        request.limits = request.limits.with_wall_clock(limit.as_secs());
    }
    request.board_path.clone_from(&res.pcb_path);
    request.out_dir.clone_from(&res.out_dir);
    request.stem = synth_router::sanitize_stem(&board.name);
    request.use_board_floor(&board);
    request.use_board_layers(board.layers);
    request.use_board_escapes(&board);
    request.use_board_overrides(&board);
    request.use_board_layer_pins(&board);
    request.use_board_diff_pairs(&board);
    request.routing_rules = Some(synth_router::RoutingRules::for_board(&board));
    let process_warnings = grant_processes(&mut request, &board);
    request.input_hash = sha256_of(&res.pcb_path);
    let mut copper_report = None;
    let routing = if let Some(sidecar) = &copper_sidecar {
        let un_routed = std::fs::read_to_string(&res.pcb_path)
            .map_err(|e| format!("could not read the exported board back: {e}"))?;
        let exported_parts: std::collections::BTreeMap<String, String> = board
            .components
            .iter()
            .filter_map(|component| {
                component
                    .part
                    .as_ref()
                    .map(|part| (component.refdes.clone(), part.id.as_str().to_string()))
            })
            .collect();
        let merged = sidecar
            .merge(&un_routed, &exported_parts)
            .map_err(|e| format!("copper sidecar could not be merged: {e}"))?;
        request.preserve_baseline().map_err(|f| f.to_string())?;
        std::fs::write(&res.pcb_path, &merged.text)
            .map_err(|e| format!("could not write the board with its copper: {e}"))?;
        if let Ok(written) = crate::outcome::hash_written(&res.pcb_path) {
            outcome.wrote(written);
        }
        copper_report = Some(merged.report);
        // The copper is the board's own, validated by the same independent
        // checks a routed candidate faces. No engine runs over it.
        synth_router::route_imported(&request)
    } else {
        request.preserve_baseline().map_err(|f| f.to_string())?;
        synth_router::route(&request)
    };

    let route_complete = routing.is_fabrication_ready();
    if !route_complete && !allow_incomplete {
        let mut payload = with_process_warnings(route_report_payload(&routing), &process_warnings);
        if let Some(search) = &placement_search {
            payload["placement_search"] = search.clone();
        }
        payload["hint"] = serde_json::Value::String(format!(
            "The board is not fabrication-ready. Fix the findings in the routing run \
             record and retry, or set allow_incomplete=true to emit an explicitly \
             labelled draft. The un-routed baseline is preserved at {}.",
            request.baseline_path().display()
        ));
        if let Some(report) = &copper_report {
            payload["copper"] = serde_json::json!(report);
        }
        gates.extend(route_gates(&routing, None));
        outcome.fail(
            serde_json::json!({ "item": "routing" }),
            format!(
                "the route is not fabrication-ready (state {})",
                routing.state.as_str()
            ),
        );
        outcome.skip(serde_json::json!({ "item": "signal_integrity" }));
        outcome.skip(serde_json::json!({ "item": "aesthetic_findings" }));
        finish_export_payload(&mut payload, gates, &design_hash, &out_dir, outcome);
        return Ok(payload);
    }
    if route_complete {
        outcome.apply(serde_json::json!({ "item": "routing" }));
    } else {
        outcome.fail(
            serde_json::json!({ "item": "routing" }),
            format!(
                "draft: the route is not fabrication-ready (state {})",
                routing.state.as_str()
            ),
        );
    }
    if let Some(delivered) = routing.artifacts.delivered.as_ref()
        && *delivered != res.pcb_path
        && let Ok(written) = crate::outcome::hash_written(delivered)
    {
        outcome.wrote(written);
    }

    // Signal/power integrity on the routed copper: the rules kicad-cli cannot
    // see. Blocking findings stop a release export, exactly as in the CLI path.
    // Read the delivered board, not the input export path.
    let delivered = routing
        .artifacts
        .delivered
        .clone()
        .unwrap_or_else(|| res.pcb_path.clone());
    let signal_integrity = routed_signal_integrity(&board, &delivered);
    let si_blocking = signal_integrity
        .violations
        .iter()
        .filter(|violation| violation.is_blocking())
        .count();
    if si_blocking > 0 && !allow_incomplete {
        let mut payload = route_report_payload(&routing);
        payload["signal_integrity"] = serde_json::json!(&signal_integrity.violations);
        payload["signal_integrity_notes"] = serde_json::json!(&signal_integrity.notes);
        if let Some(report) = &copper_report {
            payload["copper"] = serde_json::json!(report);
        }
        payload["hint"] = serde_json::Value::String(format!(
            "The routed board has {si_blocking} blocking signal/power-integrity finding(s). \
             Fix the routing, or set allow_incomplete=true for an explicitly labelled draft."
        ));
        gates.extend(route_gates(&routing, Some(&signal_integrity.violations)));
        outcome.fail(
            serde_json::json!({ "item": "signal_integrity" }),
            format!("{si_blocking} blocking finding(s)"),
        );
        outcome.skip(serde_json::json!({ "item": "aesthetic_findings" }));
        finish_export_payload(&mut payload, gates, &design_hash, &out_dir, outcome);
        return Ok(payload);
    }
    outcome.apply(serde_json::json!({ "item": "signal_integrity" }));

    // Aesthetic schematic ERC over the same layout the exporter used:
    // surfaced to the agent so it can repair readability regressions
    // in the same closed loop as electrical ERC findings. Per-sheet
    // on §P26 split boards.
    //
    // Built from the *schematic* sidecar, not the bare auto-layout: the
    // findings must describe the sheet that is actually written, or an
    // agent chases warnings that name sheets and components the exported
    // file does not contain.
    let aesthetic = {
        let global = synth_layout::layout_with_sidecar(&board, schematic_sidecar.as_deref())
            .map_err(|e| e.to_string())?;
        let sheets =
            synth_layout::sheets::layout_sheets(&board, global, schematic_sidecar.as_deref());
        let mut found = synth_kicad::check_schem_erc_sheets(&board, &sheets);
        // Whole diagnostics, not just `{code, title}`: a title alone
        // ("decoupling capacitor separation") does not say *which*
        // capacitor, so an agent cannot act on it. `attach_locations`
        // resolves a source span through the entity each rule names.
        synth_kicad::attach_schem_erc_locations(&mut found, &board, file_name);
        found
    };

    // The result carries a bounded, fair sample of the schematic findings and
    // the count of every code; the whole list is written beside the export so an
    // agent can read the rest, in parts, and is told when the sample is short.
    let capped = crate::findings::cap(
        &aesthetic,
        crate::findings::PER_CODE,
        crate::findings::MAX_TOTAL,
        crate::findings::MAX_BYTES,
    );
    let findings_path = out_dir.join("aesthetic_findings.json");
    let findings_path = write_verified(
        &mut outcome,
        &findings_path,
        serde_json::to_string_pretty(&aesthetic)
            .unwrap_or_default()
            .as_bytes(),
    )
    .then(|| findings_path.display().to_string());
    if findings_path.is_some() {
        outcome.apply(serde_json::json!({ "item": "aesthetic_findings" }));
    }
    gates.extend(route_gates(&routing, Some(&signal_integrity.violations)));
    gates.push(
        diagnostics_gate("schematic_readability", &aesthetic)
            .with_evidence("aesthetic_findings_path"),
    );

    let mut result = serde_json::json!({
        "status": if route_complete { "success" } else { "draft_incomplete" },
        "release_ready": export_release_ready(route_complete, si_blocking, &unfootprinted),
        "parts_without_real_footprint": unfootprinted,
        "route_complete": route_complete,
        "signal_integrity": signal_integrity.violations,
        "signal_integrity_notes": signal_integrity.notes,
        "signal_integrity_blocking": si_blocking,
        "routing": routing,
        "warning": if route_complete && unfootprinted.is_empty() { serde_json::Value::Null } else if unfootprinted.is_empty() { serde_json::json!("DRAFT ONLY: the board is not fabrication-ready. Review the routing run record and manually complete the PCB before any fabrication use.") } else { serde_json::json!(format!("DRAFT ONLY: these parts have no real KiCad footprint, so their pads are a guess: {}. A release export would have been refused (E-SYNTH-EXPORT-001).", unfootprinted.join(", "))) },
        "capability_tier": "engineer-review-required",
        "compiler_version": "0.0.1",
        "registry_version": "0.0.1",
        "kicad_version": "10.0.5",
        "project_path": res.project_path,
        "schematic_path": res.schematic_path,
        "pcb_path": res.pcb_path,
        "bom_path": res.bom_path,
        "schematic_sidecar": schematic_sidecar,
        "placement_sidecar": placement_sidecar,
        "aesthetic_violations": capped.kept,
        "aesthetic_violation_counts": capped.counts,
        "aesthetic_violations_truncated": capped.omitted > 0,
        "aesthetic_violations_omitted": capped.omitted,
        "aesthetic_findings_path": findings_path
    });
    if let Some(search) = placement_search {
        result["placement_search"] = search;
    }
    if let Some(report) = &copper_report {
        result["copper"] = serde_json::json!(report);
    }
    if let Some(notice) = sidecar_migration_notice(file_name) {
        result["sidecar_migration"] = serde_json::json!(notice);
    }
    if args["fab_outputs"].as_bool().unwrap_or(false) {
        let release_ready = result["release_ready"].as_bool().unwrap_or(false);
        let allow_unverified = args["allow_unverified_parts"].as_bool().unwrap_or(false);
        result["fab_outputs"] = export_fab_outputs(
            &board,
            &delivered,
            &out_dir,
            release_ready,
            allow_unverified,
        );
    }
    finish_export_payload(&mut result, gates, &design_hash, &out_dir, outcome);
    Ok(with_process_warnings(result, &process_warnings))
}

/// Gerbers and drill files for a release-ready export, written beside it, so
/// one session can end with files a fab accepts. The same two rules as
/// `synth export-kicad --gerbers --drill`: only a board that passed the release
/// gates gets them, and a part nobody has reviewed (`W-SYNTH-PART-UNVERIFIED`)
/// refuses them unless `allow_unverified_parts` is set.
fn export_fab_outputs(
    board: &synth_ir::Board,
    pcb: &Path,
    out_dir: &Path,
    release_ready: bool,
    allow_unverified: bool,
) -> Value {
    if !release_ready {
        return serde_json::json!({
            "written": false,
            "reason": "the export is not release ready; a draft never gets fabrication files",
        });
    }
    let mut unverified: Vec<String> = board
        .components
        .iter()
        .filter_map(|c| c.part.as_ref())
        .filter(|part| part.is_unverified())
        .map(|part| part.id.as_str().to_string())
        .collect();
    unverified.sort();
    unverified.dedup();
    if !unverified.is_empty() && !allow_unverified {
        return serde_json::json!({
            "written": false,
            "reason": "W-SYNTH-PART-UNVERIFIED: these parts have no reviewer; review them or set allow_unverified_parts=true",
            "unverified_parts": unverified,
        });
    }
    let request = synth_kicad::FabRequest {
        gerbers: true,
        drill: true,
        step: false,
    };
    match synth_kicad::run_fab(pcb, out_dir, &request) {
        Ok(artifacts) => serde_json::json!({
            "written": true,
            "gerbers_dir": artifacts.gerbers_dir,
            "drill_dir": artifacts.drill_dir,
            "pnp_path": out_dir.join("pnp.csv").exists().then(|| out_dir.join("pnp.csv")),
            "unverified_parts_allowed": unverified,
        }),
        Err(err) => serde_json::json!({
            "written": false,
            "reason": err.to_string(),
        }),
    }
}

/// Hash the four export artefacts by reading them back.
fn record_export_artifacts(outcome: &mut Outcome, res: &synth_kicad::ExportResult) {
    for path in [
        &res.project_path,
        &res.schematic_path,
        &res.library_path,
        &res.pcb_path,
        &res.bom_path,
    ] {
        match crate::outcome::hash_written(path) {
            Ok(written) => outcome.wrote(written),
            Err(e) => outcome.unconfirmed(path, e),
        }
    }
}

/// Stamp an export payload with its gates and verdict, write `evidence.json`
/// beside the artefacts, and attach the outcome.
///
/// Evidence is written for every export that produced files, ready or not:
/// a NOT_READY verdict tied to its revision is evidence too.
fn finish_export_payload(
    payload: &mut Value,
    gates: Vec<Gate>,
    hash: &crate::evidence::DesignHash,
    out_dir: &Path,
    mut outcome: Outcome,
) {
    let report = attach_gates(payload, gates, hash);
    let evidence = crate::evidence::Evidence::new(hash, &report);
    let path = out_dir.join(crate::evidence::EVIDENCE_FILE);
    let bytes = serde_json::to_vec_pretty(&evidence).unwrap_or_default();
    if write_verified(&mut outcome, &path, &bytes) {
        outcome.apply(serde_json::json!({ "item": "evidence" }));
        payload["evidence_path"] = serde_json::json!(path.display().to_string());
    }
    payload["outcome"] = outcome.finish().to_value();
}

/// One attempt of the compaction loop, in thousandths of the original scale.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct CompactAttempt {
    permille: i64,
    passed: bool,
    width_mm: f64,
    height_mm: f64,
    fill_percent: f64,
    reason: String,
}

/// The scale to try next, in thousandths, or `None` when the search is over.
/// Scales shrink by `step` until one fails, then bisect between the lowest
/// passing scale and the highest failing one below it, down to `resolution`.
/// A start layout that fails has nothing to compact.
fn next_compact_permille(
    attempts: &[CompactAttempt],
    step: i64,
    resolution: i64,
    floor: i64,
) -> Option<i64> {
    let Some(first) = attempts.first() else {
        return Some(1000);
    };
    if !first.passed {
        return None;
    }
    let good = attempts
        .iter()
        .filter(|a| a.passed)
        .map(|a| a.permille)
        .min()?;
    let bad = attempts
        .iter()
        .filter(|a| !a.passed && a.permille < good)
        .map(|a| a.permille)
        .max();
    match bad {
        None => (good - step >= floor).then_some(good - step),
        Some(bad) if good - bad <= resolution => None,
        Some(bad) => Some(i64::midpoint(good, bad)),
    }
}

/// Why an export did not release: the router's blocking reasons when it gave
/// them, else the status or error code, shortened to one line.
fn compact_failure_reason(result: &Value) -> String {
    let reasons = result["routing"]["validation"]["blocking_reasons"]
        .as_array()
        .or_else(|| result["validation"]["blocking_reasons"].as_array());
    let text = match reasons {
        Some(list) if !list.is_empty() => list
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; "),
        _ => result["error_code"]
            .as_str()
            .or_else(|| result["status"].as_str())
            .unwrap_or("not release ready")
            .to_string(),
    };
    text.chars().take(240).collect()
}

/// The point of the layout the compaction scales toward, as fractions of its
/// width and height from the top-left: `toward` names a side or a corner, and
/// absent or `center` is the middle.
fn compact_direction(toward: Option<&str>) -> Result<(f64, f64), String> {
    let toward = toward.unwrap_or("center");
    let (mut x, mut y) = (0.5, 0.5);
    for word in toward.split('_') {
        match word {
            "center" => {}
            "left" => x = 0.0,
            "right" => x = 1.0,
            "top" => y = 0.0,
            "bottom" => y = 1.0,
            _ => {
                return Err(format!(
                    "toward must be center, a side (left, right, top, bottom) or a corner such as bottom_right, not '{toward}'"
                ));
            }
        }
    }
    Ok((x, y))
}

/// A fingerprint of what a compaction run is for: the compiled design and the
/// settings that shape the steps. The sidecar is tracked on its own, because the
/// tool rewrites it when it finishes.
fn compact_design_fingerprint(
    board: &synth_ir::Board,
    toward: Option<&str>,
    step: i64,
    floor: i64,
) -> String {
    let design = layout_fingerprint(board, None).expect("layout without a sidecar cannot fail");
    sha256_hex(format!("{design}|{}|{step}|{floor}", toward.unwrap_or("")).as_bytes())
}

/// Whether the design or the settings differ from those the recorded attempts
/// were made for. No record yet means compaction has not begun.
fn compact_config_changed(recorded: Option<&str>, current: &str) -> bool {
    recorded.is_some_and(|recorded| recorded.trim() != current)
}

/// Forgets a compaction: the attempts, the saved start copy, the records of what
/// they were made from, every step's export, and the backup of the start layout.
/// The sidecar itself is left as it is: it is the layout the next run starts from.
fn drop_compaction_state(out_dir: &Path, sidecar: &Path) {
    for name in [
        "compact.json",
        "original.placement.layout.toml",
        "sidecar.sha",
        "config.sha",
    ] {
        let _ = std::fs::remove_file(out_dir.join(name));
    }
    if let Ok(entries) = std::fs::read_dir(out_dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("step_") {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
    let _ = std::fs::remove_file(PathBuf::from(format!("{}.pre-compact", sidecar.display())));
}

/// Whether the sidecar is a different layout from the one a compaction began
/// with. `installed` is the layout the tool itself wrote over it afterwards,
/// which is not a change. No record yet means compaction has not begun.
fn compact_sidecar_changed(
    started_from: Option<&str>,
    installed: Option<&str>,
    current: &str,
) -> bool {
    started_from.is_some_and(|started| started != current) && installed != Some(current)
}

/// The step and the floor of a compaction, in thousandths of the start scale.
///
/// A step that rounds to zero would offer the same scale on every call and the
/// loop would never reach `done`; a negative or oversized one, or a floor
/// outside 0-100 %, makes the search meaningless. Each is refused with the
/// reason, before anything is exported.
fn compact_scales(args: &Value) -> Result<(i64, i64), String> {
    let number = |key: &str, default: f64, min: f64, max: f64, unit: &str| -> Result<f64, String> {
        let value = match &args[key] {
            Value::Null => default,
            other => other
                .as_f64()
                .ok_or_else(|| format!("'{key}' must be a number of {unit}"))?,
        };
        if !value.is_finite() || value < min || value > max {
            return Err(format!(
                "'{key}' must be between {min} and {max} {unit}, got {value}"
            ));
        }
        Ok(value)
    };
    #[allow(clippy::cast_possible_truncation)]
    if compact_gap_mode(args)? {
        // An attempt is the gap in hundredths of a millimetre; 1000 is the
        // layout as pinned, so the first step down is a 9 mm gap.
        let step = number("step_mm", 1.0, 0.1, 9.0, "mm")?;
        let floor = number("min_gap_mm", 2.0, 0.5, 10.0, "mm")?;
        return Ok((
            (step * 100.0).round() as i64,
            (floor * 100.0).round() as i64,
        ));
    }
    let step = number("step_percent", 3.0, 0.1, 50.0, "percent")?;
    let floor = number("min_scale_percent", 60.0, 1.0, 100.0, "percent")?;
    #[allow(clippy::cast_possible_truncation)]
    Ok(((step * 10.0).round() as i64, (floor * 10.0).round() as i64))
}

/// Whether the call asks for gap compaction, and a mode name it is allowed to.
fn compact_gap_mode(args: &Value) -> Result<bool, String> {
    match args["mode"].as_str() {
        None | Some("scale") => Ok(false),
        Some("gap") => Ok(true),
        Some(other) => Err(format!("'mode' must be scale or gap, not '{other}'")),
    }
}

/// The gap and the gap next to a dense part for one gap-mode attempt.
fn compact_gap_spacing(args: &Value, permille: i64) -> Result<synth_place::GapSpacing, String> {
    let dense = match &args["dense_gap_mm"] {
        Value::Null => 3.5,
        other => other
            .as_f64()
            .filter(|v| v.is_finite() && (0.5..=10.0).contains(v))
            .ok_or("'dense_gap_mm' must be between 0.5 and 10 mm")?,
    };
    #[allow(clippy::cast_precision_loss)]
    let gap_mm = permille as f64 / 100.0;
    Ok(synth_place::GapSpacing {
        gap_mm,
        dense_gap_mm: dense.max(gap_mm),
    })
}

/// `synth_compact_layout`: one attempt of the compaction loop. See the tool
/// description; state lives in `<out_dir>/compact.json` so each call is short
/// enough for an agent's tool timeout.
#[allow(clippy::too_many_lines)]
fn execute_compact_layout(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let file_name = args["file_path"]
        .as_str()
        .ok_or("Missing required parameter 'file_path'")?;
    let sidecar = PathBuf::from(
        args["layout_file_path"]
            .as_str()
            .ok_or("Missing required parameter 'layout_file_path'")?,
    );
    let out_dir = PathBuf::from(
        args["out_dir"]
            .as_str()
            .ok_or("Missing required parameter 'out_dir'")?,
    );
    let (step, floor) = compact_scales(args)?;
    let resolution = 5;
    let toward = compact_direction(args["toward"].as_str())?;
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("Cannot create out_dir: {e}"))?;
    let source = std::fs::read_to_string(file_name)
        .map_err(|e| format!("Could not read source file '{file_name}': {e}"))?;
    let parse = synth_parser::parse(&source, file_name.to_string());
    let ast = parse.ast.ok_or("Parse failed")?;
    let loader = synth_ir::FsImportLoader {
        root: Path::new(file_name)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf),
    };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;
    let state_path = out_dir.join("compact.json");
    let original = out_dir.join("original.placement.layout.toml");
    let sidecar_sha_path = out_dir.join("sidecar.sha");
    let config_path = out_dir.join("config.sha");
    // What the attempts were made for: the compiled design (source, imports and
    // registry) and the compaction settings. A change in either means the
    // attempts and the saved start copy describe another run.
    let design = compact_design_fingerprint(&board, args["toward"].as_str(), step, floor);
    let design_changed = compact_config_changed(
        std::fs::read_to_string(&config_path).ok().as_deref(),
        &design,
    );
    // A sidecar changed since compaction began (the agent moved a part) is a
    // new start layout: the attempts and the saved start copy describe the old
    // one, so they are dropped. The layout this tool installed is not a change.
    let current_sha = sha256_of(&sidecar);
    let known = std::fs::read_to_string(&sidecar_sha_path).unwrap_or_default();
    let mut known_shas = known.lines();
    let started_from = known_shas.next();
    let installed = known_shas.next();
    if design_changed || compact_sidecar_changed(started_from, installed, &current_sha) {
        drop_compaction_state(&out_dir, &sidecar);
    }
    std::fs::write(&config_path, format!("{design}\n"))
        .map_err(|e| format!("Cannot record the compaction settings: {e}"))?;
    // The start layout is the sidecar as it was when compaction began, kept
    // aside so a later call never compacts an already compacted layout.
    if !original.exists() {
        std::fs::copy(&sidecar, &original).map_err(|e| format!("Cannot read the sidecar: {e}"))?;
        let backup = PathBuf::from(format!("{}.pre-compact", sidecar.display()));
        if !backup.exists() {
            let _ = std::fs::copy(&sidecar, &backup);
        }
        std::fs::write(&sidecar_sha_path, format!("{current_sha}\n"))
            .map_err(|e| format!("Cannot record the sidecar: {e}"))?;
    }
    let mut attempts: Vec<CompactAttempt> = std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    let Some(permille) = next_compact_permille(&attempts, step, resolution, floor) else {
        return finish_compaction(&attempts, &sidecar, &out_dir);
    };

    // The placement the export itself writes for this sidecar, so a step is
    // scaled from the same layout the release gates would see.
    let start = synth_kicad::placement_for_export(
        &board,
        &synth_kicad::Sidecars {
            schematic: None,
            placement: Some(original.clone()),

            copper: None,
        },
    )
    .map_err(|e| format!("Could not place the start layout: {e}"))?;
    #[allow(clippy::cast_precision_loss)]
    let factor = permille as f64 / 1000.0;
    // Scale 1.0 is the layout as the agent pinned it: no scaling, so no
    // snapping to the placement grid, and its sidecar goes to the export as is.
    let identity = permille == 1000;
    let candidate = if identity {
        Some(start.clone())
    } else if compact_gap_mode(args)? {
        synth_place::compact_by_gaps(&board, &start, compact_gap_spacing(args, permille)?)
    } else {
        synth_place::scale_layout_toward(&board, &start, factor, toward)
    };
    let step_dir = out_dir.join(format!("step_{permille}"));
    let mut attempt = CompactAttempt {
        permille,
        passed: false,
        width_mm: 0.0,
        height_mm: 0.0,
        fill_percent: 0.0,
        reason: "the layout has no courtyards to scale".into(),
    };
    // A scale that puts more courtyards into a keepout than the start layout has
    // fails the export's strict check before the router runs, so it is recorded
    // as a failed attempt without paying for the export.
    let start_hits = synth_place::keepout_overlap_count(&board, &start);
    let candidate = candidate.filter(|placed| {
        let hits = synth_place::keepout_overlap_count(&board, placed);
        if !identity && hits > start_hits {
            attempt.width_mm = synth_geometry::nm_to_mm(placed.board_outline.width_nm());
            attempt.height_mm = synth_geometry::nm_to_mm(placed.board_outline.height_nm());
            attempt.fill_percent = synth_place::courtyard_fill_percent(&board, placed);
            attempt.reason = format!(
                "scaling puts {hits} courtyard(s) into a keepout, the start layout has {start_hits}; not exported"
            );
            return false;
        }
        true
    });
    if let Some(placed) = candidate {
        attempt.width_mm = synth_geometry::nm_to_mm(placed.board_outline.width_nm());
        attempt.height_mm = synth_geometry::nm_to_mm(placed.board_outline.height_nm());
        attempt.fill_percent = synth_place::courtyard_fill_percent(&board, &placed);
        let mut layout = synth_layout::sidecar::SidecarLayout::load_from_file(&original)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        for comp in board.components.iter().filter(|_| !identity) {
            let Some(p) = placed.components.iter().find(|p| p.id == comp.id) else {
                continue;
            };
            let entry = layout
                .components
                .entry(comp.refdes.clone())
                .or_insert_with(|| synth_layout::sidecar::SidecarPlacement {
                    layer: None,
                    x: 0.0,
                    y: 0.0,
                    rotation: synth_layout::Rotation::Zero,
                    sheet: None,
                    source: synth_layout::sidecar::OverrideSource::Agent,
                    priority: synth_layout::sidecar::OverridePriority::Hard,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                });
            // A placement sidecar holds footprint origins, the space the
            // exported board uses, not the placer's courtyard centres.
            let origin = synth_place::footprint_origin(comp.part.as_ref(), p);
            entry.relative_to = None;
            entry.x = synth_geometry::nm_to_mm(origin.x_nm);
            entry.y = synth_geometry::nm_to_mm(origin.y_nm);
            entry.rotation = match p.rotation {
                synth_geometry::Rotation::Zero => synth_layout::Rotation::Zero,
                synth_geometry::Rotation::Ninety => synth_layout::Rotation::Ninety,
                synth_geometry::Rotation::OneEighty => synth_layout::Rotation::OneEighty,
                synth_geometry::Rotation::TwoSeventy => synth_layout::Rotation::TwoSeventy,
            };
        }
        std::fs::create_dir_all(&step_dir).map_err(|e| format!("Cannot create step dir: {e}"))?;
        let step_sidecar = step_dir.join("layout.placement.layout.toml");
        layout
            .save_to_file(&step_sidecar)
            .map_err(|e| format!("Cannot write the step sidecar: {e}"))?;
        let mut export_args = args.clone();
        export_args["layout_file_path"] = Value::String(step_sidecar.display().to_string());
        export_args["out_dir"] = Value::String(step_dir.join("export").display().to_string());
        export_args["allow_incomplete"] = Value::Bool(false);
        match execute_export(&export_args, default_registry) {
            Ok(result) if result["status"].as_str() == Some("success") => {
                attempt.passed = true;
                attempt.reason = "released".into();
            }
            Ok(result) => attempt.reason = compact_failure_reason(&result),
            Err(e) => attempt.reason = e.chars().take(240).collect(),
        }
    }
    attempts.push(attempt);
    std::fs::write(
        &state_path,
        serde_json::to_string_pretty(&attempts).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("Cannot write compact.json: {e}"))?;
    if next_compact_permille(&attempts, step, resolution, floor).is_none() {
        return finish_compaction(&attempts, &sidecar, &out_dir);
    }
    Ok(serde_json::json!({
        "status": "continue",
        "done": false,
        "attempts": attempts,
        "next": "call synth_compact_layout again with the same arguments"
    }))
}

/// Installs the best passing layout over the sidecar and reports the search.
fn finish_compaction(
    attempts: &[CompactAttempt],
    sidecar: &Path,
    out_dir: &Path,
) -> Result<Value, String> {
    let best = attempts
        .iter()
        .filter(|a| a.passed)
        .min_by_key(|a| a.permille);
    let Some(best) = best else {
        return Ok(serde_json::json!({
            "status": "error",
            "done": true,
            "error": "the starting layout does not release, so there is nothing to compact; fix the export first",
            "attempts": attempts
        }));
    };
    let chosen = out_dir
        .join(format!("step_{}", best.permille))
        .join("layout.placement.layout.toml");
    if best.permille != 1000 {
        std::fs::copy(&chosen, sidecar).map_err(|e| format!("Cannot install the layout: {e}"))?;
        // Remember which layout this tool installed, so a later call does not
        // mistake it for an edit by the author.
        let sha_path = out_dir.join("sidecar.sha");
        let started_from = std::fs::read_to_string(&sha_path)
            .ok()
            .and_then(|text| text.lines().next().map(str::to_string))
            .unwrap_or_default();
        let _ = std::fs::write(
            &sha_path,
            format!("{started_from}\n{}\n", sha256_of(sidecar)),
        );
    }
    #[allow(clippy::cast_precision_loss)]
    let best_scale_percent = best.permille as f64 / 10.0;
    Ok(serde_json::json!({
        "status": "done",
        "done": true,
        "best_scale_percent": best_scale_percent,
        "best_outline_mm": [best.width_mm, best.height_mm],
        "best_fill_percent": best.fill_percent,
        "best_export_dir": out_dir.join(format!("step_{}", best.permille)).join("export"),
        "sidecar_installed": best.permille != 1000,
        "original_kept_as": format!("{}.pre-compact", sidecar.display()),
        "attempts": attempts
    }))
}

fn execute_live_supply_chain(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let engine = synth_supply::SupplyEngine::new().map_err(|e| e.to_string())?;

    let single_pn = args["part_number"]
        .as_str()
        .or_else(|| args["mpn"].as_str())
        .or_else(|| args["lcsc_pn"].as_str());

    if let Some(pn) = single_pn {
        let handle = tokio::runtime::Handle::try_current();
        let results = if let Ok(h) = handle {
            tokio::task::block_in_place(|| h.block_on(engine.query_part(pn)))
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(engine.query_part(pn))
        }
        .map_err(|e| e.to_string())?;

        return Ok(serde_json::json!({
            "query_type": "single_part",
            "part_number": pn,
            "match_count": results.len(),
            "results": results
        }));
    }

    if let Ok(source) = get_source_from_args(args) {
        let file_name = args["file_path"].as_str().unwrap_or("board.synth");

        let parse = synth_parser::parse(&source, file_name.to_string());
        let ast = parse.ast.ok_or("Parse failed")?;
        let import_root = Path::new(file_name)
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
        let registry = load_registry_tiered(args, default_registry)
            .map_err(|e| format!("Registry error: {e}"))?;
        let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
        let board = lowered.board.ok_or("Lowering failed")?;

        let bom_entries: Vec<synth_supply::BomQueryEntry> = board
            .components
            .iter()
            .map(|inst| synth_supply::BomQueryEntry {
                ref_des: inst.refdes.clone(),
                part_id: inst
                    .part
                    .as_ref()
                    .map_or_else(String::new, |p| p.id.to_string()),
                mpn: inst.part.as_ref().and_then(|p| p.mpn.clone()),
                lcsc_pn: inst.part.as_ref().and_then(|p| p.lcsc_pn.clone()),
            })
            .collect();

        let handle = tokio::runtime::Handle::try_current();
        let bom_map = if let Ok(h) = handle {
            tokio::task::block_in_place(|| h.block_on(engine.query_bom(&bom_entries)))
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            rt.block_on(engine.query_bom(&bom_entries))
        }
        .map_err(|e| e.to_string())?;

        return Ok(serde_json::json!({
            "query_type": "bom",
            "component_count": bom_entries.len(),
            "bom_supply": bom_map
        }));
    }

    Err("Provide either 'part_number' (or 'mpn'/'lcsc_pn') or 'source'/'file_path' to query supply chain.".to_string())
}

fn get_source_from_args(args: &Value) -> Result<String, String> {
    if let Some(src) = args["source"].as_str() {
        return Ok(src.to_string());
    }
    if let Some(path_str) = args["file_path"].as_str() {
        return std::fs::read_to_string(path_str)
            .map_err(|e| format!("Could not read source file '{path_str}': {e}"));
    }
    Err("Either 'source' string or 'file_path' must be provided".to_string())
}

fn diag_patch_anchor_offset(
    d: &synth_diagnostics::Diagnostic,
    p: &synth_diagnostics::Patch,
) -> u32 {
    use synth_diagnostics::PatchKind;
    match &p.kind {
        PatchKind::ReplaceRange { range, .. } | PatchKind::DeleteRange { range } => {
            range.byte_start
        }
        PatchKind::InsertAt { at, .. } => *at,
        PatchKind::SolveSmt {
            target_range: Some(range),
            ..
        } => range.byte_start,
        PatchKind::AddStatement { .. }
        | PatchKind::RemoveStatement { .. }
        | PatchKind::SolveSmt { .. } => d
            .location
            .as_ref()
            .map_or(u32::MAX, |loc| loc.span.byte_start),
    }
}

fn patch_anchor_offset(p: &synth_diagnostics::Patch) -> u32 {
    use synth_diagnostics::PatchKind;
    match &p.kind {
        PatchKind::ReplaceRange { range, .. } | PatchKind::DeleteRange { range } => {
            range.byte_start
        }
        PatchKind::InsertAt { at, .. } => *at,
        PatchKind::SolveSmt {
            target_range: Some(range),
            ..
        } => range.byte_start,
        PatchKind::AddStatement { .. }
        | PatchKind::RemoveStatement { .. }
        | PatchKind::SolveSmt { .. } => u32::MAX,
    }
}

fn execute_place_with_hints(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    // Long by design: see `execute_export`.
    #![allow(clippy::too_many_lines)]
    let source = get_source_from_args(args).map_err(|e| refusal(Some("source"), e))?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    // Hints are validated before anything runs: a malformed list used to be
    // dropped silently, placing the board as if no hints were given.
    let hints: Vec<synth_place::ExternalHint> = match args.get("hints") {
        None | Some(Value::Null) => Vec::new(),
        Some(hints_val) => serde_json::from_value(hints_val.clone())
            .map_err(|e| refusal(Some("hints"), format!("Invalid 'hints': {e}")))?,
    };
    for (index, hint) in hints.iter().enumerate() {
        let has_x = hint.target_x_mm.is_some();
        let has_y = hint.target_y_mm.is_some();
        if has_x != has_y {
            return Ok(Outcome::refused(
                Some("hints"),
                format!("hint {index}: target_x_mm and target_y_mm must be provided together"),
            )
            .to_value());
        }
        if hint.target_x_mm.is_some_and(|value| !value.is_finite())
            || hint.target_y_mm.is_some_and(|value| !value.is_finite())
        {
            return Ok(Outcome::refused(
                Some("hints"),
                format!("hint {index}: target coordinates must be finite numbers"),
            )
            .to_value());
        }
    }
    let refused = |field: &str, mut payload: Value| -> Result<Value, String> {
        let reason = payload["error"].as_str().unwrap_or("refused").to_string();
        payload["outcome"] = Outcome::refused(Some(field), reason).to_value();
        Ok(payload)
    };

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        return refused(
            "source",
            serde_json::json!({
                "status": "error",
                "error": "Parse phase produced blocking errors",
                "diagnostics": parse.diagnostics
            }),
        );
    }

    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);

    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;

    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;

    let design_hash = design_hash_for(args, file_name, &source, Some(&board));

    let family_dimensions = match args.get("board_family").and_then(Value::as_str) {
        Some(name) => match synth_place::board_family::get(name) {
            Some(profile) if synth_place::board_family::supports_layers(profile, board.layers) => {
                Some((profile.width_mm, profile.height_mm))
            }
            Some(profile) => {
                return refused(
                    "board_family",
                    serde_json::json!({
                        "status": "error",
                        "error": "board family does not support the source layer count",
                        "board_family": name,
                        "board_layers": board.layers,
                        "supported_layers": profile.layers
                    }),
                );
            }
            None => {
                return refused(
                    "board_family",
                    serde_json::json!({
                        "status": "error",
                        "error": "unsupported board family",
                        "board_family": name,
                        "supported_board_families": synth_place::board_family::PROFILES
                    }),
                );
            }
        },
        None => None,
    };
    let explicit_dimensions = match (
        args.get("board_width_mm").and_then(Value::as_f64),
        args.get("board_height_mm").and_then(Value::as_f64),
    ) {
        (Some(width), Some(height)) => Some((width, height)),
        (None, None) => None,
        (width, _) => {
            return refused(
                if width.is_some() {
                    "board_height_mm"
                } else {
                    "board_width_mm"
                },
                serde_json::json!({
                    "status": "error",
                    "error": "board_width_mm and board_height_mm must be supplied together"
                }),
            );
        }
    };
    if family_dimensions.is_some() && explicit_dimensions.is_some() {
        return refused(
            "board_family",
            serde_json::json!({
                "status": "error",
                "error": "board_family cannot be combined with board_width_mm/board_height_mm"
            }),
        );
    }
    let requested_dimensions = family_dimensions.or(explicit_dimensions);

    // A sidecar was written against the uncompacted layout, so a board that
    // has one is placed without compaction.
    let sidecar_opt = resolve_placement_sidecar(args, file_name);
    let compact = !sidecar_opt.as_deref().is_some_and(std::path::Path::exists);
    let placement_result = requested_dimensions.map_or_else(
        || synth_place::place_with_hints_compacting(&board, &hints, compact),
        |(width, height)| {
            synth_place::place_with_hints_and_dimensions(&board, &hints, width, height)
        },
    );

    match placement_result {
        Ok((mut placement, report)) => {
            if let Some(sc_path) = sidecar_opt.as_deref()
                && let Some(sidecar) = synth_layout::sidecar::SidecarLayout::load_from_file(sc_path)
                    .map_err(|e| e.to_string())?
            {
                synth_place::apply_sidecar_overrides(&board, &mut placement, &sidecar);
            }
            let placement_description =
                synth_place::describe_placement_external(&board, &placement);
            // Placement writes nothing; its items are the hints.
            let outcome = hint_outcome(&report).to_value();
            let mut gates = vec![
                design_gate(&board),
                Gate::pass("placement"),
                placement_review_gate(
                    placement_description.visual_review.requires_revision,
                    placement_description.functional_warnings.len(),
                ),
            ];

            // Placement is an independently useful stage. Routing and DRC
            // can be expensive and are exposed through their own gates; do
            // not make a placement request synchronously run the full router
            // unless the caller explicitly asks for the combined check.
            if !args["run_routing"].as_bool().unwrap_or(false) {
                #[allow(clippy::cast_precision_loss)]
                let board_w_mm = (placement.board_outline.width_nm() as f64) / 1_000_000.0;
                #[allow(clippy::cast_precision_loss)]
                let board_h_mm = (placement.board_outline.height_nm() as f64) / 1_000_000.0;
                gates.extend(not_run_gates(
                    &["routing", "kicad_drc", "signal_integrity"],
                    "run_routing=false; call synth_route for copper and DRC",
                ));
                let mut payload = serde_json::json!({
                    "status": "placed",
                    "board_size_mm": [board_w_mm, board_h_mm],
                    "component_placements": synth_place::to_external(&board, &placement).components,
                    "hint_satisfaction": report,
                    "placement_quality": {
                        "functional_warnings": placement_description.functional_warnings,
                        "dense_regions": placement_description.dense_regions,
                        "visual_review": placement_description.visual_review
                    },
                    "routing_status": "not_run",
                    "drc_status": "not_run",
                    "drc_clean": null,
                    "unrouted_nets": null,
                    "outcome": outcome
                });
                attach_gates(&mut payload, gates, &design_hash);
                return Ok(payload);
            }

            #[allow(clippy::cast_precision_loss)]
            let board_w_mm = (placement.board_outline.width_nm() as f64) / 1_000_000.0;
            #[allow(clippy::cast_precision_loss)]
            let board_h_mm = (placement.board_outline.height_nm() as f64) / 1_000_000.0;

            if placement_description.visual_review.requires_revision
                && !args["allow_placement_warnings"].as_bool().unwrap_or(false)
            {
                gates.extend(after_failure_gates(
                    &["routing", "kicad_drc", "signal_integrity"],
                    "placement_review",
                ));
                let mut payload = serde_json::json!({
                    "status": "placement_requires_revision",
                    "board_size_mm": [board_w_mm, board_h_mm],
                    "component_placements": synth_place::to_external(&board, &placement).components,
                    "hint_satisfaction": report,
                    "placement_quality": {
                        "functional_warnings": placement_description.functional_warnings,
                        "dense_regions": placement_description.dense_regions,
                        "visual_review": placement_description.visual_review
                    },
                    "routing_status": "not_run",
                    "drc_status": "not_run",
                    "reason": "Placement visual review requires revision before combined routing",
                    "outcome": outcome
                });
                attach_gates(&mut payload, gates, &design_hash);
                return Ok(payload);
            }

            // Placement-only DRC: the export path emits no copper, so
            // there is nothing here for a routing-dependent rule to check.
            // Copper is validated after the external router has run.
            let drc_report = synth_drc::check(
                &board,
                &placement,
                &synth_pcb::Routing::default(),
                &synth_drc::ManufacturerProfile::jlc_standard(),
            );

            gates.push(
                if drc_report.is_clean() {
                    Gate::pass("placement_drc")
                } else {
                    Gate::fail(
                        "placement_drc",
                        format!("{} violation(s)", drc_report.violations.len()),
                    )
                }
                .with_evidence("violations"),
            );
            gates.extend(not_run_gates(
                &["routing", "kicad_drc", "signal_integrity"],
                "this is a placement-only check; call synth_route for copper and DRC",
            ));
            let mut payload = serde_json::json!({
                "status": "ok",
                "board_size_mm": [board_w_mm, board_h_mm],
                "component_placements": synth_place::to_external(&board, &placement).components,
                "hint_satisfaction": report,
                "placement_quality": {
                    "functional_warnings": placement_description.functional_warnings,
                    "dense_regions": placement_description.dense_regions,
                    "visual_review": placement_description.visual_review
                },
                "drc_clean": drc_report.is_clean(),
                "violations": drc_report.violations,
                "violation_count": drc_report.violations.len(),
                "routing_status": "not_run",
                "hint_after_placement": "Run synth_route to generate copper with the external router and read its run record.",
                "outcome": outcome
            });
            attach_gates(&mut payload, gates, &design_hash);
            Ok(payload)
        }
        Err(e) => {
            let mut payload = serde_json::json!({
                "status": "error",
                "error": format!("{e}"),
                "diagnostics": e.to_diagnostics(&board, file_name)
            });
            let mut gates = vec![design_gate(&board), Gate::fail("placement", e.to_string())];
            gates.extend(after_failure_gates(
                &[
                    "placement_review",
                    "routing",
                    "kicad_drc",
                    "signal_integrity",
                ],
                "placement",
            ));
            attach_gates(&mut payload, gates, &design_hash);
            let mut outcome = Outcome::new();
            for hint in &hints {
                outcome.skip(serde_json::to_value(hint).unwrap_or(Value::Null));
            }
            payload["outcome"] = outcome.finish().to_value();
            Ok(payload)
        }
    }
}

/// The hints of a placement run as an outcome: honoured hints applied, the
/// rest failed with where the part actually went.
fn hint_outcome(report: &synth_place::HintSatisfactionReport) -> Outcome {
    let mut outcome = Outcome::new();
    for hint in &report.hints {
        let item = serde_json::json!({ "component": hint.component });
        match hint.status {
            synth_place::HintStatus::Honoured => outcome.apply(item),
            synth_place::HintStatus::RelaxedToSoft => outcome.fail(
                item,
                format!("relaxed to a soft hint; placed in {}", hint.actual_region),
            ),
            synth_place::HintStatus::FallbackUsed => outcome.fail(
                item,
                format!("could not be honoured; fell back to {}", hint.actual_region),
            ),
        }
    }
    outcome.finish()
}

/// `synth_resolve_footprints`: report — and optionally apply — corrections
/// for parts whose `kicad_footprint` names a footprint that is not installed.
#[allow(clippy::too_many_lines)]
fn execute_resolve_footprints(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    use synth_layout::footprint_resolve as fr;

    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");
    let apply = args["apply"].as_bool().unwrap_or(false);
    let only = args["part_id"].as_str();

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        return Ok(serde_json::json!({
            "status": "error",
            "error": "Parse phase produced blocking errors",
            "diagnostics": parse.diagnostics
        }));
    }
    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry = load_registry_tiered(args, default_registry).map_err(|e| e.to_string())?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered
        .board
        .as_ref()
        .ok_or_else(|| "Lowering failed".to_string())?;

    let index = fr::FootprintIndex::load();
    if index.is_empty() {
        return Ok(serde_json::json!({
            "status": "unavailable",
            "reason": "no KiCad footprint libraries found",
            "search_roots": fr::search_roots(),
        }));
    }

    // Which parts to look at: those the design actually uses, so a repair
    // never rewrites an unused registry entry as a side effect.
    let mut gaps: Vec<serde_json::Value> = Vec::new();
    let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if only.is_some_and(|o| o != part.id.as_str()) {
            continue;
        }
        if !seen.insert(part.id.as_str().to_string()) {
            continue;
        }
        let Some(wanted) = part.kicad_footprint.as_deref() else {
            continue;
        };
        if synth_layout::kicad_footprint_loader::pads(wanted).is_some() {
            continue;
        }
        let pins: Vec<String> = part.pins.iter().map(|p| p.number.0.clone()).collect();
        let cands = fr::candidates(&index, wanted, &pins, 3, 0.0);
        let best = fr::resolve_one(&index, wanted, &pins);
        let mut applied = None::<String>;
        if apply
            && let (Some(best), Some(target)) = (best.as_ref(), resolve_user_registry_opt(args))
            && let Some(part_def) = registry.lookup(part.id.as_str())
        {
            let mut fixed = part_def.clone();
            fixed.kicad_footprint = Some(best.lib_id.clone());
            fixed.provenance = Some(synth_registry::Provenance {
                source: synth_registry::ProvenanceSource::Generated,
                generator: Some("synth-part-resolve-footprint 0.1".into()),
                ..Default::default()
            });
            let text = synth_registry::part_to_toml(
                &fixed,
                &[
                    "Auto-repaired by `synth_resolve_footprints`.",
                    "This file shadows the Tier-1 registry entry of the same id.",
                    "`provenance.reviewed_by` is empty, so the part still reports",
                    "W-SYNTH-PART-UNVERIFIED: set it once a human has checked the package.",
                ],
                synth_registry::PartTomlMode::GeneratedOverlay,
            );
            let _ = std::fs::create_dir_all(&target);
            let path = target.join(format!("{}.synth.toml", part.id));
            std::fs::write(&path, text).map_err(|e| format!("writing {}: {e}", path.display()))?;
            applied = Some(path.display().to_string());
        }
        gaps.push(serde_json::json!({
            "part_id": part.id,
            "refdes": component.refdes,
            "wanted": wanted,
            "candidates": cands.iter().map(|c| serde_json::json!({
                "lib_id": c.lib_id,
                "score": c.score,
                "reason": c.reason,
                "pin_coverage": c.pin_coverage,
            })).collect::<Vec<_>>(),
            "auto_applicable": best.is_some(),
            "selected": best.as_ref().map(|c| c.lib_id.clone()),
            "decline_reason": if best.is_none() {
                if cands.is_empty() {
                    Some("no candidate in the local KiCad libraries; import one (synth part import-lcsc) or author one (synth part stub)")
                } else {
                    Some("the top two candidates are too close to call; set kicad_footprint by hand")
                }
            } else {
                None
            },
            "applied_to": applied,
        }));
    }

    Ok(serde_json::json!({
        "status": if gaps.is_empty() { "ok" } else { "gaps_found" },
        "indexed_footprints": index.entries.len(),
        "search_roots": fr::search_roots(),
        "apply": apply,
        "auto_apply_min_score": fr::AUTO_APPLY_MIN_SCORE,
        "auto_apply_min_margin": fr::AUTO_APPLY_MIN_MARGIN,
        "gaps": gaps,
    }))
}

fn execute_describe_placement(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        return Ok(serde_json::json!({
            "status": "error",
            "error": "Parse phase produced blocking errors",
            "diagnostics": parse.diagnostics
        }));
    }

    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);

    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;

    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;

    let sidecar_path = args["layout_file_path"].as_str().map(Path::new);
    let placement = synth_place::place_with_sidecar(&board, sidecar_path)
        .map_err(|e| format!("Placement failed: {e}"))?;

    let desc = synth_place::describe_placement_external(&board, &placement);
    let gates = vec![
        design_gate(&board),
        placement_review_gate(
            desc.visual_review.requires_revision,
            desc.functional_warnings.len(),
        )
        .with_evidence("visual_review"),
    ];
    let mut value = serde_json::to_value(desc).map_err(|e| format!("Serialization error: {e}"))?;
    value["fitness"] = serde_json::to_value(synth_place::fitness(&board, &placement))
        .map_err(|e| format!("Fitness serialization error: {e}"))?;
    attach_gates(
        &mut value,
        gates,
        &design_hash_for(args, file_name, &source, Some(&board)),
    );
    Ok(value)
}

fn execute_read_layout_overrides(args: &Value) -> Result<Value, String> {
    let file_path_str = args["layout_file_path"]
        .as_str()
        .ok_or("Missing required 'layout_file_path'")?;
    let path = Path::new(file_path_str);
    if !path.exists() {
        return Ok(serde_json::json!({
            "status": "ok",
            "exists": false,
            "overrides": {}
        }));
    }
    let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(path)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Failed to parse sidecar TOML at '{}'", path.display()))?;
    Ok(serde_json::json!({
        "status": "ok",
        "exists": true,
        "schema_version": sidecar.schema_version,
        "components": sidecar.components,
        "forced_net_labels": sidecar.forced_net_labels
    }))
}

#[allow(clippy::too_many_lines)] // one linear validate-then-write pipeline
fn execute_write_layout_override(args: &Value) -> Result<Value, String> {
    // Every input is validated before the sidecar is touched, and a bad one
    // is refused by name. Unknown enum values used to fall back to a default
    // silently, which wrote something the caller did not ask for.
    let file_path_str = args["layout_file_path"].as_str().ok_or_else(|| {
        refusal(
            Some("layout_file_path"),
            "Missing required 'layout_file_path'",
        )
    })?;
    let refdes = args["refdes"]
        .as_str()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| refusal(Some("refdes"), "Missing required 'refdes'"))?
        .to_string();
    let relative_to = args["relative_to"].as_str().map(str::to_string);
    for key in ["x_mm", "y_mm", "dx_mm", "dy_mm"] {
        if !args[key].is_null() && !args[key].as_f64().is_some_and(f64::is_finite) {
            return Err(refusal(
                Some(key),
                format!("'{key}' must be a finite number of millimetres"),
            ));
        }
    }
    let x_mm = args["x_mm"].as_f64().unwrap_or(0.0);
    let y_mm = args["y_mm"].as_f64().unwrap_or(0.0);
    if relative_to.is_none() && (!args["x_mm"].is_number() || !args["y_mm"].is_number()) {
        return Err(refusal(
            Some(if args["x_mm"].is_number() {
                "y_mm"
            } else {
                "x_mm"
            }),
            "Provide x_mm/y_mm for an absolute override, or relative_to for a relative override",
        ));
    }
    let rotation = match &args["rotation"] {
        Value::Null => synth_layout::Rotation::Zero,
        v => v
            .as_u64()
            .and_then(|r| u32::try_from(r).ok())
            .and_then(synth_layout::Rotation::from_degrees)
            .ok_or_else(|| {
                refusal(
                    Some("rotation"),
                    format!("'rotation' must be 0, 90, 180 or 270, got {v}"),
                )
            })?,
    };
    let sheet = args["sheet"].as_str().map(str::to_string);

    let source = match &args["source"] {
        Value::Null => synth_layout::sidecar::OverrideSource::Agent,
        v => match v.as_str() {
            Some("human_drag") => synth_layout::sidecar::OverrideSource::HumanDrag,
            Some("agent") => synth_layout::sidecar::OverrideSource::Agent,
            Some("imported") => synth_layout::sidecar::OverrideSource::Imported,
            _ => {
                return Err(refusal(
                    Some("source"),
                    format!("'source' must be \"agent\", \"human_drag\" or \"imported\", got {v}"),
                ));
            }
        },
    };
    let priority = match &args["priority"] {
        Value::Null => synth_layout::sidecar::OverridePriority::Soft,
        v => match v.as_str() {
            Some("hard") => synth_layout::sidecar::OverridePriority::Hard,
            Some("soft") => synth_layout::sidecar::OverridePriority::Soft,
            _ => {
                return Err(refusal(
                    Some("priority"),
                    format!("'priority' must be \"soft\" or \"hard\", got {v}"),
                ));
            }
        },
    };
    let layer = match &args["layer"] {
        Value::Null => None,
        v => match v.as_str() {
            Some(side @ ("top" | "bottom")) => Some(side.to_string()),
            _ => {
                return Err(refusal(
                    Some("layer"),
                    format!("'layer' must be \"top\" or \"bottom\", got {v}"),
                ));
            }
        },
    };

    let path = Path::new(file_path_str);
    let mut sidecar = load_sidecar_for_write(path, "layout_file_path")?;
    // `Default` yields schema_version 0; the sidecar schema version is a
    // real contract, so stamp the current one before writing.
    sidecar.schema_version = synth_layout::sidecar::SIDECAR_SCHEMA_VERSION;

    // Moving a part must not move it to the other side: an override that
    // names no layer keeps the side the entry already has.
    let layer = layer.or_else(|| {
        sidecar
            .components
            .get(&refdes)
            .and_then(|p| p.layer.clone())
    });
    let placement = synth_layout::sidecar::SidecarPlacement {
        layer,
        x: x_mm,
        y: y_mm,
        rotation,
        sheet,
        source,
        priority,
        timestamp: None,
        relative_to,
        dx: args["dx_mm"].as_f64().unwrap_or(0.0),
        dy: args["dy_mm"].as_f64().unwrap_or(0.0),
    };

    let mut outcome = Outcome::new();
    sidecar.merge_override(refdes.clone(), placement.clone());
    let item = serde_json::json!({ "refdes": refdes });
    if sidecar.components.get(&refdes) != Some(&placement) {
        // The merge kept an existing human position. Nothing changes, so
        // nothing is written. The refusal travels as the same JSON envelope
        // the other refusals use, so `refusal_of` can parse it.
        return Err(refusal(
            Some("refdes"),
            format!(
                "a human_drag override of equal or higher priority takes precedence for {refdes}"
            ),
        ));
    }
    outcome.apply(item);
    write_sidecar_verified(&mut outcome, path, &sidecar, &[(refdes.clone(), placement)])?;

    let outcome = outcome.finish();
    Ok(serde_json::json!({
        "status": "ok",
        "saved_path": path.display().to_string(),
        "updated_refdes": refdes,
        "effective_override": sidecar.components.get(&refdes),
        "outcome": outcome.to_value()
    }))
}

/// Format a millimetre quantity for a `.synth` statement: integers stay
/// integers, fractions keep up to six decimal places without trailing
/// zeroes.
fn fmt_mm(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1_000_000.0 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value:.6}");
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn escape_reason(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

/// `synth_set_board_shape`: declare (or replace) the board outline in the
/// design source — rectangle, circle, rounded rectangle, or any polygon —
/// instead of hand-writing a polygon into the placement sidecar and
/// hoping the placer, the exporter and KiCad all see the same shape.
/// Writes the `.synth` file (unless `dry_run`) and, when a placement
/// sidecar sits beside it, keeps that sidecar's `[[outline]]` in sync so
/// the two precedence paths cannot disagree.
#[allow(clippy::too_many_lines, clippy::cast_precision_loss)]
fn execute_set_board_shape(args: &Value) -> Result<Value, String> {
    let shape = args["shape"]
        .as_str()
        .ok_or_else(|| refusal(Some("shape"), "Missing required 'shape'"))?
        .to_string();
    if !matches!(
        shape.as_str(),
        "rectangle" | "circle" | "rounded_rect" | "polygon"
    ) {
        return Err(refusal(
            Some("shape"),
            format!(
                "'shape' must be \"rectangle\", \"circle\", \"rounded_rect\" or \
                 \"polygon\", got {shape:?}"
            ),
        ));
    }
    let positive = |key: &str| -> Result<f64, String> {
        let value = args[key].as_f64().filter(|v| v.is_finite() && *v > 0.0);
        value.ok_or_else(|| {
            refusal(
                Some(key),
                format!("'{key}' must be a positive number of millimetres"),
            )
        })
    };
    let reason = args["reason"].as_str().map(str::to_string);
    if let Some(text) = &reason
        && text.trim().is_empty()
    {
        return Err(refusal(
            Some("reason"),
            "'reason' must not be empty when given",
        ));
    }
    let reason_suffix = reason.as_ref().map_or_else(String::new, |text| {
        format!(" reason \"{}\"", escape_reason(text))
    });

    // Normalised vertices (bounding-box origin) for a polygon; the
    // bounding box for every shape.
    let (statement, bbox_w, bbox_h, outline_points): (String, f64, f64, Vec<(f64, f64)>) =
        match shape.as_str() {
            "rectangle" => {
                let (w, h) = (positive("width_mm")?, positive("height_mm")?);
                (
                    format!("outline {}mm x {}mm{reason_suffix}", fmt_mm(w), fmt_mm(h)),
                    w,
                    h,
                    Vec::new(),
                )
            }
            "circle" => {
                let d = positive("diameter_mm").or_else(|_| positive("width_mm"))?;
                let r = d / 2.0;
                let points = (0..synth_ir::board::CIRCLE_SEGMENTS)
                    .map(|i| {
                        let a = std::f64::consts::TAU * i as f64
                            / synth_ir::board::CIRCLE_SEGMENTS as f64;
                        (r + r * a.cos(), r + r * a.sin())
                    })
                    .collect();
                (
                    format!("outline circle {}mm{reason_suffix}", fmt_mm(d)),
                    d,
                    d,
                    points,
                )
            }
            "rounded_rect" => {
                let (w, h, r) = (
                    positive("width_mm")?,
                    positive("height_mm")?,
                    positive("radius_mm")?,
                );
                if r * 2.0 > w.min(h) {
                    return Err(refusal(
                        Some("radius_mm"),
                        format!(
                            "radius {r} mm is more than half the smaller side \
                             ({} mm); the corners would meet",
                            w.min(h)
                        ),
                    ));
                }
                (
                    format!(
                        "outline rounded_rect {}mm x {}mm radius {}mm{reason_suffix}",
                        fmt_mm(w),
                        fmt_mm(h),
                        fmt_mm(r)
                    ),
                    w,
                    h,
                    rounded_rect_points_mm(w, h, r),
                )
            }
            _ => {
                // polygon
                let raw = args["points"].as_array().ok_or_else(|| {
                    refusal(
                        Some("points"),
                        "'points' must be an array of [x_mm, y_mm] pairs",
                    )
                })?;
                let mut points: Vec<(f64, f64)> = Vec::new();
                for vertex in raw {
                    let pair = vertex.as_array().filter(|p| p.len() == 2).ok_or_else(|| {
                        refusal(
                            Some("points"),
                            "each polygon point must be a [x_mm, y_mm] pair",
                        )
                    })?;
                    let (x, y) =
                        (
                            pair[0].as_f64().filter(|v| v.is_finite()).ok_or_else(|| {
                                refusal(Some("points"), "point x must be a number")
                            })?,
                            pair[1].as_f64().filter(|v| v.is_finite()).ok_or_else(|| {
                                refusal(Some("points"), "point y must be a number")
                            })?,
                        );
                    points.push((x, y));
                }
                if points.len() < 3 {
                    return Err(refusal(
                        Some("points"),
                        format!(
                            "a polygon outline needs at least three vertices, got {}",
                            points.len()
                        ),
                    ));
                }
                let area2: f64 = points
                    .iter()
                    .enumerate()
                    .map(|(i, (x, y))| {
                        let (nx, ny) = points[(i + 1) % points.len()];
                        x * ny - nx * y
                    })
                    .sum();
                if area2.abs() <= 1e-9 {
                    return Err(refusal(
                        Some("points"),
                        "the polygon outline encloses no area (collinear or repeated vertices)",
                    ));
                }
                let min_x = points.iter().map(|(x, _)| *x).fold(f64::INFINITY, f64::min);
                let min_y = points.iter().map(|(_, y)| *y).fold(f64::INFINITY, f64::min);
                let max_x = points
                    .iter()
                    .map(|(x, _)| *x)
                    .fold(f64::NEG_INFINITY, f64::max);
                let max_y = points
                    .iter()
                    .map(|(_, y)| *y)
                    .fold(f64::NEG_INFINITY, f64::max);
                let normalised: Vec<(f64, f64)> =
                    points.iter().map(|(x, y)| (x - min_x, y - min_y)).collect();
                let vertices: Vec<String> = normalised
                    .iter()
                    .map(|(x, y)| format!("({}mm, {}mm)", fmt_mm(*x), fmt_mm(*y)))
                    .collect();
                (
                    format!("outline polygon {}{reason_suffix}", vertices.join(" ")),
                    max_x - min_x,
                    max_y - min_y,
                    normalised,
                )
            }
        };

    let dry_run = args["dry_run"].as_bool().unwrap_or(false);
    let file_path = args["file_path"].as_str().map(PathBuf::from);
    let source = match (&file_path, args["source"].as_str()) {
        (_, Some(text)) => text.to_string(),
        (Some(path), None) => std::fs::read_to_string(path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?,
        (None, None) => {
            return Err(refusal(
                Some("file_path"),
                "Provide 'file_path' (written unless dry_run) or 'source' (returned, not written)",
            ));
        }
    };
    let file_name = file_path
        .as_ref()
        .map_or_else(|| "board.synth".to_string(), |p| p.display().to_string());
    let parsed = synth_parser::parse(&source, file_name.clone());
    let ast = parsed
        .ast
        .as_ref()
        .ok_or_else(|| format!("the design does not parse: {:?}", parsed.diagnostics))?;
    let new_source = splice_outline_statement(&source, ast, &statement).ok_or_else(|| {
        refusal(
            Some("file_path"),
            "no `layers` or board-body anchor found to place the outline \
             statement beside; add one by hand, then retry",
        )
    })?;

    // The new source must parse before anything is written.
    let reparsed = synth_parser::parse(&new_source, file_name);
    if reparsed.ast.is_none()
        || reparsed
            .diagnostics
            .iter()
            .any(|d| d.severity.is_blocking())
    {
        return Err(refusal(
            Some("shape"),
            format!(
                "the rewritten design would not parse cleanly: {:?}",
                reparsed
                    .diagnostics
                    .iter()
                    .map(|d| d.code.clone())
                    .collect::<Vec<_>>()
            ),
        ));
    }

    let mut outcome = Outcome::new();
    let item = serde_json::json!({ "shape": shape, "statement": statement });
    let mut written_paths: Vec<Value> = Vec::new();
    if let Some(path) = &file_path
        && !dry_run
        && write_verified(&mut outcome, path, new_source.as_bytes())
    {
        outcome.apply(item.clone());
        written_paths.push(serde_json::json!({ "path": path.display().to_string() }));
    }
    // Keep the placement sidecar (if one sits beside the design) in sync:
    // its [[outline]] wins over the DSL shape in the exporter, so a stale
    // sidecar polygon would silently override the shape just declared.
    let mut sidecar_updated: Option<String> = None;
    if !dry_run
        && let Some(path) = &file_path
        && args["update_sidecar"].as_bool().unwrap_or(true)
        && let Some(sidecar_path) =
            synth_layout::sidecar::SidecarKind::Placement.canonical_path(path)
        && sidecar_path.exists()
        && let Ok(Some(mut sidecar)) =
            synth_layout::sidecar::SidecarLayout::load_from_file(&sidecar_path)
    {
        sidecar.outline = outline_points
            .iter()
            .map(|(x, y)| synth_layout::sidecar::SidecarPoint { x: *x, y: *y })
            .collect();
        if sidecar.save_to_file_sorted(&sidecar_path).is_ok() {
            sidecar_updated = Some(sidecar_path.display().to_string());
            written_paths.push(serde_json::json!({ "path": sidecar_updated.clone().unwrap() }));
        }
    }

    Ok(serde_json::json!({
        "status": if dry_run { "dry_run" } else { "ok" },
        "shape": shape,
        "statement": statement,
        "bounding_box_mm": [bbox_w, bbox_h],
        "reason": reason,
        "outline_points_mm": if outline_points.is_empty() { Value::Null } else { serde_json::json!(outline_points) },
        "sidecar_updated": sidecar_updated,
        "written_paths": written_paths,
        "source": new_source,
        "outcome": outcome.finish().to_value(),
    }))
}

fn rounded_rect_points_mm(w: f64, h: f64, r: f64) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    for (ccx, ccy, start) in [
        (w - r, h - r, 0.0),
        (r, h - r, std::f64::consts::FRAC_PI_2),
        (r, r, std::f64::consts::PI),
        (w - r, r, 3.0 * std::f64::consts::FRAC_PI_2),
    ] {
        for i in 0..=8 {
            let a = start + std::f64::consts::FRAC_PI_2 * f64::from(i) / 8.0;
            points.push((ccx + r * a.cos(), ccy + r * a.sin()));
        }
    }
    points
}

/// Splice an outline statement into parsed source text: replace the
/// existing one byte-for-byte when there is one, else insert after the
/// `layers` statement, else just inside the board block's opening brace.
fn splice_outline_statement(
    source: &str,
    ast: &synth_ast::ProgramAst,
    statement: &str,
) -> Option<String> {
    let mut outline_span: Option<(usize, usize)> = None;
    let mut layers_end: Option<usize> = None;
    for stmt in &ast.board.statements {
        match stmt {
            synth_ast::StatementAst::Outline(stmt) => {
                outline_span = Some((
                    usize::try_from(stmt.span.byte_start).unwrap_or(0),
                    usize::try_from(stmt.span.byte_end).unwrap_or(0),
                ));
            }
            synth_ast::StatementAst::Layers(stmt) => {
                layers_end = Some(usize::try_from(stmt.span.byte_end).unwrap_or(0));
            }
            _ => {}
        }
    }
    if let Some((start, end)) = outline_span {
        let mut out = String::with_capacity(source.len() + statement.len());
        out.push_str(&source[..start]);
        out.push_str(statement);
        out.push_str(&source[end..]);
        return Some(out);
    }
    if let Some(end) = layers_end {
        let mut out = String::with_capacity(source.len() + statement.len() + 2);
        out.push_str(&source[..end]);
        out.push_str("\n  ");
        out.push_str(statement);
        out.push_str(&source[end..]);
        return Some(out);
    }
    let brace = source.find('{')?;
    let mut out = String::with_capacity(source.len() + statement.len() + 2);
    out.push_str(&source[..=brace]);
    out.push_str("\n  ");
    out.push_str(statement);
    out.push_str(&source[brace + 1..]);
    Some(out)
}

/// `synth_build_board`: the MCP form of `synth build-board`. Builds the
/// finished `.kicad_pcb` from a model's `placement.toml` (exact positions,
/// outline) and optional `copper.toml` (tracks/vias/zones), then refills
/// the zones so the saved board opens in KiCad fully connected — an
/// unfilled board reports every plane pad as unrouted there even when
/// Synth's own connectivity says the board is complete.
#[allow(clippy::too_many_lines)]
fn execute_build_board(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    use synth_kicad::model_layout::{self, ModelCopper, ModelPlacement};
    let file_path = args["file_path"]
        .as_str()
        .ok_or_else(|| refusal(Some("file_path"), "Missing required 'file_path'"))?
        .to_string();
    let placement_path = args["placement_path"]
        .as_str()
        .ok_or_else(|| refusal(Some("placement_path"), "Missing required 'placement_path'"))?
        .to_string();
    let out_path = args["out_path"]
        .as_str()
        .ok_or_else(|| refusal(Some("out_path"), "Missing required 'out_path'"))?
        .to_string();

    let placement = ModelPlacement::load(Path::new(&placement_path))
        .map_err(|e| serde_json::to_string(&e).unwrap_or_else(|_| e.to_string()))?;
    let copper = match args["copper_path"].as_str() {
        Some(path) => ModelCopper::load(Path::new(path))
            .map_err(|e| serde_json::to_string(&e).unwrap_or_else(|_| e.to_string()))?,
        None => ModelCopper {
            version: model_layout::MODEL_LAYOUT_VERSION,
            ..ModelCopper::default()
        },
    };
    let board = compile_design(args, default_registry)?.board;
    let design_refs: std::collections::BTreeSet<String> = board
        .components
        .iter()
        .filter(|c| c.part.is_some())
        .map(|c| c.refdes.clone())
        .collect();
    let errors = placement.check(&design_refs);
    if !errors.is_empty() {
        return Ok(serde_json::json!({
            "built": false,
            "errors": errors,
            "outcome": Outcome::refused(Some("placement_path"), "placement refused").to_value(),
        }));
    }

    // Baseline export at the model's exact positions, in a scratch dir,
    // with the declared outline lifted (the model's outline replaces it).
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let scratch =
        std::env::temp_dir().join(format!("synth-build-board-{}-{stamp}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch)
        .map_err(|e| format!("could not create scratch dir {}: {e}", scratch.display()))?;
    let sidecar_path = scratch.join("finished.positions.placement.layout.toml");
    let positions = placement.to_sidecar();
    positions
        .save_to_file_sorted(&sidecar_path)
        .map_err(|e| format!("could not write placement sidecar: {e}"))?;
    let mut sidecars = synth_kicad::Sidecars::resolve_baseline_for(Path::new(&file_path));
    sidecars.placement = Some(sidecar_path);
    let mut exported_board = board.clone();
    exported_board.outline = None;
    let exact = placement.to_placement(&board);
    let result =
        synth_kicad::export_with_placement(&exported_board, &scratch, &sidecars, &exact, false)
            .map_err(|e| format!("baseline export failed: {e}"))?;
    let text = std::fs::read_to_string(&result.pcb_path)
        .map_err(|e| format!("could not read baseline board: {e}"))?;
    let net_ids = model_layout::net_ids(&text);
    let nets: std::collections::BTreeSet<String> = net_ids.keys().cloned().collect();
    let errors = copper.check(&nets, &model_layout::copper_layers(&text));
    if !errors.is_empty() {
        let _ = std::fs::remove_dir_all(&scratch);
        return Ok(serde_json::json!({
            "built": false,
            "errors": errors,
            "outcome": Outcome::refused(Some("copper_path"), "copper refused").to_value(),
        }));
    }
    let id = |kind: &str, i: usize| model_layout::item_uuid(&board.name, kind, i);
    let mut items = model_layout::outline_items(&placement.outline_mm, id);
    items.extend(copper.to_kicad_items(&net_ids, id));
    let built = model_layout::replace_layout_items(&text, &items);
    let out = Path::new(&out_path);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    }
    let mut outcome = Outcome::new();
    if !write_verified(&mut outcome, out, built.as_bytes()) {
        let _ = std::fs::remove_dir_all(&scratch);
        return Ok(serde_json::json!({
            "built": false,
            "outcome": outcome.finish().to_value(),
        }));
    }
    let _ = std::fs::remove_dir_all(&scratch);

    let (zones_filled, zone_fill) =
        match synth_router::zone_fill::refill_zones(out, &synth_drc::kicad_cli::binary()) {
            Ok(()) => (true, "zones refilled".to_string()),
            Err(reason) => (false, reason),
        };
    Ok(build_board_zone_outcome(
        outcome,
        out,
        placement.parts.len(),
        copper.tracks.len(),
        copper.vias.len(),
        copper.zones.len(),
        zones_filled,
        &zone_fill,
    ))
}

/// Final report for a board file that was written. `built` means the
/// board is KiCad-ready: the file existing is not enough when a pour
/// zone could not be refilled, because KiCad then shows plane pads as
/// unrouted. A refill failure is reported as `built: false` with
/// `board_written: true` and a partial outcome whose failed item names
/// the zone-fill error, so callers never mistake "file written" for
/// "connected board".
#[allow(clippy::too_many_arguments)]
fn build_board_zone_outcome(
    mut outcome: Outcome,
    out: &Path,
    parts: usize,
    tracks: usize,
    vias: usize,
    zones: usize,
    zones_filled: bool,
    zone_fill: &str,
) -> Value {
    let board = out.display().to_string();
    if zones_filled {
        outcome.apply(serde_json::json!({ "board": board }));
    } else {
        outcome.fail(
            serde_json::json!({ "board": board }),
            format!("zones were not refilled: {zone_fill}"),
        );
    }
    serde_json::json!({
        "built": zones_filled,
        "board_written": true,
        "board": board,
        "parts": parts,
        "tracks": tracks,
        "vias": vias,
        "zones": zones,
        "zones_filled": zones_filled,
        "zone_fill": zone_fill,
        "outcome": outcome.finish().to_value(),
    })
}

/// Replace (or insert) the `layers <n>` statement in source text, for a
/// layer-ladder attempt. The statement span comes from the parsed AST, so
/// only that statement's bytes change.
fn splice_layers(source: &str, file_name: &str, layers: u32) -> String {
    let replacement = format!("layers {layers}");
    let parsed = synth_parser::parse(source, file_name.to_string());
    let Some(ast) = parsed.ast.as_ref() else {
        return source.to_string();
    };
    for stmt in &ast.board.statements {
        if let synth_ast::StatementAst::Layers(stmt) = stmt {
            let start = usize::try_from(stmt.span.byte_start).unwrap_or(0);
            let end = usize::try_from(stmt.span.byte_end).unwrap_or(start);
            let mut out = String::with_capacity(source.len() + replacement.len());
            out.push_str(&source[..start]);
            out.push_str(&replacement);
            out.push_str(&source[end..]);
            return out;
        }
    }
    match source.find('{') {
        Some(brace) => {
            let mut out = String::with_capacity(source.len() + replacement.len() + 2);
            out.push_str(&source[..=brace]);
            out.push_str("\n  ");
            out.push_str(&replacement);
            out.push_str(&source[brace + 1..]);
            out
        }
        None => source.to_string(),
    }
}

fn export_is_ready(result: &Value) -> bool {
    result["verdict"].as_str() == Some("READY")
        || result["validation"]["fabrication_ready"].as_bool() == Some(true)
}

/// `synth_build`: design-to-PCB with minimal interaction. Compiles once,
/// then runs the full release export, falling back across the routing
/// engines that capability discovery says are actually installed and
/// climbing the layer ladder (declared, +2, …) when routing or placement
/// does not close — the manual 2L→4L→6L, engine-hunting loop an agent
/// otherwise performs by hand, recorded attempt by attempt instead of
/// hidden. A preferred `router` that is unavailable is skipped loudly
/// (named in `unavailable`), never silently: the fallback is the point
/// of this tool, and every attempt's engine and layer count are reported.
/// With no engine available it writes one explicitly-draft unrouted
/// export and returns INCOMPLETE, never a fabricated READY.
#[allow(clippy::too_many_lines)]
fn execute_build(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let out_dir_str = args["out_dir"]
        .as_str()
        .or_else(|| args["out"].as_str())
        .ok_or_else(|| refusal(Some("out_dir"), "Missing required parameter 'out_dir'"))?
        .to_string();
    let base_out = PathBuf::from(&out_dir_str);
    let source = get_source_from_args(args).map_err(|e| refusal(Some("source"), e))?;
    let file_name = args["file_path"]
        .as_str()
        .unwrap_or("board.synth")
        .to_string();

    // Compile gate first: a design that does not compile gets one clear
    // NOT_READY answer, not a ladder of doomed export attempts.
    match compile_design(args, default_registry) {
        Ok(compiled) => {
            let blocking: Vec<Value> = compiled
                .diagnostics
                .iter()
                .filter(|d| d.severity.is_blocking())
                .map(|d| {
                    serde_json::json!({
                        "code": d.code,
                        "message": d.message.as_deref().unwrap_or(""),
                    })
                })
                .collect();
            if !blocking.is_empty() {
                return Ok(serde_json::json!({
                    "verdict": "NOT_READY",
                    "state": "compile_failed",
                    "blocking_diagnostics": blocking,
                    "attempts": [],
                }));
            }
            let (recommended, reason) =
                synth_router::RouterEngine::recommended_for_board_with_tools(
                    &compiled.board,
                    &router_tool_paths(args),
                );
            build_attempts(
                args,
                default_registry,
                &source,
                &file_name,
                &base_out,
                compiled.board.layers,
                recommended,
                reason,
            )
        }
        Err(error) => Ok(serde_json::json!({
            "verdict": "NOT_READY",
            "state": "compile_failed",
            "error": error,
            "attempts": [],
        })),
    }
}

/// The attempt loop behind [`execute_build`], split out so the compile
/// gate above stays readable.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
fn build_attempts(
    args: &Value,
    default_registry: Option<&Path>,
    source: &str,
    file_name: &str,
    base_out: &Path,
    declared_layers: u32,
    recommended: synth_router::RouterEngine,
    recommendation_reason: &'static str,
) -> Result<Value, String> {
    // Which engines can actually run here, honouring any explicit binary
    // paths in the arguments (the same ToolPaths every routing tool uses).
    let probe_dir = std::env::temp_dir().join(format!("synth-build-probe-{}", std::process::id()));
    let mut request = synth_router::RouteRequest::new(
        Path::new("board.kicad_pcb"),
        &probe_dir,
        synth_router::RouterEngine::default(),
    );
    apply_tool_args(&mut request.tools, args);
    // Selection order: an explicit `router` argument always leads. Without
    // one, the design's recommended engine leads (Tau by default when
    // available; KiCadRoutingTools for an escape request), then every other
    // available engine in discovery order as fallback.
    let preferred = args["router"].as_str().map(str::to_string);
    let recommended_name = recommended.as_str().to_string();
    let recommended_report = serde_json::json!({
        "router": recommended_name,
        "reason": recommendation_reason,
        "explicit": preferred.is_some(),
    });

    // Experimental engines (Tau) join the fallback only when named.
    let portfolio = synth_router::RouterEngine::portfolio();
    let eligible = |engine: synth_router::RouterEngine| {
        portfolio.contains(&engine) || preferred.as_deref() == Some(engine.as_str())
    };
    let probe_available = |request: &synth_router::RouteRequest| -> (Vec<String>, Vec<Value>) {
        let capabilities: Vec<_> = synth_router::capability::discover_all(request)
            .into_iter()
            .filter(|c| eligible(c.engine))
            .collect();
        let available = capabilities
            .iter()
            .filter(|c| c.available)
            .map(|c| c.engine.as_str().to_string())
            .collect();
        let unavailable = capabilities
            .iter()
            .filter(|c| !c.available)
            .map(|c| {
                serde_json::json!({
                    "router": c.engine.as_str(),
                    "detail": c.detail.as_deref().unwrap_or("unavailable"),
                })
            })
            .collect();
        (available, unavailable)
    };
    let (mut available, mut unavailable) = probe_available(&request);
    // Fresh install with nothing routeable yet: provision the engine this
    // build would lead with — the explicit `router` when named, else the
    // design's recommendation — then re-probe so the ladder below actually
    // runs it. Without provisioning first, the draft export's own router
    // auto-setup could provision and route successfully while this function
    // threw that result away and reported INCOMPLETE.
    if available.is_empty() {
        let lead_engine = preferred
            .as_deref()
            .and_then(synth_router::RouterEngine::parse)
            .unwrap_or(recommended);
        let _provisioning = synth_router::setup::ensure_engine(&request.tools, lead_engine);
        (available, unavailable) = probe_available(&request);
    }
    let build_order = |available: &[String]| -> Vec<String> {
        let mut order = Vec::new();
        let lead = preferred
            .clone()
            .filter(|p| available.iter().any(|a| a == p))
            .or_else(|| {
                available
                    .contains(&recommended_name)
                    .then(|| recommended_name.clone())
            });
        if let Some(p) = lead {
            order.push(p);
        }
        for engine in available {
            if !order.contains(engine) {
                order.push(engine.clone());
            }
        }
        order
    };
    let mut order = build_order(&available);

    // Layer ladder over the counts the PCB exporter supports.
    let supported = [2_u32, 4, 6, 8];
    let start = supported
        .iter()
        .copied()
        .find(|n| *n >= declared_layers)
        .unwrap_or(8);
    let requested_max = args["max_layers"].as_u64().unwrap_or(8);
    let ceiling = requested_max.max(2);
    let snapped = supported
        .iter()
        .copied()
        .filter(|n| u64::from(*n) <= ceiling)
        .fold(2, std::cmp::max);
    let max_layers = snapped.max(start);
    let ladder: Vec<u32> = supported
        .into_iter()
        .filter(|n| *n >= start && *n <= max_layers)
        .collect();
    let max_attempts = args["max_attempts"].as_u64().unwrap_or(6).clamp(1, 12) as usize;

    let mut attempts: Vec<Value> = Vec::new();

    let run_attempt = |layers: u32,
                       router: &str,
                       attempt_out: &Path,
                       allow_incomplete: bool,
                       attempts: &mut Vec<Value>|
     -> Result<Option<Value>, String> {
        let mut attempt_args = args.clone();
        let obj = attempt_args.as_object_mut().expect("args object");
        obj.insert(
            "source".to_string(),
            Value::String(splice_layers(source, file_name, layers)),
        );
        obj.insert("router".to_string(), Value::String(router.to_string()));
        obj.insert(
            "out_dir".to_string(),
            Value::String(attempt_out.display().to_string()),
        );
        obj.insert(
            "allow_incomplete".to_string(),
            Value::Bool(allow_incomplete),
        );
        obj.remove("out");
        match execute_export(&attempt_args, default_registry) {
            Ok(result) => {
                let ready = export_is_ready(&result);
                attempts.push(serde_json::json!({
                    "layers": layers,
                    "router": router,
                    "verdict": result["verdict"],
                    "state": result["state"],
                    "out_dir": attempt_out.display().to_string(),
                    "design_hash": result["design_hash"],
                }));
                Ok(ready.then_some(result))
            }
            Err(error) => {
                attempts.push(serde_json::json!({
                    "layers": layers,
                    "router": router,
                    "error": error.chars().take(600).collect::<String>(),
                    "out_dir": attempt_out.display().to_string(),
                }));
                Ok(None)
            }
        }
    };

    if order.is_empty() {
        // Nothing was available up front: one labelled draft export is
        // still a deliverable an agent can inspect, and it gives the
        // router's own auto-setup a chance to provision the engine.
        let draft_dir = base_out.join("draft");
        let router = preferred
            .clone()
            .unwrap_or_else(|| recommended_name.clone());
        let mut draft_attempts = Vec::new();
        let draft = run_attempt(start, &router, &draft_dir, true, &mut draft_attempts)?;
        if let Some(result) = draft {
            let (_, unavailable) = probe_available(&request);
            return Ok(serde_json::json!({
                "verdict": "READY",
                "layers": start,
                "router": router,
                "out_dir": draft_dir.display().to_string(),
                "attempts": draft_attempts,
                "recommended_router": recommended_report,
                "unavailable": unavailable,
                "export": result,
            }));
        }
        // The draft did not finish, but its router's auto-setup may have
        // provisioned an engine. Re-probe and continue through the normal
        // router/layer ladder with what is now available; return
        // INCOMPLETE only if nothing became available to try.
        attempts.extend(draft_attempts);
        (available, unavailable) = probe_available(&request);
        order = build_order(&available);
        if order.is_empty() {
            return Ok(serde_json::json!({
                "verdict": "INCOMPLETE",
                "state": "router_unavailable",
                "attempts": attempts,
                "recommended_router": recommended_report,
                "unavailable": unavailable,
                "draft_dir": draft_dir.display().to_string(),
                "hint": "No routing engine is available on this machine; the draft is unrouted. \
                         Install one (scripts/setup-routing-engines.sh) or point the \
                         *_binary/*_repo/*_python arguments at an existing install.",
            }));
        }
    }

    for layers in &ladder {
        for router in &order {
            if attempts.len() >= max_attempts {
                break;
            }
            let attempt_out = base_out.join(format!("L{layers}-{router}"));
            let ready = run_attempt(*layers, router, &attempt_out, false, &mut attempts)?;
            if let Some(result) = ready {
                return Ok(serde_json::json!({
                    "verdict": "READY",
                    "layers": layers,
                    "router": router,
                    "out_dir": attempt_out.display().to_string(),
                    "attempts": attempts,
                    "recommended_router": recommended_report,
                    "unavailable": unavailable,
                    "export": result,
                }));
            }
        }
        if attempts.len() >= max_attempts {
            break;
        }
    }

    Ok(serde_json::json!({
        "verdict": "NOT_READY",
        "attempts": attempts,
        "recommended_router": recommended_report,
        "unavailable": unavailable,
        "hint": "No attempt reached a fabrication-ready verdict. Raise max_layers, \
                 enable place_route_iterate, or inspect the last attempt's export \
                 diagnostics (out_dir/evidence.json per attempt).",
    }))
}

/// (refdes, kind, part_id, value, near) for a spec component during
/// design generation.
type SynthesizedComponent = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn synth_token_ok(token: &str) -> bool {
    !token.is_empty()
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn refdes_prefix(kind: &str) -> &'static str {
    match kind {
        "resistor" => "R",
        "capacitor" => "C",
        "inductor" => "L",
        "diode" | "led" => "D",
        "connector" | "jack" => "J",
        "crystal" | "oscillator" => "Y",
        "switch" => "SW",
        "battery" => "BT",
        "fuse" => "F",
        "test_point" | "testpoint" => "TP",
        _ => "U",
    }
}

fn spec_positive(spec: &Value, key: &str, shape: &str) -> Result<f64, String> {
    spec[key]
        .as_f64()
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| {
            refusal(
                Some("spec"),
                format!("outline shape '{shape}' needs a positive '{key}' in mm"),
            )
        })
}

/// Generate `.synth` source from a structured brief: the deterministic
/// half of prompt-to-PCB. The calling agent turns the free-text prompt
/// into this spec (real registry part ids and pin names — discovered
/// with `synth_search_registry`); Synth then owns everything mechanical:
/// refdes assignment, source emission, compilation, and the build.
#[allow(clippy::too_many_lines)]
fn generate_design_source(prompt: &str, spec: &Value) -> Result<(String, String), String> {
    use std::fmt::Write as _;
    let board_name = spec["name"]
        .as_str()
        .filter(|n| synth_token_ok(n))
        .ok_or_else(|| {
            refusal(
                Some("spec.name"),
                "spec.name is required and must be a plain identifier ([A-Za-z0-9_-]+)",
            )
        })?
        .to_string();
    if !spec["layers"].is_null() && spec["layers"].as_u64().is_none() {
        return Err(refusal(Some("spec.layers"), "layers must be an integer"));
    }
    let layers = spec["layers"].as_u64().unwrap_or(2);
    if !(1..=64).contains(&layers) {
        return Err(refusal(Some("spec.layers"), "layers must be in 1..=64"));
    }
    let manufacturer = spec["manufacturer"].as_str().unwrap_or("jlcpcb");

    let mut out = String::from("// Generated by synth_synthesize from the brief below.\n");
    for line in prompt.lines() {
        out.push_str("// ");
        out.push_str(line);
        out.push('\n');
    }
    let _ = writeln!(out, "board \"{board_name}\" {{");
    let _ = writeln!(out, "  layers {layers}");
    let _ = writeln!(out, "  manufacturer \"{}\"", escape_reason(manufacturer));

    if let Some(requires) = spec.get("requires").filter(|value| !value.is_null()) {
        let entries = requires.as_array().ok_or_else(|| {
            refusal(
                Some("spec.requires"),
                "requires must be an array of process names",
            )
        })?;
        let mut processes = std::collections::BTreeSet::new();
        for entry in entries {
            let process = entry
                .as_str()
                .filter(|process| synth_token_ok(process))
                .ok_or_else(|| {
                    refusal(
                        Some("spec.requires"),
                        "required process names must be plain identifiers",
                    )
                })?;
            if processes.insert(process) {
                let _ = writeln!(out, "  requires {process}");
            }
        }
    }

    // The structured prompt path must carry the physical stack and routing
    // minima into the source it asks the router to build. Omitting these
    // silently replaced an authored 0.10 mm HDI signal class with the
    // exporter's 0.20 mm default, which cannot escape common 0.5 mm pitch
    // packages even when the selected process supports it.
    if let Some(stackup) = spec.get("stackup").filter(|value| !value.is_null()) {
        let entries = stackup.as_array().ok_or_else(|| {
            refusal(
                Some("spec.stackup"),
                "stackup must be an ordered array of copper and insulator layers",
            )
        })?;
        if entries.len() != layers as usize * 2 - 1 {
            return Err(refusal(
                Some("spec.stackup"),
                format!(
                    "an {layers}-copper-layer board needs {} alternating stackup entries",
                    layers as usize * 2 - 1
                ),
            ));
        }
        let mut rendered = Vec::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            let expected = if index % 2 == 0 {
                "copper"
            } else {
                "insulator"
            };
            let kind = entry["kind"].as_str().unwrap_or("");
            if kind != expected {
                return Err(refusal(
                    Some("spec.stackup.kind"),
                    format!("stackup entry {index} must be {expected}"),
                ));
            }
            let thickness = spec_positive(entry, "thickness_mm", kind)?;
            if kind == "copper" {
                rendered.push(format!("copper {}mm", fmt_mm(thickness)));
            } else {
                let er = entry["er"]
                    .as_f64()
                    .filter(|value| value.is_finite() && *value > 1.0 && *value < 100.0)
                    .ok_or_else(|| {
                        refusal(
                            Some("spec.stackup.er"),
                            "insulator er must be a finite number between 1 and 100",
                        )
                    })?;
                let material = entry["material"]
                    .as_str()
                    .map_or_else(String::new, |value| {
                        format!(" material \"{}\"", escape_reason(value))
                    });
                rendered.push(format!(
                    "insulator {}mm er {}{}",
                    fmt_mm(thickness),
                    fmt_mm(er),
                    material
                ));
            }
        }
        let _ = writeln!(out, "  stackup {{ {} }}", rendered.join(" "));
    }

    if let Some(netclasses) = spec.get("netclasses").filter(|value| !value.is_null()) {
        let entries = netclasses
            .as_array()
            .ok_or_else(|| refusal(Some("spec.netclasses"), "netclasses must be an array"))?;
        let mut names = std::collections::BTreeSet::new();
        for netclass in entries {
            let name = netclass["name"]
                .as_str()
                .filter(|name| !name.trim().is_empty() && !name.chars().any(char::is_control))
                .ok_or_else(|| {
                    refusal(
                        Some("spec.netclasses.name"),
                        "every netclass needs a non-empty name without control characters",
                    )
                })?;
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(refusal(
                    Some("spec.netclasses.name"),
                    format!("duplicate netclass '{name}'"),
                ));
            }
            for (field, valid) in [
                ("current_a", netclass["current_a"].as_f64().is_some()),
                (
                    "impedance_ohm",
                    netclass["impedance_ohm"].as_f64().is_some(),
                ),
                ("plane", netclass["plane"].as_bool().is_some()),
                ("layers", netclass["layers"].is_array()),
                ("edge_rate", netclass["edge_rate"].as_str().is_some()),
                ("protected", netclass["protected"].as_bool().is_some()),
            ] {
                if !netclass[field].is_null() && !valid {
                    return Err(refusal(
                        Some("spec.netclasses"),
                        format!("netclass '{name}' field '{field}' has the wrong type"),
                    ));
                }
            }
            let mut attrs = Vec::new();
            for (field, attr) in [
                ("trace_width_mm", "trace_width"),
                ("clearance_mm", "clearance"),
                ("via_diameter_mm", "via_diameter"),
                ("via_drill_mm", "via_drill"),
                ("max_length_mm", "max_length"),
                ("max_skew_mm", "max_skew"),
            ] {
                if !netclass[field].is_null() {
                    attrs.push(format!(
                        "{attr} {}mm",
                        fmt_mm(spec_positive(netclass, field, "netclass")?)
                    ));
                }
            }
            if let Some(current) = netclass["current_a"].as_f64() {
                if !current.is_finite() || current <= 0.0 {
                    return Err(refusal(
                        Some("spec.netclasses.current_a"),
                        "current_a must be finite and positive",
                    ));
                }
                attrs.push(format!("current {}A", fmt_mm(current)));
            }
            if let Some(impedance) = netclass["impedance_ohm"].as_f64() {
                if !impedance.is_finite() || impedance <= 0.0 {
                    return Err(refusal(
                        Some("spec.netclasses.impedance_ohm"),
                        "impedance_ohm must be finite and positive",
                    ));
                }
                attrs.push(format!("impedance {}ohm", fmt_mm(impedance)));
            }
            if let Some(plane) = netclass["plane"].as_bool().filter(|plane| *plane) {
                let _ = plane;
                attrs.push("plane".to_string());
            }
            if let Some(layers) = netclass["layers"].as_array() {
                let mut names = Vec::new();
                for layer in layers {
                    let layer = layer
                        .as_str()
                        .filter(|layer| {
                            !layer.is_empty()
                                && layer.chars().all(|c| {
                                    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
                                })
                        })
                        .ok_or_else(|| {
                            refusal(
                                Some("spec.netclasses.layers"),
                                "netclass layers must be plain KiCad layer names",
                            )
                        })?;
                    names.push(format!("\"{}\"", escape_reason(layer)));
                }
                if names.is_empty() {
                    return Err(refusal(
                        Some("spec.netclasses.layers"),
                        "a declared layer list cannot be empty",
                    ));
                }
                attrs.push(format!("layers {}", names.join(", ")));
            }
            if let Some(edge_rate) = netclass["edge_rate"].as_str() {
                if !matches!(edge_rate, "slow" | "medium" | "fast") {
                    return Err(refusal(
                        Some("spec.netclasses.edge_rate"),
                        "edge_rate must be slow, medium, or fast",
                    ));
                }
                attrs.push(format!("edge_rate {edge_rate}"));
            }
            if netclass["protected"].as_bool() == Some(true) {
                attrs.push("protected".to_string());
            } else if netclass["protected"].as_bool() == Some(false) {
                attrs.push("unprotected".to_string());
            }
            if attrs.is_empty() {
                return Err(refusal(
                    Some("spec.netclasses"),
                    format!("netclass '{name}' needs at least one routing attribute"),
                ));
            }
            let _ = writeln!(
                out,
                "  netclass \"{}\" {{ {} }}",
                escape_reason(name),
                attrs.join(" ")
            );
        }
    }

    // Outline (same statement forms synth_set_board_shape writes).
    if let Some(outline) = spec.get("outline").filter(|o| !o.is_null()) {
        let shape = outline["shape"].as_str().unwrap_or("");
        let reason = outline["reason"]
            .as_str()
            .map_or_default(|r| format!(" reason \"{}\"", escape_reason(r)));
        let statement = match shape {
            "rectangle" => format!(
                "outline {}mm x {}mm{reason}",
                fmt_mm(spec_positive(outline, "width_mm", shape)?),
                fmt_mm(spec_positive(outline, "height_mm", shape)?)
            ),
            "circle" => format!(
                "outline circle {}mm{reason}",
                fmt_mm(spec_positive(outline, "diameter_mm", shape)?)
            ),
            "rounded_rect" => format!(
                "outline rounded_rect {}mm x {}mm radius {}mm{reason}",
                fmt_mm(spec_positive(outline, "width_mm", shape)?),
                fmt_mm(spec_positive(outline, "height_mm", shape)?),
                fmt_mm(spec_positive(outline, "radius_mm", shape)?)
            ),
            "polygon" => {
                let points = outline["points"].as_array().ok_or_else(|| {
                    refusal(
                        Some("spec.outline.points"),
                        "polygon outline needs points [[x,y],...]",
                    )
                })?;
                if points.len() < 3 {
                    return Err(refusal(
                        Some("spec.outline.points"),
                        "polygon outline needs at least three vertices",
                    ));
                }
                let mut vertices = Vec::new();
                for vertex in points {
                    let pair = vertex.as_array().filter(|p| p.len() == 2).ok_or_else(|| {
                        refusal(
                            Some("spec.outline.points"),
                            "each point must be [x_mm, y_mm]",
                        )
                    })?;
                    let (x, y) = (
                        pair[0].as_f64().filter(|v| v.is_finite()),
                        pair[1].as_f64().filter(|v| v.is_finite()),
                    );
                    let (Some(x), Some(y)) = (x, y) else {
                        return Err(refusal(
                            Some("spec.outline.points"),
                            "polygon coordinates must be finite numbers",
                        ));
                    };
                    vertices.push(format!("({}mm, {}mm)", fmt_mm(x), fmt_mm(y)));
                }
                format!("outline polygon {}{reason}", vertices.join(" "))
            }
            other => {
                return Err(refusal(
                    Some("spec.outline.shape"),
                    format!(
                        "unknown outline shape '{other}' (rectangle|circle|rounded_rect|polygon)"
                    ),
                ));
            }
        };
        let _ = writeln!(out, "  {statement}");
    }

    // Power rail declarations.
    if let Some(power) = spec["power"].as_array() {
        for rail in power {
            let (Some(name), Some(voltage)) = (rail["name"].as_str(), rail["voltage"].as_str())
            else {
                return Err(refusal(
                    Some("spec.power"),
                    "each power rail needs name and voltage strings, e.g. {\"name\":\"VBAT\",\"voltage\":\"3.3v\"}",
                ));
            };
            if !synth_token_ok(name)
                || !synth_token_ok(voltage.trim_end_matches(['v', 'V'])) && voltage.is_empty()
            {
                return Err(refusal(
                    Some("spec.power"),
                    format!("bad power rail '{name}'"),
                ));
            }
            let _ = writeln!(out, "  power \"{}\" {}", escape_reason(name), voltage);
        }
    }

    // Components with refdes assignment.
    let components = spec["components"]
        .as_array()
        .ok_or_else(|| refusal(Some("spec.components"), "spec.components must be an array"))?;
    let mut used: Vec<String> = components
        .iter()
        .filter_map(|c| c["refdes"].as_str().map(str::to_string))
        .collect();
    let mut counters: std::collections::HashMap<&'static str, u32> =
        std::collections::HashMap::new();
    let mut assigned: Vec<SynthesizedComponent> = Vec::new();
    for comp in components {
        let kind = comp["kind"]
            .as_str()
            .filter(|k| synth_token_ok(k))
            .ok_or_else(|| {
                refusal(
                    Some("spec.components.kind"),
                    "every component needs a kind token, e.g. \"resistor\"",
                )
            })?;
        let part_id = comp["part_id"]
            .as_str()
            .filter(|p| synth_token_ok(p))
            .ok_or_else(|| {
                refusal(
                    Some("spec.components.part_id"),
                    "every component needs a registry part_id (synth_search_registry finds real ones)",
                )
            })?;
        let refdes = match comp["refdes"].as_str() {
            Some(r) if synth_token_ok(r) => r.to_string(),
            _ => {
                let prefix = refdes_prefix(kind);
                let next = counters.entry(prefix).or_insert(0);
                loop {
                    *next += 1;
                    let candidate = format!("{prefix}{next}");
                    if !used.contains(&candidate) {
                        used.push(candidate.clone());
                        break candidate;
                    }
                }
            }
        };
        if assigned
            .iter()
            .any(|(existing, _, _, _, _, _)| existing == &refdes)
        {
            return Err(refusal(
                Some("spec.components.refdes"),
                format!("duplicate refdes '{refdes}' in spec"),
            ));
        }
        let value = comp["value"].as_str().map(str::to_string);
        let near = comp["near"]
            .as_str()
            .filter(|n| synth_token_ok(n))
            .map(str::to_string);
        let escape = comp
            .get("escape")
            .filter(|value| !value.is_null())
            .map(|value| {
                let object = value.as_object().ok_or_else(|| {
                    refusal(Some("spec.components.escape"), "escape must be an object")
                })?;
                let mut fields = Vec::new();
                if let Some(method) = object.get("method") {
                    let method = method.as_str().filter(|method| {
                        matches!(*method, "channel" | "underpad" | "connector_dogbone")
                    }).ok_or_else(|| refusal(
                        Some("spec.components.escape.method"),
                        "escape method must be channel, underpad, or connector_dogbone",
                    ))?;
                    fields.push(format!("method {method}"));
                }
                if let Some(layers) = object.get("layers") {
                    let layers = layers.as_array().ok_or_else(|| refusal(
                        Some("spec.components.escape.layers"),
                        "escape layers must be an array of layer names",
                    ))?;
                    let mut names = Vec::with_capacity(layers.len());
                    for layer in layers {
                        let layer = layer.as_str().filter(|name| {
                            !name.trim().is_empty() && !name.chars().any(char::is_control)
                        }).ok_or_else(|| refusal(
                            Some("spec.components.escape.layers"),
                            "escape layer names must be non-empty strings without control characters",
                        ))?;
                        names.push(format!("\"{}\"", escape_reason(layer)));
                    }
                    if names.is_empty() {
                        return Err(refusal(
                            Some("spec.components.escape.layers"),
                            "escape layers must contain at least one layer",
                        ));
                    }
                    fields.push(format!("layers {}", names.join(", ")));
                }
                if let Some(off) = object.get("off") {
                    if !off.is_boolean() {
                        return Err(refusal(
                            Some("spec.components.escape.off"),
                            "escape off must be a boolean",
                        ));
                    }
                    if off.as_bool() == Some(true) {
                        fields.push("off".to_string());
                    }
                }
                if fields.is_empty() {
                    return Err(refusal(
                        Some("spec.components.escape"),
                        "escape must set method, layers, or off",
                    ));
                }
                Ok::<_, String>(format!(" {{ escape {{ {} }} }}", fields.join(" ")))
            })
            .transpose()?;
        assigned.push((
            refdes,
            kind.to_string(),
            part_id.to_string(),
            value,
            near,
            escape,
        ));
    }
    for (refdes, kind, part_id, value, near, escape) in &assigned {
        let _ = write!(out, "  component {refdes}: {kind} \"{part_id}\"");
        if let Some(v) = value {
            let _ = write!(out, " value \"{}\"", escape_reason(v));
        }
        if let Some(near) = near {
            let _ = write!(
                out,
                " {{ placement_hint {{ near: \"{near}\" priority: hard }} }}"
            );
        }
        if let Some(escape) = escape {
            out.push_str(escape);
        }
        out.push('\n');
    }

    let pin_ref = |text: &str| -> Result<String, String> {
        let (head, pin) = text.split_once('.').ok_or_else(|| {
            refusal(
                Some("spec.connections"),
                format!("'{text}' must be a REF.PIN reference, e.g. \"R1.p1\""),
            )
        })?;
        if !synth_token_ok(head) || !synth_token_ok(pin) {
            return Err(refusal(
                Some("spec.connections"),
                format!("'{text}' is not a plain REF.PIN reference"),
            ));
        }
        Ok(text.to_string())
    };

    if let Some(nets) = spec["nets"].as_array() {
        for net in nets {
            let name = net["name"]
                .as_str()
                .ok_or_else(|| refusal(Some("spec.nets.name"), "every net needs a name"))?;
            let pins = net["pins"].as_array().ok_or_else(|| {
                refusal(
                    Some("spec.nets.pins"),
                    format!("net '{name}' needs a pins array"),
                )
            })?;
            if pins.len() < 2 {
                return Err(refusal(
                    Some("spec.nets.pins"),
                    format!("net '{name}' needs at least two pins"),
                ));
            }
            let mut refs = Vec::new();
            for pin in pins {
                let text = pin.as_str().ok_or_else(|| {
                    refusal(Some("spec.nets.pins"), "pins must be REF.PIN strings")
                })?;
                refs.push(pin_ref(text)?);
            }
            for (i, pair) in refs.windows(2).enumerate() {
                if i == 0 {
                    let _ = writeln!(
                        out,
                        "  connect {} -> {} as \"{}\"",
                        pair[0],
                        pair[1],
                        escape_reason(name)
                    );
                } else {
                    let _ = writeln!(out, "  connect {} -> {}", pair[0], pair[1]);
                }
            }
        }
    }
    if let Some(connections) = spec["connections"].as_array() {
        for conn in connections {
            let from = conn["from"].as_str().ok_or_else(|| {
                refusal(
                    Some("spec.connections"),
                    "each connection needs from/to REF.PIN strings",
                )
            })?;
            let to = conn["to"].as_str().ok_or_else(|| {
                refusal(
                    Some("spec.connections"),
                    "each connection needs from/to REF.PIN strings",
                )
            })?;
            let (from, to) = (pin_ref(from)?, pin_ref(to)?);
            match conn["net"].as_str() {
                Some(net) => {
                    let _ = writeln!(
                        out,
                        "  connect {from} -> {to} as \"{}\"",
                        escape_reason(net)
                    );
                }
                None => {
                    let _ = writeln!(out, "  connect {from} -> {to}");
                }
            }
        }
    }
    if !spec["no_connects"].is_null() && !spec["no_connects"].is_array() {
        return Err(refusal(
            Some("spec.no_connects"),
            "no_connects must be an array of REF.PIN strings",
        ));
    }
    if let Some(no_connects) = spec["no_connects"].as_array() {
        let mut pins = Vec::with_capacity(no_connects.len());
        for item in no_connects {
            let text = item.as_str().ok_or_else(|| {
                refusal(
                    Some("spec.no_connects"),
                    "no_connects entries must be REF.PIN strings",
                )
            })?;
            pins.push(pin_ref(text)?);
        }
        if !pins.is_empty() {
            let _ = writeln!(out, "  no_connect {}", pins.join(", "));
        }
    }
    out.push_str("}\n");
    Ok((board_name, out))
}

/// `synth_synthesize`: prompt-to-PCB in one call. The caller (an agent)
/// translates the free-text brief into the structured `spec` — part ids and
/// pin names discovered in Tier-1/Tier-2, or researched from authoritative
/// external sources and authored/imported into Tier-2 — and Synth does the rest:
/// generate the `.synth`, compile-gate it, write it beside the build,
/// and run the autonomous `synth_build` pipeline (router fallback +
/// layer ladder + first-use provisioning). `dry_run` stops after
/// generation+validation. A spec that does not compile returns the
/// diagnostics instead of a build, so the agent can revise and retry.
#[allow(clippy::too_many_lines)]
fn execute_synthesize(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let prompt = args["prompt"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| {
            refusal(
                Some("prompt"),
                "Missing required 'prompt' (the design brief, recorded in the generated design)",
            )
        })?
        .to_string();
    let spec = args["spec"].clone();
    if spec.is_null() {
        return Err(refusal(
            Some("spec"),
            "Missing required 'spec': the structured brief (name, components, nets/connections) \
             derived from the prompt with exact Tier-1 or Tier-2 part ids",
        ));
    }
    let (name, source) = generate_design_source(&prompt, &spec)?;
    let dry_run = args["dry_run"].as_bool().unwrap_or(false);
    let out_dir = args["out_dir"]
        .as_str()
        .or_else(|| args["out"].as_str())
        .map(PathBuf::from);
    let design_path: Option<PathBuf> = match (args["file_path"].as_str(), &out_dir) {
        (Some(p), _) => Some(PathBuf::from(p)),
        (None, Some(dir)) => Some(dir.join(format!("{name}.synth"))),
        (None, None) if dry_run => None,
        (None, None) => {
            return Err(refusal(
                Some("out_dir"),
                "Missing required 'out_dir' (or 'file_path') for the generated design",
            ));
        }
    };

    // Compile gate on the generated source, exactly as synth_validate sees it.
    let mut compile_args = serde_json::json!({ "source": source.clone() });
    if let Some(path) = &design_path {
        compile_args["file_path"] = Value::String(path.display().to_string());
    }
    if let Some(r) = args["registry_path"].as_str() {
        compile_args["registry_path"] = Value::String(r.to_string());
    }
    if let Some(r) = args["user_registry"].as_str() {
        compile_args["user_registry"] = Value::String(r.to_string());
    }
    if let Some(w) = args["workspace_root"].as_str() {
        compile_args["workspace_root"] = Value::String(w.to_string());
    }
    let (validation, blocking) = match compile_design(&compile_args, default_registry) {
        Ok(compiled) => {
            let diags: Vec<Value> = compiled
                .diagnostics
                .iter()
                .map(|d| {
                    serde_json::json!({
                        "code": d.code,
                        "severity": format!("{:?}", d.severity),
                        "message": d.message.as_deref().unwrap_or(""),
                    })
                })
                .collect();
            let blocking = compiled
                .diagnostics
                .iter()
                .any(|d| d.severity.is_blocking());
            (
                serde_json::json!({ "valid": !blocking, "diagnostics": diags }),
                blocking,
            )
        }
        Err(error) => (serde_json::json!({ "valid": false, "error": error }), true),
    };

    let mut outcome = Outcome::new();
    let mut written: Vec<Value> = Vec::new();
    if !dry_run
        && let Some(path) = &design_path
        && write_verified(&mut outcome, path, source.as_bytes())
    {
        outcome.apply(serde_json::json!({ "design": path.display().to_string() }));
        written.push(serde_json::json!({ "path": path.display().to_string() }));
    }

    let mut result = serde_json::json!({
        "synthesized": !blocking,
        "design_path": design_path.as_ref().map(|p| p.display().to_string()),
        "written_paths": written,
        "source": source,
        "validation": validation,
    });
    if blocking {
        result["outcome"] = outcome.finish().to_value();
        return Ok(result);
    }
    if dry_run {
        result["dry_run"] = Value::Bool(true);
        result["outcome"] = outcome.finish().to_value();
        return Ok(result);
    }

    // Design -> PCB through the autonomous pipeline.
    let build_out = out_dir.unwrap_or_else(|| {
        design_path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    let mut build_args = serde_json::json!({
        "file_path": design_path.as_ref().expect("non-dry-run has a path").display().to_string(),
        "out_dir": build_out.join("build").display().to_string(),
    });
    for key in [
        "router",
        "max_layers",
        "max_attempts",
        "place_route_iterate",
        "router_timeout_secs",
        "layout_file_path",
        "schematic_layout_file_path",
        "registry_path",
        "user_registry",
        "workspace_root",
        "kicad_routing_tools_repo",
        "kicad_routing_tools_python",
        "freerouting_jar",
        "freerouting_java",
        "fastroute_binary",
        "oxitrace_binary",
        "trouting_repo",
        "trouting_python",
        "pcb_router_binary",
        "pcb_router_python",
    ] {
        if !args[key].is_null() {
            build_args[key] = args[key].clone();
        }
    }
    let build_result = execute_build(&build_args, default_registry)?;
    result["verdict"] = build_result["verdict"].clone();
    result["build"] = build_result;
    result["outcome"] = outcome.finish().to_value();
    Ok(result)
}

/// `synth_render_board`: plot a `.kicad_pcb` with `kicad-cli pcb export
/// svg` and rasterize it with the pinned renderer, so placement can be
/// reviewed the way schematic readability is — by looking at it. The
/// session that motivated this placed a board against a reference photo
/// with no way to see its own result except KiCad DRC text.
fn execute_render_board(args: &Value) -> Result<Value, String> {
    use base64::Engine as _;
    let board_path = args["board_path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| refusal(Some("board_path"), "Missing required 'board_path'"))?;
    if !board_path.is_file() {
        return Err(refusal(
            Some("board_path"),
            format!(
                "{} is not a file; export or build the board first \
                 (synth_export / synth_build_board)",
                board_path.display()
            ),
        ));
    }
    let layers: Vec<String> = match args["layers"].as_array() {
        Some(items) => items
            .iter()
            .filter_map(Value::as_str)
            .filter(|layer| !layer.is_empty() && !layer.contains([',', ' ']))
            .map(str::to_string)
            .collect(),
        None => Vec::new(),
    };
    let layers = if layers.is_empty() {
        "F.Cu,B.Cu,F.SilkS,B.SilkS,Edge.Cuts".to_string()
    } else {
        layers.join(",")
    };
    let width_px = parse_width_px(args)?;
    let stem = board_path
        .file_stem()
        .map_or_else(|| "board".to_string(), |s| s.to_string_lossy().into_owned())
        .replace(['/', '\\'], "_");
    let out_dir = args["out_dir"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| board_path.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("could not create {}: {e}", out_dir.display()))?;
    let svg_path = out_dir.join(format!("{stem}-board.svg"));
    let output = std::process::Command::new(synth_drc::kicad_cli::binary())
        .args([
            "pcb",
            "export",
            "svg",
            "--mode-single",
            "--page-size-mode",
            "2",
            "--exclude-drawing-sheet",
            "--output",
        ])
        .arg(&svg_path)
        .args(["--layers", &layers])
        .arg(&board_path)
        .output()
        .map_err(|e| format!("could not run kicad-cli: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "kicad-cli pcb export svg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let svg = std::fs::read(&svg_path)
        .map_err(|e| format!("could not read {}: {e}", svg_path.display()))?;
    let rendered = synth_render::svg_to_png(&svg, width_px)
        .map_err(|e| format!("could not rasterize the board SVG: {e}"))?;
    let png_path = out_dir.join(format!("{stem}-board.png"));
    std::fs::write(&png_path, &rendered.png)
        .map_err(|e| format!("could not write {}: {e}", png_path.display()))?;
    let inline = args.get("inline").and_then(Value::as_bool).unwrap_or(true);
    let mut result = serde_json::json!({
        "status": "ok",
        "board": board_path.display().to_string(),
        "layers": layers,
        "svg_path": svg_path.display().to_string(),
        "png_path": png_path.display().to_string(),
        "width_px": rendered.width_px,
        "height_px": rendered.height_px,
        "png_bytes": rendered.png.len(),
    });
    if inline {
        result["png_base64"] =
            serde_json::json!(base64::engine::general_purpose::STANDARD.encode(&rendered.png));
    }
    let omitted = synth_render::visible_text_count(&svg);
    if omitted > 0 {
        result["warnings"] = serde_json::json!([format!(
            "{omitted} visible <text> element(s) were omitted: the renderer \
             consults no fonts, so silkscreen text drawn as real text does \
             not paint (stroke-font text does)"
        )]);
    }
    Ok(result)
}

/// Parse `net_constraints` from the tool arguments: warns on unknown
/// net names and returns the tightest requested width/clearance in
/// nanometres (plus any warnings, in declaration order).
#[allow(clippy::cast_possible_truncation)]
fn collect_route_constraints(
    args: &Value,
    board: &synth_ir::Board,
) -> (Option<i64>, Option<i64>, Vec<synth_diagnostics::Diagnostic>) {
    let mut diagnostics = Vec::new();
    let valid_net_names: std::collections::HashSet<&str> =
        board.nets.iter().map(|n| n.name.as_str()).collect();

    let mut min_width_nm: Option<i64> = None;
    let mut min_clearance_nm: Option<i64> = None;

    let Some(net_constraints) = args["net_constraints"].as_array() else {
        return (min_width_nm, min_clearance_nm, diagnostics);
    };
    for constraint in net_constraints {
        let Some(net_name) = constraint["net"].as_str() else {
            continue;
        };
        if !valid_net_names.contains(net_name) {
            diagnostics.push(
                synth_diagnostics::DiagnosticBuilder::new(
                    "W-SYNTH-ROUTE-CONSTRAINT-001",
                    synth_diagnostics::Severity::Warning,
                    format!("Unknown net name '{net_name}' in routing constraints"),
                )
                .build(),
            );
        }
        if let Some(w_mm) = constraint["width_mm"].as_f64() {
            let w_nm = (w_mm * 1_000_000.0) as i64;
            min_width_nm = Some(min_width_nm.map_or(w_nm, |cur| cur.max(w_nm)));
        }
        if let Some(c_mm) = constraint["clearance_mm"].as_f64() {
            let c_nm = (c_mm * 1_000_000.0) as i64;
            min_clearance_nm = Some(min_clearance_nm.map_or(c_nm, |cur| cur.max(c_nm)));
        }
    }
    (min_width_nm, min_clearance_nm, diagnostics)
}

/// Route with explicit per-net constraints.
///
/// The constraints are validated against the board and folded into the
/// fabrication policy the external router's output is judged against: a
/// constraint the router ignored would otherwise look like it had been
/// honoured, because the router reports success either way. Copper comes
/// from the engine; the verdict comes from the independent pipeline.
fn execute_route_with_constraints(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let source = get_source_from_args(args)?;
    let file_name = args["file_path"].as_str().unwrap_or("board.synth");

    let parse = synth_parser::parse(&source, file_name.to_string());
    if parse.has_errors() {
        return Ok(serde_json::json!({
            "status": "error",
            "error": "Parse phase produced blocking errors",
            "diagnostics": parse.diagnostics
        }));
    }
    let ast = parse.ast.ok_or("No AST produced")?;
    let import_root = Path::new(file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, file_name);
    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, file_name);
    let board = lowered.board.ok_or("Lowering failed")?;

    let (min_width_nm, min_clearance_nm, diagnostics) = collect_route_constraints(args, &board);

    let engine = resolve_router_for(args, &board)?;
    let mut routed = routing_request(args, engine);
    routed.ground_nets = synth_drc::ground_net_names(&board);
    routed.return_via_critical_nets = Some(synth_drc::return_path_critical_net_names(&board));
    routed.return_via_medium_nets = synth_drc::return_path_medium_net_names(&board);
    // The tightest requested width and clearance become the floor the
    // independent check enforces, so an engine that routed below them is
    // rejected rather than trusted.
    if let Some(width) = min_width_nm {
        routed.policy.min_track_width_nm = routed.policy.min_track_width_nm.max(width);
    }
    if let Some(clearance) = min_clearance_nm {
        routed.policy.min_clearance_nm = routed.policy.min_clearance_nm.max(clearance);
    }

    let routed = route_design_externally_with(args, default_registry, Some(routed))?;
    log_routing_outcome(args, &routed.report);
    let mut payload = routed.payload();
    payload["diagnostics"] = serde_json::json!(diagnostics);
    payload["constraints"] = serde_json::json!({
        "min_track_width_nm": min_width_nm,
        "min_clearance_nm": min_clearance_nm,
        "note": "Applied as the fabrication floor for independent validation; the external engine selects per-net geometry and is judged against these minimums."
    });
    Ok(payload)
}

fn execute_search_registry_vector(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let query = args["query"]
        .as_str()
        .ok_or_else(|| "Missing required parameter 'query'".to_string())?;
    let top_k = args["top_k"].as_u64().unwrap_or(5) as usize;

    let registry =
        load_registry_tiered(args, default_registry).map_err(|e| format!("Registry error: {e}"))?;

    let index = synth_registry::VectorSearchIndex::build(&registry);
    let results = index.search(query, top_k);

    Ok(serde_json::json!({
        "status": "ok",
        "query": query,
        "results_count": results.len(),
        "parts": results
    }))
}

// Kept as `Result<Value, String>` to match every other tool handler's
// signature in the `call_tool` dispatch table, even though this one
// never fails.
#[allow(clippy::unnecessary_wraps)]
fn execute_evaluate_thermal_si(args: &Value) -> Result<Value, String> {
    let width_mm = args["trace_width_mm"].as_f64().unwrap_or(0.20);
    let height_mm = args["dielectric_height_mm"].as_f64().unwrap_or(0.16);
    let thickness_mm = args["trace_thickness_mm"].as_f64().unwrap_or(0.035);
    let er = args["er"].as_f64().unwrap_or(4.3);
    let power_watts = args["power_watts"].as_f64().unwrap_or(0.5);
    let r_theta_ja = args["r_theta_ja"].as_f64().unwrap_or(50.0);

    let params = synth_geometry::MicrostripParams {
        width_mm,
        height_mm,
        thickness_mm,
        er,
    };

    let microstrip_si = synth_geometry::calculate_microstrip_z0(&params);
    let stripline_si =
        synth_geometry::calculate_stripline_z0(width_mm, height_mm, thickness_mm, er);
    let thermal = synth_geometry::estimate_component_thermal("U1", power_watts, r_theta_ja, 25.0);

    Ok(serde_json::json!({
        "status": "ok",
        "microstrip": microstrip_si,
        "stripline": stripline_si,
        "thermal": thermal
    }))
}

fn execute_export_multiboard(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let name = args["project_name"]
        .as_str()
        .unwrap_or("multi_board_system");
    let mut project = synth_ir::MultiBoardProject::new(name);

    if let Some(boards) = args["boards"].as_array() {
        for entry in boards {
            let board = load_multiboard_board(entry, args, default_registry)?;
            project.add_board(board);
        }
    }

    if let Some(mappings) = args["interboard_mappings"].as_array() {
        for m in mappings {
            if let (Some(from_b), Some(from_r), Some(from_p), Some(to_b), Some(to_r), Some(to_p)) = (
                m["from_board"].as_str(),
                m["from_refdes"].as_str(),
                m["from_pin"].as_str(),
                m["to_board"].as_str(),
                m["to_refdes"].as_str(),
                m["to_pin"].as_str(),
            ) {
                project.add_mapping(synth_ir::InterBoardPinMapping {
                    from_board: from_b.to_string(),
                    from_refdes: from_r.to_string(),
                    from_pin: from_p.to_string(),
                    to_board: to_b.to_string(),
                    to_refdes: to_r.to_string(),
                    to_pin: to_p.to_string(),
                });
            }
        }
    }

    let validation = project.validate_multiboard_system();

    Ok(serde_json::json!({
        "status": if validation.is_clean { "ok" } else { "warning" },
        "project_name": name,
        "boards": project.boards.iter().map(|b| b.name.clone()).collect::<Vec<_>>(),
        "total_mappings": validation.total_mappings,
        "matched_pins": validation.matched_pins,
        "matching_percentage": validation.matching_percentage,
        "diagnostics": validation.diagnostics
    }))
}

/// Load one board for `synth_export_multiboard` from `path`/`file_path` or an
/// inline `source`. The optional `name` overrides the board's own name so the
/// mapping's `from_board`/`to_board` values can be short and stable.
fn load_multiboard_board(
    entry: &Value,
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<synth_ir::Board, String> {
    let path = entry["path"].as_str().or(entry["file_path"].as_str());
    let (source, file_name) = match (entry["source"].as_str(), path) {
        (Some(source), _) => (
            source.to_string(),
            entry["file_path"]
                .as_str()
                .unwrap_or("board.synth")
                .to_string(),
        ),
        (None, Some(path)) => (
            std::fs::read_to_string(path)
                .map_err(|e| format!("Could not read board source '{path}': {e}"))?,
            path.to_string(),
        ),
        (None, None) => {
            return Err("Each board needs a 'path', 'file_path', or inline 'source'".to_string());
        }
    };

    let parse = synth_parser::parse(&source, file_name.clone());
    let ast = parse
        .ast
        .ok_or_else(|| format!("Parse failed for board '{file_name}'"))?;
    let import_root = Path::new(&file_name)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, &file_name);
    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| format!("Could not load registry: {e}"))?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file_name);
    let blocking: Vec<_> = resolved
        .diagnostics
        .iter()
        .chain(lowered.diagnostics.iter())
        .filter(|d| d.severity.is_blocking())
        .map(|d| format!("[{}] {}", d.code, d.message.as_deref().unwrap_or("")))
        .collect();
    if !blocking.is_empty() {
        return Err(format!(
            "Board '{file_name}' has blocking diagnostics: {}",
            blocking.join("; ")
        ));
    }
    let mut board = lowered
        .board
        .ok_or_else(|| format!("Lowering failed for board '{file_name}'"))?;
    if let Some(name) = entry["name"].as_str() {
        board.name = name.to_string();
    }
    Ok(board)
}

fn execute_cloud_mcp_endpoint(args: &Value) -> Result<Value, String> {
    let client_id = args["client_id"].as_str().unwrap_or("cloud_mcp_session");
    let payload = args["request_payload"].as_str();

    if let Some(req_str) = payload {
        let res_json =
            crate::cloud_endpoint::CloudMcpServer::handle_jsonrpc_request(req_str, client_id)?;
        Ok(serde_json::from_str(&res_json).map_err(|e| e.to_string())?)
    } else {
        Ok(serde_json::json!({
            "status": "ok",
            "transport": "HTTP SSE / JSON-RPC 2.0",
            "rate_limiter": "Active (60 req/min)",
            "ipc_audit": "IPC Class 3 High Reliability",
            "client_id": client_id
        }))
    }
}

/// Resolve the Tier-2 (per-user) registry directory from args or environment.
fn resolve_user_registry(args: &Value) -> Result<PathBuf, String> {
    if let Some(p) = args["user_registry"].as_str() {
        return Ok(PathBuf::from(p));
    }
    synth_registry::user_registry_dir().ok_or_else(|| {
        "no Tier-2 user registry configured; pass 'user_registry' or set SYNTH_USER_REGISTRY_DIR".to_string()
    })
}

/// Import a component into the Tier-2 registry (R15.4 LCSC / R15.5 KiCad).
/// Why a part's `[footprint_dimensions]` could not be derived, with what to do.
fn dimensions_advice(why: &str) -> String {
    format!(
        "{why}. Add a [footprint_dimensions] table with width_mm and height_mm (the body, in millimetres) to the part, or name a footprint the library has"
    )
}

/// The `[footprint_dimensions]` table of a part's TOML, for the importers that
/// write the file as text.
fn dimensions_table(width_mm: f64, height_mm: f64) -> String {
    format!(
        "\n[footprint_dimensions]\nwidth_mm = {width_mm}\nheight_mm = {height_mm}\ncourtyard_margin_mm = {}\n",
        synth_registry::footprint_svg::COURTYARD_MARGIN_MM
    )
}

/// Gives `part` the footprint size the registry requires. An author's own table
/// is kept, if it is valid; otherwise the size is derived from the named
/// footprint. A part whose size can be neither kept nor derived is refused with
/// what to add, never written without one: the whole user registry would then
/// fail its integrity check.
fn ensure_footprint_dimensions(part: &mut synth_registry::Part) -> Result<(), String> {
    if let Some(dims) = &part.footprint_dimensions {
        if dims.width_mm > 0.0 && dims.height_mm > 0.0 {
            return Ok(());
        }
        return Err(format!(
            "footprint_dimensions must be positive, not width_mm = {} and height_mm = {}",
            dims.width_mm, dims.height_mm
        ));
    }
    let Some(footprint) = part.kicad_footprint.as_deref() else {
        return Err(dimensions_advice(
            "the part names no kicad_footprint and declares no [footprint_dimensions]",
        ));
    };
    let (width_mm, height_mm) = synth_layout::kicad_footprint_loader::derive_footprint_dimensions(
        footprint,
        synth_registry::footprint_svg::COURTYARD_MARGIN_MM,
    )
    .map_err(|why| dimensions_advice(&why))?;
    part.footprint_dimensions = Some(synth_registry::FootprintDimensions {
        width_mm,
        height_mm,
        center_offset_x_mm: None,
        center_offset_y_mm: None,
        courtyard_margin_mm: Some(synth_registry::footprint_svg::COURTYARD_MARGIN_MM),
        mating_face: None,
        mating_plane_offset_mm: None,
        mating_overhang_mm: None,
        mating_seat_mm: None,
        edge_mount: false,
        antenna_face: None,
        antenna_plane_offset_mm: None,
        label_side: None,
        label_hidden: None,
        mount: None,
    });
    Ok(())
}

/// A file an importer will write: which item it is, where, and its content.
type PlannedWrite = (&'static str, PathBuf, String);

/// Import a KiCad board into a Synth project. The whole import is
/// `synth_kicad::import_kicad_project`; this function only resolves the
/// registry and reports the files it wrote.
fn execute_import_project(args: &Value, default_registry: Option<&Path>) -> Result<Value, String> {
    let board = args["board_path"].as_str().ok_or_else(|| {
        refusal(
            Some("board_path"),
            "Missing required parameter 'board_path'",
        )
    })?;
    let out_dir = args["out_dir"].as_str().ok_or_else(|| {
        refusal(
            Some("out_dir"),
            "Missing required parameter 'out_dir' (an empty or absent directory)",
        )
    })?;
    let registry = load_registry_tiered(args, default_registry)
        .map_err(|e| refusal(Some("registry_path"), format!("Registry error: {e}")))?;
    let user_registry = resolve_user_registry_opt(args);
    let schematic = args["sch_path"].as_str().map(Path::new);
    let request = synth_kicad::ProjectImportRequest {
        board: Path::new(board),
        schematic,
        out_dir: Path::new(out_dir),
        registry: &registry,
        user_registry: user_registry.as_deref(),
    };
    let report = synth_kicad::import_kicad_project(&request).map_err(|e| {
        let field = match &e {
            synth_kicad::ProjectImportError::OutputNotEmpty { .. } => Some("out_dir"),
            synth_kicad::ProjectImportError::NotABoard { .. } => Some("board_path"),
            // The message names the exact path; it can be the output
            // directory or the user registry.
            synth_kicad::ProjectImportError::Write { .. } => None,
        };
        refusal(field, e.to_string())
    })?;

    let mut value =
        serde_json::to_value(&report).map_err(|e| format!("cannot serialise the report: {e}"))?;
    let mut outcome = Outcome::new();
    for path in &report.files_written {
        match hash_written(Path::new(path)) {
            Ok(written) => outcome.wrote(written),
            Err(e) => outcome.fail(serde_json::json!({ "path": path }), e),
        }
    }
    outcome.apply(serde_json::json!({ "item": "kicad_project" }));
    value["outcome"] = outcome.finish().to_value();
    Ok(value)
}

/// Import a part.
///
/// The importers only *plan* their writes, so every input is read, parsed
/// and measured before anything touches the registry; a failure there is a
/// refusal with nothing written. The planned files are then written
/// atomically in order, and a failure part-way reports exactly which landed.
fn execute_import_part(args: &Value, _default_registry: Option<&Path>) -> Result<Value, String> {
    let source = args["source"].as_str().unwrap_or("lcsc");
    let user_dir = resolve_user_registry(args).map_err(|e| refusal(Some("user_registry"), e))?;

    let mut writes: Vec<PlannedWrite> = Vec::new();
    let response = match source {
        "lcsc" => import_part_lcsc(args, &user_dir, &mut writes),
        "kicad" => import_part_kicad(args, &user_dir, &mut writes),
        "kicad-zip" => import_part_kicad_zip(args, &user_dir, &mut writes),
        other => {
            return Err(refusal(
                Some("source"),
                format!(
                    "unknown import source '{other}'; expected 'lcsc', 'kicad', or 'kicad-zip'"
                ),
            ));
        }
    }
    .map_err(|e| refusal(None, e))?;

    let mut outcome = Outcome::new();
    let mut planned = writes.iter();
    while let Some((item, path, content)) = planned.next() {
        if write_verified(&mut outcome, path, content.as_bytes()) {
            outcome.apply(serde_json::json!({ "item": item, "path": path.display().to_string() }));
        } else {
            for (rest, rest_path, _) in planned {
                outcome.skip(
                    serde_json::json!({ "item": rest, "path": rest_path.display().to_string() }),
                );
            }
            return Err(write_phase_error(
                outcome,
                format!("import stopped: writing '{}' failed", path.display()),
            ));
        }
    }
    let mut response = response;
    response["outcome"] = outcome.finish().to_value();
    Ok(response)
}

fn import_part_lcsc(
    args: &Value,
    user_dir: &Path,
    writes: &mut Vec<PlannedWrite>,
) -> Result<Value, String> {
    let code = args["code"].as_str().ok_or("lcsc import requires 'code'")?;
    let raw = match args["from_file"].as_str() {
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("from_file read failed: {e}"))?,
        None => return Err(
            "live LCSC CAD fetch is unavailable via MCP; pass 'from_file' with cached EasyEDA JSON"
                .into(),
        ),
    };
    let comp = synth_registry::easyeda::parse_easyeda(&raw)
        .map_err(|e| format!("failed to parse EasyEDA JSON: {e}"))?;
    let id = code.to_lowercase();
    let pins = synth_registry::easyeda::extract_pins(&comp);
    let module = synth_registry::easyeda::to_kicad_mod(&comp, &id);
    let (width_mm, height_mm) =
        synth_layout::kicad_footprint_loader::derive_footprint_dimensions_from_text(
            &module,
            synth_registry::footprint_svg::COURTYARD_MARGIN_MM,
        )
        .map_err(|why| dimensions_advice(&format!("the imported footprint: {why}")))?;

    let fp_dir = args["footprint_dir"]
        .as_str()
        .map_or_else(|| user_dir.join("footprints"), PathBuf::from);
    let pretty = fp_dir.join(format!("{id}.pretty"));
    let kmod_path = pretty.join(format!("{id}.kicad_mod"));
    writes.push(("footprint", kmod_path.clone(), module));

    let mut toml_str = synth_registry::easyeda::generate_part_toml(
        &id,
        code,
        "",
        "",
        &format!("https://lcsc.com/p/{code}.html"),
        &pins,
    );
    toml_str.push_str(&dimensions_table(width_mm, height_mm));
    let part_path = user_dir.join(format!("{id}.synth.toml"));
    writes.push(("part", part_path.clone(), toml_str));

    let pins_json: Vec<serde_json::Value> = pins
        .iter()
        .map(|p| {
            serde_json::json!({
                "name": p,
                "number": p,
                "electrical_type": "bidirectional"
            })
        })
        .collect();

    Ok(serde_json::json!({
        "status": "imported",
        "source": "lcsc",
        "part_id": id,
        "part_path": part_path.display().to_string(),
        "footprint_path": kmod_path.display().to_string(),
        "pin_count": pins.len(),
        "pins": pins_json
    }))
}

fn import_part_kicad(
    args: &Value,
    user_dir: &Path,
    writes: &mut Vec<PlannedWrite>,
) -> Result<Value, String> {
    use std::fmt::Write as _;

    let lib_id = args["lib_id"]
        .as_str()
        .ok_or("kicad import requires 'lib_id'")?;
    let (resolved_lib_id, pins) = resolve_kicad_symbol(lib_id).ok_or_else(|| {
        format!("could not read physical pins for '{lib_id}'; is KiCad installed and on the symbol path?")
    })?;

    let default_id = lib_id
        .split_once(':')
        .map_or(lib_id, |(_, s)| s)
        .to_lowercase()
        .replace([' ', '-', '.', '/'], "_");
    let part_id = args["id"].as_str().map_or(default_id, str::to_string);
    let kind = infer_kind(&resolved_lib_id);
    let footprint = args["footprint"].as_str().map(str::to_string);
    let Some(footprint_id) = footprint.as_deref() else {
        return Err(dimensions_advice(
            "the import names no footprint to measure; pass `footprint` as Library:Name",
        ));
    };
    let (width_mm, height_mm) = synth_layout::kicad_footprint_loader::derive_footprint_dimensions(
        footprint_id,
        synth_registry::footprint_svg::COURTYARD_MARGIN_MM,
    )
    .map_err(|why| dimensions_advice(&why))?;

    let mut out = String::new();
    let _ = writeln!(out, "id = \"{part_id}\"");
    let _ = writeln!(out, "kind = \"{kind}\"");
    out.push_str("description = \"Imported from KiCad stock symbol\"\n");
    let _ = writeln!(out, "kicad_symbol = \"{resolved_lib_id}\"");
    if let Some(footprint) = &footprint {
        let _ = writeln!(out, "kicad_footprint = \"{footprint}\"");
    }
    out.push_str("\n[provenance]\n");
    out.push_str("source = \"imported\"\n");
    out.push_str("reviewed_by = \"\"\n");
    out.push_str("\n[[pins]]\n");
    let names = unique_imported_pin_names(&pins);
    for (p, name) in pins.iter().zip(&names) {
        let _ = writeln!(out, "name = \"{name}\"");
        let _ = writeln!(out, "number = \"{}\"", p.number);
        let _ = writeln!(
            out,
            "electrical_type = \"{}\"",
            imported_electrical_type(&p.name, &p.electrical_type)
        );
        let capabilities = inferred_imported_pin_capabilities(&p.name);
        if !capabilities.is_empty() {
            let _ = writeln!(
                out,
                "capabilities = [{}]",
                capabilities
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        out.push_str("\n[[pins]]\n");
    }
    if !pins.is_empty() {
        out.truncate(out.len() - "\n[[pins]]\n".len());
    }

    out.push_str(&dimensions_table(width_mm, height_mm));
    let part_path = user_dir.join(format!("{part_id}.synth.toml"));
    writes.push(("part", part_path.clone(), out));

    let pins_json: Vec<serde_json::Value> = pins
        .iter()
        .zip(&names)
        .map(|(p, name)| {
            serde_json::json!({
                "name": name,
                "original_name": p.name,
                "number": p.number,
                "electrical_type": imported_electrical_type(&p.name, &p.electrical_type),
                "capabilities": inferred_imported_pin_capabilities(&p.name)
            })
        })
        .collect();

    Ok(serde_json::json!({
        "status": "imported",
        "source": "kicad",
        "part_id": part_id,
        "part_path": part_path.display().to_string(),
        "kind": kind,
        "kicad_symbol": resolved_lib_id,
        "pin_count": pins.len(),
        "footprint_supplied": footprint.is_some(),
        "warning": footprint.is_none().then_some(
            "No footprint was supplied; verify one before fabrication"
        ),
        "pins": pins_json
    }))
}

/// KiCad's stock connector library uses zero-padded unit names, while agents
/// commonly request the human spelling (`Conn_01x3`). Resolve that harmless
/// spelling variation before declaring an import unavailable.
fn resolve_kicad_symbol(
    lib_id: &str,
) -> Option<(String, Vec<synth_layout::kicad_lib_loader::PhysicalPin>)> {
    let mut candidates = vec![lib_id.to_string()];
    if let Some((library, symbol)) = lib_id.split_once(':') {
        let mut aliases = Vec::new();
        if let Some(x_pos) = symbol.rfind('x') {
            let (prefix, count) = symbol.split_at(x_pos + 1);
            if count.len() == 1 && count.chars().all(|c| c.is_ascii_digit()) {
                aliases.push(format!("{library}:{prefix}0{count}"));
            }
        }
        candidates.extend(aliases);
    }
    candidates.into_iter().find_map(|candidate| {
        synth_layout::kicad_lib_loader::physical_pins(&candidate).map(|pins| (candidate, pins))
    })
}

fn canonical_imported_pin_name(name: &str, number: &str) -> String {
    let mut result: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while result.starts_with('_') {
        result.remove(0);
    }
    while result.ends_with('_') {
        result.pop();
    }
    if result.is_empty() {
        result = format!("pin_{number}");
    }
    if result.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        result = format!("pin_{result}");
    }
    result
}

fn unique_imported_pin_names(pins: &[synth_layout::kicad_lib_loader::PhysicalPin]) -> Vec<String> {
    let mut used = std::collections::HashSet::new();
    pins.iter()
        .map(|pin| {
            let base = canonical_imported_pin_name(&pin.name, &pin.number);
            let mut candidate = base.clone();
            if !used.insert(candidate.clone()) {
                let suffix = canonical_imported_pin_name("", &pin.number);
                candidate = format!("{base}_{suffix}");
                let mut index = 2;
                while !used.insert(candidate.clone()) {
                    candidate = format!("{base}_{suffix}_{index}");
                    index += 1;
                }
            }
            candidate
        })
        .collect()
}

/// Infer only unambiguous Synth protocol capabilities from standard KiCad
/// signal names. KiCad symbols carry electrical direction but commonly omit
/// the semantic tags consumed by Synth ERC.
fn inferred_imported_pin_capabilities(name: &str) -> Vec<&'static str> {
    let upper = name.to_ascii_uppercase();
    let mut caps = Vec::new();
    if upper.contains("USB_DP") || upper == "D+" {
        caps.push("usb_dp");
    }
    if upper.contains("USB_DM") || upper == "D-" {
        caps.push("usb_dn");
    }
    if upper.contains("QSPI_SS") || upper.ends_with("_CS") || upper == "CS" {
        caps.push("spi_cs");
    }
    if upper.contains("QSPI_SCLK") || upper.ends_with("_SCK") || upper == "SCK" {
        caps.push("spi_sck");
    }
    if upper.contains("QSPI_SD0") || upper.ends_with("_MOSI") || upper == "MOSI" {
        caps.push("spi_mosi");
    }
    if upper.contains("QSPI_SD1") || upper.ends_with("_MISO") || upper == "MISO" {
        caps.push("spi_miso");
    }
    if upper.starts_with("GPIO") {
        caps.push("gpio");
    }
    if upper == "RUN" || upper.contains("RESET") {
        caps.push("reset");
    }
    caps
}

fn imported_electrical_type(name: &str, raw: &str) -> String {
    let upper = name.to_ascii_uppercase();
    if upper.contains("USB_DP") {
        "differential_positive".into()
    } else if upper.contains("USB_DM") {
        "differential_negative".into()
    } else {
        map_kicad_electrical_type(raw)
    }
}

/// Import a part from a SnapEDA/UltraLibrarian "Export to KiCad" zip
/// (or any single-part KiCad-format export zip) already present on
/// disk. Neither vendor offers a public API and both prohibit
/// automated access to their sites in their Terms of Service, so this
/// never contacts snapeda.com/ultralibrarian.com — the agent (or the
/// human it's working with) downloads the zip through their own
/// browser session first, and this tool only reads that local file.
/// The body size of the footprint in a KiCad zip import, or why it cannot be
/// measured, with what to add.
fn zip_footprint_dimensions(
    import: &synth_layout::kicad_zip::KicadZipImport,
) -> Result<(f64, f64), String> {
    let Some(text) = import.footprint_text.as_deref() else {
        return Err(dimensions_advice("the zip holds no footprint to measure"));
    };
    synth_layout::kicad_footprint_loader::derive_footprint_dimensions_from_text(
        text,
        synth_registry::footprint_svg::COURTYARD_MARGIN_MM,
    )
    .map_err(|why| dimensions_advice(&format!("the zip's footprint: {why}")))
}

fn import_part_kicad_zip(
    args: &Value,
    user_dir: &Path,
    writes: &mut Vec<PlannedWrite>,
) -> Result<Value, String> {
    use std::fmt::Write as _;

    let zip_path = args["zip_path"]
        .as_str()
        .ok_or("kicad-zip import requires 'zip_path' (path to a downloaded .zip)")?;
    let bytes = std::fs::read(zip_path).map_err(|e| format!("could not read {zip_path}: {e}"))?;
    let import = synth_layout::kicad_zip::parse_kicad_zip(&bytes)?;

    let default_id = import
        .symbol_name
        .to_lowercase()
        .replace([' ', '-', '.', '/'], "_");
    let part_id = args["id"].as_str().map_or(default_id, str::to_string);
    let kind = infer_kind(&import.symbol_name);
    let (width_mm, height_mm) = zip_footprint_dimensions(&import)?;

    let mut out = String::new();
    let _ = writeln!(out, "id = \"{part_id}\"");
    let _ = writeln!(out, "kind = \"{kind}\"");
    let _ = writeln!(
        out,
        "description = \"Imported from a KiCad-format export zip ({zip_path})\""
    );

    let mut footprint_path: Option<PathBuf> = None;
    if let Some(fp_text) = &import.footprint_text {
        let fp_dir = user_dir.join("footprints");
        let pretty = fp_dir.join(format!("{part_id}.pretty"));
        let kmod = pretty.join(format!("{part_id}.kicad_mod"));
        writes.push(("footprint", kmod.clone(), fp_text.clone()));
        let _ = writeln!(out, "kicad_footprint = \"{part_id}:{part_id}\"");
        footprint_path = Some(kmod);
    }
    let _ = writeln!(out);

    let zip_pins: Vec<synth_layout::kicad_lib_loader::PhysicalPin> = import
        .pins
        .iter()
        .map(|pin| synth_layout::kicad_lib_loader::PhysicalPin {
            number: pin.number.clone(),
            name: pin.name.clone(),
            electrical_type: pin.electrical_type.clone(),
            x: pin.x,
            y: pin.y,
        })
        .collect();
    let names = unique_imported_pin_names(&zip_pins);
    for (pin, name) in import.pins.iter().zip(&names) {
        let _ = writeln!(out, "[[pins]]");
        let _ = writeln!(out, "name = \"{name}\"");
        let _ = writeln!(out, "number = \"{}\"", pin.number);
        let _ = writeln!(
            out,
            "electrical_type = \"{}\"",
            imported_electrical_type(&pin.name, &pin.electrical_type)
        );
        let capabilities = inferred_imported_pin_capabilities(&pin.name);
        if !capabilities.is_empty() {
            let _ = writeln!(
                out,
                "capabilities = [{}]",
                capabilities
                    .iter()
                    .map(|c| format!("\"{c}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let _ = writeln!(out, "required = false");
    }
    out.push_str("\n[provenance]\n");
    out.push_str("source = \"imported\"\n");
    out.push_str("generator = \"synth-part-import-zip 0.1\"\n");
    out.push_str("reviewed_by = \"\"\n");

    out.push_str(&dimensions_table(width_mm, height_mm));
    let part_path = user_dir.join(format!("{part_id}.synth.toml"));
    writes.push(("part", part_path.clone(), out));

    let pins_json: Vec<serde_json::Value> = import
        .pins
        .iter()
        .zip(&names)
        .map(|(p, name)| {
            serde_json::json!({
                "name": name,
                "original_name": p.name,
                "number": p.number,
                "electrical_type": imported_electrical_type(&p.name, &p.electrical_type),
                "capabilities": inferred_imported_pin_capabilities(&p.name)
            })
        })
        .collect();

    Ok(serde_json::json!({
        "status": "imported",
        "source": "kicad-zip",
        "part_id": part_id,
        "part_path": part_path.display().to_string(),
        "footprint_path": footprint_path.map(|p| p.display().to_string()),
        "kind": kind,
        "pin_count": import.pins.len(),
        "pins": pins_json
    }))
}

/// Persist a human/agent-authored part into the Tier-2 registry after validation.
fn execute_author_part(args: &Value, _default_registry: Option<&Path>) -> Result<Value, String> {
    let toml_src = args["part_toml"].as_str().ok_or_else(|| {
        refusal(
            Some("part_toml"),
            "author_part requires 'part_toml' (TOML string)",
        )
    })?;
    let mut part: synth_registry::Part = toml::from_str(toml_src)
        .map_err(|e| refusal(Some("part_toml"), format!("invalid part TOML: {e}")))?;

    if part.id.as_str().is_empty() {
        return Err(refusal(
            Some("part_toml.id"),
            "part TOML must include a non-empty 'id'",
        ));
    }
    if part.pins.is_empty() {
        return Err(refusal(
            Some("part_toml.pins"),
            "part TOML must declare at least one [[pins]] entry",
        ));
    }
    for (index, p) in part.pins.iter().enumerate() {
        if p.name.is_empty() || p.number.0.is_empty() {
            return Err(refusal(
                Some(&format!("part_toml.pins[{index}]")),
                "each pin must have a non-empty name and number",
            ));
        }
    }
    let provenance = part.provenance.get_or_insert_with(Default::default);
    // The tool owns the origin fields: callers provide evidence, not a claim
    // that their record was seeded, imported by another tool, or reviewed.
    provenance.source = synth_registry::ProvenanceSource::Authored;
    provenance.generator = Some("synth_author_part".into());

    // The registry requires every part to declare its footprint's size, and an
    // author who names a stock footprint has no reason to measure it.
    ensure_footprint_dimensions(&mut part).map_err(|e| refusal(Some("part_toml"), e))?;

    let serialized = toml::to_string_pretty(&part).map_err(|e| refusal(None, e.to_string()))?;
    // Reuse the registry loader's post-parse checks so the tool cannot write
    // a part that every later registry load rejects.
    let filename = format!("{}.synth.toml", part.id.as_str());
    synth_registry::load_from_strs(&[(&filename, &serialized)])
        .map_err(|e| refusal(Some("part_toml"), format!("invalid part TOML: {e}")))?;

    // A made-up or mistyped LCSC number orders whatever LCSC sells under it,
    // so it is checked against LCSC before the part is kept.
    let lcsc = synth_registry::check_lcsc_record(
        &part,
        part.lcsc_pn
            .as_deref()
            .map_or_else(|| Err(String::new()), lcsc_lookup),
    );
    if lcsc.status == synth_registry::CheckStatus::Fail {
        let why: Vec<String> = lcsc
            .findings
            .iter()
            .filter(|f| f.level == synth_registry::FindingLevel::Blocking)
            .map(|f| format!("{} {}: {}", f.code, f.message, f.found))
            .collect();
        return Err(refusal(
            Some("part_toml"),
            format!(
                "the part's lcsc_pn does not order it: {}. Look the part up \
                 (synth_search_registry_web) and name the LCSC number that sells it, or \
                 leave lcsc_pn out",
                why.join("; ")
            ),
        ));
    }

    let user_dir = resolve_user_registry(args).map_err(|e| refusal(Some("user_registry"), e))?;
    let qualification = qualify_authored(&part, &user_dir)?;
    let path = user_dir.join(&filename);

    let mut outcome = Outcome::new();
    if !write_verified(&mut outcome, &path, serialized.as_bytes()) {
        return Err(write_phase_error(
            outcome,
            format!("writing '{}' failed", path.display()),
        ));
    }
    // Readback: the file must load as a registry part, not merely hold bytes.
    let reread = std::fs::read_to_string(&path).unwrap_or_default();
    if synth_registry::load_from_strs(&[(&filename, &reread)]).is_err() {
        outcome.unconfirmed(
            &path,
            "the written part does not load back from the registry",
        );
    }
    outcome.apply(serde_json::json!({ "part_id": part.id.as_str() }));

    Ok(serde_json::json!({
        "status": "authored",
        "part_id": part.id.as_str(),
        "path": path.display().to_string(),
        "pin_count": part.pins.len(),
        "qualification": qualification,
        "lcsc_record": lcsc_note(&lcsc),
        "outcome": outcome.finish().to_value()
    }))
}

/// Qualify a part about to be authored against the installed KiCad libraries,
/// the user's own footprints included, and refuse it when it disagrees with
/// them: a symbol or footprint KiCad does not have, a pin on no pad, a pin
/// name on the wrong symbol pad. A part written from memory goes wrong in
/// exactly these ways, and every later board that used it would carry the
/// mistake to the fab.
///
/// Who reviewed the part (`008`, `015`) is not judged here: an authored part
/// is unreviewed by design, and `--allow-unverified-parts` is that gate.
/// What could not be checked, because a library is not installed, is
/// returned rather than refused, so the caller knows the part is unproven.
fn qualify_authored(part: &synth_registry::Part, user_dir: &Path) -> Result<Value, String> {
    synth_layout::kicad_footprint_loader::register_user_footprint_dir(user_dir.join("footprints"));
    let facts = synth_layout::qualify_facts::InstalledKicad;
    let q = synth_registry::qualify_part(part, &facts, &facts);
    let wrong: Vec<String> = q
        .blocking_findings()
        .filter(|f| !matches!(f.code.as_str(), "E-SYNTH-QUAL-008" | "E-SYNTH-QUAL-015"))
        .map(|f| {
            format!(
                "{}: {}; expected {}; found {}",
                f.code, f.message, f.expected, f.found
            )
        })
        .collect();
    if !wrong.is_empty() {
        return Err(refusal(
            Some("part_toml"),
            format!(
                "the part disagrees with the KiCad libraries, so it was not written. {}. \
                 Correct the part from its datasheet and the names the library has, then author it again.",
                wrong.join(". ")
            ),
        ));
    }
    Ok(serde_json::json!({
        "status": if q.unknown_checks().next().is_some() { "unproven" } else { "checked" },
        "unknown": q
            .unknown_checks()
            .map(|c| serde_json::json!({ "check": c.name, "reason": c.unknown_reason }))
            .collect::<Vec<_>>(),
        "review": q
            .review_findings()
            .map(|f| serde_json::json!({ "code": f.code, "message": f.message, "found": f.found }))
            .collect::<Vec<_>>(),
    }))
}

thread_local! {
    /// What `synth_author_part` asks instead of LCSC, in tests.
    #[allow(clippy::type_complexity)]
    static LCSC_STAND_IN: RefCell<Option<Box<dyn Fn(&str) -> Result<synth_registry::LcscLookup, String>>>> =
        const { RefCell::new(None) };
}

/// What LCSC sells under `code`. Tests never reach the network: they answer
/// through `LCSC_STAND_IN`, or LCSC is not asked.
fn lcsc_lookup(code: &str) -> Result<synth_registry::LcscLookup, String> {
    if let Some(answer) = LCSC_STAND_IN.with(|s| s.borrow().as_ref().map(|answer| answer(code))) {
        return answer;
    }
    if cfg!(test) {
        return Err("LCSC is not asked in tests".into());
    }
    synth_supply::ProductRecords::default_location().lookup(code)
}

/// The LCSC check as the tool reports it on a part it kept.
fn lcsc_note(check: &synth_registry::Check) -> Value {
    match check.status {
        synth_registry::CheckStatus::NotApplicable => serde_json::json!({ "status": "no_lcsc_pn" }),
        synth_registry::CheckStatus::Unknown => serde_json::json!({
            "status": "unchecked",
            "reason": check.unknown_reason,
        }),
        _ => serde_json::json!({
            "status": "checked",
            "review": check
                .findings
                .iter()
                .map(|f| format!("{} {}: {}", f.code, f.message, f.found))
                .collect::<Vec<_>>(),
        }),
    }
}

thread_local! {
    /// Test stand-in for the two network search sources, mirroring
    /// `LCSC_STAND_IN`: `(direct JLC/LCSC search, pcbparts search)`.
    /// Tests never reach the network through this tool.
    #[allow(clippy::type_complexity)]
    static WEB_SEARCH_STAND_IN: RefCell<
        Option<(
            Box<dyn Fn(&str, usize) -> Result<Vec<synth_supply::PartCandidate>, String>>,
            Box<dyn Fn(&str, usize) -> Result<Vec<synth_supply::PartCandidate>, String>>,
        )>,
    > = const { RefCell::new(None) };
}

/// Run `fut` to completion from synchronous tool code, whether or not
/// a tokio runtime is already entered on this thread.
fn block_on_supply<F>(fut: F) -> Result<F::Output, String>
where
    F: std::future::Future,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(rt.block_on(fut))
}

/// The two network keyword-search sources: direct JLCPCB/LCSC and the
/// pcbparts MCP server's `jlc_search`. Run concurrently; each failure
/// is reported, never fatal — the caller merges whatever answered
/// with the local registry.
fn web_search_sources(
    query: &str,
    limit: usize,
) -> (
    Result<Vec<synth_supply::PartCandidate>, String>,
    Result<Vec<synth_supply::PartCandidate>, String>,
) {
    if let Some((direct, pcbparts)) = WEB_SEARCH_STAND_IN.with(|s| {
        s.borrow()
            .as_ref()
            .map(|(d, p)| (d(query, limit), p(query, limit)))
    }) {
        return (direct, pcbparts);
    }
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        block_on_supply(async {
            let direct = synth_supply::LcscDistributor::new();
            let pcbparts = synth_supply::PcbpartsClient::from_env();
            let direct_fut = direct.search(query, limit);
            let pcb_fut = async {
                if synth_supply::pcbparts::env_disabled() {
                    Err(synth_supply::SupplyError::ProviderUnavailable {
                        distributor: "pcbparts".to_string(),
                        reason: "disabled via SYNTH_PCBPARTS_DISABLED".to_string(),
                    })
                } else {
                    pcbparts.search_jlc(query, limit).await
                }
            };
            let (direct_res, pcb_res) = tokio::join!(direct_fut, pcb_fut);
            (
                direct_res.map_err(|e| e.to_string()),
                pcb_res.map_err(|e| e.to_string()),
            )
        })
    }));
    match run {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => (Err(e.clone()), Err(e)),
        Err(_) => (
            Err("web part search panicked".to_string()),
            Err("web part search panicked".to_string()),
        ),
    }
}

/// Merge direct-catalogue and pcbparts candidates into one list of
/// JSON objects. Candidates sold under the same LCSC number (or, when
/// none, the same MPN) merge — direct-catalogue fields win, gaps are
/// filled from pcbparts (which adds specs/library class), and
/// `sources` records who reported the part.
fn merge_candidates(
    direct: Vec<synth_supply::PartCandidate>,
    pcbparts: Vec<synth_supply::PartCandidate>,
) -> Vec<Value> {
    fn key(c: &synth_supply::PartCandidate, ordinal: usize) -> String {
        if let Some(code) = &c.lcsc_pn {
            format!("lcsc:{}", code.to_uppercase())
        } else if let Some(mpn) = &c.mpn {
            format!("mpn:{}", mpn.trim().to_uppercase())
        } else {
            // No identity at all: two distinct unidentifiable
            // candidates must not collapse into one another.
            format!("unidentified:{ordinal}")
        }
    }
    fn fill_from(base: &mut synth_supply::PartCandidate, extra: &synth_supply::PartCandidate) {
        if base.mpn.is_none() {
            base.mpn.clone_from(&extra.mpn);
        }
        if base.manufacturer.is_none() {
            base.manufacturer.clone_from(&extra.manufacturer);
        }
        if base.package.is_none() {
            base.package.clone_from(&extra.package);
        }
        if base.description.is_none() {
            base.description.clone_from(&extra.description);
        }
        if base.category.is_none() {
            base.category.clone_from(&extra.category);
        }
        if base.subcategory.is_none() {
            base.subcategory.clone_from(&extra.subcategory);
        }
        if base.stock_qty.is_none() {
            base.stock_qty = extra.stock_qty;
            base.in_stock = extra.in_stock;
        }
        if base.moq.is_none() {
            base.moq = extra.moq;
        }
        if base.price_tiers.is_empty() {
            base.price_tiers.clone_from(&extra.price_tiers);
        }
        if base.unit_price_usd.is_none() {
            base.unit_price_usd = extra.unit_price_usd;
        }
        if base.library_type.is_none() {
            base.library_type.clone_from(&extra.library_type);
        }
        base.preferred |= extra.preferred;
        if base.datasheet_url.is_none() {
            base.datasheet_url.clone_from(&extra.datasheet_url);
        }
        if base.specs.is_none() {
            base.specs.clone_from(&extra.specs);
        }
        for source in &extra.sources {
            if !base.sources.contains(source) {
                base.sources.push(source.clone());
            }
        }
    }

    let mut merged: Vec<synth_supply::PartCandidate> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (ordinal, candidate) in direct.into_iter().chain(pcbparts).enumerate() {
        let key = key(&candidate, ordinal);
        if let Some(&at) = index.get(&key) {
            let mut extra = candidate;
            extra.sources = vec![extra.distributor.clone()];
            fill_from(&mut merged[at], &extra);
        } else {
            index.insert(key, merged.len());
            merged.push(candidate);
        }
    }
    merged
        .iter()
        .map(|c| serde_json::to_value(c).unwrap_or(Value::Null))
        .collect()
}

/// Keyword search every part source synth knows about and merge the
/// answers: the local Tier-1 + Tier-2 registries (embedded-seed
/// fallback included), a direct keyword search of the JLCPCB/LCSC
/// catalogue, and pcbparts' parametric `jlc_search` over the same
/// catalogue plus Mouser/DigiKey-shaped data. Each source failing is
/// reported under `sources`/`errors`; the tool itself only errors on
/// an empty query, so an agent always gets candidates or a clear
/// account of why not — never a bare tool error.
fn execute_search_registry_web(
    args: &Value,
    default_registry: Option<&Path>,
) -> Result<Value, String> {
    let query = args["query"].as_str().unwrap_or("").trim();
    if query.is_empty() {
        return Err("search requires a non-empty 'query'".into());
    }
    let limit = search_limit(args, 20);
    let include_pins = args["include_pins"].as_bool().unwrap_or(false);

    // Local registry (never fatal: an explicit bad path is the only
    // load failure, and even then the web sources may still answer).
    let registry = load_registry_tiered(args, default_registry);
    let (local_parts, local_total, local_by_lcsc, local_by_mpn, local_error) = match &registry {
        Ok(reg) => {
            let mut by_lcsc = std::collections::HashMap::new();
            let mut by_mpn = std::collections::HashMap::new();
            for (_id, part) in reg.iter() {
                if let Some(code) = &part.lcsc_pn {
                    by_lcsc.insert(code.to_uppercase(), part.id.as_str().to_string());
                }
                if let Some(mpn) = &part.mpn {
                    by_mpn.insert(mpn.trim().to_uppercase(), part.id.as_str().to_string());
                }
            }
            let mut hits = filter_registry_matches(reg, query, "", include_pins);
            let total = hits.len();
            hits.truncate(limit);
            (hits, total, by_lcsc, by_mpn, None)
        }
        Err(e) => (
            Vec::new(),
            0,
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
            Some(format!("Could not load registry: {e}")),
        ),
    };

    let (direct, pcbparts) = web_search_sources(query, limit);
    let (direct_parts, direct_error) = match direct {
        Ok(parts) => (parts, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    let (pcb_parts, pcb_error) = match pcbparts {
        Ok(parts) => (parts, None),
        Err(e) => (Vec::new(), Some(e)),
    };

    let direct_count = direct_parts.len();
    let pcb_count = pcb_parts.len();
    let mut merged = merge_candidates(direct_parts, pcb_parts);
    let merged_total = merged.len();
    merged.truncate(limit);
    // Cross-reference: a web candidate the local registries already
    // carry (same LCSC number or MPN) names its local part id, so the
    // agent can use it in a design without importing anything.
    for candidate in &mut merged {
        let local_id = candidate["lcsc_pn"]
            .as_str()
            .and_then(|code| local_by_lcsc.get(&code.to_uppercase()))
            .or_else(|| {
                candidate["mpn"]
                    .as_str()
                    .and_then(|mpn| local_by_mpn.get(&mpn.trim().to_uppercase()))
            });
        if let Some(id) = local_id {
            candidate["local_part_id"] = serde_json::json!(id);
        }
    }

    let source_status = |count: usize, error: &Option<String>| {
        if let Some(e) = error {
            serde_json::json!({ "status": "error", "count": count, "error": e })
        } else {
            serde_json::json!({ "status": "ok", "count": count })
        }
    };
    let mut errors = serde_json::Map::new();
    if let Some(e) = &local_error {
        errors.insert("local_registry".to_string(), serde_json::json!(e));
    }
    if let Some(e) = &direct_error {
        errors.insert("jlcpcb_direct".to_string(), serde_json::json!(e));
    }
    if let Some(e) = &pcb_error {
        errors.insert("pcbparts".to_string(), serde_json::json!(e));
    }

    let mut resp = serde_json::json!({
        "status": if merged.is_empty() && local_parts.is_empty() { "no_results" } else { "ok" },
        "query": query,
        "total_matches": merged_total + local_total,
        "parts": merged,
        "local_parts": local_parts,
        "sources": {
            "local_registry": source_status(0, &local_error),
            "jlcpcb_direct": source_status(0, &direct_error),
            "pcbparts": source_status(0, &pcb_error),
        }
    });
    resp["sources"]["local_registry"]["count"] =
        serde_json::json!(resp["local_parts"].as_array().map_or(0, Vec::len));
    resp["sources"]["jlcpcb_direct"]["count"] = serde_json::json!(direct_count);
    resp["sources"]["pcbparts"]["count"] = serde_json::json!(pcb_count);
    if !errors.is_empty() {
        resp["errors"] = Value::Object(errors);
    }
    Ok(resp)
}

/// Look up one part on the web: by LCSC/JLCPCB number or MPN, on
/// JLCPCB/LCSC (direct catalogue + pcbparts detail) or — via pcbparts,
/// whose hosted Mouser/DigiKey quotas are shared — on Mouser/DigiKey.
/// A not-found answer is a structured `status: "not_found"` with the
/// per-source errors, not a tool error.
#[allow(clippy::too_many_lines)]
fn execute_get_part_web(args: &Value) -> Result<Value, String> {
    let lcsc = args["lcsc_pn"]
        .as_str()
        .or_else(|| args["lcsc"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mpn = args["mpn"]
        .as_str()
        .or_else(|| args["part_number"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(keyword) = lcsc.or(mpn) else {
        return Err("synth_get_part_web requires 'lcsc_pn' (e.g. \"C8734\") or 'mpn'".to_string());
    };
    let distributor = args["distributor"]
        .as_str()
        .unwrap_or("jlcpcb")
        .trim()
        .to_lowercase();

    match distributor.as_str() {
        "mouser" | "digikey" => {
            let Some(mpn) = mpn else {
                return Err(format!(
                    "{distributor} lookup needs a manufacturer part number ('mpn'); an LCSC number only identifies the part at JLCPCB/LCSC"
                ));
            };
            if synth_supply::pcbparts::env_disabled() {
                return Err(
                    "pcbparts is disabled (SYNTH_PCBPARTS_DISABLED); Mouser/DigiKey lookup runs through it"
                        .to_string(),
                );
            }
            let client = synth_supply::PcbpartsClient::from_env();
            let value = block_on_supply(async {
                if distributor == "mouser" {
                    client.mouser_get_part(mpn).await
                } else {
                    client.digikey_get_part(mpn).await
                }
            })?
            .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({
                "status": "ok",
                "distributor": distributor,
                "source": format!("pcbparts ({})", client.endpoint()),
                "part_number": mpn,
                "part": value,
            }))
        }
        "jlcpcb" | "lcsc" | "jlc" => {
            // Direct catalogue search finds the candidate; pcbparts
            // detail (price tiers, datasheet, specs) joins it when the
            // LCSC number is known. Both run; either may fail alone.
            let (direct, detail) = {
                let direct_client = synth_supply::LcscDistributor::new();
                let pcb = synth_supply::PcbpartsClient::from_env();
                let code = lcsc.map(ToString::to_string);
                let mpn_owned = mpn.map(ToString::to_string);
                block_on_supply(async move {
                    let search = direct_client.search(keyword, 10);
                    let detail = async {
                        if synth_supply::pcbparts::env_disabled() {
                            return Err(synth_supply::SupplyError::ProviderUnavailable {
                                distributor: "pcbparts".to_string(),
                                reason: "disabled via SYNTH_PCBPARTS_DISABLED".to_string(),
                            });
                        }
                        match (&code, &mpn_owned) {
                            (Some(code), _) => pcb.get_part(code).await,
                            (None, Some(mpn)) => pcb.get_part_by_mpn(mpn).await,
                            (None, None) => unreachable!("keyword checked above"),
                        }
                    };
                    let (search, detail) = tokio::join!(search, detail);
                    (search, detail)
                })?
            };
            let exact = direct.ok().and_then(|candidates| {
                candidates.into_iter().find(|c| {
                    lcsc.is_some_and(|code| {
                        c.lcsc_pn
                            .as_deref()
                            .is_some_and(|found| found.eq_ignore_ascii_case(code))
                    }) || mpn.is_some_and(|want| {
                        c.mpn
                            .as_deref()
                            .is_some_and(|found| found.trim().eq_ignore_ascii_case(want.trim()))
                    })
                })
            });
            let mut resp = serde_json::json!({
                "status": if exact.is_some() || detail.is_ok() { "ok" } else { "not_found" },
                "distributor": "jlcpcb",
                "part_number": keyword,
                "part": exact,
            });
            match detail {
                Ok(value) => resp["pcbparts_detail"] = value,
                Err(e) => resp["pcbparts_error"] = serde_json::json!(e.to_string()),
            }
            Ok(resp)
        }
        other => Err(format!(
            "unknown distributor '{other}'; use \"jlcpcb\" (or \"lcsc\"), \"mouser\" or \"digikey\""
        )),
    }
}

/// Compatibility-checked replacements for an LCSC/JLCPCB number, via
/// pcbparts `jlc_find_alternatives`.
fn execute_find_alternatives_web(args: &Value) -> Result<Value, String> {
    let lcsc = args["lcsc_pn"]
        .as_str()
        .or_else(|| args["lcsc"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "synth_find_alternatives_web requires 'lcsc_pn'".to_string())?;
    if synth_supply::pcbparts::env_disabled() {
        return Err(
            "pcbparts is disabled (SYNTH_PCBPARTS_DISABLED); alternatives come from it".to_string(),
        );
    }
    let limit = search_limit(args, 20);
    let client = synth_supply::PcbpartsClient::from_env();
    let value =
        block_on_supply(client.find_alternatives(lcsc, limit))?.map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "status": "ok",
        "source": format!("pcbparts ({})", client.endpoint()),
        "lcsc_pn": lcsc,
        "alternatives": value,
    }))
}

/// Pin names/numbers for an LCSC/JLCPCB part from its EasyEDA symbol,
/// via pcbparts `jlc_get_pinout` — the datasheet-substitute an agent
/// needs before authoring/importing a part.
fn execute_part_pinout_web(args: &Value) -> Result<Value, String> {
    let lcsc = args["lcsc_pn"]
        .as_str()
        .or_else(|| args["lcsc"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "synth_part_pinout_web requires 'lcsc_pn'".to_string())?;
    if synth_supply::pcbparts::env_disabled() {
        return Err(
            "pcbparts is disabled (SYNTH_PCBPARTS_DISABLED); pinouts come from it".to_string(),
        );
    }
    let footprint = args["footprint"].as_bool().unwrap_or(false);
    let client = synth_supply::PcbpartsClient::from_env();
    let value = block_on_supply(client.get_pinout(lcsc, footprint))?.map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "status": "ok",
        "source": format!("pcbparts ({})", client.endpoint()),
        "lcsc_pn": lcsc,
        "pinout": value,
    }))
}

/// Map a KiCad electrical type string to a synth `ElectricalType` variant name.
fn map_kicad_electrical_type(kt: &str) -> String {
    match kt.to_uppercase().as_str() {
        "INPUT" => "input",
        "OUTPUT" => "output",
        "BIDIR" | "BIDIRECTIONAL" => "bidirectional",
        "TRISTATE" => "tristate",
        "PASSIVE" => "passive",
        "FREE" => "free",
        "POWER_IN" | "PWRIN" => "power_input",
        "POWER_OUT" | "PWROUT" => "power_output",
        "OPENCOLLECTOR" => "open_collector",
        "OPENEMITTER" => "open_emitter",
        "NC" | "NOTCONNECTED" => "nc",
        _ => "unclassified",
    }
    .to_string()
}

/// Heuristically infer a synth `kind` from a KiCad library/symbol id.
fn infer_kind(lib_id: &str) -> String {
    let lower = lib_id.to_lowercase();
    if lower.contains("resistor") || lower.starts_with("device:r") {
        "resistor"
    } else if lower.contains("capacitor") || lower.starts_with("device:c") {
        "capacitor"
    } else if lower.contains("inductor") || lower.starts_with("device:l") {
        "inductor"
    } else if lower.contains("diode") || lower.contains("led") {
        "diode"
    } else if lower.contains("transistor") || lower.contains("fet") || lower.contains("mosfet") {
        "transistor"
    } else if lower.contains("connector") || lower.contains("conn") {
        "connector"
    } else if lower.contains("crystal") || lower.contains("oscillator") {
        "crystal"
    } else if lower.contains("regulator") || lower.contains("ldo") {
        "regulator"
    } else {
        // "74"/"ic"/"mcu"/"microcontroller" and anything else default to "ic".
        "ic"
    }
    .to_string()
}

#[cfg(test)]
mod tool_path_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_calls_tool_paths_stay_on_that_calls_request() {
        let engine = synth_router::RouterEngine::Freerouting;
        let first = routing_request(
            &json!({ "freerouting_jar": "/call-one/freerouting.jar", "kicad_routing_tools_repo": "/call-one/krt", "tau_binary": "/call-one/tau" }),
            engine,
        );
        assert_eq!(
            first.tools.freerouting_jar,
            Some(PathBuf::from("/call-one/freerouting.jar"))
        );
        assert_eq!(first.tools.krt_repo, Some(PathBuf::from("/call-one/krt")));
        assert_eq!(first.tools.tau_bin, Some(PathBuf::from("/call-one/tau")));
        assert_eq!(
            router_tool_paths(&json!({ "tau_binary": "/call-one/tau" })).tau_bin,
            Some(PathBuf::from("/call-one/tau"))
        );

        // A later call that names nothing sees the environment, not the
        // previous call's paths.
        let second = routing_request(&json!({}), engine);
        assert_eq!(second.tools, synth_router::ToolPaths::from_env());
    }

    #[test]
    fn an_empty_tool_argument_keeps_the_environment() {
        let mut tools = synth_router::ToolPaths {
            freerouting_java: Some(PathBuf::from("/env/java")),
            ..synth_router::ToolPaths::default()
        };
        apply_tool_args(&mut tools, &json!({ "freerouting_java": "" }));
        assert_eq!(tools.freerouting_java, Some(PathBuf::from("/env/java")));
    }

    #[test]
    fn setup_completion_does_not_require_optional_tau() {
        let capabilities: Vec<_> = synth_router::RouterEngine::all()
            .into_iter()
            .map(|engine| {
                if engine == synth_router::RouterEngine::Tau {
                    synth_router::RouterCapability::unavailable(
                        engine,
                        synth_router::RouterFailureReason::NotInstalled,
                        "Tau is installed separately",
                    )
                } else {
                    synth_router::RouterCapability::available(engine, None, None)
                }
            })
            .collect();

        assert!(setup_engines_available(&capabilities));

        let mut capabilities = capabilities;
        capabilities
            .iter_mut()
            .find(|capability| capability.engine == synth_router::RouterEngine::Fastroute)
            .expect("FastRoute is in the setup-managed set")
            .available = false;
        assert!(!setup_engines_available(&capabilities));
    }

    #[test]
    fn krt_controls_are_applied_only_to_krt_route_requests() {
        let args = json!({
            "krt_escalation": "fab",
            "krt_fab_tier": "advanced",
            "krt_ordering": "inside_out",
            "krt_grid_step_mm": 0.05,
            "krt_nets": ["/CPU/*", "+5V"],
            "krt_rip_existing_nets": ["/FPGA/TCK"],
            "krt_checkpoint_batch_size": 8,
            "krt_via_cost": 750,
            "krt_fast": true,
        });
        let krt = routing_request(&args, synth_router::RouterEngine::KiCadRoutingTools);
        assert_eq!(
            krt.kicad_routing_tools.escalation,
            synth_router::KrtEscalation::Fab
        );
        assert_eq!(krt.kicad_routing_tools.fab_tier, "advanced");
        assert_eq!(
            krt.kicad_routing_tools.ordering.as_deref(),
            Some("inside_out")
        );
        assert_eq!(krt.kicad_routing_tools.grid_step_mm, Some(0.05));
        assert_eq!(
            krt.kicad_routing_tools.net_patterns,
            vec!["/CPU/*".to_string(), "+5V".to_string()]
        );
        assert_eq!(krt.kicad_routing_tools.checkpoint_batch_size, 8);
        assert_eq!(
            krt.kicad_routing_tools.rip_existing_net_patterns,
            vec!["/FPGA/TCK".to_string()]
        );
        assert_eq!(krt.kicad_routing_tools.via_cost, Some(750));
        assert!(krt.kicad_routing_tools.fast);

        let route = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_route")
            .expect("synth_route is registered");
        for key in [
            "krt_escalation",
            "krt_fab_tier",
            "krt_ordering",
            "krt_grid_step_mm",
            "krt_checkpoint_batch_size",
            "krt_rip_existing_nets",
            "krt_via_cost",
            "krt_fast",
            "user_registry",
        ] {
            assert!(
                route.input_schema["properties"].get(key).is_some(),
                "missing {key}"
            );
        }

        let fastroute = routing_request(&args, synth_router::RouterEngine::Fastroute);
        assert_eq!(
            fastroute.kicad_routing_tools,
            synth_router::KiCadRoutingToolsOptions::default()
        );
    }
}

#[cfg(test)]
mod import_tool_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn two_routes_of_one_design_never_share_a_folder() {
        let first = route_folder("board").expect("first route folder");
        let second = route_folder("board").expect("second route folder");
        assert_ne!(first, second);
        let process = std::process::id().to_string();
        assert!(first.to_string_lossy().contains(&process), "{first:?}");
        std::fs::remove_dir(first).expect("remove first route folder");
        std::fs::remove_dir(second).expect("remove second route folder");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("synth_mcp_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn validation_rejects_unavailable_registry() {
        let source = r#"board "registry_failure" {
  layers 2
  component U1: mcu "definitely_missing_mcu"
}
"#;
        let result = call_tool(
            "synth_validate",
            &json!({
                "source": source,
                "registry_path": "/path/that/does/not/exist"
            }),
            None,
        )
        .expect("validation should return structured diagnostics");
        assert_eq!(result["status"], "error");
        assert_eq!(result["error_count"], 1);
        assert_eq!(result["diagnostics"][0]["code"], "E-SYNTH-REGISTRY-001");
    }

    #[test]
    fn erc_does_not_report_clean_for_unresolved_parts() {
        let source = r#"board "unresolved_part" {
  layers 2
  component U1: mcu "definitely_missing_mcu"
}
"#;
        let result = call_tool("synth_erc_report", &json!({ "source": source }), None)
            .expect("ERC should return a structured failure");
        assert_eq!(result["erc_clean"], false);
        assert!(
            result["violations"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "E-SYNTH-COMP-001")
        );
    }

    #[test]
    fn export_rejects_unresolved_parts_before_writing() {
        let dir = scratch("export_unresolved");
        let source = r#"board "unresolved_export" {
  layers 2
  component U1: mcu "definitely_missing_mcu"
}
"#;
        let result = call_tool(
            "synth_export",
            &json!({
                "source": source,
                "out_dir": dir.to_str().unwrap()
            }),
            None,
        );
        assert!(result.is_err(), "export must reject unresolved parts");
        assert!(!dir.join("unresolved_export.kicad_pcb").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The MCP export holds the same R15.9 footprint guarantee as the CLI: a
    /// part whose footprint is not in the KiCad library blocks a release
    /// export instead of reporting the board fabrication-ready.
    #[test]
    fn export_refuses_a_part_whose_footprint_is_not_in_the_library() {
        let reg = scratch("export_nofp_reg");
        let dir = scratch("export_nofp");
        let toml_src = r#"
id = "no_such_footprint_res"
kind = "resistor"
description = "resistor naming a footprint KiCad does not ship"
kicad_footprint = "Resistor_SMD:R_0603_1608Metric_DOES_NOT_EXIST"
[footprint_dimensions]
width_mm = 1.6
height_mm = 0.8
[[pins]]
name = "1"
number = "1"
electrical_type = "passive"
[[pins]]
name = "2"
number = "2"
electrical_type = "passive"
"#;
        // Written straight into the registry: `synth_author_part` refuses a
        // part like this one wherever the library is installed.
        std::fs::write(reg.join("no_such_footprint_res.synth.toml"), toml_src).unwrap();
        let source = r#"board "nofp_export" {
  layers 2
  component R1: resistor "no_such_footprint_res" value "10k"
}
"#;
        let args = |allow: bool| {
            json!({
                "source": source,
                "out_dir": dir.to_str().unwrap(),
                "user_registry": reg.to_str().unwrap(),
                "allow_incomplete": allow,
            })
        };
        let refused =
            call_tool("synth_export", &args(false), None).expect("a refusal, not an error");
        assert_eq!(refused["error_code"], "E-SYNTH-EXPORT-001", "{refused}");
        assert_eq!(
            refused["parts_without_real_footprint"],
            json!(["no_such_footprint_res"])
        );
        assert!(!dir.join("nofp_export.kicad_pcb").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&reg);
    }

    #[test]
    fn a_draft_export_is_never_release_ready_with_a_guessed_footprint() {
        assert!(export_release_ready(true, 0, &[]));
        assert!(!export_release_ready(false, 0, &[]));
        assert!(!export_release_ready(true, 1, &[]));
        assert!(
            !export_release_ready(true, 0, &["hdc1080_rh_t".to_string()]),
            "a routed, clean board with a synthesized footprint is not a release"
        );
    }

    #[test]
    fn author_part_writes_to_user_registry() {
        let dir = scratch("author");
        let toml_src = r#"
id = "test_res_1k"
kind = "resistor"
description = "1k resistor"
[footprint_dimensions]
width_mm = 1.6
height_mm = 0.8
[[pins]]
name = "1"
number = "1"
electrical_type = "passive"
[[pins]]
name = "2"
number = "2"
electrical_type = "passive"
"#;
        let res = call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": dir.to_str().unwrap() }),
            None,
        )
        .expect("author_part should succeed");
        assert_eq!(res["status"], "authored");
        assert_eq!(res["part_id"], "test_res_1k");
        assert!(dir.join("test_res_1k.synth.toml").exists());
        let written = std::fs::read_to_string(dir.join("test_res_1k.synth.toml")).unwrap();
        assert!(written.contains("source = \"authored\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn with_lcsc_answer<T>(
        answer: impl Fn(&str) -> Result<synth_registry::LcscLookup, String> + 'static,
        run: impl FnOnce() -> T,
    ) -> T {
        LCSC_STAND_IN.with(|s| *s.borrow_mut() = Some(Box::new(answer)));
        let out = run();
        LCSC_STAND_IN.with(|s| *s.borrow_mut() = None);
        out
    }

    fn lcsc_sells(mpn: &str, package: &str) -> synth_registry::LcscLookup {
        synth_registry::LcscLookup::Found(synth_registry::LcscRecord {
            code: "C7227".into(),
            mpn: mpn.into(),
            maker: "Kyocera AVX".into(),
            package: package.into(),
            title: "CAP TANT 47uF".into(),
        })
    }

    fn ldo_toml() -> String {
        format!(
            "id = \"ldo_lcsc\"\nkind = \"regulator\"\nmpn = \"LM1117IMPX-3.3\"\nlcsc_pn = \"C7227\"\n\n[footprint_dimensions]\nwidth_mm = 6.5\nheight_mm = 3.5\n{ONE_PIN}"
        )
    }

    /// The shipped `lm1117_3v3` named C7227, which buys a tantalum capacitor.
    #[test]
    fn author_part_refuses_an_lcsc_number_that_orders_another_part() {
        let dir = scratch("author_lcsc_wrong");
        let err = with_lcsc_answer(
            |_| Ok(lcsc_sells("TAJD476K016RNJ", "CASE-D-7343-31(mm)")),
            || authored(&dir, &ldo_toml()).expect_err("a wrong LCSC number is refused"),
        );
        let refused: Value = serde_json::from_str(&err).unwrap();
        let why = refused["error"].as_str().unwrap();
        assert!(why.contains("E-SYNTH-QUAL-021"), "{why}");
        assert!(why.contains("TAJD476K016RNJ"), "{why}");
        assert!(!dir.join("ldo_lcsc.synth.toml").exists());
        let err = with_lcsc_answer(
            |_| Ok(synth_registry::LcscLookup::NoSuchPart),
            || authored(&dir, &ldo_toml()).expect_err("a made-up LCSC number is refused"),
        );
        let refused: Value = serde_json::from_str(&err).unwrap();
        assert!(
            refused["error"]
                .as_str()
                .unwrap()
                .contains("E-SYNTH-QUAL-020")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn author_part_keeps_a_part_its_lcsc_number_orders_and_one_lcsc_could_not_check() {
        let dir = scratch("author_lcsc_right");
        let res = with_lcsc_answer(
            |_| Ok(lcsc_sells("LM1117IMPX-3.3/NOPB", "SOT-223")),
            || authored(&dir, &ldo_toml()).expect("the right LCSC number is kept"),
        );
        assert_eq!(res["lcsc_record"]["status"], "checked");
        let _ = std::fs::remove_dir_all(&dir);
        let res = authored(&dir, &ldo_toml()).expect("an unreachable LCSC does not refuse");
        assert_eq!(res["lcsc_record"]["status"], "unchecked");
        assert!(
            res["lcsc_record"]["reason"]
                .as_str()
                .unwrap()
                .contains("not asked in tests")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn authored(dir: &Path, toml_src: &str) -> Result<Value, String> {
        call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": dir.to_str().unwrap() }),
            None,
        )
    }

    const ONE_PIN: &str = r#"
[[pins]]
name = "g"
number = "1"
electrical_type = "input"
"#;

    /// An author's own `[footprint_dimensions]` is kept as written, whatever the
    /// footprint it names: nothing is derived over it.
    #[test]
    fn author_part_keeps_the_dimensions_the_author_gave() {
        let dir = scratch("author_dims_kept");
        let src = format!(
            "id = \"dims_kept\"\nkind = \"transistor\"\n\n[footprint_dimensions]\nwidth_mm = 2.0\nheight_mm = 1.5\n{ONE_PIN}"
        );
        let res = authored(&dir, &src).expect("the author's table is enough");
        assert_eq!(res["status"], "authored");
        let written = std::fs::read_to_string(dir.join("dims_kept.synth.toml")).unwrap();
        let part: synth_registry::Part = toml::from_str(&written).unwrap();
        let dims = part.footprint_dimensions.expect("dimensions");
        assert_eq!((dims.width_mm, dims.height_mm), (2.0, 1.5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A footprint that cannot be read is refused, with what to add, and nothing
    /// is written: a part without dimensions would fail the registry's integrity
    /// check, and `load_dir` with it.
    #[test]
    fn author_part_refuses_a_footprint_it_cannot_measure_and_writes_nothing() {
        let dir = scratch("author_dims_unresolvable");
        let src = format!(
            "id = \"dims_nowhere\"\nkind = \"transistor\"\nkicad_footprint = \"No_Such_Library:Nothing\"\n{ONE_PIN}"
        );
        let why = authored(&dir, &src).expect_err("it cannot be measured");
        assert!(why.contains("No_Such_Library:Nothing"), "{why}");
        assert!(why.contains("[footprint_dimensions]"), "{why}");
        assert!(!dir.join("dims_nowhere.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn author_part_refuses_a_part_with_no_footprint_and_no_dimensions() {
        let dir = scratch("author_dims_none");
        let src = format!("id = \"dims_none\"\nkind = \"transistor\"\n{ONE_PIN}");
        let why = authored(&dir, &src).expect_err("nothing to measure");
        assert!(why.contains("[footprint_dimensions]"), "{why}");
        assert!(!dir.join("dims_none.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether this process can see KiCad's footprint library; the tests
    /// that need it say so and pass without it, as the qualifier reports
    /// `unknown` then.
    fn kicad_footprints_installed() -> bool {
        synth_layout::kicad_footprint_loader::footprint_lookup("Resistor_SMD:R_0603_1608Metric")
            .is_some()
    }

    /// A footprint name KiCad does not have is the commonest part made up
    /// from memory; it is refused with the real names, and nothing is written.
    #[test]
    fn author_part_refuses_a_footprint_kicad_does_not_have_and_names_the_real_one() {
        if !kicad_footprints_installed() {
            eprintln!("skipped: KiCad's footprint library is not installed");
            return;
        }
        let dir = scratch("author_missing_footprint");
        let src = "id = \"made_up_res\"\nkind = \"resistor\"\nkicad_footprint = \"Resistor_SMD:R_0603\"\n\n[footprint_dimensions]\nwidth_mm = 1.6\nheight_mm = 0.8\n\n[[pins]]\nname = \"1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n\n[[pins]]\nname = \"2\"\nnumber = \"2\"\nelectrical_type = \"passive\"\n";
        let why = authored(&dir, src).expect_err("a footprint KiCad does not ship");
        assert!(why.contains("E-SYNTH-QUAL-018"), "{why}");
        assert!(why.contains("Resistor_SMD:R_0603_1608Metric"), "{why}");
        assert!(!dir.join("made_up_res.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pin on a pad the footprint does not have is refused the same way.
    #[test]
    fn author_part_refuses_a_pin_the_footprint_does_not_have() {
        if !kicad_footprints_installed() {
            eprintln!("skipped: KiCad's footprint library is not installed");
            return;
        }
        let dir = scratch("author_missing_pad");
        let src = "id = \"three_pin_res\"\nkind = \"resistor\"\nkicad_footprint = \"Resistor_SMD:R_0603_1608Metric\"\n\n[[pins]]\nname = \"1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n\n[[pins]]\nname = \"2\"\nnumber = \"2\"\nelectrical_type = \"passive\"\n\n[[pins]]\nname = \"3\"\nnumber = \"3\"\nelectrical_type = \"passive\"\n";
        let why = authored(&dir, src).expect_err("pad 3 is not there");
        assert!(why.contains("E-SYNTH-QUAL-001"), "{why}");
        assert!(!dir.join("three_pin_res.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A part that agrees with the library is written, and the result says it
    /// was checked; no reviewer is needed to author it.
    #[test]
    fn author_part_writes_a_part_that_agrees_with_the_library() {
        if !kicad_footprints_installed() {
            eprintln!("skipped: KiCad's footprint library is not installed");
            return;
        }
        let dir = scratch("author_agrees");
        let src = "id = \"good_res\"\nkind = \"resistor\"\nkicad_footprint = \"Resistor_SMD:R_0603_1608Metric\"\n\n[[pins]]\nname = \"1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n\n[[pins]]\nname = \"2\"\nnumber = \"2\"\nelectrical_type = \"passive\"\n";
        let res = authored(&dir, src).expect("it agrees with the footprint");
        assert_eq!(res["status"], "authored");
        assert!(
            res["qualification"]["unknown"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{res}"
        );
        assert!(dir.join("good_res.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A zero or negative size is what made `load_dir` fail for the whole user
    /// registry; it is refused before it is written.
    #[test]
    fn author_part_refuses_dimensions_that_are_not_positive() {
        let dir = scratch("author_dims_zero");
        let src = format!(
            "id = \"dims_zero\"\nkind = \"transistor\"\n\n[footprint_dimensions]\nwidth_mm = 2.0\nheight_mm = 0.0\n{ONE_PIN}"
        );
        let why = authored(&dir, &src).expect_err("a height of zero");
        assert!(why.contains("must be positive"), "{why}");
        assert!(!dir.join("dims_zero.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The table the text importers append parses back to the size it was given,
    /// with the courtyard margin from the one constant the footprint renderer uses.
    #[test]
    fn the_table_the_importers_write_parses_back() {
        let text = format!(
            "id = \"t\"\nkind = \"ic\"\n{ONE_PIN}{}",
            dimensions_table(3.36, 2.9)
        );
        let part: synth_registry::Part = toml::from_str(&text).expect("it parses");
        let dims = part.footprint_dimensions.expect("dimensions");
        assert_eq!((dims.width_mm, dims.height_mm), (3.36, 2.9));
        assert_eq!(
            dims.courtyard_margin_mm,
            Some(synth_registry::footprint_svg::COURTYARD_MARGIN_MM)
        );
    }

    /// A drive block without `datasheet_ref` parses but would break every
    /// subsequent registry load. The tool must run the loader checks before
    /// it creates the user registry or writes anything.
    #[test]
    fn author_part_rejects_an_invalid_drive_block_before_writing() {
        let dir = scratch("author_bad_drive");
        let user = dir.join("user_registry");
        let toml_src = r#"
id = "test_bad_drive_ic"
kind = "ic"

[footprint_dimensions]
width_mm = 2.0
height_mm = 2.0

[[pins]]
name = "gpio5"
number = "1"
electrical_type = "bidirectional"
[pins.drive]
high_v = 3.3
low_v = 0.0
max_source_ma = 4.0
max_sink_ma = 4.0
"#;
        let res = call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": user.to_str().unwrap() }),
            None,
        );

        assert!(
            res.is_err(),
            "a drive block without datasheet_ref must fail"
        );
        assert!(
            res.unwrap_err().contains("datasheet_ref"),
            "the loader error should name datasheet_ref"
        );
        assert!(
            !user.exists(),
            "the user registry must not be created before validation"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The loader checks also accept a valid drive block, and the written
    /// part reloads through the same path `synth registry list` uses.
    #[test]
    fn author_part_writes_valid_drive_data_that_reloads() {
        let dir = scratch("author_drive");
        let toml_src = r#"
id = "test_drive_ic"
kind = "ic"

[footprint_dimensions]
width_mm = 2.0
height_mm = 2.0

[[pins]]
name = "gpio5"
number = "1"
electrical_type = "bidirectional"
[pins.drive]
high_v = 3.3
low_v = 0.0
max_source_ma = 4.0
max_sink_ma = 4.0
output_resistance_ohm = 25.0
datasheet_ref = "Table 5-1"
"#;
        let res = call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": dir.to_str().unwrap() }),
            None,
        )
        .expect("a valid drive block should be authored");

        assert_eq!(res["status"], "authored");
        let registry = synth_registry::load_dir(&dir).expect("the written part reloads");
        let drive = registry
            .lookup("test_drive_ic")
            .expect("test_drive_ic")
            .find_pin("gpio5")
            .expect("gpio5")
            .drive
            .as_ref()
            .expect("drive block");
        assert_eq!(drive.high_v, 3.3);
        assert_eq!(drive.max_source_ma, 4.0);
        assert_eq!(drive.datasheet_ref.as_deref(), Some("Table 5-1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn author_part_rejects_missing_id() {
        let dir = scratch("author_bad");
        let toml_src = r#"
kind = "ic"
[[pins]]
name = "1"
number = "1"
electrical_type = "input"
"#;
        let res = call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": dir.to_str().unwrap() }),
            None,
        );
        assert!(res.is_err(), "missing id must be rejected");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_part_kicad_writes_user_registry() {
        let symbol_dir = std::env::var("KICAD_SYMBOL_DIR").map_or_else(
            |_| std::path::PathBuf::from("/usr/share/kicad/symbols"),
            std::path::PathBuf::from,
        );
        if !symbol_dir.is_dir() {
            eprintln!(
                "skipping import_part_kicad_writes_user_registry: {symbol_dir:?} not found (requires KiCad stock symbols)"
            );
            return;
        }
        let footprint = "Resistor_SMD:R_0603_1608Metric";
        if synth_layout::kicad_footprint_loader::derive_footprint_dimensions(footprint, 0.25)
            .is_err()
        {
            eprintln!(
                "skipping import_part_kicad_writes_user_registry: no KiCad footprint library"
            );
            return;
        }
        // The importer resolves the stock symbols exactly as `symbol_dir`
        // was found above (`KICAD_SYMBOL_DIR`, then the distro path).
        let dir = scratch("import_kicad");
        let res = call_tool(
            "synth_import_part",
            &json!({ "source": "kicad", "lib_id": "Device:R", "footprint": footprint, "user_registry": dir.to_str().unwrap() }),
            None,
        )
        .expect("kicad import should succeed");
        assert_eq!(res["status"], "imported");
        assert_eq!(res["source"], "kicad");
        assert!(res["pin_count"].as_u64().unwrap_or(0) >= 2, "R has 2 pins");
        assert!(dir.join("r.synth.toml").exists(), "expected r.synth.toml");
        // The part declares a size, and the user registry loads with it in.
        let written = std::fs::read_to_string(dir.join("r.synth.toml")).unwrap();
        let part: synth_registry::Part = toml::from_str(&written).expect("it parses");
        assert!(
            part.footprint_dimensions.is_some(),
            "dimensions are written"
        );
        assert!(synth_registry::load_dir(&dir).is_ok(), "the registry loads");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Build a minimal single-part `.kicad_sym` + `.kicad_mod` zip on
    /// disk, matching the shape SnapEDA/UltraLibrarian document
    /// (symbol at zip root, footprint under a `<lib>.pretty/` dir).
    pub(super) fn write_sample_kicad_zip(dir: &Path) -> PathBuf {
        use std::io::Write as _;

        let sym = r#"(kicad_symbol_lib (version 20211014) (generator kicad_symbol_editor)
  (symbol "TestPart"
    (symbol "TestPart_1_1"
      (pin input line (at -5.08 0 0) (length 2.54)
        (name "A" (effects (font (size 1.27 1.27))))
        (number "1" (effects (font (size 1.27 1.27))))
      )
      (pin output line (at 5.08 0 180) (length 2.54)
        (name "B" (effects (font (size 1.27 1.27))))
        (number "2" (effects (font (size 1.27 1.27))))
      )
    )
  )
)
"#;
        let modu = r#"(footprint "TestPart" (version 20211014) (generator pcbnew) (layer "F.Cu")
  (pad "1" smd rect (at -1 0) (size 0.6 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
  (pad "2" smd rect (at 1 0) (size 0.6 0.6) (layers "F.Cu" "F.Paste" "F.Mask"))
)
"#;
        let zip_path = dir.join("testpart_export.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zw = zip::ZipWriter::new(file);
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        zw.start_file("TestPart.kicad_sym", opts).unwrap();
        zw.write_all(sym.as_bytes()).unwrap();
        zw.start_file("TestPart.pretty/TestPart.kicad_mod", opts)
            .unwrap();
        zw.write_all(modu.as_bytes()).unwrap();
        zw.finish().unwrap();
        zip_path
    }

    #[test]
    fn import_part_kicad_zip_writes_user_registry_and_footprint() {
        let dir = scratch("import_kicad_zip");
        let zip_path = write_sample_kicad_zip(&dir);
        let res = call_tool(
            "synth_import_part",
            &json!({
                "source": "kicad-zip",
                "zip_path": zip_path.to_str().unwrap(),
                "user_registry": dir.to_str().unwrap()
            }),
            None,
        )
        .expect("kicad-zip import should succeed");
        assert_eq!(res["status"], "imported");
        assert_eq!(res["source"], "kicad-zip");
        assert_eq!(res["pin_count"].as_u64(), Some(2));
        assert!(dir.join("testpart.synth.toml").exists());
        assert!(
            dir.join("footprints/testpart.pretty/testpart.kicad_mod")
                .exists()
        );
        // The footprint has pads and no courtyard, so the size is the pads' extent
        // (two 0.6 mm pads 2 mm apart). The part declares it, and the user
        // registry loads: without it `load_dir` failed for every part in it.
        let written = std::fs::read_to_string(dir.join("testpart.synth.toml")).unwrap();
        let part: synth_registry::Part = toml::from_str(&written).expect("the part parses");
        let dims = part.footprint_dimensions.expect("dimensions are written");
        assert!((dims.width_mm - 2.6).abs() < 1e-9 && (dims.height_mm - 0.6).abs() < 1e-9);
        assert!(
            synth_registry::load_dir(&dir).is_ok(),
            "the user registry must load with the imported part in it"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A zip with a symbol and no footprint has nothing to measure: refused, with
    /// what to add, and nothing written.
    #[test]
    fn import_part_kicad_zip_without_a_footprint_is_refused() {
        use std::io::Write as _;

        let dir = scratch("import_kicad_zip_no_footprint");
        let zip_path = dir.join("symbol_only.zip");
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let opts: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
        zw.start_file("Only.kicad_sym", opts).unwrap();
        zw.write_all(
            br#"(kicad_symbol_lib (version 20211014)
  (symbol "Only"
    (symbol "Only_1_1"
      (pin input line (at 0 0 0) (length 2.54)
        (name "A" (effects (font (size 1.27 1.27))))
        (number "1" (effects (font (size 1.27 1.27))))))))"#,
        )
        .unwrap();
        zw.finish().unwrap();
        let res = call_tool(
            "synth_import_part",
            &json!({
                "source": "kicad-zip",
                "zip_path": zip_path.to_str().unwrap(),
                "user_registry": dir.to_str().unwrap()
            }),
            None,
        );
        match res {
            Err(why) => assert!(
                why.contains("[footprint_dimensions]") || why.contains("footprint"),
                "{why}"
            ),
            Ok(done) => panic!("a zip with no footprint must be refused: {done}"),
        }
        assert!(!dir.join("only.synth.toml").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_part_kicad_zip_rejects_missing_zip_path() {
        let dir = scratch("import_kicad_zip_bad");
        let res = call_tool(
            "synth_import_part",
            &json!({ "source": "kicad-zip", "user_registry": dir.to_str().unwrap() }),
            None,
        );
        assert!(res.is_err(), "missing zip_path must be rejected");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_part_lcsc_rejects_missing_from_file() {
        let dir = scratch("import_lcsc");
        let res = call_tool(
            "synth_import_part",
            &json!({ "source": "lcsc", "code": "C2040", "user_registry": dir.to_str().unwrap() }),
            None,
        );
        assert!(res.is_err(), "live LCSC fetch must be rejected via MCP");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_registry_web_rejects_empty_query() {
        let res = call_tool("synth_search_registry_web", &json!({ "query": "" }), None);
        assert!(res.is_err(), "empty query must be rejected");
    }

    #[test]
    fn search_registry_web_degrades_to_local() {
        // Network is unavailable in the sandbox, so this must fall back to the
        // local registry and still return a well-formed response.
        let res = call_tool(
            "synth_search_registry_web",
            &json!({ "query": "esp32" }),
            None,
        )
        .expect("search should not hard-fail offline");
        assert!(
            res["sources"]["local_registry"].is_object(),
            "every source reports its own status: {res}"
        );
        assert!(
            res["status"] == "ok" && !res["local_parts"].as_array().unwrap().is_empty(),
            "offline answer still carries local matches: {res}"
        );
    }

    fn with_web_stand_in<T>(
        direct: impl Fn(&str, usize) -> Result<Vec<synth_supply::PartCandidate>, String> + 'static,
        pcbparts: impl Fn(&str, usize) -> Result<Vec<synth_supply::PartCandidate>, String> + 'static,
        run: impl FnOnce() -> T,
    ) -> T {
        WEB_SEARCH_STAND_IN.with(|s| {
            *s.borrow_mut() = Some((Box::new(direct), Box::new(pcbparts)));
        });
        let out = run();
        WEB_SEARCH_STAND_IN.with(|s| *s.borrow_mut() = None);
        out
    }

    fn candidate(lcsc: &str, mpn: &str, distributor: &str) -> synth_supply::PartCandidate {
        let mut c = synth_supply::PartCandidate::new(distributor);
        c.lcsc_pn = Some(lcsc.into());
        c.mpn = Some(mpn.into());
        c.stock_qty = Some(10);
        c.in_stock = true;
        c
    }

    #[test]
    fn search_registry_web_merges_direct_and_pcbparts_by_lcsc() {
        let res = with_web_stand_in(
            |_, _| Ok(vec![candidate("C8734", "STM32F103C8T6", "JLCPCB")]),
            |_, _| {
                Ok(vec![
                    candidate("C8734", "STM32F103C8T6", "JLCPCB (via pcbparts)"),
                    candidate("C99999", "OTHER", "JLCPCB (via pcbparts)"),
                ])
            },
            || {
                call_tool(
                    "synth_search_registry_web",
                    &json!({ "query": "stm32f103" }),
                    None,
                )
                .expect("merged search")
            },
        );
        let parts = res["parts"].as_array().expect("parts array");
        assert_eq!(
            parts.len(),
            2,
            "same LCSC number merges into one candidate: {res}"
        );
        let merged = &parts[0];
        assert_eq!(merged["lcsc_pn"], json!("C8734"));
        let sources = merged["sources"].as_array().expect("sources");
        assert!(sources.contains(&json!("JLCPCB")), "{sources:?}");
        assert!(
            sources.contains(&json!("JLCPCB (via pcbparts)")),
            "{sources:?}"
        );
        assert_eq!(merged["local_part_id"], json!("stm32f103c8"));
        assert_eq!(res["sources"]["jlcpcb_direct"]["count"], json!(1));
        assert_eq!(res["sources"]["pcbparts"]["count"], json!(2));
    }

    #[test]
    fn search_registry_web_keeps_unidentifiable_candidates_separate() {
        fn bare(distributor: &str, desc: &str) -> synth_supply::PartCandidate {
            let mut c = synth_supply::PartCandidate::new(distributor);
            c.description = Some(desc.into());
            c
        }
        let res = with_web_stand_in(
            |_, _| Ok(vec![bare("JLCPCB", "first"), bare("JLCPCB", "second")]),
            |_, _| Ok(Vec::new()),
            || {
                call_tool(
                    "synth_search_registry_web",
                    &json!({ "query": "esp32" }),
                    None,
                )
                .expect("merged search")
            },
        );
        let parts = res["parts"].as_array().expect("parts array");
        assert_eq!(
            parts.len(),
            2,
            "candidates with no LCSC/MPN must not collapse into one: {res}"
        );
    }

    #[test]
    fn search_registry_web_total_matches_counts_before_truncation() {
        let res = with_web_stand_in(
            |_, _| {
                Ok(vec![
                    candidate("C11111", "AAA111", "JLCPCB"),
                    candidate("C22222", "BBB222", "JLCPCB"),
                ])
            },
            |_, _| Ok(Vec::new()),
            || {
                call_tool(
                    "synth_search_registry_web",
                    &json!({ "query": "esp32", "limit": 1 }),
                    None,
                )
                .expect("merged search")
            },
        );
        assert_eq!(res["parts"].as_array().unwrap().len(), 1, "{res}");
        assert!(
            res["total_matches"].as_u64().unwrap_or(0) >= 3,
            "total_matches must count pre-truncation web (2) + local hits: {res}"
        );
    }

    #[test]
    fn search_registry_web_reports_source_failure_without_erroring() {
        let res = with_web_stand_in(
            |_, _| Err("direct down".to_string()),
            |_, _| Err("pcbparts down".to_string()),
            || {
                call_tool(
                    "synth_search_registry_web",
                    &json!({ "query": "esp32" }),
                    None,
                )
                .expect("web failures degrade, not error")
            },
        );
        assert_eq!(res["errors"]["jlcpcb_direct"], json!("direct down"));
        assert_eq!(res["errors"]["pcbparts"], json!("pcbparts down"));
        assert!(
            !res["local_parts"].as_array().unwrap().is_empty(),
            "local registry still answers: {res}"
        );
    }

    #[test]
    fn search_registry_is_tokenized_lcsc_aware_and_limitable() {
        let by_words = call_tool(
            "synth_search_registry",
            &json!({ "query": "stm32 f103", "include_pins": false }),
            None,
        )
        .expect("multi-word search");
        let ids: Vec<&str> = by_words["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&"stm32f103c8"), "stm32 f103: {ids:?}");

        let by_lcsc = call_tool(
            "synth_search_registry",
            &json!({ "query": "C8734", "include_pins": false }),
            None,
        )
        .expect("lcsc search");
        assert_eq!(by_lcsc["parts"][0]["id"], json!("stm32f103c8"), "{by_lcsc}");
        assert!(
            by_lcsc["parts"][0].get("pins").is_none(),
            "pins omitted on request"
        );
        assert!(by_lcsc["parts"][0]["pin_count"].as_u64().is_some());

        let limited = call_tool(
            "synth_search_registry",
            &json!({ "kind": "microcontroller", "limit": 2 }),
            None,
        )
        .expect("kind alias + limit");
        assert_eq!(limited["returned_matches"], json!(2), "{limited}");
        assert!(limited["total_matches"].as_u64().unwrap() >= 2);
    }

    #[test]
    fn platform_capability_mcp_tool_returns_qualified_matches_and_explicit_gaps() {
        let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
        let result = call_tool(
            "synth_search_platform_capabilities",
            &json!({
                "role": "compute_module_socket",
                "family": "pcie_gen2",
                "lanes": 1,
                "package": "DF40C-100DS-0.4V(51) pair",
                "pitch_mm": 0.4,
                "min_evidence": "datasheet_backed"
            }),
            Some(&registry),
        )
        .expect("capability query");
        assert_eq!(result["schema_version"], "synth.platform-capabilities.v1");
        assert_eq!(result["matches"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(
            result["matches"][0]["platform"]["interfaces"][0]["signals"][0]["signal"],
            "PCIe_CLK_nREQ"
        );
        assert!(result["digest"].as_str().unwrap().starts_with("sha256:"));

        let workspace_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let workspace_result = call_tool(
            "synth_search_platform_capabilities",
            &json!({
                "role": "compute_module_socket",
                "workspace_root": workspace_root.to_string_lossy()
            }),
            None,
        )
        .expect("workspace_root resolves the registry");
        assert_eq!(workspace_result["status"], "partial", "{workspace_result}");
        assert!(!workspace_result["matches"].as_array().unwrap().is_empty());

        let gap = call_tool(
            "synth_search_platform_capabilities",
            &json!({ "role": "processor_socket", "family": "amd_am5", "package": "AM5" }),
            Some(&registry),
        )
        .expect("missing platform returns a manifest gap");
        assert_eq!(gap["status"], "gap");
        assert_eq!(gap["gaps"][0]["code"], "PLATFORM-CAPABILITY-MISSING");
    }

    #[test]
    fn an_agent_authored_platform_profile_becomes_searchable_without_claiming_review() {
        let user = scratch("authored_platform_profile");
        let part = r#"
id = "fixture_compute_module_socket"
kind = "connector"
mpn = "FIXTURE-COM-SOCKET"
[footprint_dimensions]
width_mm = 2.0
height_mm = 1.0
[[pins]]
name = "TX_P"
number = "1"
electrical_type = "bidirectional"
[[pins]]
name = "TX_N"
number = "2"
electrical_type = "bidirectional"
[provenance]
datasheet_url = "https://vendor.example/module-interface.pdf"
datasheet_revision = "Revision A"
license = "NOASSERTION"
manufacturer = "Fixture Vendor"
package = "Fixture COM socket"
[[provenance.references]]
purpose = "module interface pin map"
url = "https://vendor.example/module-interface.pdf"
revision = "Revision A"
license = "NOASSERTION"
[provenance.platform]
roles = ["compute_module_socket"]
families = ["fixture_com_module"]
package = "FIXTURE-COM"
pitch_mm = 0.5
contact_count = 2
[[provenance.platform.interfaces]]
name = "PCIe"
family = "pcie_gen1"
lanes = 1
pins = ["TX_P", "TX_N"]
[[provenance.platform.interfaces.signals]]
signal = "TX_P"
pin = "TX_P"
[[provenance.platform.interfaces.signals]]
signal = "TX_N"
pin = "TX_N"
"#;
        let authored = call_tool(
            "synth_author_part",
            &json!({"part_toml": part, "user_registry": user.to_str().unwrap()}),
            None,
        )
        .expect("the caller can author a source-backed Tier-2 platform part");
        assert_eq!(authored["status"], "authored", "{authored}");
        let authored_toml =
            std::fs::read_to_string(user.join("fixture_compute_module_socket.synth.toml"))
                .expect("the Tier-2 part was persisted");
        assert!(authored_toml.contains("source = \"authored\""));
        assert!(authored_toml.contains("generator = \"synth_author_part\""));

        let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
        assert_external_profile_searchable(&user, &registry);

        // The same explicitly supplied Tier-2 directory must feed the
        // prompt-to-source compile gate; a host-wide environment variable is
        // not required for an agent to use the profile it just authored.
        let synthesized = call_tool(
            "synth_synthesize",
            &json!({
                "prompt": "Use the externally researched compute-module socket",
                "spec": {
                    "name": "external_platform_probe",
                    "layers": 2,
                    "manufacturer": "jlcpcb",
                    "components": [{
                        "refdes": "J1",
                        "kind": "connector",
                        "part_id": "fixture_compute_module_socket"
                    }]
                },
                "dry_run": true,
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            Some(&registry),
        )
        .expect("the caller-authored Tier-2 profile compiles in synthesis");
        assert_eq!(synthesized["synthesized"], true, "{synthesized:#}");
        assert_eq!(synthesized["validation"]["valid"], true, "{synthesized:#}");
        assert!(
            synthesized["source"].as_str().is_some_and(|source| source
                .contains("component J1: connector \"fixture_compute_module_socket\"")),
            "{synthesized:#}"
        );
        let _ = std::fs::remove_dir_all(user);
    }

    fn assert_external_profile_searchable(user: &Path, registry: &Path) {
        let manifest = call_tool(
            "synth_search_platform_capabilities",
            &json!({
                "role": "compute_module_socket",
                "family": "fixture_com_module",
                "package": "FIXTURE-COM",
                "min_evidence": "unverified",
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            Some(registry),
        )
        .expect("the external profile is visible in the platform manifest");
        assert_eq!(manifest["status"], "partial", "{manifest}");
        assert_eq!(
            manifest["matches"].as_array().unwrap().len(),
            1,
            "{manifest}"
        );
        assert_eq!(
            manifest["matches"][0]["id"],
            "fixture_compute_module_socket"
        );
        assert_eq!(manifest["matches"][0]["evidence_level"], "unverified");
        assert!(
            manifest["matches"][0]["evidence_gaps"]
                .as_array()
                .is_some_and(|gaps| gaps.iter().any(|gap| gap == "footprint is not recorded"))
        );
        assert_eq!(
            manifest["matches"][0]["platform"]["interfaces"][0]["signals"][0]["signal"],
            "TX_P"
        );
    }

    #[test]
    fn missing_guessed_tier1_falls_back_to_embedded_but_explicit_errors() {
        // The agent-harness configuration: no registry/parts anywhere
        // the resolver looked. A guessed path must yield the embedded
        // seed, not the read-directory error every search used to die with.
        let missing = Path::new("/definitely/not/a/registry/parts");
        let seeded = load_registry_from(missing, false, None).expect("embedded fallback");
        assert!(
            seeded.lookup("stm32f103c8").is_some(),
            "embedded seed carries shipped parts"
        );
        // An explicitly configured path is honoured verbatim.
        assert!(
            load_registry_from(missing, true, None).is_err(),
            "explicit missing registry must error"
        );
    }

    #[test]
    fn get_part_web_validates_its_arguments() {
        assert!(call_tool("synth_get_part_web", &json!({}), None).is_err());
        assert!(
            call_tool(
                "synth_get_part_web",
                &json!({ "lcsc_pn": "C8734", "distributor": "arrow" }),
                None,
            )
            .is_err()
        );
        assert!(
            call_tool(
                "synth_get_part_web",
                &json!({ "lcsc_pn": "C8734", "distributor": "mouser" }),
                None,
            )
            .is_err(),
            "mouser/digikey need an MPN, not an LCSC number"
        );
    }

    #[test]
    fn cost_report_requires_frozen_input_and_returns_structured_unresolved_state() {
        let missing = call_tool("synth_cost_report", &serde_json::json!({}), None);
        assert!(missing.is_err());

        let input = serde_json::json!({
            "schema_version": "synth.cost-input.v1",
            "snapshot_id": "snap-1",
            "scenario": {"fabricated_boards": 1, "assembled_boards": 1},
            "currency": "Usd",
            "parts": [],
            "pcb_specification": null,
            "pcb_profile": null,
            "pcb_quote": null,
            "assembly": null,
            "delivery": null,
            "budget": null,
            "evaluated_at": "2026-10-16T00:00:00Z"
        });
        let result = call_tool(
            "synth_cost_report",
            &serde_json::json!({"input": input}),
            None,
        )
        .expect("missing inputs produce an unresolved report");
        assert_eq!(result["review_status"], "unresolved");
        assert!(!result["unresolved"].as_array().unwrap().is_empty());
    }

    #[test]
    fn cost_report_evaluates_agent_budget_target_without_claiming_unknown_cost() {
        let input = serde_json::json!({
            "schema_version": "synth.cost-input.v1",
            "snapshot_id": "snap-budget-1",
            "scenario": {"fabricated_boards": 1, "assembled_boards": 1},
            "currency": "Usd",
            "parts": [],
            "pcb_specification": null,
            "pcb_profile": null,
            "pcb_quote": null,
            "assembly": null,
            "delivery": null,
            "budget": {"currency": "Usd", "micros": 250_000_000},
            "evaluated_at": "2026-10-16T00:00:00Z"
        });
        let result = call_tool(
            "synth_cost_report",
            &serde_json::json!({"input": input}),
            None,
        )
        .expect("budget target should be accepted even when evidence is incomplete");
        assert_eq!(result["budget"]["micros"], 250_000_000);
        assert_eq!(result["budget_outcome"], "indeterminate");
        assert_eq!(result["review_status"], "unresolved");
    }

    #[test]
    fn budget_plan_ranks_complete_within_budget_candidate_first() {
        let complete = serde_json::json!({
            "schema_version": "synth.cost-input.v1",
            "snapshot_id": "complete-candidate",
            "scenario": {"fabricated_boards": 1, "assembled_boards": 0},
            "currency": "Usd",
            "parts": [],
            "pcb_specification": {
                "width_mm": 10.0, "height_mm": 10.0, "layers": 2,
                "material": "FR4", "thickness_mm": 1.6, "copper_oz": 1.0,
                "finish": "HASL", "solder_mask": "green", "panel_count": 1
            },
            "pcb_profile": {
                "name": "rate-card", "currency": "Usd", "max_width_mm": 100.0,
                "max_height_mm": 100.0, "supported_layers": [2],
                "setup_fee": {"currency": "Usd", "micros": 0},
                "per_board_fee": {"currency": "Usd", "micros": 0},
                "per_cm2_fee": {"currency": "Usd", "micros": 0}
            },
            "pcb_quote": null,
            "assembly": null,
            "delivery": {
                "shipping": {"currency": "Usd", "micros": 0},
                "duties": {"currency": "Usd", "micros": 0},
                "taxes": {"currency": "Usd", "micros": 0}
            },
            "budget": {"currency": "Usd", "micros": 1_000_000},
            "evaluated_at": "2026-10-16T00:00:00Z"
        });
        let unresolved = serde_json::json!({
            "schema_version": "synth.cost-input.v1",
            "snapshot_id": "unresolved-candidate",
            "scenario": {"fabricated_boards": 1, "assembled_boards": 1},
            "currency": "Usd", "parts": [], "pcb_specification": null,
            "pcb_profile": null, "pcb_quote": null, "assembly": null,
            "delivery": null, "budget": {"currency": "Usd", "micros": 1_000_000},
            "evaluated_at": "2026-10-16T00:00:00Z"
        });
        let result = call_tool(
            "synth_cost_budget_plan",
            &serde_json::json!({"inputs": [unresolved, complete]}),
            None,
        )
        .expect("candidate plan should evaluate all frozen inputs");
        assert_eq!(result["selected_candidate_index"], 1);
        assert_eq!(result["candidates"][0]["review_status"], "complete");
        assert_eq!(result["candidates"][0]["budget_outcome"], "within_budget");
    }

    #[test]
    fn budget_plan_does_not_select_rejected_candidates() {
        let result = call_tool(
            "synth_cost_budget_plan",
            &serde_json::json!({"inputs": [{"not": "a synth.cost-input.v1"}]}),
            None,
        )
        .expect("invalid candidates are reported in the plan");

        assert!(result["selected_candidate_index"].is_null());
        assert_eq!(result["candidates"][0]["review_status"], "rejected");
    }

    #[test]
    fn budget_plan_does_not_compare_micros_across_currencies() {
        let usd = serde_json::json!({
            "schema_version": "synth.cost-input.v1",
            "snapshot_id": "usd-candidate",
            "scenario": {"fabricated_boards": 1, "assembled_boards": 0},
            "currency": "Usd", "parts": [],
            "pcb_specification": {"width_mm": 10.0, "height_mm": 10.0, "layers": 2, "material": "FR4", "thickness_mm": 1.6, "copper_oz": 1.0, "finish": "HASL", "solder_mask": "green", "panel_count": 1},
            "pcb_profile": {"name": "rate-card", "currency": "Usd", "max_width_mm": 100.0, "max_height_mm": 100.0, "supported_layers": [2], "setup_fee": {"currency": "Usd", "micros": 0}, "per_board_fee": {"currency": "Usd", "micros": 1_000_000}, "per_cm2_fee": {"currency": "Usd", "micros": 0}},
            "pcb_quote": null,
            "assembly": null,
            "delivery": {"shipping": {"currency": "Usd", "micros": 0}, "duties": {"currency": "Usd", "micros": 0}, "taxes": {"currency": "Usd", "micros": 0}},
            "budget": {"currency": "Usd", "micros": 2_000_000},
            "evaluated_at": "2026-10-16T00:00:00Z"
        });
        let mut eur = usd.clone();
        eur["snapshot_id"] = serde_json::json!("eur-candidate");
        eur["currency"] = serde_json::json!("Eur");
        eur["pcb_profile"]["currency"] = serde_json::json!("Eur");
        eur["pcb_profile"]["per_board_fee"]["currency"] = serde_json::json!("Eur");
        eur["delivery"]["shipping"]["currency"] = serde_json::json!("Eur");
        eur["delivery"]["duties"]["currency"] = serde_json::json!("Eur");
        eur["delivery"]["taxes"]["currency"] = serde_json::json!("Eur");
        eur["budget"]["currency"] = serde_json::json!("Eur");

        let result = call_tool(
            "synth_cost_budget_plan",
            &serde_json::json!({"inputs": [usd, eur]}),
            None,
        )
        .expect("same-shaped candidates should evaluate");

        assert_eq!(result["candidates"][0]["candidate_index"], 0);
        assert_eq!(result["selected_candidate_index"], 0);
    }

    #[test]
    fn describe_placement_includes_fitness() {
        let source = include_str!("../../../fixtures/designs/component_cap_only.synth");
        let result = call_tool(
            "synth_describe_placement",
            &json!({ "source": source }),
            None,
        )
        .expect("describe_placement should return a report");
        assert!(result["fitness"]["metrics"].is_array(), "{result}");
        assert!(result["fitness"]["score"].is_number(), "{result}");
    }
}

/// `synth_import_project`: the one seam for the KiCad project import. Every
/// test imports a real `.kicad_pcb` and judges the result by the file a
/// normal export produces, not by the importer's internals.
#[cfg(test)]
mod import_project_tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;
    use synth_drc::pcb_read::PcbBoard;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "synth_mcp_import_project_{name}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn fixture(name: &str) -> PathBuf {
        repo().join("fixtures/kicad-import").join(name)
    }

    /// `(refdes, pad number) -> net name` for every pad on a board.
    fn pad_nets(path: &Path) -> BTreeMap<(String, String), String> {
        let text = std::fs::read_to_string(path).expect("the board reads");
        let board = PcbBoard::parse(&text).expect("the board parses");
        let mut out = BTreeMap::new();
        for footprint in &board.footprints {
            for pad in &footprint.pads {
                // A nameless pad is a mechanical feature, not a connection.
                if pad.number.is_empty() {
                    continue;
                }
                out.insert(
                    (footprint.reference.clone(), pad.number.clone()),
                    pad.net_name.clone().unwrap_or_default(),
                );
            }
        }
        out
    }

    fn refdes(path: &Path) -> Vec<String> {
        let text = std::fs::read_to_string(path).expect("the board reads");
        PcbBoard::parse(&text)
            .expect("the board parses")
            .references()
    }

    /// The outer Edge.Cuts bounding box, in millimetres.
    fn edge_bbox(board: &PcbBoard) -> (f64, f64, f64, f64) {
        let mut xs: Vec<f64> = Vec::new();
        let mut ys: Vec<f64> = Vec::new();
        for (start, end) in &board.edge_cuts {
            for point in [start, end] {
                xs.push(point.x_mm());
                ys.push(point.y_mm());
            }
        }
        (
            xs.iter().copied().fold(f64::INFINITY, f64::min),
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            ys.iter().copied().fold(f64::INFINITY, f64::min),
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    }

    #[test]
    fn an_imported_board_exports_its_refdes_and_pad_nets_unchanged() {
        let board = fixture("led.kicad_pcb");
        let out = scratch("round_trip");
        let registry = repo().join("registry/parts");
        let user = out.join("user");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["status"], "imported", "{imported}");
        // Only the LED has an exact manufacturer identity in the board. The
        // resistor's footprint/value is not enough to claim a registry match.
        assert_eq!(imported["parts_matched"], 1, "{imported}");
        assert_eq!(imported["parts_generated"], 1, "{imported}");

        let source = out.join("led.synth");
        assert!(source.is_file(), "the source is written");

        let exported_dir = scratch("round_trip_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": source.to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        let pcb = exported["pcb_path"]
            .as_str()
            .expect("the export names its board");
        assert_eq!(refdes(&board), refdes(Path::new(pcb)));
        assert_eq!(pad_nets(&board), pad_nets(Path::new(pcb)));
    }

    /// Copper is read into the versioned sidecar and merged back on export:
    /// an unchanged import returns the same tracks, arcs, vias and zones,
    /// with nothing dropped.
    #[test]
    #[allow(clippy::too_many_lines)] // one linear comparison per fact the gate checks
    fn an_imported_board_keeps_its_tracks_arcs_vias_and_zones() {
        let board = fixture("copper.kicad_pcb");
        let out = scratch("copper");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert_eq!(imported["copper"]["tracks"], 2, "{imported}");
        assert_eq!(imported["copper"]["arcs"], 1, "{imported}");
        assert_eq!(imported["copper"]["vias"], 1, "{imported}");
        assert_eq!(imported["copper"]["zones"], 1, "{imported}");
        let sidecar = out.join("copper.copper.toml");
        assert!(sidecar.is_file(), "the copper sidecar is written");

        let exported_dir = scratch("copper_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("copper.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        assert_eq!(exported["copper"]["tracks_kept"], 2, "{exported}");
        assert_eq!(exported["copper"]["arcs_kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["vias_kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["zones_kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["dropped"], 0, "{exported}");

        let original = parse_board(&board);
        let round_trip = parse_board(Path::new(
            exported["pcb_path"].as_str().expect("the board path"),
        ));
        let net_of = |board: &PcbBoard, net: Option<u32>| {
            net.and_then(|code| board.nets.get(&code)).cloned()
        };
        assert_eq!(original.segments.len(), round_trip.segments.len());
        for (before, after) in original.segments.iter().zip(&round_trip.segments) {
            assert_eq!(
                (
                    before.start,
                    before.end,
                    before.width_nm,
                    before.layer.as_str()
                ),
                (after.start, after.end, after.width_nm, after.layer.as_str()),
                "track geometry moved"
            );
            assert_eq!(
                net_of(&original, before.net),
                net_of(&round_trip, after.net),
                "track net changed"
            );
        }

        assert_eq!(original.arcs.len(), 1, "the fixture carries one arc");
        assert_eq!(original.arcs.len(), round_trip.arcs.len());
        for (before, after) in original.arcs.iter().zip(&round_trip.arcs) {
            assert_eq!(
                (before.start, before.mid, before.end, before.width_nm),
                (after.start, after.mid, after.end, after.width_nm),
                "arc geometry moved"
            );
            assert_eq!(before.layers, after.layers, "arc layer changed");
        }

        assert_eq!(original.vias.len(), 1, "the fixture carries one via");
        assert_eq!(original.vias.len(), round_trip.vias.len());
        for (before, after) in original.vias.iter().zip(&round_trip.vias) {
            assert_eq!(
                (before.at, before.size_nm, before.drill_nm),
                (after.at, after.size_nm, after.drill_nm),
                "via geometry moved"
            );
            // The span is kept as written, so a via from the top copper to an
            // inner layer still reaches that layer.
            assert_eq!(before.layers, after.layers, "via span changed");
        }

        assert_eq!(original.zones.len(), 1, "the fixture carries one zone");
        assert_eq!(original.zones.len(), round_trip.zones.len());
        // The board's pour priority is part of its copper: two zones on one
        // layer are ordered by it, so an export that rewrites every zone to
        // the same number changes which one fills where.
        assert!(
            original.zones[0].source.contains("(priority 1)"),
            "the fixture's zone carries a priority: {}",
            original.zones[0].source
        );
        assert!(
            round_trip.zones[0].source.contains("(priority 1)"),
            "the board's zone priority is kept: {}",
            round_trip.zones[0].source
        );
        for (before, after) in original.zones.iter().zip(&round_trip.zones) {
            assert_eq!(before.outlines, after.outlines, "zone outline changed");
            assert_eq!(before.fills, after.fills, "zone fill changed");
            assert_eq!(
                net_of(&original, before.net),
                net_of(&round_trip, after.net),
                "zone net changed"
            );
        }
    }

    /// A sidecar from a newer Synth is refused with a diagnostic rather than
    /// merged as though its fields meant what this version means.
    #[test]
    fn an_unknown_copper_sidecar_version_is_refused() {
        let board = fixture("copper.kicad_pcb");
        let out = scratch("copper_version");
        let registry = repo().join("registry/parts");
        call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        let sidecar = out.join("copper.copper.toml");
        let text = std::fs::read_to_string(&sidecar).expect("the sidecar is written");
        let text = text.replacen("version = 1", "version = 99", 1);
        std::fs::write(&sidecar, text).expect("the sidecar is rewritable");

        let error = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("copper.synth").to_str().unwrap(),
                "out_dir": scratch("copper_version_export").to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect_err("an unknown sidecar version must be refused");
        assert!(error.contains("E-SYNTH-KICAD-107"), "{error}");
        assert!(error.contains("99"), "{error}");
    }

    /// Import `board` into a scratch directory and export it as a release,
    /// returning the export payload.
    fn import_and_export(name: &str, board: &Path) -> serde_json::Value {
        let out = scratch(&format!("{name}_import"));
        let registry = repo().join("registry/parts");
        call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        let stem = board
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("the fixture has a name");
        call_tool(
            "synth_export",
            &json!({
                "file_path": out.join(format!("{stem}.synth")).to_str().unwrap(),
                "out_dir": scratch(&format!("{name}_export")).to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the export runs")
    }

    /// Imported copper is judged by the same independent validation a routed
    /// board faces, so an imported track that does not join its net's pads
    /// fails a release export instead of shipping as a successful one.
    #[test]
    fn an_imported_open_track_fails_the_release_gate() {
        let exported = import_and_export("open", &fixture("copper_open.kicad_pcb"));
        assert_eq!(exported["state"], "validation_failed", "{exported}");
        assert_eq!(
            exported["validation"]["fabrication_ready"], false,
            "{exported}"
        );
        let blocking = exported["validation"]["blocking_reasons"].to_string();
        assert!(
            blocking.contains("MID") && blocking.contains("not fully connected"),
            "the open net is the reason: {blocking}"
        );
        assert_eq!(exported["verdict"], "NOT_READY", "{exported}");
    }

    /// A short is caught by the same `kicad-cli pcb drc` a routed board gets.
    #[test]
    fn an_imported_short_fails_the_release_gate() {
        let exported = import_and_export("short", &fixture("copper_short.kicad_pcb"));
        assert_eq!(exported["state"], "validation_failed", "{exported}");
        let drc = &exported["validation"]["kicad_drc"];
        assert!(
            drc["errors"].as_u64().unwrap_or(0) > 0,
            "the crossing tracks are a DRC error: {drc}"
        );
        assert_eq!(exported["drc_clean"], false, "{exported}");
        assert_eq!(exported["verdict"], "NOT_READY", "{exported}");
    }

    /// A clean imported board gets the verdict a clean routed board gets:
    /// fabrication-ready, in the `routed` state, with the engine recorded as
    /// `imported`.
    #[test]
    fn a_clean_imported_board_passes_the_routed_verdict() {
        let exported = import_and_export("clean", &fixture("copper.kicad_pcb"));
        assert_eq!(exported["status"], "success", "{exported}");
        assert_eq!(exported["release_ready"], true, "{exported}");
        assert_eq!(exported["routing"]["engine"], "imported", "{exported}");
        assert_eq!(exported["routing"]["state"], "routed", "{exported}");
        assert_eq!(
            exported["routing"]["validation"]["fabrication_ready"], true,
            "{exported}"
        );
        assert!(
            exported["routing"]["validation"]["kicad_drc"]["errors"]
                .as_u64()
                .is_some_and(|errors| errors == 0),
            "the DRC ran and found no error: {exported}"
        );
    }

    /// Import the copper fixture, apply `edit` to its source and placement
    /// sidecar, and export the edited project as a draft.
    fn edit_and_export(
        name: &str,
        edit: impl FnOnce(&mut String, &mut String),
    ) -> serde_json::Value {
        let out = scratch(name);
        let registry = repo().join("registry/parts");
        call_tool(
            "synth_import_project",
            &json!({
                "board_path": fixture("copper.kicad_pcb").to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        let source_path = out.join("copper.synth");
        let placement_path = out.join("copper.placement.layout.toml");
        let mut source = std::fs::read_to_string(&source_path).expect("the source is written");
        let mut placement =
            std::fs::read_to_string(&placement_path).expect("the placement sidecar is written");
        edit(&mut source, &mut placement);
        std::fs::write(&source_path, source).expect("the source is editable");
        std::fs::write(&placement_path, placement).expect("the sidecar is editable");

        call_tool(
            "synth_export",
            &json!({
                "file_path": source_path.to_str().unwrap(),
                "out_dir": scratch(&format!("{name}_export")).to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the edited project should export")
    }

    /// Count the copper items in an exported board, by kind.
    fn copper_counts(path: &Path) -> (usize, usize, usize, usize) {
        let board = parse_board(path);
        (
            board.segments.len(),
            board.arcs.len(),
            board.vias.len(),
            board.zones.len(),
        )
    }

    /// Swapping one part drops the copper on its nets and keeps the copper on
    /// nets it was not on; the report's counts are the board's contents.
    #[test]
    fn editing_one_part_drops_its_copper_and_keeps_the_others() {
        let exported = edit_and_export("edit_part", |source, _| {
            let line = source
                .lines()
                .find(|line| line.trim_start().starts_with("component R1:"))
                .expect("R1 is declared");
            let previous = line
                .split_once('"')
                .and_then(|(_, rest)| rest.split_once('"').map(|(part, _)| part))
                .expect("R1 has a quoted part id");
            assert_ne!(previous, "r_generic_0603", "the edit changes the part");
            *source = source.replace(previous, "r_generic_0603");
        });
        assert_eq!(
            exported["copper"]["dropped_nets"],
            json!(["MID"]),
            "{exported}"
        );
        assert_eq!(exported["copper"]["kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["dropped"], 4, "{exported}");
        assert_eq!(exported["copper"]["zones_kept"], 1, "GND was untouched");
        assert_eq!(exported["copper"]["tracks_kept"], 0, "{exported}");
        let path = Path::new(exported["pcb_path"].as_str().expect("the board path"));
        assert_eq!(
            copper_counts(path),
            (0, 0, 0, 1),
            "the board holds only the kept zone"
        );
    }

    /// Moving a part drops its copper: the tracks still end where its pads
    /// used to be.
    #[test]
    fn moving_a_part_drops_its_copper() {
        let exported = edit_and_export("move_part", |_, placement| {
            // R1 is the one that can move legally: the LED sits between the
            // placer's edge inset at both ends of its range.
            *placement = placement.replace("y = 1.5", "y = 2.5");
        });
        assert_eq!(exported["copper"]["kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["dropped"], 4, "{exported}");
        assert_eq!(
            exported["copper"]["dropped_nets"],
            json!(["MID"]),
            "{exported}"
        );
        let path = Path::new(exported["pcb_path"].as_str().expect("the board path"));
        assert_eq!(copper_counts(path), (0, 0, 0, 1), "only the GND zone stays");
        // A pour that is kept after another part moved must be refilled from
        // the board it is now on: its filled polygons still clear the pads
        // that were there when the board was imported, and a part moved into
        // the pour would be shorted by a fill no check re-derived.
        let board = parse_board(path);
        assert_eq!(board.zones.len(), 1);
        assert!(
            board.zones[0].fills.is_empty(),
            "the kept zone carries no stale fill: {}",
            board.zones[0].source
        );
    }

    /// Removing a part drops every item on its nets; a net it was not on
    /// keeps its copper.
    #[test]
    fn removing_a_part_drops_its_copper() {
        let exported = edit_and_export("remove_part", |source, placement| {
            *source = source
                .replace(
                    "  component R1: resistor \"r_generic_0805\" value \"150\"\n\n",
                    "",
                )
                .replace("{ LED1.anode, R1.p2 }", "{ LED1.anode }")
                .replace("  net \"VCC\" { R1.p1 }\n", "");
            let start = placement.find("[components.R1]").expect("R1 is placed");
            let end = start
                + placement[start..]
                    .find("[[outline]]")
                    .expect("the outline follows the parts");
            placement.replace_range(start..end, "");
        });
        assert_eq!(
            exported["copper"]["dropped_nets"],
            json!(["MID"]),
            "{exported}"
        );
        assert_eq!(exported["copper"]["kept"], 1, "{exported}");
        assert_eq!(exported["copper"]["dropped"], 4, "{exported}");
    }

    /// Re-netting a pin changes the part's pad nets, so its copper is stale
    /// on every net it was on.
    #[test]
    fn renneting_a_pin_drops_that_parts_copper() {
        let exported = edit_and_export("renet_part", |source, _| {
            *source = source
                .replace("{ LED1.anode, R1.p2 }", "{ LED1.anode }")
                .replace("{ R1.p1 }", "{ R1.p1, R1.p2 }");
        });
        assert_eq!(
            exported["copper"]["dropped_nets"],
            json!(["MID"]),
            "{exported}"
        );
        assert_eq!(exported["copper"]["kept"], 1, "GND kept its zone");
        assert_eq!(exported["copper"]["dropped"], 4, "{exported}");
    }

    #[test]
    fn an_imported_layout_exports_the_same_positions_rotations_and_sides() {
        let board = fixture("placement.kicad_pcb");
        let out = scratch("placement");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert_eq!(imported["parts_matched"], 3, "{imported}");
        let sidecar = out.join("placement.placement.layout.toml");
        assert!(sidecar.is_file(), "the placement sidecar is written");

        let exported_dir = scratch("placement_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("placement.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");

        let original = parse_board(&board);
        let round_trip = parse_board(Path::new(
            exported["pcb_path"].as_str().expect("the board path"),
        ));
        let mut sides: Vec<&str> = original
            .footprints
            .iter()
            .map(|f| f.layer.as_str())
            .collect();
        sides.sort_unstable();
        sides.dedup();
        assert!(
            sides.contains(&"B.Cu"),
            "the fixture must carry a bottom-side part"
        );
        assert!(
            original
                .footprints
                .iter()
                .any(|f| f.rotation_deg.abs() > 1.0),
            "the fixture must carry a rotated part"
        );

        for footprint in &original.footprints {
            let other = round_trip
                .footprints
                .iter()
                .find(|f| f.reference == footprint.reference)
                .unwrap_or_else(|| panic!("{} is missing from the export", footprint.reference));
            assert!(
                (footprint.at.x_mm() - other.at.x_mm()).abs() < 0.001
                    && (footprint.at.y_mm() - other.at.y_mm()).abs() < 0.001,
                "{} moved: {:?} -> {:?}",
                footprint.reference,
                footprint.at,
                other.at
            );
            // A back-side footprint may be written -90 where the input said
            // 270; the two are the same angle.
            let turn =
                (footprint.rotation_deg - other.rotation_deg + 180.0).rem_euclid(360.0) - 180.0;
            assert!(
                turn.abs() < 0.001,
                "{} rotated: {} -> {}",
                footprint.reference,
                footprint.rotation_deg,
                other.rotation_deg
            );
            assert_eq!(
                footprint.layer, other.layer,
                "{} changed side",
                footprint.reference
            );
        }
    }

    /// The led fixture's outline starts away from the origin, so no `outline`
    /// statement can express it. Its placement sidecar carries the polygon,
    /// and the placer must keep the pinned coordinates against that frame
    /// instead of compacting them.
    #[test]
    fn an_offset_board_keeps_its_layout_through_the_sidecar_outline() {
        let board = fixture("led.kicad_pcb");
        let out = scratch("offset_layout");
        let registry = repo().join("registry/parts");
        call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");

        let exported_dir = scratch("offset_layout_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("led.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");

        let original = parse_board(&board);
        let round_trip = parse_board(Path::new(exported["pcb_path"].as_str().expect("a path")));
        for footprint in &original.footprints {
            let other = round_trip
                .footprints
                .iter()
                .find(|f| f.reference == footprint.reference)
                .unwrap_or_else(|| panic!("{} is missing", footprint.reference));
            assert!(
                (footprint.at.x_mm() - other.at.x_mm()).abs() < 0.001
                    && (footprint.at.y_mm() - other.at.y_mm()).abs() < 0.001,
                "{} moved: {:?} -> {:?}",
                footprint.reference,
                footprint.at,
                other.at
            );
        }
    }

    /// A board whose parts are not in the registry still comes in: each
    /// unknown footprint becomes an unverified Tier-2 part named after its
    /// pads, the report names every generated part, and the gate reports
    /// them unreviewed.
    #[test]
    #[allow(clippy::too_many_lines)] // one import, a reuse, an export and a validate on the same files
    fn unknown_parts_are_generated_unverified_and_the_gate_says_so() {
        let board = fixture("unknown.kicad_pcb");
        let out = scratch("unknown_parts");
        let user = out.join("user");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("an unknown part must not block the import");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert_eq!(imported["parts_generated"], 3, "{imported}");
        let generated = imported["generated_parts"]
            .as_array()
            .expect("the report lists generated parts");
        assert_eq!(generated.len(), 3, "{imported}");
        for part in generated {
            let path = part["path"].as_str().expect("a part path");
            let text = std::fs::read_to_string(path).expect("the generated part is written");
            assert!(text.contains("source = \"imported\""), "{text}");
            assert!(text.contains("reviewed_by = \"\""), "{text}");
            // A part file is a file the import wrote; the report says so.
            assert!(
                imported["files_written"]
                    .as_array()
                    .expect("files written")
                    .iter()
                    .any(|written| written.as_str() == Some(path)),
                "`{path}` is missing from files_written: {imported}"
            );
        }
        // The nameless mounting hole still gets a part, with no pins.
        assert!(
            generated.iter().any(|p| p["part_id"]
                .as_str()
                .is_some_and(|id| id.contains("mountinghole"))),
            "{imported}"
        );

        // A second import into a fresh output directory finds the part files
        // already there, reuses them, and does not claim to write them again.
        let again_dir = scratch("unknown_parts_again");
        let again = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": again_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("a second import reuses the generated parts");
        // The already-written parts are reused, so the registry does not grow
        // with `_2`, `_3`, … copies of the same part.
        assert_eq!(
            again["files_written"].as_array().unwrap().len(),
            4,
            "{again}"
        );
        let part_files = std::fs::read_dir(&user)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("imported_"))
            .count();
        assert_eq!(part_files, 3, "no duplicate generated parts: {part_files}");

        let exported_dir = scratch("unknown_parts_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("unknown.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the generated parts should export");
        assert_eq!(
            pad_nets(&board),
            pad_nets(Path::new(
                exported["pcb_path"].as_str().expect("a board path")
            )),
            "connectivity survives the generated parts, including duplicate pad numbers"
        );

        let validated = call_tool(
            "synth_validate",
            &json!({
                "file_path": out.join("unknown.synth").to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("the imported source validates");
        let unreviewed: Vec<&str> = validated["diagnostics"]
            .as_array()
            .expect("diagnostics")
            .iter()
            .filter(|d| d["code"] == "W-SYNTH-PART-UNVERIFIED")
            .filter_map(|d| d["primary_entity"]["id"].as_str())
            .collect();
        let mut refs = unreviewed;
        refs.sort_unstable();
        assert_eq!(refs, ["H1", "R9", "U1"], "{validated}");
    }

    /// Pad geometry in board space: kind, shape, centre, angle, size, drill
    /// and layers, per `(refdes, pad number)`, for footprints whose library id
    /// is in `lib_ids`.
    fn pad_geometry(path: &Path, lib_ids: &[String]) -> BTreeMap<(String, String), String> {
        let text = std::fs::read_to_string(path).expect("the board reads");
        let board = PcbBoard::parse(&text).expect("the board parses");
        let mut out = BTreeMap::new();
        for footprint in &board.footprints {
            if !lib_ids.contains(&footprint.lib_id) {
                continue;
            }
            for pad in &footprint.pads {
                let mut layers = pad.layers.clone();
                layers.sort_unstable();
                out.insert(
                    (footprint.reference.clone(), pad.number.clone()),
                    format!(
                        "{} {} at ({},{}) {:.3} deg size ({},{}) drill ({},{}) layers {:?}",
                        pad.kind,
                        pad.shape,
                        pad.at.x_nm,
                        pad.at.y_nm,
                        pad.angle_deg,
                        pad.size_nm.0,
                        pad.size_nm.1,
                        pad.drill_nm.0,
                        pad.drill_nm.1,
                        layers
                    ),
                );
            }
        }
        out
    }

    /// A board made outside Synth carries its own footprints, which the
    /// bundled KiCad library does not have. The import must write each
    /// embedded copy beside its generated part, and the export must then use
    /// that copy instead of the synthesized fallback.
    #[test]
    #[allow(clippy::too_many_lines)] // one import, one export, the assertions share the files
    fn board_local_footprints_import_and_export_from_the_user_registry() {
        let user = scratch("board_local_user");
        let board = fixture("board_local.kicad_pcb");
        let out = user.join("import");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("a board with its own footprints imports");

        let copies: Vec<PathBuf> = imported["written_footprints"]
            .as_array()
            .expect("the report lists every written footprint")
            .iter()
            .map(|item| PathBuf::from(item["path"].as_str().expect("a path")))
            .collect();
        assert_eq!(copies.len(), 3, "{imported}");
        let footprint_dir = user.join("footprints");
        for copy in &copies {
            assert!(
                copy.starts_with(&footprint_dir),
                "the copy sits in the user registry: {}",
                copy.display()
            );
            assert!(copy.is_file(), "`{}` was written", copy.display());
            // Every instance of this footprint shares the one file, so a net
            // left in it would stamp the first instance's wiring onto the
            // others; the exporter stamps each instance's own nets.
            let text = std::fs::read_to_string(copy).expect("the copied footprint reads");
            assert!(
                !text.contains("(net "),
                "a copied footprint carries no pad nets: {}",
                copy.display()
            );
        }
        // Only the board-local footprints are copied; the stock resistor
        // still comes from KiCad's own library.
        assert!(
            copies
                .iter()
                .all(|copy| !copy.to_string_lossy().contains("R_0603")),
            "{copies:?}"
        );
        // J1 and J2 share one footprint, so they share one copy.
        assert_eq!(
            copies
                .iter()
                .filter(|copy| copy.to_string_lossy().contains("tex_socket_3"))
                .count(),
            1,
            "{copies:?}"
        );

        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("board_local.synth").to_str().unwrap(),
                "out_dir": user.join("exp").to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("the imported source exports");
        assert!(
            exported["parts_without_real_footprint"]
                .as_array()
                .is_none_or(Vec::is_empty),
            "the board's own footprints resolve: {exported}"
        );
        let pcb = exported["pcb_path"].as_str().map_or_else(
            || user.join("exp").join("board_local.kicad_pcb"),
            PathBuf::from,
        );
        let copied: Vec<String> = imported["written_footprints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["footprint"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            pad_geometry(&board, &copied),
            pad_geometry(&pcb, &copied),
            "every copied footprint's pads come back at the same place, with the same size, shape, drill and layers"
        );

        let first_ids: Vec<&str> = imported["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["part"].as_str().unwrap())
            .collect();

        // A second import cannot claim a generated part as an exact registry
        // identity, but must deterministically reuse its ID and footprint copy.
        let again_dir = user.join("import_again");
        let again = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": again_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("a second import preserves generated identities and footprints");
        assert_eq!(again["parts_generated"], imported["parts_generated"]);
        let again_ids: Vec<&str> = again["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part["part"].as_str().unwrap())
            .collect();
        assert_eq!(again_ids, first_ids, "generated IDs remain deterministic");
        let footprint_files = walk_files(&footprint_dir)
            .iter()
            .filter(|path| path.extension().is_some_and(|e| e == "kicad_mod"))
            .count();
        assert_eq!(footprint_files, 3, "no numbered copies: {footprint_files}");
        let part_files = std::fs::read_dir(&user)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("imported_acme")
            })
            .count();
        assert_eq!(part_files, 3, "no duplicate generated parts: {part_files}");
    }

    /// Every file under `dir`, recursively.
    fn walk_files(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk_files(&path));
            } else {
                out.push(path);
            }
        }
        out
    }

    /// A footprint id becomes a directory and file name, and a footprint may
    /// have no pads at all. Neither may escape the registry, break the file,
    /// or stop the import.
    #[test]
    fn a_hostile_or_empty_board_footprint_cannot_break_the_registry() {
        let user = scratch("board_local_odd_user");
        let out = user.join("import");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": fixture("board_local_odd.kicad_pcb").to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("odd footprints do not stop the import");
        assert_eq!(imported["status"], "imported", "{imported}");

        let copies: Vec<PathBuf> = imported["written_footprints"]
            .as_array()
            .expect("the report lists every written footprint")
            .iter()
            .map(|item| PathBuf::from(item["path"].as_str().expect("a path")))
            .collect();
        assert_eq!(copies.len(), 4, "{imported}");
        let root = user.join("footprints").canonicalize().expect("the root");
        for copy in &copies {
            let resolved = copy.canonicalize().expect("the copy exists");
            assert!(
                resolved.starts_with(&root),
                "`{}` escaped the registry",
                copy.display()
            );
            assert!(resolved.is_file(), "`{}` was written", copy.display());
        }
        // A footprint with no pads is a real footprint file: it is written,
        // with no pad blocks in it.
        let bare = copies
            .iter()
            .find(|copy| copy.to_string_lossy().contains("bare"))
            .unwrap_or_else(|| panic!("the no-pad footprint was copied: {copies:?}"));
        let text = std::fs::read_to_string(bare).expect("the copy reads");
        assert!(
            !text.contains("(pad "),
            "a footprint with no pads has none: {text}"
        );
        // The registry still loads, so no id wrote a broken part or a file
        // outside it.
        synth_registry::load_dir(&user).expect("every generated part loads");
    }

    /// The user registry is shared by every import. A board whose own
    /// footprint shares an id with another board's copy but has other pads
    /// never rewrites that copy, and never borrows it through the other
    /// board's generated part: it takes the next numbered name, and its own
    /// generated part names that copy. Importing it again reuses both.
    #[test]
    fn a_board_footprint_never_overwrites_another_boards_copy() {
        let user = scratch("board_local_collide_user");
        let import = |board: &Path, out: &str| {
            call_tool(
                "synth_import_project",
                &json!({
                    "board_path": board.to_str().unwrap(),
                    "out_dir": user.join(out).to_str().unwrap(),
                    "registry_path": repo().join("registry/parts").to_str().unwrap(),
                    "user_registry": user.to_str().unwrap(),
                }),
                None,
            )
            .expect("the board imports")
        };
        let board_a = fixture("board_local.kicad_pcb");
        import(&board_a, "a");
        let copy_a = user.join("footprints/acme_socket.pretty/tex_socket_3.kicad_mod");
        let before = std::fs::read_to_string(&copy_a).expect("board A's copy");

        // Board B: the same footprint ids, wider pads.
        let board_b = user.join("board_b.kicad_pcb");
        let text = std::fs::read_to_string(&board_a).unwrap();
        assert!(text.contains("(size 1.6 2.8)"));
        std::fs::write(&board_b, text.replace("(size 1.6 2.8)", "(size 1.7 2.9)")).unwrap();
        let second = import(&board_b, "b");

        assert_eq!(
            std::fs::read_to_string(&copy_a).unwrap(),
            before,
            "board A's copy is untouched"
        );
        let renamed = second["written_footprints"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["footprint"] == "acme_socket:tex_socket_3_2")
            .unwrap_or_else(|| panic!("board B gets a numbered copy: {second}"));
        let renamed_path = PathBuf::from(renamed["path"].as_str().unwrap());
        assert!(
            std::fs::read_to_string(&renamed_path)
                .unwrap()
                .contains("(size 1.7 2.9)"),
            "the numbered copy holds board B's pads"
        );
        let j1 = second["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["refdes"] == "J1")
            .expect("J1");
        assert_eq!(j1["matched_by"], "generated", "{j1}");
        let part_path = user.join(format!("{}.synth.toml", j1["part"].as_str().unwrap()));
        assert!(
            std::fs::read_to_string(&part_path)
                .unwrap()
                .contains("\"acme_socket:tex_socket_3_2\""),
            "board B's part names its own copy"
        );

        // A second import of board B reuses its own part and copy.
        let part_b = j1["part"].clone();
        let files = walk_files(&user).len();
        let again = import(&board_b, "b_again");
        let j1 = again["parts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|part| part["refdes"] == "J1")
            .expect("J1");
        assert_eq!(j1["part"], part_b, "{j1}");
        assert_eq!(
            walk_files(&user)
                .iter()
                .filter(|path| !path.starts_with(user.join("b_again")))
                .count(),
            files,
            "no new registry files"
        );
        synth_registry::load_dir(&user).expect("every generated part loads");
    }

    /// W-SYNTH-KICAD-106 is now only about a copy that could not be written:
    /// the part is still generated, the failure is reported, and the rest of
    /// the board still imports.
    #[test]
    fn a_footprint_copy_that_cannot_be_written_is_reported() {
        let user = scratch("board_local_blocked_user");
        // A file where the footprints directory belongs: every copy fails.
        std::fs::write(user.join("footprints"), "not a directory").unwrap();
        let out = user.join("import");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": fixture("board_local.kicad_pcb").to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("a copy that fails to write does not stop the import");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert!(
            imported["diagnostics"]
                .as_array()
                .expect("diagnostics")
                .iter()
                .any(|d| d["code"] == "W-SYNTH-KICAD-106"),
            "the failed copy is reported: {imported}"
        );
        assert!(
            imported["written_footprints"]
                .as_array()
                .expect("the report lists them")
                .is_empty(),
            "nothing was written: {imported}"
        );
        assert_eq!(
            imported["generated_parts"]
                .as_array()
                .expect("the parts are still generated")
                .len(),
            3,
            "{imported}"
        );
    }

    /// Outline, layer count, keepouts and net classes survive the round trip.
    #[test]
    #[allow(clippy::too_many_lines)] // one import, one export, four assertions on the same files
    fn board_settings_round_trip_with_the_outline_layers_keepouts_and_net_classes() {
        let board = fixture("settings.kicad_pcb");
        let out = scratch("settings");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["layers"], 4, "{imported}");
        assert_eq!(imported["keepouts"], 2, "{imported}");
        assert_eq!(
            imported["netclasses"],
            json!(["Default", "PWR", "SIG"]),
            "{imported}"
        );

        let exported_dir = scratch("settings_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("settings.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        let pcb = parse_board(Path::new(exported["pcb_path"].as_str().expect("a path")));
        let original = parse_board(&board);
        assert_eq!(pcb.copper_layers().len(), 4, "layer count");

        let (ox0, ox1, oy0, oy1) = edge_bbox(&original);
        let (px0, px1, py0, py1) = edge_bbox(&pcb);
        assert!(
            (ox0 - px0).abs() < 0.001
                && (ox1 - px1).abs() < 0.001
                && (oy0 - py0).abs() < 0.001
                && (oy1 - py1).abs() < 0.001,
            "outline moved: {ox0},{oy0}..{ox1},{oy1} -> {px0},{py0}..{px1},{py1}"
        );

        // Every imported rule area is a rule area again, on its own layer,
        // covering the region it covered before (a circle around it).
        let original_keepouts: Vec<_> = original.zones.iter().filter(|z| z.rule_area).collect();
        let exported_keepouts: Vec<_> = pcb.zones.iter().filter(|z| z.rule_area).collect();
        assert_eq!(exported_keepouts.len(), original_keepouts.len());
        let bounds = |zone: &synth_drc::pcb_read::Zone| {
            zone.outlines.iter().flat_map(|(_, points)| points).fold(
                (
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ),
                |(x0, x1, y0, y1), point| {
                    (
                        x0.min(point.x_mm()),
                        x1.max(point.x_mm()),
                        y0.min(point.y_mm()),
                        y1.max(point.y_mm()),
                    )
                },
            )
        };
        for keepout in &original_keepouts {
            let (x0, x1, y0, y1) = bounds(keepout);
            // A rule area is a polygon and a Synth keepout is a circle, so
            // the exported rule area is the circle inside the area's box. It
            // lands on the same centre and layers.
            let (centre_x, centre_y) = (f64::midpoint(x0, x1), f64::midpoint(y0, y1));
            let found = exported_keepouts.iter().find(|exported| {
                let (ex0, ex1, ey0, ey1) = bounds(exported);
                (f64::midpoint(ex0, ex1) - centre_x).abs() < 0.001
                    && (f64::midpoint(ey0, ey1) - centre_y).abs() < 0.001
            });
            let found = found.unwrap_or_else(|| {
                panic!(
                    "no exported rule area is centred on {centre_x},{centre_y}: {exported_keepouts:?}"
                )
            });
            let mut original_layers = keepout.layers.clone();
            original_layers.sort();
            let mut found_layers = found.layers.clone();
            found_layers.sort();
            assert_eq!(original_layers, found_layers, "keepout layers");
        }

        // The project file carries the imported class values and membership.
        let pro: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(exported["project_path"].as_str().expect("a project"))
                .unwrap(),
        )
        .unwrap();
        let classes = pro["net_settings"]["classes"].as_array().unwrap();
        let class = |name: &str| {
            classes
                .iter()
                .find(|class| class["name"] == name)
                .unwrap_or_else(|| panic!("class {name} is missing: {classes:?}"))
        };
        assert!((class("PWR")["clearance"].as_f64().unwrap() - 0.4).abs() < 1e-9);
        assert!((class("PWR")["track_width"].as_f64().unwrap() - 0.6).abs() < 1e-9);
        assert!((class("SIG")["clearance"].as_f64().unwrap() - 0.25).abs() < 1e-9);
        let assignments = &pro["net_settings"]["netclass_assignments"];
        assert_eq!(assignments["GND"], "PWR");
        assert_eq!(assignments["VCC"], "PWR");
        assert_eq!(assignments["MID"], "SIG");

        // The unmapped settings are named, not dropped.
        let skipped = imported["skipped"].as_array().unwrap();
        assert!(
            skipped.iter().any(|item| item["what"] == "netclass"
                && item["detail"].as_str().unwrap().contains("diff")),
            "{skipped:?}"
        );
        assert!(
            skipped.iter().any(|item| item["what"] == "netclass"
                && item["name"] == "microvia_diameter"
                && item["detail"]
                    .as_str()
                    .unwrap()
                    .contains("not part of Synth's")),
            "the microvia geometry KiCad carries is named per field: {skipped:?}"
        );
        assert!(
            skipped
                .iter()
                .any(|item| item["what"] == "netclass" && item["name"] == "microvia_drill"),
            "{skipped:?}"
        );
        assert!(
            skipped
                .iter()
                .any(|item| item["what"] == "netclass" && item["name"] == "bus_width"),
            "{skipped:?}"
        );
        assert!(
            skipped.iter().all(|item| item["name"] != "tuning_profile"),
            "an empty tuning profile is not a dropped setting: {skipped:?}"
        );
        assert!(
            skipped.iter().any(|item| item["what"] == "keepout"
                && item["detail"].as_str().unwrap().contains("copperpour")),
            "a keepout restriction Synth cannot express is named: {skipped:?}"
        );
    }

    #[test]
    fn a_missing_kicad_project_file_is_reported_not_an_error() {
        let board = fixture("placement.kicad_pcb");
        let out = scratch("no_project");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("a missing .kicad_pro must not block the import");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["what"] == "kicad_pro"),
            "{imported}"
        );
    }

    #[test]
    fn a_schematic_groups_parts_by_sheet_and_carries_its_properties() {
        let board = fixture("grouped.kicad_pcb");
        let schematic = fixture("grouped.kicad_sch");
        let out = scratch("grouped");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "sch_path": schematic.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(
            imported["sheets"],
            json!(["grouped", "POWER"]),
            "{imported}"
        );
        assert_eq!(imported["no_groups_reason"], serde_json::Value::Null);

        let source = std::fs::read_to_string(out.join("grouped.synth")).unwrap();
        let root = source.find("group \"grouped\"").expect("the root group");
        let power = source.find("group \"POWER\"").expect("the POWER group");
        let r1 = source.find("component R1:").expect("R1");
        let r2 = source.find("component R2:").expect("R2");
        assert!(
            root < r1 && r1 < power,
            "R1 belongs to the root sheet:\n{source}"
        );
        assert!(power < r2, "R2 belongs to the POWER sheet:\n{source}");
        assert!(source.contains("lcsc_pn \"C843814\""), "{source}");
        assert!(source.contains("mpn \"RC0603FR-071KL\""), "{source}");
        assert!(source.contains("no_connect R1.p2"), "{source}");
        assert!(
            source.contains("power \"+3V3\" 3.3v class \"PWR\""),
            "the voltage comes before the class, as the grammar requires:\n{source}"
        );

        let exported_dir = scratch("grouped_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("grouped.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the grouped source should export");
        assert_eq!(
            pad_nets(&board),
            pad_nets(Path::new(
                exported["pcb_path"].as_str().expect("a board path")
            )),
            "a grouped source still carries the board's connectivity"
        );
    }

    /// KiCad names an unused pad's net `unconnected-(REF-PadN)`, and the
    /// schematic marks the same pin no-connect. Synth rejects a pin that is
    /// both wired and no-connect, so the import must not declare the net.
    #[test]
    fn a_no_connect_pin_with_a_kicad_unconnected_net_still_exports() {
        let board = fixture("grouped_nc_net.kicad_pcb");
        let schematic = fixture("grouped.kicad_sch");
        let out = scratch("nc_net");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "sch_path": schematic.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        let source = std::fs::read_to_string(out.join("grouped_nc_net.synth")).unwrap();
        assert!(source.contains("no_connect R1.p2"), "{source}");
        assert!(
            !source.contains("unconnected-(R1-Pad2)"),
            "the no-connect pin is not also a net:\n{source}"
        );
        let exported_dir = scratch("nc_net_export");
        call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("grouped_nc_net.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .unwrap_or_else(|error| panic!("the imported source should export: {error}\n{imported}"));
    }

    #[test]
    fn imported_do_not_populate_state_survives_source_and_export() {
        let dir = scratch("dnp");
        let board = dir.join("led_dnp.kicad_pcb");
        let original = std::fs::read_to_string(fixture("led.kicad_pcb")).unwrap();
        let marked = original.replacen("(attr smd)", "(attr smd dnp)", 1);
        assert_ne!(
            marked, original,
            "the fixture must contain an SMD footprint"
        );
        std::fs::write(&board, marked).unwrap();

        let out = dir.join("imported");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the DNP board should import");
        let source = std::fs::read_to_string(out.join("led_dnp.synth")).unwrap();
        assert!(
            source
                .lines()
                .any(|line| line.contains("component LED1:") && line.ends_with(" dnp")),
            "the imported source must preserve the LED's DNP disposition:\n{source}"
        );
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| { !(item["what"] == "footprint" && item["name"] == "LED1") }),
            "DNP is preserved, not reported as an unsupported lossy import: {imported}"
        );

        let exported_dir = scratch("dnp_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("led_dnp.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .unwrap_or_else(|error| {
            panic!("the imported DNP source should export: {error}\n{imported}")
        });
        let schematic =
            std::fs::read_to_string(exported["schematic_path"].as_str().unwrap()).unwrap();
        assert!(schematic.contains("(dnp yes)"), "{schematic}");
        let bom = std::fs::read_to_string(exported["bom_path"].as_str().unwrap()).unwrap();
        assert!(
            !bom.contains("LED1"),
            "DNP part must be excluded from the BOM: {bom}"
        );
    }

    #[test]
    fn without_a_schematic_the_report_says_there_are_no_groups() {
        let board = fixture("placement.kicad_pcb");
        let out = scratch("no_schematic");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["sheets"], json!([]), "{imported}");
        assert!(
            imported["no_groups_reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("no .kicad_sch")),
            "{imported}"
        );
        let source = std::fs::read_to_string(out.join("placement.synth")).unwrap();
        assert!(!source.contains("group "), "{source}");
    }

    #[test]
    fn a_schematic_that_disagrees_with_the_board_is_reported() {
        let board = fixture("grouped.kicad_pcb");
        let schematic = fixture("grouped_mismatch.kicad_sch");
        let out = scratch("mismatch");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "sch_path": schematic.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("a disagreement is reported, not fatal");
        let skipped = imported["skipped"].as_array().unwrap();
        assert!(
            skipped.iter().any(|item| item["name"] == "R3"
                && item["detail"]
                    .as_str()
                    .unwrap()
                    .contains("schematic but not on the board")),
            "{skipped:?}"
        );
        assert!(
            skipped.iter().any(|item| item["name"] == "R2"
                && item["detail"]
                    .as_str()
                    .unwrap()
                    .contains("board but not in the schematic")),
            "{skipped:?}"
        );
        let source = std::fs::read_to_string(out.join("grouped.synth")).unwrap();
        assert!(source.contains("group \"not in schematic\""), "{source}");
        let group = source.find("group \"not in schematic\"").unwrap();
        let r2 = source.find("component R2:").expect("R2 is imported");
        assert!(group < r2, "{source}");
        assert!(
            !source.contains("component R3:"),
            "R3 was not merged:\n{source}"
        );
        let diagnostics = imported["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| d["title"]
                .as_str()
                .is_some_and(|title| title.contains("board but not in the schematic"))
                && d["location"]["file"]
                    .as_str()
                    .is_some_and(|file| file.ends_with("grouped.kicad_pcb"))),
            "a board fact points at the board: {diagnostics:?}"
        );
        assert!(
            diagnostics.iter().any(|d| d["title"]
                .as_str()
                .is_some_and(|title| title.contains("schematic but not on the board"))
                && d["location"]["file"]
                    .as_str()
                    .is_some_and(|file| file.ends_with("grouped_mismatch.kicad_sch"))),
            "a schematic fact points at the schematic: {diagnostics:?}"
        );
    }

    /// The stackup is imported for a 2-layer and a 4-layer board, and its
    /// copper and dielectric entries match after a re-export.
    #[test]
    fn the_stackup_round_trips_for_two_and_four_layer_boards() {
        for name in ["stackup2", "stackup4"] {
            let board = fixture(&format!("{name}.kicad_pcb"));
            let out = scratch(&format!("{name}_stackup"));
            let registry = repo().join("registry/parts");
            let imported = call_tool(
                "synth_import_project",
                &json!({
                    "board_path": board.to_str().unwrap(),
                    "out_dir": out.to_str().unwrap(),
                    "registry_path": registry.to_str().unwrap(),
                }),
                None,
            )
            .expect("the import should succeed");
            assert_eq!(imported["stackup"], true, "{imported}");
            if name == "stackup2" {
                assert!(
                    imported["skipped"].as_array().unwrap().iter().any(|item| {
                        item["what"] == "stackup"
                            && item["detail"]
                                .as_str()
                                .is_some_and(|detail| detail.contains("loss tangent"))
                    }),
                    "the loss tangent Synth cannot express is named: {imported}"
                );
            }
            let source = std::fs::read_to_string(out.join(format!("{name}.synth"))).unwrap();
            assert!(source.contains("stackup {"), "{source}");

            let exported_dir = scratch(&format!("{name}_stackup_export"));
            let exported = call_tool(
                "synth_export",
                &json!({
                    "file_path": out.join(format!("{name}.synth")).to_str().unwrap(),
                    "out_dir": exported_dir.to_str().unwrap(),
                    "registry_path": registry.to_str().unwrap(),
                    "allow_incomplete": true,
                }),
                None,
            )
            .expect("the imported source should export");
            let original = parse_board(&board);
            let round_trip = parse_board(Path::new(exported["pcb_path"].as_str().unwrap()));
            let original_stackup = original.stackup.expect("the fixture declares a stackup");
            let round_trip_stackup = round_trip.stackup.expect("the export declares a stackup");
            assert_eq!(
                original_stackup.len(),
                round_trip_stackup.len(),
                "{name}: {original_stackup:?} -> {round_trip_stackup:?}"
            );
            for (before, after) in original_stackup.iter().zip(&round_trip_stackup) {
                match (before, after) {
                    (
                        synth_drc::pcb_read::StackupEntry::Copper { thickness_nm: a },
                        synth_drc::pcb_read::StackupEntry::Copper { thickness_nm: b },
                    )
                    | (
                        synth_drc::pcb_read::StackupEntry::Insulator {
                            thickness_nm: a, ..
                        },
                        synth_drc::pcb_read::StackupEntry::Insulator {
                            thickness_nm: b, ..
                        },
                    ) => assert_eq!(a, b, "{name}"),
                    _ => panic!("{name}: the stackup changed shape: {before:?} -> {after:?}"),
                }
                if let (
                    synth_drc::pcb_read::StackupEntry::Insulator {
                        er: before_er,
                        material: before_material,
                        ..
                    },
                    synth_drc::pcb_read::StackupEntry::Insulator {
                        er: after_er,
                        material: after_material,
                        ..
                    },
                ) = (before, after)
                {
                    assert_eq!(before_er, after_er, "{name}");
                    assert_eq!(before_material, after_material, "{name}");
                }
            }
        }
    }

    #[test]
    fn an_eight_layer_stackup_survives_kicad_import_and_export() {
        use std::fmt::Write as _;

        let dir = scratch("stackup8");
        let board = dir.join("stackup8.kicad_pcb");
        let original = std::fs::read_to_string(fixture("stackup4.kicad_pcb")).unwrap();
        let old_copper_layers = "\t\t(0 \"F.Cu\" signal)\n\t\t(1 \"In1.Cu\" signal)\n\t\t(2 \"In2.Cu\" signal)\n\t\t(3 \"B.Cu\" signal)";
        let new_copper_layers = "\t\t(0 \"F.Cu\" signal)\n\t\t(1 \"In1.Cu\" signal)\n\t\t(2 \"In2.Cu\" signal)\n\t\t(3 \"In3.Cu\" signal)\n\t\t(4 \"In4.Cu\" signal)\n\t\t(5 \"In5.Cu\" signal)\n\t\t(6 \"In6.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)";
        let mut eight_layer = original.replace(old_copper_layers, new_copper_layers);
        assert_ne!(
            eight_layer, original,
            "the source fixture must be four-layer"
        );

        let stackup_start = eight_layer.find("\t\t\t(layer \"F.Cu\"").unwrap();
        let stackup_end = eight_layer.find("\t\t\t(layer \"B.Mask\"").unwrap();
        let copper_names = [
            "F.Cu", "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "In5.Cu", "In6.Cu", "B.Cu",
        ];
        let mut stackup_layers = String::new();
        for (index, name) in copper_names.iter().enumerate() {
            writeln!(
                stackup_layers,
                "\t\t\t(layer \"{name}\" (type \"copper\") (thickness 0.035))"
            )
            .expect("writing to a string cannot fail");
            if index + 1 < copper_names.len() {
                writeln!(
                    stackup_layers,
                    "\t\t\t(layer \"dielectric {}\" (type \"core\") (thickness 0.2) (material \"FR4\") (epsilon_r 4.2))",
                    index + 1
                )
                .expect("writing to a string cannot fail");
            }
        }
        eight_layer.replace_range(stackup_start..stackup_end, &stackup_layers);
        eight_layer = eight_layer.replace("(thickness 2.14)", "(thickness 1.68)");
        std::fs::write(&board, eight_layer).unwrap();

        let parsed = parse_board(&board);
        assert_eq!(parsed.copper_layers().len(), 8);
        assert_eq!(
            parsed
                .stackup
                .as_ref()
                .unwrap()
                .iter()
                .filter(|entry| matches!(entry, synth_drc::pcb_read::StackupEntry::Copper { .. }))
                .count(),
            8
        );

        let out = dir.join("imported");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the eight-layer board should import");
        assert_eq!(imported["layers"], 8, "{imported}");
        assert_eq!(imported["stackup"], true, "{imported}");
        let source = std::fs::read_to_string(out.join("stackup8.synth")).unwrap();
        assert_eq!(source.matches("    copper ").count(), 8, "{source}");

        let exported_dir = dir.join("exported");
        call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("stackup8.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported eight-layer design should export");
        let exported_board = parse_board(&exported_dir.join("stackup8.kicad_pcb"));
        assert_eq!(exported_board.copper_layers().len(), 8);
        assert_eq!(
            exported_board
                .stackup
                .unwrap()
                .iter()
                .filter(|entry| matches!(entry, synth_drc::pcb_read::StackupEntry::Copper { .. }))
                .count(),
            8
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_board_without_a_stackup_falls_back_and_says_so() {
        let board = fixture("placement.kicad_pcb");
        let out = scratch("no_stackup");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["stackup"], false, "{imported}");
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["what"] == "stackup"),
            "{imported}"
        );
        let source = std::fs::read_to_string(out.join("placement.synth")).unwrap();
        assert!(!source.contains("stackup {"), "{source}");

        let exported_dir = scratch("no_stackup_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("placement.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        let pcb = std::fs::read_to_string(exported["pcb_path"].as_str().unwrap()).unwrap();
        assert!(
            !pcb.contains("(stackup"),
            "the exporter default applies: {pcb}"
        );
    }

    /// A class-scoped custom clearance rule overrides the class value and
    /// reaches the exported project; a rule Synth cannot express is reported.
    #[test]
    fn a_custom_drc_rule_is_imported_and_enforced_after_export() {
        let board = fixture("dru.kicad_pcb");
        let out = scratch("dru");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["drc_rules"], 2, "{imported}");
        assert!(
            imported["skipped"].as_array().unwrap().iter().any(|item| {
                item["what"] == "drc_rule"
                    && item["name"] == "manufacturer hole clearance"
                    && item["detail"]
                        .as_str()
                        .is_some_and(|detail| detail.contains("net class"))
            }),
            "{imported}"
        );
        let diagnostics = imported["diagnostics"].as_array().unwrap();
        assert!(
            diagnostics.iter().any(|d| d["location"]["file"]
                .as_str()
                .is_some_and(|file| file.ends_with("dru.kicad_dru"))),
            "the unmapped rule points at the rules file: {diagnostics:?}"
        );
        assert!(
            diagnostics.iter().any(|d| d["location"]["file"]
                .as_str()
                .is_some_and(|file| file.ends_with("dru.kicad_pro"))),
            "the net-class findings point at the project file: {diagnostics:?}"
        );
        let source = std::fs::read_to_string(out.join("dru.synth")).unwrap();
        assert!(
            source.contains("netclass \"PWR\" {\n    trace_width 0.6mm\n    clearance 0.45mm"),
            "the custom clearance overrides the project value:\n{source}"
        );
        assert!(
            source.contains("netclass \"SIG\" {\n    trace_width 0.35mm"),
            "the custom width overrides the project value:\n{source}"
        );

        let exported_dir = scratch("dru_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("dru.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        let pro: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(exported["project_path"].as_str().unwrap()).unwrap(),
        )
        .unwrap();
        let classes = pro["net_settings"]["classes"].as_array().unwrap();
        let class = |name: &str| {
            classes
                .iter()
                .find(|class| class["name"] == name)
                .unwrap_or_else(|| panic!("class {name} is missing"))
        };
        assert!(
            (class("PWR")["clearance"].as_f64().unwrap() - 0.45).abs() < 1e-9,
            "KiCad enforces the imported clearance: {}",
            class("PWR")["clearance"]
        );
        assert!(
            (class("SIG")["track_width"].as_f64().unwrap() - 0.35).abs() < 1e-9,
            "KiCad enforces the imported width: {}",
            class("SIG")["track_width"]
        );
    }

    /// One rule can carry several constraints; each maps onto the class.
    #[test]
    fn a_rule_with_two_constraints_maps_both() {
        let dir = scratch("dru_two_constraints");
        let board = dir.join("board.kicad_pcb");
        std::fs::copy(fixture("dru.kicad_pcb"), &board).unwrap();
        std::fs::copy(fixture("dru.kicad_pro"), dir.join("board.kicad_pro")).unwrap();
        std::fs::write(
            dir.join("board.kicad_dru"),
            "(version 1)\n\
             (rule \"PWR both\"\n  (constraint clearance (min 0.31mm))\n  (constraint track_width (min 0.91mm))\n  (condition \"A.NetClass == 'PWR'\"))\n\
             (rule \"SIG mixed\"\n  (constraint clearance (min 0.2mil))\n  (constraint track_width (min 0.41mm))\n  (condition \"A.NetClass == 'SIG'\"))\n",
        )
        .unwrap();
        let out = dir.join("out");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["drc_rules"], 2, "{imported}");
        let source = std::fs::read_to_string(out.join("board.synth")).unwrap();
        assert!(
            source.contains("netclass \"PWR\" {\n    trace_width 0.91mm\n    clearance 0.31mm"),
            "both constraints reach the class:\n{source}"
        );
        assert!(
            source.contains("netclass \"SIG\" {\n    trace_width 0.41mm"),
            "the readable constraint lands even when its sibling does not:\n{source}"
        );
        assert!(
            imported["skipped"].as_array().unwrap().iter().any(|item| {
                item["what"] == "drc_rule"
                    && item["detail"]
                        .as_str()
                        .is_some_and(|detail| detail.contains("no millimetre minimum"))
            }),
            "the unreadable minimum is reported: {imported}"
        );
    }

    #[test]
    fn a_board_without_a_kicad_dru_imports_cleanly() {
        let board = fixture("placement.kicad_pcb");
        let out = scratch("no_dru");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["drc_rules"], 0, "{imported}");
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["what"] != "drc_rule"),
            "{imported}"
        );
    }

    fn parse_board(path: &Path) -> PcbBoard {
        let text = std::fs::read_to_string(path).expect("the board reads");
        PcbBoard::parse(&text).expect("the board parses")
    }

    #[test]
    fn a_malformed_board_is_refused_and_writes_nothing() {
        let dir = scratch("malformed");
        let board = dir.join("broken.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (unbalanced").unwrap();
        let out = dir.join("out");
        let refused = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
            }),
            None,
        )
        .expect_err("a malformed board is refused");
        assert!(refused.contains("E-SYNTH-KICAD-101"), "{refused}");
        assert!(!out.exists(), "nothing is written for a refused import");
    }

    #[test]
    fn a_file_that_is_not_a_pcb_is_refused() {
        let dir = scratch("not_a_pcb");
        let board = dir.join("design.kicad_pcb");
        std::fs::write(&board, "(kicad_sch (version 20240108))").unwrap();
        let out = dir.join("out");
        let refused = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
            }),
            None,
        )
        .expect_err("a schematic is not a board");
        assert!(refused.contains("E-SYNTH-KICAD-101"), "{refused}");
        assert!(!out.exists());
    }

    #[test]
    fn a_non_empty_output_directory_is_refused_and_nothing_is_overwritten() {
        let board = fixture("led.kicad_pcb");
        let out = scratch("occupied");
        let keep = out.join("my-work.txt");
        std::fs::write(&keep, "do not lose me").unwrap();
        let refused = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect_err("a non-empty output directory is refused");
        assert!(refused.contains("E-SYNTH-KICAD-102"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(&keep).unwrap(),
            "do not lose me",
            "the existing file is untouched"
        );
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
    }

    /// A body with no footprints is what a truncated file and an unsupported
    /// format both look like. It must never import as an empty project.
    #[test]
    fn an_empty_or_legacy_board_is_refused_not_imported_as_empty() {
        let dir = scratch("no_footprints");
        let empty = dir.join("empty.kicad_pcb");
        std::fs::write(
            &empty,
            "(kicad_pcb (version 20240108) (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal)))",
        )
        .unwrap();
        let out = dir.join("out_empty");
        let refused = call_tool(
            "synth_import_project",
            &json!({
                "board_path": empty.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
            }),
            None,
        )
        .expect_err("an empty board is refused");
        assert!(refused.contains("E-SYNTH-KICAD-101"), "{refused}");
        assert!(!out.exists(), "nothing is written for a refused import");

        // KiCad 5 keeps footprints in `(module …)`, which this reader does
        // not parse. Reading it as an empty board would look like success.
        let legacy = dir.join("legacy.kicad_pcb");
        std::fs::write(
            &legacy,
            "(kicad_pcb (version 20171130) (host pcbnew \"(5.1.10)\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (module \"Resistor_SMD:R_0603_1608Metric\" (layer F.Cu) (at 1 1)))\n",
        )
        .unwrap();
        let out = dir.join("out_legacy");
        let refused = call_tool(
            "synth_import_project",
            &json!({
                "board_path": legacy.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
            }),
            None,
        )
        .expect_err("a KiCad 5 board is refused, not imported as empty");
        assert!(refused.contains("E-SYNTH-KICAD-101"), "{refused}");
        assert!(refused.contains("KiCad 5"), "{refused}");
        assert!(!out.exists());
    }

    /// A round board drawn with `gr_circle` keeps its outline: the reader
    /// turns it into an Edge.Cuts loop and the sidecar carries the polygon.
    #[test]
    fn a_round_board_imports_its_outline_through_the_sidecar() {
        let board = fixture("round.kicad_pcb");
        let out = scratch("round");
        let registry = repo().join("registry/parts");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert_eq!(imported["status"], "imported", "{imported}");
        let sidecar = std::fs::read_to_string(out.join("round.placement.layout.toml")).unwrap();
        assert!(
            sidecar.contains("[[outline]]"),
            "the circle is a polygon in the sidecar:\n{sidecar}"
        );

        let exported_dir = scratch("round_export");
        let exported = call_tool(
            "synth_export",
            &json!({
                "file_path": out.join("round.synth").to_str().unwrap(),
                "out_dir": exported_dir.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
                "allow_incomplete": true,
            }),
            None,
        )
        .expect("the imported source should export");
        let original = parse_board(&board);
        let round_trip = parse_board(Path::new(exported["pcb_path"].as_str().unwrap()));
        let (x0, x1, y0, y1) = edge_bbox(&original);
        let (rx0, rx1, ry0, ry1) = edge_bbox(&round_trip);
        for (before, after) in [(x0, rx0), (x1, rx1), (y0, ry0), (y1, ry1)] {
            assert!(
                (before - after).abs() < 0.01,
                "outline moved: {before} -> {after}"
            );
        }
    }

    #[test]
    fn a_board_without_edge_cuts_says_so() {
        let dir = scratch("no_outline");
        let board = dir.join("bare.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20240108)\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (net 0 \"\") (net 1 \"GND\") (net 2 \"VCC\")\n\
             (footprint \"Resistor_SMD:R_0603_1608Metric\" (layer \"F.Cu\") (at 10 10 0)\n\
               (property \"Reference\" \"R1\" (at 0 0 0) (layer \"F.SilkS\"))\n\
               (property \"Value\" \"r_generic_0603\" (at 0 0 0) (layer \"F.Fab\"))\n\
               (pad \"1\" smd roundrect (at -0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 2 \"VCC\"))\n\
               (pad \"2\" smd roundrect (at 0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 1 \"GND\"))))\n",
        )
        .unwrap();
        let out = dir.join("out");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("a board with no outline still imports");
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["what"] == "outline"),
            "the missing outline is reported: {imported}"
        );
    }

    /// A do-not-populate part keeps its disposition in the generated source.
    #[test]
    fn a_do_not_populate_part_is_preserved_in_generated_source() {
        let dir = scratch("dnp");
        let board = dir.join("dnp.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20240108)\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (net 0 \"\") (net 1 \"GND\") (net 2 \"VCC\")\n\
             (footprint \"Resistor_SMD:R_0603_1608Metric\" (layer \"F.Cu\") (at 10 10 0)\n\
               (property \"Reference\" \"R1\" (at 0 0 0) (layer \"F.SilkS\"))\n\
               (property \"Value\" \"r_generic_0603\" (at 0 0 0) (layer \"F.Fab\"))\n\
               (attr smd dnp)\n\
               (pad \"1\" smd roundrect (at -0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 2 \"VCC\"))\n\
               (pad \"2\" smd roundrect (at 0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 1 \"GND\"))))\n",
        )
        .unwrap();
        let out = dir.join("out");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("a board with a DNP part still imports");
        let source = std::fs::read_to_string(out.join("dnp.synth")).unwrap();
        assert!(
            source
                .lines()
                .any(|line| line.contains("component R1:") && line.ends_with(" dnp")),
            "the DNP disposition must be in Synth source: {source}"
        );
        assert!(
            imported["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| { !(item["what"] == "footprint" && item["name"] == "R1") }),
            "DNP is not an unsupported import warning: {imported}"
        );
    }

    /// Two footprints with one refdes are both retained under unique names.
    #[test]
    fn a_duplicate_refdes_keeps_both_footprints_in_the_sidecar() {
        let dir = scratch("duplicate_refdes");
        let board = dir.join("dupes.kicad_pcb");
        let footprint = |x: &str, y: &str| {
            format!(
                "  (footprint \"Resistor_SMD:R_0603_1608Metric\" (layer \"F.Cu\") (at {x} {y} 0)\n\
                 \x20   (property \"Reference\" \"R1\" (at 0 0 0) (layer \"F.SilkS\"))\n\
                 \x20   (property \"Value\" \"r_generic_0603\" (at 0 0 0) (layer \"F.Fab\"))\n\
                 \x20   (pad \"1\" smd roundrect (at -0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 2 \"VCC\"))\n\
                 \x20   (pad \"2\" smd roundrect (at 0.7875 0 0) (size 0.8 0.95) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net 1 \"GND\")))\n"
            )
        };
        std::fs::write(
            &board,
            format!(
                "(kicad_pcb (version 20240108)\n  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n  (net 0 \"\") (net 1 \"GND\") (net 2 \"VCC\")\n{}{})",
                footprint("10", "10"),
                footprint("20", "20")
            ),
        )
        .unwrap();
        let out = dir.join("out");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert!(
            imported["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| {
                    item["title"].as_str().is_some_and(|detail| {
                        detail.contains("R1_2") && detail.contains("more than once")
                    })
                }),
            "the renamed duplicate is reported: {imported}"
        );
        let parts = imported["parts"].as_array().expect("parts are reported");
        assert_eq!(parts.len(), 2, "both footprints are imported: {imported}");
        assert_eq!(parts[0]["refdes"], "R1");
        assert_eq!(parts[1]["refdes"], "R1_2");
        let sidecar = synth_layout::sidecar::SidecarLayout::load_from_file(
            &out.join("dupes.placement.layout.toml"),
        )
        .expect("the sidecar loads")
        .expect("the sidecar exists");
        assert_eq!(sidecar.components.len(), 2);
        assert_eq!(sidecar.components["R1"].x, 10.0);
        assert_eq!(sidecar.components["R1"].y, 10.0);
        assert_eq!(sidecar.components["R1_2"].x, 20.0);
        assert_eq!(sidecar.components["R1_2"].y, 20.0);
    }

    /// A footprint id is untrusted text that becomes a TOML string and a file
    /// name. A quote or a newline in it must not end the string, add a field,
    /// or escape the directory the board's copy is written to.
    #[test]
    fn a_hostile_footprint_id_cannot_break_the_generated_part() {
        let dir = scratch("hostile_id");
        let board = dir.join("hostile.kicad_pcb");
        let original = std::fs::read_to_string(fixture("unknown.kicad_pcb")).unwrap();
        let hostile = "Evil\"Lib\npwned = \"x";
        let escaped = hostile.replace('"', "\\\"");
        let text = original.replace(
            "Package_DFN_QFN:DFN-6-1EP_2x2mm_P0.5mm_EP0.61x1.42mm",
            &escaped,
        );
        std::fs::write(&board, text).unwrap();
        let out = dir.join("out");
        let user = dir.join("user");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
                "user_registry": user.to_str().unwrap(),
            }),
            None,
        )
        .expect("a hostile footprint id does not stop the import");
        assert_eq!(imported["status"], "imported", "{imported}");
        assert!(
            imported["written_footprints"]
                .as_array()
                .expect("the report lists every written footprint")
                .iter()
                .any(|item| item["footprint"] == "imported:Evil_Lib_pwned_x"),
            "the board's copy is written under an id that is a path: {imported}"
        );

        let registry = synth_registry::load_dir(&user).expect("every generated part loads");
        let part = registry
            .lookup("imported_evil_lib_pwned_x")
            .expect("the generated part keeps its identity");
        let provenance = part.provenance.as_ref().expect("the part has provenance");
        assert_eq!(
            provenance.source,
            synth_registry::ProvenanceSource::Imported,
            "the id cannot inject a different provenance"
        );
        assert!(
            provenance.reviewed_by.as_deref().unwrap_or("").is_empty(),
            "the id cannot mark the part reviewed"
        );
        assert_eq!(
            part.kicad_footprint.as_deref(),
            Some("imported:Evil_Lib_pwned_x"),
            "the part names the copy, not text that cannot be a path"
        );
    }

    /// Two imports of the same board write the same source and sidecar bytes,
    /// and the sidecar's component tables are in key order rather than the
    /// sidecar map's own iteration order.
    /// (The report names its own output directory, so it differs by design.)
    #[test]
    fn the_same_board_imports_to_the_same_source_and_sidecar_bytes() {
        let board = fixture("placement.kicad_pcb");
        let registry = repo().join("registry/parts");
        let mut written = Vec::new();
        for name in ["repeat_a", "repeat_b"] {
            let out = scratch(name);
            call_tool(
                "synth_import_project",
                &json!({
                    "board_path": board.to_str().unwrap(),
                    "out_dir": out.to_str().unwrap(),
                    "registry_path": registry.to_str().unwrap(),
                }),
                None,
            )
            .expect("the import should succeed");
            written.push((
                std::fs::read(out.join("placement.synth")).unwrap(),
                std::fs::read(out.join("placement.placement.layout.toml")).unwrap(),
            ));
        }
        assert_eq!(written[0].0, written[1].0, "the source is identical");
        assert_eq!(
            written[0].1, written[1].1,
            "the sidecar is identical, including component order"
        );
        let sidecar = String::from_utf8(written[0].1.clone()).unwrap();
        let order: Vec<&str> = sidecar
            .lines()
            .filter_map(|line| {
                line.strip_prefix("[components.")
                    .and_then(|rest| rest.strip_suffix(']'))
            })
            .collect();
        assert_eq!(
            order,
            ["C1", "R1", "R2"],
            "the component tables are sorted:\n{sidecar}"
        );
    }

    /// A class-scoped rule needs a net in that class to fire. Without one the
    /// report says so instead of counting the rule as enforced.
    #[test]
    fn a_class_scoped_rule_with_no_members_is_reported() {
        let dir = scratch("dru_no_members");
        let board = dir.join("board.kicad_pcb");
        std::fs::copy(fixture("dru.kicad_pcb"), &board).unwrap();
        std::fs::write(
            dir.join("board.kicad_dru"),
            "(version 1)\n(rule \"HV\" (constraint clearance (min 0.5mm)) (condition \"A.NetClass == 'HV'\"))\n",
        )
        .unwrap();
        let out = dir.join("out");
        let imported = call_tool(
            "synth_import_project",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "registry_path": repo().join("registry/parts").to_str().unwrap(),
            }),
            None,
        )
        .expect("the import should succeed");
        assert!(
            imported["skipped"].as_array().unwrap().iter().any(|item| {
                item["what"] == "drc_rule"
                    && item["name"] == "HV"
                    && item["detail"]
                        .as_str()
                        .is_some_and(|detail| detail.contains("no net is assigned"))
            }),
            "the inert rule is reported: {imported}"
        );
    }
}

#[cfg(test)]
mod language_reference_tests {
    use super::*;

    #[test]
    fn language_reference_is_listed() {
        let names: Vec<String> = list_tools().into_iter().map(|t| t.name).collect();
        assert!(names.contains(&"synth_language_reference".to_string()));
    }

    #[test]
    fn language_reference_documents_an_outline_that_parses() {
        let result = execute_language_reference(&serde_json::json!({}));
        let entry = result["grammar"]["statements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| {
                s["form"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("outline")
            })
            .expect("outline statement documented");
        let source = format!(
            "board \"b\" {{\n layers 2\n {}\n}}",
            entry["example"].as_str().unwrap()
        );
        let parse = synth_parser::parse(&source, "outline_example.synth".to_string());
        assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    }

    #[test]
    fn language_reference_documents_a_stackup_that_parses() {
        let result = execute_language_reference(&serde_json::json!({}));
        let entry = result["grammar"]["statements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| {
                s["form"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("stackup")
            })
            .expect("stackup statement documented");
        let source = format!(
            "board \"b\" {{\n layers 2\n {}\n}}",
            entry["example"].as_str().unwrap()
        );
        let parse = synth_parser::parse(&source, "stackup_example.synth".to_string());
        assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    }

    #[test]
    fn language_reference_documents_a_reasoned_voltage_clearance_approval() {
        let result = execute_language_reference(&serde_json::json!({}));
        let entry = result["grammar"]["statements"]
            .as_array()
            .unwrap()
            .iter()
            .find(|statement| {
                statement["form"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("voltage_clearance_approval")
            })
            .expect("component approval statement documented");
        assert!(
            entry["description"]
                .as_str()
                .unwrap_or_default()
                .contains("datasheet")
        );
        let source = format!("board \"b\" {{ {} }}", entry["example"].as_str().unwrap());
        let parse = synth_parser::parse(&source, "approval_example.synth".to_string());
        assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    }

    #[test]
    fn language_reference_documents_net_classes_on_connect() {
        let result = execute_language_reference(&serde_json::json!({}));
        let statements = result["grammar"]["statements"].as_array().unwrap();
        let connect = statements
            .iter()
            .find(|s| {
                s["form"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("connect <REFDES>.<pin> -> <REFDES>.<pin> [as")
            })
            .expect("the connect form names `as` and `class`");
        assert!(
            connect["form"]
                .as_str()
                .unwrap()
                .contains("class \"<netclass>\"")
        );
        let netclass = statements
            .iter()
            .find(|s| {
                s["form"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with("netclass")
            })
            .expect("the netclass form");
        let form = netclass["form"].as_str().unwrap();
        for attr in ["max_length", "max_skew", "impedance", "plane", "edge_rate"] {
            assert!(form.contains(attr), "{attr} missing from {form}");
        }
    }

    #[test]
    fn language_reference_returns_grammar_and_examples() {
        let result = execute_language_reference(&serde_json::json!({}));
        assert!(result["grammar"]["statements"].is_array());
        assert!(
            !result["grammar"]["statements"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let examples = result["examples"].as_array().expect("examples array");
        assert_eq!(examples.len(), 3);
        for example in examples {
            assert!(
                example["source"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("board \"")
            );
        }
    }

    /// Guards against the embedded examples drifting out of sync with
    /// what the parser actually accepts.
    #[test]
    fn embedded_examples_parse_cleanly() {
        let result = execute_language_reference(&serde_json::json!({}));
        for example in result["examples"].as_array().unwrap() {
            let file = example["file"].as_str().unwrap();
            let source = example["source"].as_str().unwrap();
            let parse = synth_parser::parse(source, file.to_string());
            assert!(
                parse.ast.is_some(),
                "{file} failed to parse: {:?}",
                parse.diagnostics
            );
            let errors: Vec<_> = parse
                .diagnostics
                .iter()
                .filter(|d| {
                    matches!(
                        d.severity,
                        synth_diagnostics::Severity::Error | synth_diagnostics::Severity::Fatal
                    )
                })
                .collect();
            assert!(errors.is_empty(), "{file} has parse errors: {errors:?}");
        }
    }
}

#[cfg(test)]
mod tool_registration_tests {
    use super::*;

    #[test]
    fn prompt_to_pcb_allows_vendor_neutral_research_beyond_local_registry() {
        let tool = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_synthesize")
            .expect("synth_synthesize is listed");
        for phrase in [
            "authoritative public vendor datasheets/reference designs",
            "Tier-2 parts",
            "source URLs, revisions, license",
            "Never invent pins/ratings",
            "This tool does not browse",
        ] {
            assert!(
                tool.description.contains(phrase),
                "synth_synthesize must explain external sourcing boundary: missing {phrase}"
            );
        }
        assert!(
            tool.input_schema["properties"]["user_registry"].is_object(),
            "synth_synthesize must expose the Tier-2 profile it compiles"
        );
        assert!(tool.input_schema["properties"]["kicad_routing_tools_repo"].is_object());
        assert!(tool.input_schema["properties"]["kicad_routing_tools_python"].is_object());
        let build = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_build")
            .expect("synth_build is listed");
        assert!(
            build.input_schema["properties"]["user_registry"].is_object(),
            "synth_build must expose Tier-2 profiles for its compile and export steps"
        );
    }

    #[test]
    fn malformed_krt_options_are_refused_with_the_field_name() {
        for (field, value) in [
            ("krt_grid_step_mm", serde_json::json!(0.0)),
            ("krt_escalation", serde_json::json!("surprise")),
            ("krt_nets", serde_json::json!(["GND", 7])),
            ("krt_nets", serde_json::json!([])),
            ("krt_rip_existing_nets", serde_json::json!([null])),
            ("krt_same_net_pad_clearance_mm", serde_json::json!("0.1")),
            ("krt_strict_sizes", serde_json::json!("yes")),
            ("krt_checkpoint_batch_size", serde_json::json!(0)),
            ("krt_via_cost", serde_json::json!("10")),
            ("krt_fast", serde_json::json!(1)),
        ] {
            let error = validate_krt_options(&serde_json::json!({ (field): value }))
                .expect_err("malformed KRT option must be refused");
            assert!(error.contains(field), "{field}: {error}");
        }
        let error = dispatch_tool("synth_route", &serde_json::json!({ "krt_nets": [] }), None)
            .expect_err("dispatch must refuse an empty net batch before routing");
        assert!(error.contains("krt_nets"), "{error}");
    }

    /// The export description tells an agent that the findings are a sample, and
    /// where the rest is, so a short list is not read as a clean board.
    #[test]
    fn the_export_description_names_the_cap_and_the_full_list() {
        let export = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_export")
            .expect("synth_export is listed");
        for word in [
            "aesthetic_violation_counts",
            "aesthetic_violations_truncated",
            "aesthetic_violations_omitted",
            "aesthetic_findings_path",
        ] {
            assert!(
                export.description.contains(word),
                "the description must mention {word}"
            );
        }
        assert_eq!(
            export.input_schema["properties"]["krt_ordering"]["enum"],
            serde_json::json!(["mps", "inside_out", "original", "bus"])
        );
        assert_eq!(
            export.input_schema["properties"]["krt_nets"]["items"]["type"],
            "string"
        );
        assert_eq!(
            export.input_schema["properties"]["krt_same_net_pad_clearance_mm"]["type"],
            "number"
        );
        assert_eq!(
            export.input_schema["properties"]["krt_strict_sizes"]["type"],
            "boolean"
        );
        let route = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_route")
            .expect("synth_route is listed");
        assert_eq!(
            route.input_schema["properties"]["krt_nets"]["items"]["type"],
            "string"
        );
        assert_eq!(
            route.input_schema["properties"]["resume_from_pcb_path"]["type"],
            "string"
        );
        assert_eq!(
            route.input_schema["properties"]["krt_checkpoint_batch_size"]["minimum"],
            1
        );
        assert_eq!(
            route.input_schema["properties"]["krt_same_net_pad_clearance_mm"]["type"],
            "number"
        );
        assert_eq!(
            route.input_schema["properties"]["krt_strict_sizes"]["type"],
            "boolean"
        );
        assert!(
            route.input_schema["properties"]["resume_from_pcb_path"]["description"]
                .as_str()
                .unwrap()
                .contains("resume_board_path")
        );
    }

    /// Every tool `tools/list` advertises must actually be reachable
    /// from `call_tool` — otherwise an agent that discovers the tool
    /// via `tools/list` gets "Unknown tool" on the first call. This
    /// caught `synth_export_multiboard` being listed but never wired
    /// into the dispatch `match`.
    /// A `source = "kicad"` import needs the footprint its size is measured from.
    /// The published schema says so, and a request without one is refused with a
    /// message that names it, so a caller reading the schema is not surprised.
    #[test]
    fn the_kicad_import_schema_requires_the_footprint_the_runtime_requires() {
        let tool = list_tools()
            .into_iter()
            .find(|t| t.name == "synth_import_part")
            .expect("the tool is listed");
        let rule = &tool.input_schema["allOf"][0];
        assert_eq!(rule["if"]["properties"]["source"]["const"], "kicad");
        let required: Vec<&str> = rule["then"]["required"]
            .as_array()
            .expect("a conditional requirement")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(required.contains(&"footprint"), "{required:?}");
        assert!(
            tool.input_schema["properties"]["footprint"]["description"]
                .as_str()
                .is_some_and(|d| d.contains("Required for source='kicad'")),
            "the footprint property still reads as optional"
        );
        let dir = std::env::temp_dir().join(format!("synth_import_schema_{}", std::process::id()));
        let refused = call_tool(
            "synth_import_part",
            &serde_json::json!({
                "source": "kicad",
                "lib_id": "Device:R",
                "user_registry": dir.to_str().unwrap(),
            }),
            None,
        )
        .expect_err("a KiCad import without a footprint is refused");
        assert!(refused.contains("footprint"), "{refused}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The published schema for `synth_import_project` names the two inputs
    /// the runtime refuses to run without, and every optional input has a
    /// description. Mirrors the `synth_import_part` schema test.
    #[test]
    fn the_import_project_schema_names_its_required_inputs() {
        let tool = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_import_project")
            .expect("the tool is listed");
        let required: Vec<&str> = tool.input_schema["required"]
            .as_array()
            .expect("required inputs")
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert!(required.contains(&"board_path"), "{required:?}");
        assert!(required.contains(&"out_dir"), "{required:?}");
        for property in [
            "board_path",
            "sch_path",
            "out_dir",
            "registry_path",
            "user_registry",
        ] {
            assert!(
                tool.input_schema["properties"].get(property).is_some(),
                "`{property}` is missing from the schema"
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "synth_import_project_schema_{}",
            std::process::id()
        ));
        let refused = call_tool(
            "synth_import_project",
            &serde_json::json!({ "out_dir": dir.to_str().unwrap() }),
            None,
        )
        .expect_err("a request without a board path is refused");
        assert!(refused.contains("board_path"), "{refused}");
        let refused = call_tool(
            "synth_import_project",
            &serde_json::json!({ "board_path": "board.kicad_pcb" }),
            None,
        )
        .expect_err("a request without an output directory is refused");
        assert!(refused.contains("out_dir"), "{refused}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_listed_tool_is_dispatched() {
        for tool in list_tools() {
            let result = call_tool(&tool.name, &serde_json::json!({}), None);
            if let Err(msg) = result {
                assert!(
                    !msg.starts_with("Unknown tool:"),
                    "`{}` is listed in tools/list but not wired into call_tool's dispatch",
                    tool.name
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CompactAttempt, next_compact_permille};

    fn attempt(permille: i64, passed: bool) -> CompactAttempt {
        CompactAttempt {
            permille,
            passed,
            width_mm: 0.0,
            height_mm: 0.0,
            fill_percent: 0.0,
            reason: String::new(),
        }
    }

    #[test]
    fn a_compaction_direction_names_a_side_or_a_corner() {
        use super::compact_direction as dir;
        assert_eq!(dir(None), Ok((0.5, 0.5)));
        assert_eq!(dir(Some("center")), Ok((0.5, 0.5)));
        assert_eq!(dir(Some("bottom_right")), Ok((1.0, 1.0)));
        assert_eq!(dir(Some("left")), Ok((0.0, 0.5)));
        assert_eq!(dir(Some("top_left")), Ok((0.0, 0.0)));
        assert!(dir(Some("sideways")).is_err());
    }

    #[test]
    fn an_edited_sidecar_restarts_compaction_but_the_installed_layout_does_not() {
        use super::compact_sidecar_changed as changed;
        assert!(!changed(None, None, "a"), "nothing recorded yet");
        assert!(!changed(Some("a"), None, "a"), "unchanged since the start");
        assert!(changed(Some("a"), None, "b"), "the author edited it");
        assert!(!changed(Some("a"), Some("b"), "b"), "the tool installed it");
        assert!(
            changed(Some("a"), Some("b"), "c"),
            "edited after the install"
        );
    }

    fn board_of(source: &str) -> synth_ir::Board {
        let parse = synth_parser::parse(source, "board.synth".to_string());
        let ast = parse.ast.expect("parses");
        let loader = synth_ir::FsImportLoader {
            root: std::path::PathBuf::from("."),
        };
        let resolved = synth_ir::resolve_imports(&ast, &loader, "board.synth");
        let registry =
            synth_registry::load_dir(&std::path::Path::new("../..").join("registry").join("parts"))
                .expect("registry");
        synth_ir::lower(&resolved.program, &registry, "board.synth")
            .board
            .expect("lowers")
    }

    const ONE_RESISTOR: &str = r#"board "a" { layers 2
        component R1: resistor "r_generic_0603" value "1k" }"#;
    const TWO_RESISTORS: &str = r#"board "a" { layers 2
        component R1: resistor "r_generic_0603" value "1k"
        component R2: resistor "r_generic_0603" value "1k" }"#;

    #[test]
    fn a_changed_design_or_setting_is_not_the_run_the_attempts_were_made_for() {
        use super::{compact_config_changed, compact_design_fingerprint as fingerprint};
        let one = board_of(ONE_RESISTOR);
        let base = fingerprint(&one, None, 30, 600);
        assert_eq!(base, fingerprint(&board_of(ONE_RESISTOR), None, 30, 600));
        assert_ne!(base, fingerprint(&board_of(TWO_RESISTORS), None, 30, 600));
        assert_ne!(
            base,
            fingerprint(&one, Some("center"), 30, 600),
            "direction"
        );
        assert_ne!(base, fingerprint(&one, None, 50, 600), "step");
        assert_ne!(base, fingerprint(&one, None, 30, 800), "floor");
        assert!(!compact_config_changed(None, &base), "nothing recorded yet");
        assert!(!compact_config_changed(Some(&format!("{base}\n")), &base));
        assert!(compact_config_changed(Some("something else"), &base));
    }

    #[test]
    fn dropping_a_compaction_forgets_its_attempts_but_not_the_sidecar() {
        let dir = std::env::temp_dir().join(format!("synth_compact_drop_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("step_970/export")).expect("step dir");
        for name in [
            "compact.json",
            "original.placement.layout.toml",
            "sidecar.sha",
            "config.sha",
        ] {
            std::fs::write(dir.join(name), "old").expect("state file");
        }
        let sidecar = dir.join("board.placement.layout.toml");
        std::fs::write(&sidecar, "current").expect("sidecar");
        let backup = dir.join("board.placement.layout.toml.pre-compact");
        std::fs::write(&backup, "start").expect("backup");
        super::drop_compaction_state(&dir, &sidecar);
        for name in [
            "compact.json",
            "original.placement.layout.toml",
            "sidecar.sha",
            "config.sha",
            "step_970",
        ] {
            assert!(!dir.join(name).exists(), "{name} should be gone");
        }
        assert!(!backup.exists(), "the start backup belongs to the old run");
        assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), "current");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gap_mode_reads_its_own_arguments_and_refuses_bad_ones() {
        use super::{compact_gap_spacing, compact_scales};
        let gap = |extra: serde_json::Value| {
            let mut args = serde_json::json!({ "mode": "gap" });
            args.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            args
        };
        assert_eq!(compact_scales(&gap(serde_json::json!({}))), Ok((100, 200)));
        assert_eq!(
            compact_scales(&gap(serde_json::json!({ "step_mm": 0.5, "min_gap_mm": 3 }))),
            Ok((50, 300))
        );
        for bad in [
            serde_json::json!({ "step_mm": 0 }),
            serde_json::json!({ "step_mm": 12 }),
            serde_json::json!({ "min_gap_mm": 0.1 }),
            serde_json::json!({ "min_gap_mm": 20 }),
        ] {
            assert!(compact_scales(&gap(bad.clone())).is_err(), "{bad}");
        }
        assert!(compact_scales(&serde_json::json!({ "mode": "grid" })).is_err());
        // The dense gap never falls below the gap itself.
        let spacing = compact_gap_spacing(&gap(serde_json::json!({ "dense_gap_mm": 2 })), 500)
            .expect("spacing");
        assert!((spacing.gap_mm - 5.0).abs() < 1e-9);
        assert!((spacing.dense_gap_mm - 5.0).abs() < 1e-9);
        assert!(compact_gap_spacing(&gap(serde_json::json!({ "dense_gap_mm": 0 })), 300).is_err());
    }

    #[test]
    fn a_step_that_would_never_advance_is_refused_with_a_reason() {
        use super::compact_scales;
        for bad in [
            serde_json::json!({ "step_percent": 0 }),
            serde_json::json!({ "step_percent": 0.04 }),
            serde_json::json!({ "step_percent": -3 }),
            serde_json::json!({ "step_percent": 75 }),
            serde_json::json!({ "step_percent": "3" }),
            serde_json::json!({ "min_scale_percent": 0 }),
            serde_json::json!({ "min_scale_percent": 150 }),
            serde_json::json!({ "min_scale_percent": -1 }),
        ] {
            let err = compact_scales(&bad).expect_err("must be refused");
            assert!(err.contains("percent"), "{bad}: {err}");
        }
        assert_eq!(compact_scales(&serde_json::json!({})), Ok((30, 600)));
        assert_eq!(
            compact_scales(&serde_json::json!({ "step_percent": 0.5, "min_scale_percent": 80 })),
            Ok((5, 800))
        );
    }

    #[test]
    fn the_tool_returns_a_structured_error_for_a_zero_step_before_exporting_anything() {
        let args = serde_json::json!({
            "file_path": "/nowhere/board.synth",
            "layout_file_path": "/nowhere/board.placement.layout.toml",
            "out_dir": "/nowhere/compact",
            "step_percent": 0,
        });
        let err = super::execute_compact_layout(&args, None).expect_err("refused");
        assert!(err.contains("step_percent"), "{err}");
        assert!(!std::path::Path::new("/nowhere/compact").exists());
    }

    #[test]
    fn compaction_steps_down_then_bisects_between_the_last_pass_and_the_first_failure() {
        let next = |a: &[CompactAttempt]| next_compact_permille(a, 30, 5, 600);
        assert_eq!(next(&[]), Some(1000), "the start layout is tried first");
        assert_eq!(
            next(&[attempt(1000, false)]),
            None,
            "a failing start has nothing to compact"
        );
        assert_eq!(next(&[attempt(1000, true)]), Some(970));
        assert_eq!(next(&[attempt(1000, true), attempt(970, true)]), Some(940));
        // First failure at 940: bisect 970..940.
        let mut run = vec![attempt(1000, true), attempt(970, true), attempt(940, false)];
        assert_eq!(next(&run), Some(955));
        run.push(attempt(955, true));
        assert_eq!(next(&run), Some(947));
        run.push(attempt(947, false));
        assert_eq!(next(&run), Some(951));
        run.push(attempt(951, true));
        assert_eq!(next(&run), None, "951 and 947 are within the resolution");
        // It never goes below the floor.
        let deep = [attempt(1000, true), attempt(620, true)];
        assert_eq!(next(&deep), None);
    }

    #[test]
    fn a_placement_path_is_not_read_as_the_schematic_sidecar() {
        let only_placement =
            serde_json::json!({ "layout_file_path": "/nowhere/board.placement.layout.toml" });
        assert_eq!(
            super::resolve_schematic_sidecar_with(
                &only_placement,
                "/nowhere/board.synth",
                "schematic_layout_file_path"
            ),
            None
        );
        let both = serde_json::json!({
            "layout_file_path": "/nowhere/board.placement.layout.toml",
            "schematic_layout_file_path": "/nowhere/board.schematic.layout.toml",
        });
        assert_eq!(
            super::resolve_schematic_sidecar_with(
                &both,
                "/nowhere/board.synth",
                "schematic_layout_file_path"
            ),
            Some(std::path::PathBuf::from(
                "/nowhere/board.schematic.layout.toml"
            ))
        );
    }

    /// The budget is a whole number of seconds; 0 or absent is the default, as for
    /// `router_timeout_secs`. A float, a string or a negative number is refused,
    /// not turned into the default.
    #[test]
    fn the_placement_budget_is_a_whole_number_of_seconds_and_zero_is_the_default() {
        let secs = |value: serde_json::Value| {
            super::place_route_budget_secs(&serde_json::json!({ "place_route_budget_secs": value }))
        };
        assert_eq!(
            super::place_route_budget_secs(&serde_json::json!({})),
            Ok(0)
        );
        assert_eq!(secs(serde_json::json!(null)), Ok(0));
        assert_eq!(secs(serde_json::json!(0)), Ok(0), "zero is no override");
        assert_eq!(secs(serde_json::json!(120)), Ok(120));
        for bad in [
            serde_json::json!(1800.5),
            serde_json::json!(-5),
            serde_json::json!("900"),
            serde_json::json!(true),
        ] {
            let why = secs(bad.clone()).expect_err("an invalid budget is refused");
            assert!(why.contains("whole number of seconds"), "{bad}: {why}");
        }
    }

    /// The export result says whether the budget cut the placement search short.
    #[test]
    fn the_search_report_says_how_far_the_search_got() {
        let budget = synth_router::search_budget::SearchBudget::start(120);
        let report = super::placement_search_report(2, 5, true, "skipped_for_budget", &budget);
        assert_eq!(report["candidates_routed"], 2);
        assert_eq!(report["candidates_total"], 5);
        assert_eq!(report["truncated_by_budget"], true);
        assert_eq!(report["hard_net_pass"], "skipped_for_budget");
        assert_eq!(report["budget_secs"], 120);
    }

    #[test]
    fn the_export_description_names_the_budget_and_the_search_report() {
        let export = super::list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_export")
            .expect("synth_export is listed");
        let budget = export.input_schema["properties"]["place_route_budget_secs"].to_string();
        assert!(budget.contains("placement_search"), "{budget}");
        assert!(budget.to_lowercase().contains("whole number"), "{budget}");
    }

    use super::row_flow_hint;
    use synth_ir::ComponentId;
    use synth_layout::{ComponentPlacement, Layout, Rotation, SheetSize};

    fn layout_at(centres: &[(f64, f64)]) -> Layout {
        Layout {
            components: centres
                .iter()
                .enumerate()
                .map(|(i, &c)| ComponentPlacement {
                    id: ComponentId(u32::try_from(i).unwrap()),
                    center_mm: c,
                    rotation: Rotation::Zero,
                })
                .collect(),
            wires: Vec::new(),
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            sheet_size: SheetSize::A4,
        }
    }

    fn hinted_ids(centres: &[(f64, f64)]) -> Option<Vec<u64>> {
        row_flow_hint(&layout_at(centres)).map(|h| {
            h["suggested_op"]["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect()
        })
    }

    #[test]
    fn column_is_hinted_top_to_bottom() {
        assert_eq!(
            hinted_ids(&[(50.0, 80.0), (50.0, 20.0), (50.0, 50.0)]),
            Some(vec![1, 2, 0])
        );
    }

    #[test]
    fn diagonal_staircase_is_hinted_left_to_right() {
        // As wide as it is tall: the old narrow-column test never fired.
        assert_eq!(
            hinted_ids(&[(90.0, 70.0), (20.0, 20.0), (55.0, 45.0)]),
            Some(vec![1, 2, 0])
        );
    }

    #[test]
    fn existing_row_is_not_hinted() {
        assert_eq!(
            hinted_ids(&[(20.0, 40.0), (50.0, 40.0), (80.0, 41.0)]),
            None
        );
    }

    #[test]
    fn mostly_shared_row_is_not_hinted() {
        // Two of three parts already share a row (the LED indicator's shape).
        assert_eq!(
            hinted_ids(&[(20.0, 40.0), (80.0, 40.0), (78.0, 10.0)]),
            None
        );
    }

    #[test]
    fn large_designs_are_not_hinted() {
        let scatter: Vec<(f64, f64)> = (0..9)
            .map(|i| (f64::from(i) * 10.0, f64::from(i) * 10.0))
            .collect();
        assert_eq!(hinted_ids(&scatter), None);
    }
}

#[cfg(test)]
mod routed_integrity_tests {
    use super::*;

    /// A minimal board for the routed-SI/PI read-back tests.
    fn check_board() -> synth_ir::Board {
        let parse = synth_parser::parse(r#"board "t" { layers 2 }"#, "t.synth".to_string());
        let ast = parse.ast.as_ref().expect("parse");
        synth_ir::lower(ast, &synth_registry::Registry::default(), "t.synth")
            .board
            .expect("board")
    }

    #[test]
    fn a_missing_routed_board_is_a_blocking_finding() {
        let findings = routed_signal_integrity(
            &check_board(),
            Path::new("/nonexistent/synth-routed-board.kicad_pcb"),
        );
        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        assert_eq!(findings.violations[0].code, "E-SYNTH-DRC-022");
        assert!(
            findings.violations[0].is_blocking(),
            "an unreadable routed board must block, not read as clean"
        );
    }

    #[test]
    fn a_malformed_routed_board_is_a_blocking_finding() {
        let path = std::env::temp_dir().join(format!(
            "synth-mcp-malformed-{}.kicad_pcb",
            std::process::id()
        ));
        std::fs::write(&path, "(kicad_pcb (unbalanced").expect("write scratch board");
        let findings = routed_signal_integrity(&check_board(), &path);
        let _ = std::fs::remove_file(&path);
        assert_eq!(findings.violations.len(), 1, "{findings:?}");
        assert_eq!(findings.violations[0].code, "E-SYNTH-DRC-022");
        assert!(findings.violations[0].is_blocking());
    }

    /// A board with a checked signal and a ground net, so the plane-split rule
    /// runs; the routed copper lives on a 2-layer board with no plane.
    fn two_layer_plane_board() -> synth_ir::Board {
        let parse = synth_parser::parse(
            r#"board "t" { layers 2
                component R1: resistor "r_generic_0603" value "10k"
                component R2: resistor "r_generic_0603" value "10k"
                net "SIG" { R1.p1 R2.p1 }
                net "GND" { R1.p2 R2.p2 }
            }"#,
            "t.synth".to_string(),
        );
        let registry = synth_registry::load_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join("registry")
                .join("parts"),
        )
        .expect("registry loads");
        synth_ir::lower(parse.ast.as_ref().expect("parse"), &registry, "t.synth")
            .board
            .expect("board")
    }

    #[test]
    fn rule_notes_reach_the_tool_payload() {
        let path = std::env::temp_dir().join(format!(
            "synth-mcp-two-layer-{}.kicad_pcb",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"(kicad_pcb
  (version 20260206) (generator "test")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "") (net 1 "SIG") (net 2 "GND")
  (segment (start 5 10) (end 15 10) (width 0.2) (layer "F.Cu") (net 1))
)"#,
        )
        .expect("write scratch board");
        let findings = routed_signal_integrity(&two_layer_plane_board(), &path);
        let _ = std::fs::remove_file(&path);

        assert!(
            findings
                .notes
                .iter()
                .any(|note| note.contains("no plane layer")),
            "the 2-layer skip must be in the notes: {findings:?}"
        );

        let mut payload = serde_json::json!({});
        attach_signal_integrity(&mut payload, &findings);
        assert_eq!(
            payload["signal_integrity_notes"],
            serde_json::json!(findings.notes),
            "the notes must travel beside the violations"
        );
    }

    #[test]
    fn the_tool_catalogue_stays_under_its_context_budget() {
        let bytes = serde_json::to_vec(&list_tools()).expect("serialises");
        assert!(
            bytes.len() <= 120_000,
            "tools/list grew to {} bytes; tighten descriptions or move a tool to a group",
            bytes.len()
        );
        let estimate = bytes.len() / 4;
        assert!(
            estimate <= 30_000,
            "tools/list is about {estimate} tokens; tighten descriptions or load a group"
        );
    }

    #[test]
    fn the_specialised_tools_are_in_their_groups_and_loadable() {
        assert_eq!(tool_group("synth_validate"), "core");
        assert_eq!(tool_group("synth_cost_report"), "sourcing");
        assert_eq!(tool_group("synth_simulate"), "advanced");
        for group in TOOL_GROUPS {
            let tools = tools_in_group(group).expect(group);
            assert!(!tools.is_empty(), "{group}");
            assert!(tools.iter().all(|tool| tool_group(&tool.name) == group));
        }
        assert!(tools_in_group("nope").is_err());
        let loaded = execute_load_tools(&serde_json::json!({"group": "sourcing"})).expect("load");
        assert_eq!(loaded["group"], "sourcing");
        assert!(loaded["count"].as_u64().unwrap() > 0);
    }

    #[test]
    fn every_error_kind_in_the_taxonomy_is_reachable() {
        for (message, kind) in [
            ("parse failed at line 3", "parse_error"),
            ("unknown part 'x'", "unknown_part"),
            ("router unavailable", "missing_engine"),
            ("missing required 'source'", "invalid_argument"),
            ("disk full", "io_error"),
        ] {
            assert_eq!(classify_error(message), kind, "{message}");
        }
    }
}

/// The gate verdict (#475), design hash (#476) and outcome envelope (#477)
/// as each tool reports them.
#[cfg(test)]
mod gate_outcome_tests {
    use super::*;
    use serde_json::json;

    const LED: &str = r#"board "led_indicator" {
  layers 2
  manufacturer "jlcpcb"

  component J1: connector "jst_ph_2pin"
  component D1: diode     "led_red_0603"
  component R1: resistor  "r_generic_0603"

  connect J1.p1      -> R1.p1
  connect R1.p2       -> D1.anode
  connect D1.cathode  -> J1.p2
}
"#;

    /// A design on disk, so sidecars and evidence have somewhere to live.
    fn design(dir: &tempfile::TempDir) -> PathBuf {
        let path = dir.path().join("led.synth");
        std::fs::write(&path, LED).unwrap();
        path
    }

    /// Every file under `dir`, with its bytes: what "byte-identical" compares.
    fn snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut out = std::collections::BTreeMap::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(d) = pending.pop() {
            for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = entry.path();
                if p.is_dir() {
                    pending.push(p);
                } else {
                    out.insert(p.clone(), std::fs::read(&p).unwrap());
                }
            }
        }
        out
    }

    fn refusal_of(err: &str) -> Value {
        serde_json::from_str(err).unwrap_or_else(|_| panic!("not a structured refusal: {err}"))
    }

    fn missing_router() -> Value {
        json!({
            "router": "freerouting",
            "freerouting_jar": "/nonexistent/synth-test/freerouting.jar",
            "freerouting_java": "/nonexistent/synth-test/java",
            "allow_placement_warnings": true,
        })
    }

    fn merge(mut base: Value, extra: &Value) -> Value {
        for (k, v) in extra.as_object().unwrap() {
            base[k] = v.clone();
        }
        base
    }

    // --- #475: verdicts --------------------------------------------------

    #[test]
    fn an_empty_board_is_empty() {
        let v = call_tool(
            "synth_validate",
            &json!({ "source": "board \"hello\" {\n  layers 2\n}\n" }),
            None,
        )
        .unwrap();
        assert_eq!(v["verdict"], "EMPTY", "{v:#}");
    }

    #[test]
    fn validate_and_erc_emit_gates_verdict_and_hash() {
        for tool in ["synth_validate", "synth_erc_report"] {
            let v = call_tool(tool, &json!({ "source": LED }), None).unwrap();
            assert!(v["verdict"].is_string(), "{tool}: {v:#}");
            let gates = v["gates"].as_array().unwrap();
            assert!(
                gates.iter().any(|g| g["name"] == "erc"),
                "{tool}: {gates:?}"
            );
            assert_eq!(v["design_hash"].as_str().unwrap().len(), 64, "{tool}");
        }
    }

    #[test]
    fn a_missing_registry_is_blocked_not_failed() {
        let v = call_tool(
            "synth_validate",
            &json!({ "source": LED, "registry_path": "/path/that/does/not/exist" }),
            None,
        )
        .unwrap();
        assert_eq!(v["verdict"], "INCOMPLETE");
        assert!(
            v["verdict_detail"]["blocked_gates"]
                .as_array()
                .unwrap()
                .contains(&json!("registry"))
        );
    }

    /// With no router installed, DRC is INCOMPLETE and names the engine — it
    /// is never "0 violations".
    #[test]
    fn drc_without_a_router_is_incomplete_and_names_the_engine() {
        let v = call_tool(
            "synth_drc_report",
            &merge(json!({ "source": LED }), &missing_router()),
            None,
        )
        .unwrap();
        assert_eq!(v["state"], "router_unavailable", "{v:#}");
        assert_eq!(v["verdict"], "INCOMPLETE", "{v:#}");
        let summary = v["verdict_detail"]["summary"].as_str().unwrap();
        assert!(summary.contains("freerouting"), "{summary}");
        let blocked = v["verdict_detail"]["blocked_gates"].as_array().unwrap();
        for gate in ["routing", "kicad_drc", "signal_integrity"] {
            assert!(blocked.contains(&json!(gate)), "{gate}: {blocked:?}");
        }
    }

    #[test]
    fn placement_only_review_never_reads_ready() {
        let v = call_tool("synth_place_with_hints", &json!({ "source": LED }), None).unwrap();
        assert_eq!(v["status"], "placed");
        assert_eq!(v["verdict"], "INCOMPLETE", "routing was not run: {v:#}");
        assert_eq!(v["outcome"]["kind"], "complete");
    }

    // --- #476: design hash and evidence ---------------------------------

    #[test]
    fn export_without_a_router_writes_stale_detectable_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let path = design(&dir);
        let out = dir.path().join("out");
        let args = merge(
            json!({
                "file_path": path.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
            }),
            &missing_router(),
        );
        let v = call_tool("synth_export", &args, None).unwrap();
        assert_eq!(v["verdict"], "INCOMPLETE", "{v:#}");
        assert!(
            v["verdict_detail"]["summary"]
                .as_str()
                .unwrap()
                .contains("freerouting")
        );
        // Files were written but routing failed: partial, and exactly which.
        assert_eq!(v["outcome"]["kind"], "partial", "{:#}", v["outcome"]);
        assert_eq!(v["outcome"]["failed"][0]["item"]["item"], "routing");
        assert!(!v["outcome"]["written_paths"].as_array().unwrap().is_empty());

        let evidence_path = out.join(crate::evidence::EVIDENCE_FILE);
        let evidence = crate::evidence::Evidence::read(&evidence_path).unwrap();
        assert_eq!(evidence.design_hash, v["design_hash"].as_str().unwrap());
        assert_eq!(evidence.verdict, synth_diagnostics::Verdict::Incomplete);

        // The MCP route tool can resume from a saved KiCad board, merge its
        // copper onto a fresh deterministic export, and explain what survived.
        // The intentionally missing router keeps this focused on the resume
        // boundary instead of running an external routing engine.
        let saved_board = v["outcome"]["written_paths"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|path| path["path"].as_str())
            .map(PathBuf::from)
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "kicad_pcb")
            })
            .expect("export outcome names its saved PCB");
        assert!(saved_board.is_file(), "exported PCB is the resume artifact");
        let resumed = call_tool(
            "synth_route",
            &merge(
                json!({
                    "file_path": path.to_str().unwrap(),
                    "resume_from_pcb_path": saved_board,
                }),
                &missing_router(),
            ),
            None,
        )
        .unwrap();
        assert_eq!(resumed["state"], "router_unavailable", "{resumed:#}");
        assert_eq!(resumed["resumed_copper"]["source"], "resume_from_pcb_path");
        assert!(resumed["resumed_copper"]["merge_report"].is_object());

        // Writing evidence did not change the design's identity.
        let file_name = path.to_str().unwrap();
        let fresh = design_hash_for(&args, file_name, LED, None);
        let board_hash = call_tool("synth_validate", &json!({ "file_path": file_name }), None)
            .unwrap()["design_hash"]
            .clone();
        assert_eq!(board_hash, json!(evidence.design_hash));
        // Editing a sidecar makes it stale, and names the file.
        let sidecar = dir.path().join("led.placement.layout.toml");
        std::fs::write(&sidecar, "schema_version = 1\n").unwrap();
        let after = call_tool("synth_validate", &json!({ "file_path": file_name }), None).unwrap();
        let current = crate::evidence::DesignHash {
            sha256: after["design_hash"].as_str().unwrap().to_string(),
            files: serde_json::from_value(after["design_hash_files"].clone()).unwrap(),
        };
        let staleness = evidence.staleness(&current);
        assert!(staleness.stale);
        assert_eq!(staleness.added, vec!["led.placement.layout.toml"]);
        assert_ne!(fresh.sha256, current.sha256);
    }

    // --- #477: outcome envelope -------------------------------------------

    #[test]
    fn apply_patch_reports_exactly_which_patches_applied() {
        let v = call_tool(
            "synth_apply_patch",
            &json!({
                "source": "board \"a\" {}",
                "patches": [
                    { "confidence": 1.0, "kind": "insert_at", "at": 11, "text": "\n  layers 4\n" },
                    { "confidence": 1.0, "kind": "insert_at", "at": 9999, "text": "x" }
                ]
            }),
            None,
        )
        .unwrap();
        let outcome = &v["outcome"];
        assert_eq!(outcome["kind"], "partial", "{outcome:#}");
        assert_eq!(outcome["applied"], json!([{ "index": 0 }]));
        assert_eq!(outcome["failed"][0]["item"], json!({ "index": 1 }));
        assert!(outcome["written_paths"].as_array().unwrap().is_empty());
    }

    #[test]
    fn apply_patch_refuses_a_malformed_patch_by_name() {
        let err = call_tool(
            "synth_apply_patch",
            &json!({
                "source": "board \"a\" {}",
                "patches": [
                    { "confidence": 1.0, "kind": "insert_at", "at": 11, "text": "x" },
                    { "kind": "no_such_kind" }
                ]
            }),
            None,
        )
        .unwrap_err();
        let r = refusal_of(&err);
        assert_eq!(r["outcome"]["kind"], "refused");
        assert_eq!(r["field"], "patches[1]");
    }

    #[test]
    fn fix_reports_an_outcome_and_refuses_without_source() {
        let v = call_tool("synth_fix", &json!({ "source": LED }), None).unwrap();
        assert!(v["outcome"]["kind"].is_string(), "{v:#}");
        let err = call_tool("synth_fix", &json!({}), None).unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "source");
    }

    fn sidecar_with_human_drag(path: &Path, refdes: &str) {
        call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": path.to_str().unwrap(),
                "refdes": refdes, "x_mm": 1.0, "y_mm": 2.0,
                "source": "human_drag", "priority": "hard"
            }),
            None,
        )
        .unwrap();
    }

    #[test]
    fn a_human_override_refusal_is_an_error_not_a_successful_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        sidecar_with_human_drag(&sidecar, "R1");
        let err = call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": sidecar.to_str().unwrap(),
                "refdes": "R1", "x_mm": 9.0, "y_mm": 9.0,
                "source": "agent", "priority": "hard"
            }),
            None,
        )
        .unwrap_err();
        let refused = refusal_of(&err);
        assert_eq!(refused["field"], "refdes", "{err}");
        assert_eq!(refused["outcome"]["kind"], "refused", "{err}");
    }

    #[test]
    fn write_layout_override_refusals_leave_the_sidecar_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        sidecar_with_human_drag(&sidecar, "R1");
        let before = snapshot(dir.path());

        for (bad, field) in [
            (
                json!({ "rotation": 45, "x_mm": 0.0, "y_mm": 0.0 }),
                "rotation",
            ),
            (
                json!({ "priority": "urgent", "x_mm": 0.0, "y_mm": 0.0 }),
                "priority",
            ),
            (json!({ "x_mm": 0.0 }), "y_mm"),
        ] {
            let args = merge(
                json!({ "layout_file_path": sidecar.to_str().unwrap(), "refdes": "D1" }),
                &bad,
            );
            let err = call_tool("synth_write_layout_override", &args, None).unwrap_err();
            assert_eq!(refusal_of(&err)["field"], field, "{err}");
            assert_eq!(snapshot(dir.path()), before, "{field} refusal wrote");
        }

        // A human drag outranks the agent: nothing written, and the call is
        // an error so an agent keying on `isError` does not read it as a
        // success.
        let err = call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": sidecar.to_str().unwrap(),
                "refdes": "R1", "x_mm": 9.0, "y_mm": 9.0
            }),
            None,
        )
        .unwrap_err();
        let refused = refusal_of(&err);
        assert_eq!(refused["field"], "refdes", "{err}");
        assert_eq!(refused["outcome"]["kind"], "refused", "{err}");
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_sidecar_that_does_not_parse_is_refused_not_reset() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        std::fs::write(&sidecar, "this is [not toml").unwrap();
        let before = snapshot(dir.path());
        let err = call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": sidecar.to_str().unwrap(),
                "refdes": "R1", "x_mm": 1.0, "y_mm": 1.0
            }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "layout_file_path");
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn set_board_shape_replaces_a_rectangle_with_a_circle_in_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("watch.synth");
        std::fs::write(
            &path,
            "board \"watch\" {\n  layers 2\n  outline 25mm x 25mm\n  \
             component R1: resistor \"r_generic_0603\"\n}\n",
        )
        .unwrap();
        let v = call_tool(
            "synth_set_board_shape",
            &json!({
                "file_path": path.to_str().unwrap(),
                "shape": "circle",
                "diameter_mm": 25.0,
                "reason": "fits inside the watch case",
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["outcome"]["kind"], "complete", "{v:#}");
        assert_eq!(v["bounding_box_mm"], json!([25.0, 25.0]));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("outline circle 25mm reason \"fits inside the watch case\""),
            "{written}"
        );
        assert!(!written.contains("25mm x 25mm"), "{written}");
        // And the rewritten source validates the shape it declares.
        let parsed = synth_parser::parse(&written, "watch.synth".to_string());
        assert!(parsed.ast.is_some(), "{:?}", parsed.diagnostics);
    }

    #[test]
    fn set_board_shape_inserts_after_layers_and_refuses_a_degenerate_polygon() {
        let v = call_tool(
            "synth_set_board_shape",
            &json!({
                "source": "board \"b\" {\n  layers 4\n}\n",
                "shape": "polygon",
                "points": [[0, 0], [40, 0], [40, 20], [20, 20], [20, 40], [0, 40]],
                "dry_run": true,
            }),
            None,
        )
        .unwrap();
        let source = v["source"].as_str().unwrap();
        assert!(
            source.contains("outline polygon (0mm, 0mm) (40mm, 0mm)"),
            "{source}"
        );
        assert_eq!(v["bounding_box_mm"], json!([40.0, 40.0]));

        let err = call_tool(
            "synth_set_board_shape",
            &json!({
                "source": "board \"b\" {\n  layers 4\n}\n",
                "shape": "polygon",
                "points": [[0, 0], [10, 0], [20, 0]],
            }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "points", "{err}");
    }

    fn no_engine_available() -> Value {
        json!({
            "freerouting_jar": "/nonexistent/synth-test/freerouting.jar",
            "freerouting_java": "/nonexistent/synth-test/java",
            "kicad_routing_tools_repo": "/nonexistent/synth-test/krt",
            "kicad_routing_tools_python": "/nonexistent/synth-test/python",
            "fastroute_binary": "/nonexistent/synth-test/fastroute",
            "oxitrace_binary": "/nonexistent/synth-test/oxitrace",
            "trouting_repo": "/nonexistent/synth-test/trouting",
            "trouting_python": "/nonexistent/synth-test/python",
            "pcb_router_binary": "/nonexistent/synth-test/pcb-router",
            "pcb_router_python": "/nonexistent/synth-test/python",
        })
    }

    #[test]
    fn routers_setup_without_confirmation_is_refused() {
        // A bare dispatch must not download/clone/build engines.
        let err = call_tool("synth_routers_setup", &json!({}), None).unwrap_err();
        assert!(err.contains("without confirmation"), "{err}");
    }

    #[test]
    fn build_refuses_an_uncompilable_design_without_attempts() {
        let dir = tempfile::tempdir().unwrap();
        let v = call_tool(
            "synth_build",
            &json!({
                "source": "board \"b\" {\n  layers 2\n  component R1: resistor \"no_such_part_xyz\"\n}\n",
                "out_dir": dir.path().join("out").to_str().unwrap(),
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["verdict"], "NOT_READY", "{v:#}");
        assert_eq!(v["state"], "compile_failed", "{v:#}");
        assert!(
            v["blocking_diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty()),
            "{v:#}"
        );
        assert_eq!(v["attempts"], json!([]), "{v:#}");
    }

    #[test]
    fn build_without_any_engine_writes_one_draft_and_says_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let args = merge(
            json!({
                "source": LED,
                "out_dir": dir.path().join("out").to_str().unwrap(),
                "router": "fastroute",
            }),
            &no_engine_available(),
        );
        let v = call_tool("synth_build", &args, None).unwrap();
        assert_eq!(v["verdict"], "INCOMPLETE", "{v:#}");
        assert_eq!(v["state"], "router_unavailable", "{v:#}");
        // No via-in-pad/escape demand in this design: the recommendation
        // is the default engine, and the caller's explicit choice is
        // recorded as such.
        assert_eq!(v["recommended_router"]["router"], "fastroute", "{v:#}");
        assert_eq!(v["recommended_router"]["explicit"], true, "{v:#}");
        // The unavailable preferred engine is named, with its reason.
        let unavailable = v["unavailable"].as_array().unwrap();
        assert!(
            unavailable.iter().any(|u| u["router"] == "fastroute"),
            "{v:#}"
        );
        // Exactly one draft attempt, at the declared layer count.
        let attempts = v["attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 1, "{v:#}");
        assert_eq!(attempts[0]["layers"], json!(2), "{v:#}");
        assert!(
            Path::new(v["draft_dir"].as_str().unwrap()).exists(),
            "{v:#}"
        );
    }

    fn led_spec() -> Value {
        json!({
            "name": "led_indicator",
            "layers": 2,
            "manufacturer": "jlcpcb",
            "power": [{ "name": "VBUS", "voltage": "5v" }],
            "components": [
                { "kind": "connector", "part_id": "jst_ph_2pin" },
                { "kind": "diode", "part_id": "led_red_0603" },
                { "kind": "resistor", "part_id": "r_generic_0603", "value": "330" },
                { "refdes": "J2", "kind": "connector", "part_id": "jst_ph_2pin" }
            ],
            "connections": [
                { "from": "J1.p1", "to": "R1.p1" },
                { "from": "R1.p2", "to": "D1.anode" },
                { "from": "D1.cathode", "to": "J1.p2" }
            ],
            "no_connects": ["J2.p1", "J2.p2"]
        })
    }

    #[test]
    fn synthesize_refuses_wrongly_typed_constraints_instead_of_dropping_them() {
        for (field, value) in [
            ("current_a", json!("3")),
            ("impedance_ohm", json!("50")),
            ("plane", json!("yes")),
            ("layers", json!("F.Cu")),
        ] {
            let mut spec = led_spec();
            let mut netclass = json!({ "name": "P", "trace_width_mm": 0.3 });
            netclass[field] = value;
            spec["netclasses"] = json!([netclass]);
            let error = generate_design_source("typed constraints", &spec)
                .expect_err("wrongly typed netclass constraints must be refused");
            assert!(error.contains(field), "{field}: {error}");
        }

        let mut spec = led_spec();
        spec["no_connects"] = json!("J1.p1");
        let error = generate_design_source("typed no-connects", &spec)
            .expect_err("no_connects must be an array");
        assert!(error.contains("no_connects"), "{error}");
    }

    #[test]
    fn synthesize_generates_and_validates_a_design_from_a_brief() {
        let v = call_tool(
            "synth_synthesize",
            &json!({
                "prompt": "LED indicator on a JST connector, current-limited",
                "spec": led_spec(),
                "dry_run": true,
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["synthesized"], true, "{v:#}");
        assert_eq!(v["validation"]["valid"], true, "{v:#}");
        let source = v["source"].as_str().unwrap();
        assert!(
            source.contains("LED indicator on a JST connector"),
            "{source}"
        );
        assert!(
            source.contains("component J1: connector \"jst_ph_2pin\""),
            "{source}"
        );
        assert!(
            source.contains("component R1: resistor \"r_generic_0603\" value \"330\""),
            "{source}"
        );
        assert!(source.contains("connect D1.cathode -> J1.p2"), "{source}");
        assert!(source.contains("power \"VBUS\" 5v"), "{source}");
        assert!(source.contains("no_connect J2.p1, J2.p2"), "{source}");
    }

    #[test]
    fn synthesize_preserves_stackup_and_netclass_fabrication_constraints() {
        let mut spec = led_spec();
        spec["layers"] = json!(4);
        spec["manufacturer"] = json!("jlc-hdi");
        spec["stackup"] = json!([
            {"kind":"copper", "thickness_mm":0.035},
            {"kind":"insulator", "thickness_mm":0.1, "er":4.2, "material":"FR4"},
            {"kind":"copper", "thickness_mm":0.018},
            {"kind":"insulator", "thickness_mm":0.2, "er":4.2, "material":"FR4"},
            {"kind":"copper", "thickness_mm":0.018},
            {"kind":"insulator", "thickness_mm":0.1, "er":4.2, "material":"FR4"},
            {"kind":"copper", "thickness_mm":0.035}
        ]);
        spec["netclasses"] = json!([
            {"name":"Default", "trace_width_mm":0.1, "clearance_mm":0.1, "layers":["F.Cu", "In1.Cu"]},
            {"name":"POWER", "trace_width_mm":0.3, "clearance_mm":0.2, "current_a":1.5, "plane":true}
        ]);
        let v = call_tool(
            "synth_synthesize",
            &json!({"prompt":"four-layer HDI board", "spec":spec, "dry_run":true}),
            None,
        )
        .unwrap();
        assert_eq!(v["validation"]["valid"], true, "{v:#}");
        let source = v["source"].as_str().unwrap();
        assert!(source.contains("manufacturer \"jlc-hdi\""), "{source}");
        assert!(
            source.contains("stackup { copper 0.035mm insulator 0.1mm er 4.2 material \"FR4\""),
            "{source}"
        );
        assert!(
            source.contains(
                "netclass \"Default\" { trace_width 0.1mm clearance 0.1mm layers \"F.Cu\", \"In1.Cu\" }"
            ),
            "{source}"
        );
        assert!(
            source.contains(
                "netclass \"POWER\" { trace_width 0.3mm clearance 0.2mm current 1.5A plane }"
            ),
            "{source}"
        );
    }

    #[test]
    fn synthesize_preserves_quoted_kicad_netclass_names() {
        let mut spec = led_spec();
        spec["netclasses"] = json!([
            {"name":"90ohm Inner", "trace_width_mm":0.2, "clearance_mm":0.2},
            {"name":"USB3 (outer)", "trace_width_mm":0.15, "clearance_mm":0.15}
        ]);
        let value = call_tool(
            "synth_synthesize",
            &json!({"prompt":"preserve imported high-speed netclasses", "spec":spec, "dry_run":true}),
            None,
        )
        .unwrap();
        assert_eq!(value["validation"]["valid"], true, "{value:#}");
        let source = value["source"].as_str().unwrap();
        assert!(
            source.contains("netclass \"90ohm Inner\" { trace_width 0.2mm clearance 0.2mm }"),
            "{source}"
        );
        assert!(
            source.contains("netclass \"USB3 (outer)\" { trace_width 0.15mm clearance 0.15mm }"),
            "{source}"
        );
    }

    #[test]
    fn synthesize_preserves_required_fabrication_processes() {
        let mut spec = led_spec();
        spec["manufacturer"] = json!("jlc-filled-via");
        spec["requires"] = json!(["via_in_pad", "via_in_pad"]);
        let value = call_tool(
            "synth_synthesize",
            &json!({"prompt":"fine pitch board requiring filled and capped via-in-pad", "spec":spec, "dry_run":true}),
            None,
        )
        .unwrap();
        assert_eq!(value["validation"]["valid"], true, "{value:#}");
        assert_eq!(
            value["source"]
                .as_str()
                .unwrap()
                .matches("requires via_in_pad")
                .count(),
            1
        );

        let mut unsupported = led_spec();
        unsupported["requires"] = json!(["via_in_pad"]);
        let value = call_tool(
            "synth_synthesize",
            &json!({"prompt":"board requiring filled and capped via-in-pad", "spec":unsupported, "dry_run":true}),
            None,
        )
        .unwrap();
        let source = value["source"].as_str().unwrap();
        assert!(source.contains("manufacturer \"jlcpcb\""), "{source}");
        assert!(source.contains("requires via_in_pad"), "{source}");
    }

    #[test]
    fn synthesize_preserves_component_escape_intent() {
        let mut spec = led_spec();
        spec["layers"] = json!(6);
        spec["manufacturer"] = json!("jlc-hdi");
        spec["requires"] = json!(["via_in_pad"]);
        spec["components"][0]["escape"] = json!({
            "method": "connector_dogbone",
            "layers": ["In1.Cu"]
        });
        let value = call_tool(
            "synth_synthesize",
            &json!({"prompt":"fine-pitch board with an explicit connector escape", "spec":spec, "dry_run":true}),
            None,
        )
        .unwrap();
        assert_eq!(value["validation"]["valid"], true, "{value:#}");
        assert!(
            value["source"].as_str().unwrap().contains(
                "component J1: connector \"jst_ph_2pin\" { escape { method connector_dogbone layers \"In1.Cu\" } }"
            ),
            "{}",
            value["source"]
        );

        spec["components"][0]["escape"]["method"] = json!("invented");
        let refused = call_tool(
            "synth_synthesize",
            &json!({"prompt":"invalid escape method", "spec":spec, "dry_run":true}),
            None,
        )
        .unwrap_err();
        assert!(refused.contains("escape method must be channel, underpad, or connector_dogbone"));
    }

    #[test]
    fn synthesize_reports_compile_diagnostics_for_an_unknown_part() {
        let mut spec = led_spec();
        spec["components"][2]["part_id"] = json!("no_such_part_anywhere");
        let v = call_tool(
            "synth_synthesize",
            &json!({
                "prompt": "broken brief",
                "spec": spec,
                "dry_run": true,
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["synthesized"], false, "{v:#}");
        assert_eq!(v["validation"]["valid"], false, "{v:#}");
        let diags = v["validation"]["diagnostics"].as_array().unwrap();
        assert!(!diags.is_empty(), "{v:#}");
    }

    #[test]
    fn a_zone_refill_failure_is_not_reported_as_a_built_board() {
        let out = Path::new("/tmp/demo/board.kicad_pcb");
        let written = || {
            let mut outcome = Outcome::new();
            outcome.wrote(crate::outcome::WrittenPath {
                path: out.display().to_string(),
                sha256: "abc".to_string(),
            });
            outcome
        };
        let failed = super::build_board_zone_outcome(
            written(),
            out,
            3,
            0,
            0,
            1,
            false,
            "kicad-cli could not refill zones",
        );
        assert_eq!(failed["built"], false, "{failed:#}");
        assert_eq!(failed["board_written"], true, "{failed:#}");
        assert_eq!(failed["zones_filled"], false, "{failed:#}");
        assert_eq!(failed["outcome"]["kind"], "partial", "{failed:#}");
        assert!(
            failed["outcome"]["failed"][0]["reason"]
                .as_str()
                .is_some_and(|r| r.contains("zones")),
            "{failed:#}"
        );

        let ok =
            super::build_board_zone_outcome(written(), out, 3, 0, 0, 1, true, "zones refilled");
        assert_eq!(ok["built"], true, "{ok:#}");
        assert_eq!(ok["board_written"], true, "{ok:#}");
        assert_eq!(ok["zones_filled"], true, "{ok:#}");
        assert_eq!(ok["outcome"]["kind"], "complete", "{ok:#}");
    }

    #[test]
    #[allow(clippy::cast_precision_loss)]
    fn build_board_assembles_exact_placement_without_the_cli() {
        use std::fmt::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let refs = [
            "J1", "R_CC1", "R_CC2", "U1", "C1", "C2", "C3", "C7", "U2", "J2", "C4", "C8", "R1",
            "R_BOOT0", "SW1", "C5", "C6", "U3", "R2", "R3",
        ];
        let mut text =
            String::from("version = 1\noutline_mm = [[0, 0], [70, 0], [70, 60], [0, 60]]\n");
        for (i, r) in refs.iter().enumerate() {
            let x = 8.0 + 13.0 * (i % 5) as f64;
            let y = 8.0 + 13.0 * (i / 5) as f64;
            let _ = writeln!(
                text,
                "\n[[part]]\nref = \"{r}\"\nx_mm = {x}\ny_mm = {y}\nrotation_deg = 0\nside = \"top\""
            );
        }
        let placement = dir.path().join("placement.toml");
        std::fs::write(&placement, text).unwrap();
        let out = dir.path().join("board.kicad_pcb");
        let example = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/env_logger/env_logger.synth");
        let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
        let v = call_tool(
            "synth_build_board",
            &json!({
                "file_path": example.to_str().unwrap(),
                "placement_path": placement.to_str().unwrap(),
                "out_path": out.to_str().unwrap(),
                "registry_path": registry.to_str().unwrap(),
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["built"], true, "{v:#}");
        assert_eq!(v["parts"], refs.len());
        assert!(out.exists(), "the board file was written");
        let board = std::fs::read_to_string(&out).unwrap();
        assert!(board.contains("(footprint"), "footprints are drawn: {v:#}");
    }

    #[test]
    fn render_board_plots_a_pcb_to_png() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../synth-router/tests/fixtures/footprint_identity/baseline.kicad_pcb");
        if !fixture.exists()
            || synth_drc::kicad_cli::version_of(&synth_drc::kicad_cli::binary()).is_none()
        {
            // Rendering needs kicad-cli; without it there is nothing to prove.
            return;
        }
        // Copy into the scratch dir: kicad-cli drops a .kicad_prl beside
        // the board it plots, which must not pollute the fixture tree.
        let board = dir.path().join("baseline.kicad_pcb");
        std::fs::copy(&fixture, &board).unwrap();
        let v = call_tool(
            "synth_render_board",
            &json!({
                "board_path": board.to_str().unwrap(),
                "out_dir": dir.path().to_str().unwrap(),
                "inline": false,
            }),
            None,
        )
        .unwrap();
        assert_eq!(v["status"], "ok", "{v:#}");
        assert!(v["width_px"].as_u64().is_some_and(|w| w > 0), "{v:#}");
        let png = PathBuf::from(v["png_path"].as_str().unwrap());
        assert!(png.exists() && png.metadata().unwrap().len() > 0, "{v:#}");
    }

    #[test]
    fn write_layout_override_verifies_by_readback() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        let v = call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": sidecar.to_str().unwrap(),
                "refdes": "R1", "x_mm": 1.5, "y_mm": 2.5, "rotation": 90
            }),
            None,
        )
        .unwrap();
        let outcome = &v["outcome"];
        assert_eq!(outcome["kind"], "complete");
        assert_eq!(outcome["verified"], true);
        let bytes = std::fs::read(&sidecar).unwrap();
        assert_eq!(
            outcome["written_paths"][0]["sha256"],
            crate::outcome::sha256_hex(&bytes)
        );
    }

    #[test]
    fn moving_a_bottom_test_point_keeps_it_on_the_bottom() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        let write = |args: Value| {
            let mut args = args;
            args["layout_file_path"] = json!(sidecar.to_str().unwrap());
            args["refdes"] = json!("TP1");
            call_tool("synth_write_layout_override", &args, None).unwrap();
            synth_layout::sidecar::SidecarLayout::load_from_file(&sidecar)
                .unwrap()
                .unwrap()
                .components["TP1"]
                .layer
                .clone()
        };
        let bottom = Some("bottom".to_string());
        assert_eq!(
            write(json!({ "x_mm": 1.0, "y_mm": 1.0, "layer": "bottom" })),
            bottom
        );
        assert_eq!(
            write(json!({ "x_mm": 4.0, "y_mm": 1.0 })),
            bottom,
            "a move that names no layer keeps the entry's side"
        );
        assert_eq!(
            write(json!({ "x_mm": 4.0, "y_mm": 1.0, "layer": "top" })),
            Some("top".to_string())
        );
    }

    #[test]
    fn write_layout_override_refuses_an_unknown_layer() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("led.placement.layout.toml");
        let err = call_tool(
            "synth_write_layout_override",
            &json!({
                "layout_file_path": sidecar.to_str().unwrap(),
                "refdes": "TP1", "x_mm": 1.0, "y_mm": 1.0, "layer": "botom"
            }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "layer", "{err}");
        assert!(!sidecar.exists());
    }

    #[test]
    fn mutate_layout_reports_a_human_override_it_could_not_replace() {
        let dir = tempfile::tempdir().unwrap();
        let path = design(&dir);
        let sidecar = dir.path().join("led.schematic.layout.toml");
        // Component 0 is J1.
        sidecar_with_human_drag(&sidecar, "J1");
        let before = snapshot(dir.path());

        let err = call_tool(
            "synth_mutate_layout",
            &json!({
                "file_path": path.to_str().unwrap(),
                "persist": true,
                "op": { "kind": "no_such_op" }
            }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "op");
        assert_eq!(snapshot(dir.path()), before);

        let v = call_tool(
            "synth_mutate_layout",
            &json!({
                "file_path": path.to_str().unwrap(),
                "persist": true,
                "op": { "kind": "move_component", "id": 0, "x_mm": 99.06, "y_mm": 50.8 }
            }),
            None,
        )
        .unwrap();
        let outcome = &v["outcome"];
        assert_eq!(outcome["kind"], "partial", "{outcome:#}");
        assert_eq!(outcome["failed"][0]["item"], json!({ "refdes": "J1" }));
        assert_eq!(v["persisted"]["updated_components"], json!([]));
    }

    #[test]
    fn author_part_refuses_without_writing_and_verifies_what_it_writes() {
        let dir = tempfile::tempdir().unwrap();
        let err = call_tool(
            "synth_author_part",
            &json!({ "part_toml": "id = \"\"", "user_registry": dir.path().to_str().unwrap() }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["outcome"]["kind"], "refused");
        assert!(snapshot(dir.path()).is_empty());

        let toml_src = "id = \"auth_ok\"\nkind = \"transistor\"\n\n[footprint_dimensions]\nwidth_mm = 2.0\nheight_mm = 1.0\n\n[[pins]]\nname = \"g\"\nnumber = \"1\"\nelectrical_type = \"input\"\n";
        let v = call_tool(
            "synth_author_part",
            &json!({ "part_toml": toml_src, "user_registry": dir.path().to_str().unwrap() }),
            None,
        )
        .unwrap();
        assert_eq!(v["outcome"]["kind"], "complete", "{v:#}");
        assert_eq!(v["outcome"]["verified"], true);
    }

    #[test]
    fn import_part_reports_the_files_that_landed_when_one_write_fails() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = super::import_tool_tests::write_sample_kicad_zip(dir.path());
        let registry = dir.path().join("reg");
        // A directory where the part file should go makes that write fail
        // after the footprint has been written.
        std::fs::create_dir_all(registry.join("testpart.synth.toml")).unwrap();
        let err = call_tool(
            "synth_import_part",
            &json!({
                "source": "kicad-zip",
                "zip_path": zip_path.to_str().unwrap(),
                "user_registry": registry.to_str().unwrap()
            }),
            None,
        )
        .unwrap_err();
        let r: Value = serde_json::from_str(&err).unwrap();
        let outcome = &r["outcome"];
        assert_eq!(outcome["kind"], "partial", "{outcome:#}");
        assert_eq!(outcome["applied"][0]["item"], "footprint");
        assert_eq!(outcome["written_paths"].as_array().unwrap().len(), 1);
        assert_eq!(outcome["failed"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn import_part_refusal_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("reg");
        let err = call_tool(
            "synth_import_part",
            &json!({ "source": "kicad-zip", "user_registry": registry.to_str().unwrap() }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["outcome"]["kind"], "refused");
        assert!(
            !registry.exists(),
            "a refusal must not even create the registry"
        );
    }

    #[test]
    fn place_with_hints_refuses_malformed_hints() {
        let err = call_tool(
            "synth_place_with_hints",
            &json!({ "source": LED, "hints": [42] }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "hints");
    }

    #[test]
    fn export_refusal_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = design(&dir);
        let out = dir.path().join("out");
        let err = call_tool(
            "synth_export",
            &json!({
                "file_path": path.to_str().unwrap(),
                "out_dir": out.to_str().unwrap(),
                "router": "no-such-router"
            }),
            None,
        )
        .unwrap_err();
        assert_eq!(refusal_of(&err)["field"], "router");
        assert!(!out.exists());
    }
}

/// Size of the `tools/list` payload (issue #481). Context spent on tool
/// schemas is context not spent on the design, so growth must be deliberate.
#[cfg(test)]
mod tools_list_cost_tests {
    use super::list_tools;

    /// Ceiling for the serialised `tools/list` result, in bytes. Lower it
    /// when the catalogue shrinks. Raise it only on purpose, in its own commit.
    ///
    /// The catalogue is 51,384 bytes across 46 tools: the part-search
    /// follow-up added `synth_get_part_web`, `synth_find_alternatives_web`
    /// and `synth_part_pinout_web` and expanded the two registry searches,
    /// and their descriptions were tightened to fit. 52,000 (about 13k
    /// tokens) leaves 616 bytes of edit room.
    ///
    /// Raised on purpose to 59,000 for the board-shape tools
    /// (`synth_set_board_shape`, `synth_build_board`, `synth_render_board`),
    /// then `synth_build`, `synth_routers_setup`, and `synth_synthesize`:
    /// 53,659 bytes across 48 tools after tightening, ~54,400 across 49
    /// with the render tool, ~56,000 across 50 with `synth_build`,
    /// 57,099 across 51 with the routers-setup tool, and 58,589 across
    /// 52 with prompt-to-PCB synthesis.
    // Keep complete tool guidance discoverable while bounding MCP context cost.
    const TOOLS_LIST_BYTES_CEILING: usize = 60_000;

    /// Token estimate: bytes / 4. A rough rule of thumb, not a tokenizer count.
    fn approx_tokens(bytes: usize) -> usize {
        bytes.div_ceil(4)
    }

    fn per_tool_sizes() -> Vec<(String, usize)> {
        let mut sizes: Vec<(String, usize)> = list_tools()
            .iter()
            .map(|t| {
                let bytes = serde_json::to_string(t).expect("serialise tool").len();
                (t.name.clone(), bytes)
            })
            .collect();
        sizes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        sizes
    }

    #[test]
    fn tools_list_payload_stays_within_budget() {
        let payload = serde_json::json!({ "tools": list_tools() });
        let bytes = serde_json::to_string(&payload).expect("serialise").len();
        let platform_tool = list_tools()
            .into_iter()
            .find(|tool| tool.name == "synth_search_platform_capabilities")
            .expect("platform capability tool is listed");
        assert!(platform_tool.description.contains("explicit platform role"));
        assert!(platform_tool.input_schema["properties"]["workspace_root"].is_object());
        println!(
            "tools/list: {} tools, {bytes} bytes, about {} tokens (bytes/4 estimate)",
            list_tools().len(),
            approx_tokens(bytes)
        );
        for (name, size) in per_tool_sizes() {
            println!("  {size:>6} {name}");
        }
        assert!(
            bytes <= TOOLS_LIST_BYTES_CEILING,
            "tools/list is {bytes} bytes (about {} tokens), over the {TOOLS_LIST_BYTES_CEILING} byte ceiling. \
             Shrink descriptions or raise the ceiling on purpose.",
            approx_tokens(bytes)
        );
    }
}
