// SPDX-License-Identifier: Apache-2.0

//! AST → IR lowering.
//!
//! Inputs:
//!
//! - A parsed [`synth_ast::ProgramAst`].
//! - A loaded [`synth_registry::Registry`] used to resolve part ids
//!   and validate endpoint pin names.
//!
//! Outputs:
//!
//! - An [`Option<Board>`] (always present unless the input had no
//!   parseable program).
//! - A vector of [`Diagnostic`]s. The lowering is *best-effort*:
//!   diagnostics never abort the pipeline; downstream stages run on
//!   the partial IR. Components that fail part resolution appear in
//!   the IR with `part = None`; connections with an unresolved
//!   endpoint are dropped from the net graph but the diagnostic
//!   remains the agent-facing artifact.
//!
//! Diagnostic codes emitted here:
//!
//! - `E-SYNTH-COMP-001` unknown part
//! - `E-SYNTH-COMP-002` undefined pin
//! - `E-SYNTH-COMP-003` duplicate refdes
//! - `E-SYNTH-COMP-004` undefined component refdes
//! - `E-SYNTH-COMP-005` obsolete registry part
//! - `E-SYNTH-UNIT-001` value/unit conversion failure
//!
//! Net construction uses union-find on endpoints: every `connect`
//! statement joins its two endpoints into the same net, so if the
//! user writes `A.x -> B.y` and `B.y -> C.z`, the result is one net
//! `{A.x, B.y, C.z}`.

use std::collections::HashMap;

use synth_ast::{
    ComponentDeclAst, DiffPairAttr, DiffPairStmt, EndpointAst, EndpointRefKind, KeepoutAttr,
    KeepoutStmt, NetclassStmt, OutlineKindAst, OutlineStmt, ProgramAst, RequirementAst,
    RequirementsStmt, SchematicOverflowAst, SchematicPaperAst, StackupLayerAst, StackupStmt,
    StatementAst, ValueWithUnit,
};
use synth_diagnostics::{
    Diagnostic, DiagnosticBuilder, Location, Patch, PatchKind, Severity, Span, SuggestedAction,
};
use synth_registry::{Lifecycle, Part, PinCapability, Registry};

use crate::board::{
    Board, BoardOutline, BoardOutlineShape, Claim, Component, ComponentId, Couple, DesignLimits,
    DesignMinimum, DiffPair, EdgeRate, Keepout, Net, NetClass, NetEndpoint, NetId, NoConnect, Note,
    PinId, PlacementEdge, PlacementRegion, PlacementSide, ProcessRequirement, SchematicOverflow,
    SchematicPaper, Stackup, StackupLayer, Variant, Waiver,
};
use crate::requirements::{
    AmbientRequirement, LayersRequirement, MustRequirement, Requirements, SizeFitRequirement,
    SizeRequirement, SupplyRequirement,
};
use crate::units::{
    ConversionError, Current, DielectricConstant, Impedance, Length, Temperature, Voltage,
};

/// One `connect` statement after flattening: a source, one or more
/// targets (one-to-many fanout), and the optional `as "NET"` /
/// `class "CLASS"` join clauses.
struct ConnectionRecord {
    from: EndpointAst,
    tos: Vec<EndpointAst>,
    span: Span,
    net_name: Option<String>,
    netclass: Option<String>,
}

/// One `net "NAME" { … }` block after flattening.
struct NetDeclRecord {
    name: String,
    netclass: Option<String>,
    endpoints: Vec<EndpointAst>,
    span: Span,
}

/// One `power "NAME" <voltage> { … }` block after flattening.
struct PowerDeclRecord {
    name: String,
    voltage: ValueWithUnit,
    netclass: Option<String>,
    endpoints: Vec<EndpointAst>,
    span: Span,
}

/// Name/class/voltage assertions one statement contributes to the
/// union-find in [`LowerCtx::build_named_nets`]: the member endpoint
/// indices it joins plus the explicit names it declares.
struct Assertion {
    members: Vec<usize>,
    names: Vec<String>,
    classes: Vec<String>,
    voltages: Vec<Voltage>,
    span: Span,
}

/// One union-find group's accumulated assertions, keyed by root.
struct GroupInfo {
    members: Vec<usize>,
    names: Vec<(String, Span)>,
    classes: Vec<(String, Span)>,
    voltages: Vec<(Voltage, Span)>,
}

/// A declared name with no populated net to join (bare
/// `power "X" 3.3v`, or a block whose endpoints all failed
/// resolution): materialized as an empty named net.
struct OrphanDecl {
    name: String,
    classes: Vec<(String, Span)>,
    voltages: Vec<(Voltage, Span)>,
}

/// Resolved endpoints, joins, and per-statement assertions feeding
/// the union-find in [`LowerCtx::build_named_nets`].
struct EndpointSet {
    endpoints: Vec<(ComponentId, PinId, Span)>,
    joins: Vec<(usize, usize)>,
    assertions: Vec<Assertion>,
}

/// One frame of the block-flattening walk in [`lower`]: the statement
/// slice, the next index into it, and the enclosing group/sheet
/// names. Aliased because the bare 4-tuple trips
/// `clippy::type_complexity`.
type BlockFrame<'a> = (&'a [StatementAst], usize, Option<&'a str>, Option<&'a str>);

#[derive(Debug)]
pub struct LowerResult {
    pub board: Option<Board>,
    pub diagnostics: Vec<Diagnostic>,
}

impl LowerResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity.is_blocking())
    }
}

/// Lower an AST to an IR `Board`. `file` is used as the diagnostic
/// location anchor; pass the same file string used at parse time so
/// agents can correlate diagnostics across stages.
// `lower` is a single linear walk over the statement tree — board
// metadata, then components, then the net/group/variant passes. Each
// step is a couple of lines; splitting them would scatter the order
// that is the whole point of the function.
#[allow(clippy::too_many_lines)]
pub fn lower(ast: &ProgramAst, registry: &Registry, file: &str) -> LowerResult {
    let mut ctx = LowerCtx::new(file);
    // Reusable blocks first: every `use` becomes concrete, refdes-prefixed
    // components and connections (see `modules.rs` and `docs/modules.md`),
    // and `bind` becomes plain connections. Declarations are lifted out as
    // board metadata; lowering then walks the expanded statements.
    let expansion = crate::modules::expand(&ast.board.statements, file);
    ctx.diagnostics.extend(expansion.diagnostics);
    let contracts = expansion.contracts;
    let buses = expansion.buses;
    let modules = expansion.modules;
    let root_statements = expansion.statements;
    let mut components: Vec<Component> = Vec::new();
    let mut refdes_index: HashMap<String, ComponentId> = HashMap::new();
    let mut connections: Vec<ConnectionRecord> = Vec::new();
    let mut net_decls: Vec<NetDeclRecord> = Vec::new();
    let mut power_decls: Vec<PowerDeclRecord> = Vec::new();
    let mut diff_pair_stmts: Vec<DiffPairStmt> = Vec::new();
    let mut notes: Vec<Note> = Vec::new();
    let mut keepouts: Vec<Keepout> = Vec::new();
    let mut no_connects: Vec<NoConnect> = Vec::new();
    let mut ground_domains: Vec<crate::board::GroundDomain> = Vec::new();
    let mut pours: Vec<crate::board::Pour> = Vec::new();
    let mut stackup: Option<Stackup> = None;
    let mut outline: Option<BoardOutline> = None;
    let mut netclasses: Vec<NetClass> = Vec::new();
    // Declared `group` regions with their header attributes (Phase D1),
    // in first-declaration order.
    let mut groups: Vec<crate::board::Group> = Vec::new();
    let mut layers: u32 = 0;
    let mut layers_declared = false;
    let mut signal_layers = Vec::new();
    let mut manufacturer: Option<String> = None;
    let mut revision: Option<String> = None;
    let mut company: Option<String> = None;
    let mut waivers: Vec<Waiver> = Vec::new();
    let mut claims: Vec<Claim> = Vec::new();
    // Schematic-quality plan Phase A3: connector pin legends are
    // opt-in (`legends on`), default off.
    let mut legends: bool = false;
    // Board-level silkscreen labels are on by default; `labels off`
    // suppresses the exporter-added reference/value text
    // (absmach/synth#374).
    let mut labels: bool = true;
    // Page size is design-wide: a `schematic { … }` nested in a group is
    // still a statement about the one rendered sheet, so it is honoured
    // wherever it appears rather than being scoped to its block.
    let mut schematic_paper: Option<SchematicPaper> = None;
    let mut schematic_overflow: Option<SchematicOverflow> = None;
    let mut placement_spacing_nm: Option<i64> = None;
    let mut minimum = DesignMinimum::default();
    let mut minimum_span: Option<Span> = None;
    let mut limits = DesignLimits::default();
    let mut limits_span: Option<Span> = None;
    let mut manufacturer_defs: Vec<crate::ManufacturerDef> = Vec::new();
    let mut areas: Vec<crate::LimitArea> = Vec::new();
    let mut placement_span: Option<synth_diagnostics::Span> = None;
    // Declared fabrication processes. A set, because declaring the same
    // requirement in two places is a duplicate rather than a conflict.
    let mut required_processes: std::collections::BTreeSet<ProcessRequirement> =
        std::collections::BTreeSet::new();
    let mut requirements: Option<Requirements> = None;

    // Groups and sheets are flattened here, not represented in the
    // IR as a tree: a group names its components and a sheet names
    // its future hierarchical-sheet boundary (see `GroupStmt` /
    // `SheetStmt`), so lowering walks into each carrying the names
    // down and leaves the board a flat component list exactly as
    // before. `stack` is the enclosing block chain; nested blocks
    // take the innermost name, and sheets nest independently of
    // groups (a component may carry both).
    let mut stack: Vec<BlockFrame<'_>> = vec![(&root_statements, 0, None, None)];
    while let Some((statements, index, group, sheet)) = stack.pop() {
        let Some(stmt) = statements.get(index) else {
            continue;
        };
        stack.push((statements, index + 1, group, sheet));
        match stmt {
            StatementAst::Layers(l) => {
                if layers_declared {
                    ctx.emit_duplicate_layers(l.span);
                } else {
                    layers_declared = true;
                    layers = l.count;
                    signal_layers.clone_from(&l.signal);
                    ctx.check_signal_layers(l);
                }
            }
            StatementAst::Limits(l) => {
                if limits_span.is_some() {
                    ctx.emit_duplicate_limits(l.span);
                } else {
                    limits_span = Some(l.span);
                    limits = ctx.lower_limits(&l.body, "limits");
                }
            }
            StatementAst::Area(a) => {
                let area = ctx.lower_area(a);
                if areas.iter().any(|known| known.name == a.name) {
                    ctx.emit_duplicate_area(&a.name, a.span);
                } else if let Some(area) = area {
                    areas.push(area);
                }
            }
            // With a body it defines a manufacturer; without, it selects one.
            StatementAst::Manufacturer(m) => {
                if let Some(body) = &m.limits {
                    let limits = ctx.lower_limits(body, "manufacturer");
                    if manufacturer_defs
                        .iter()
                        .any(|def: &crate::ManufacturerDef| def.name.eq_ignore_ascii_case(&m.name))
                    {
                        ctx.emit_duplicate_manufacturer_def(&m.name, m.span);
                    } else {
                        manufacturer_defs.push(crate::ManufacturerDef {
                            name: m.name.clone(),
                            limits,
                            source_span: m.span,
                        });
                    }
                } else if manufacturer.is_some() {
                    ctx.emit_duplicate_manufacturer(m.span);
                } else {
                    manufacturer = Some(m.name.clone());
                }
            }
            StatementAst::Revision(r) => revision = Some(r.rev.clone()),
            StatementAst::Waive(w) => waivers.push(Waiver {
                code: w.code.clone(),
                target: w.target.clone(),
                reason: w.reason.clone(),
                overrides: w.overrides,
                source_span: w.span,
            }),
            StatementAst::Claim(c) => claims.push(Claim {
                name: c.name.clone(),
                experimental: c.experimental,
                source_span: c.span,
            }),
            StatementAst::Company(c) => company = Some(c.name.clone()),
            StatementAst::Legends(l) => legends = l.enabled,
            StatementAst::Labels(l) => labels = l.enabled,
            StatementAst::Placement(pl) => {
                if let Some(first) = placement_span {
                    ctx.emit_duplicate_placement(first, pl.span);
                } else {
                    placement_span = Some(pl.span);
                    if let Some(v) = &pl.spacing {
                        match Length::try_from(v) {
                            Ok(l) => placement_spacing_nm = Some(l.0),
                            Err(e) => ctx.emit_unit_error(&e, "placement spacing"),
                        }
                    }
                }
            }
            StatementAst::Minimum(m) => {
                if minimum_span.is_some() {
                    ctx.emit_duplicate_minimum(m.span);
                } else {
                    minimum_span = Some(m.span);
                    minimum = ctx.lower_minimum(m);
                }
            }
            StatementAst::Schematic(sc) => {
                if let Some(paper) = sc.paper {
                    schematic_paper = Some(match paper {
                        SchematicPaperAst::A5 => SchematicPaper::A5,
                        SchematicPaperAst::A4 => SchematicPaper::A4,
                        SchematicPaperAst::A3 => SchematicPaper::A3,
                        SchematicPaperAst::A2 => SchematicPaper::A2,
                        SchematicPaperAst::A1 => SchematicPaper::A1,
                        SchematicPaperAst::A0 => SchematicPaper::A0,
                    });
                }
                if let Some(overflow) = sc.overflow {
                    schematic_overflow = Some(match overflow {
                        SchematicOverflowAst::Grow => SchematicOverflow::Grow,
                        SchematicOverflowAst::Hierarchy => SchematicOverflow::Hierarchy,
                    });
                }
            }
            StatementAst::Component(c) => {
                let comp = ctx.lower_component(c, registry, components.len(), group, sheet);
                if refdes_index.contains_key(&comp.refdes) {
                    // Name both declarations: the validator's own finding sits
                    // on this second one, so this one sits on the first.
                    let first = components
                        .iter()
                        .find(|c| c.refdes == comp.refdes)
                        .map_or(comp.source_span, |c| c.source_span);
                    ctx.emit_duplicate_refdes(&comp.refdes, first, comp.source_span);
                } else {
                    refdes_index.insert(comp.refdes.clone(), comp.id);
                }
                components.push(comp);
            }
            StatementAst::Connection(_)
            | StatementAst::Net(_)
            | StatementAst::Power(_)
            | StatementAst::Notes(_)
            | StatementAst::DiffPair(_) => {
                push_statement_records(
                    stmt,
                    group,
                    sheet,
                    &mut connections,
                    &mut net_decls,
                    &mut power_decls,
                    &mut diff_pair_stmts,
                    &mut notes,
                );
            }
            StatementAst::Keepout(k) => keepouts.push(ctx.lower_keepout(k)),
            StatementAst::NoConnect(n) => {
                for pin in &n.pins {
                    no_connects.push(NoConnect {
                        refdes: pin.component.clone(),
                        pin: pin.pin.clone(),
                        source_span: pin.span,
                    });
                }
            }
            StatementAst::GroundDomain(d) => ground_domains.push(crate::board::GroundDomain {
                net: d.net.clone(),
                join: d.join.clone(),
                crossings: d
                    .crossings
                    .iter()
                    .map(|c| crate::board::GroundCrossing {
                        net: c.net.clone(),
                        stitch: if c.stitch == "join" {
                            crate::board::GroundStitch::Join
                        } else {
                            crate::board::GroundStitch::Part(c.stitch.clone())
                        },
                        source_span: c.span,
                    })
                    .collect(),
                source_span: d.span,
            }),
            StatementAst::Pour(p) => pours.push(crate::board::Pour {
                net: p.net.clone(),
                around: p.around.clone(),
                // Vertices stay in board coordinates. A board outline's
                // polygon is shifted to its bounding box; a pour's is not,
                // because it has to land where the parts and keepouts are.
                polygon: p
                    .polygon
                    .iter()
                    .filter_map(|(x, y)| {
                        let mut length = |value| match Length::try_from(value) {
                            Ok(length) => Some(length),
                            Err(e) => {
                                ctx.emit_unit_error(&e, "pour polygon vertex");
                                None
                            }
                        };
                        Some((length(x)?, length(y)?))
                    })
                    .collect(),
                layers: p.layers.clone(),
                margin: p.margin.as_ref().and_then(|v| match Length::try_from(v) {
                    Ok(length) => Some(length),
                    Err(e) => {
                        ctx.emit_unit_error(&e, "pour margin");
                        None
                    }
                }),
                source_span: p.span,
            }),
            StatementAst::Stackup(st) => stackup = Some(ctx.lower_stackup(st)),
            StatementAst::Outline(st) => {
                // A board can declare one exact outline. A second `outline`
                // is an error, not a silent replacement, and a first outline
                // survives a later one that fails its unit check: a bad
                // literal must not undo the size the board already declared.
                let lowered = ctx.lower_outline(st);
                if let Some(new) = lowered {
                    if let Some(first) = &outline {
                        ctx.emit_duplicate_outline(first.source_span, st.span);
                    } else {
                        outline = Some(new);
                    }
                }
            }
            StatementAst::Netclass(n) => netclasses.push(ctx.lower_netclass(n)),
            StatementAst::Group(g) => {
                if !groups.iter().any(|existing| existing.name == g.name) {
                    groups.push(ctx.lower_group(g));
                }
                stack.push((&g.statements, 0, Some(g.name.as_str()), sheet));
            }
            StatementAst::Sheet(s) => {
                stack.push((&s.statements, 0, group, Some(s.name.as_str())));
            }
            StatementAst::Requires(r) => match ProcessRequirement::from_source(&r.capability) {
                Some(requirement) => {
                    required_processes.insert(requirement);
                }
                None => ctx.emit_unknown_process_requirement(&r.capability, r.span),
            },
            StatementAst::Requirements(r) => {
                if let Some(first) = &requirements {
                    ctx.emit_duplicate_requirement("requirements", first.source_span, r.span);
                } else {
                    requirements = Some(ctx.lower_requirements(r));
                }
            }
            // StatementAst is #[non_exhaustive]; future statement
            // kinds reach here until lowering is taught about them.
            _ => {}
        }
    }

    // Build nets by union-find over resolved endpoints. Each
    // successful `connect` joins its source with every target, each
    // `net`/`power` block joins its listed endpoints, and every
    // statement naming the same explicit net merges into one net.
    let nets = ctx.build_named_nets(
        &connections,
        &net_decls,
        &power_decls,
        &components,
        &refdes_index,
        &netclasses,
    );

    let diff_pairs = ctx.lower_diff_pairs(&diff_pair_stmts, &nets);

    // Design variants (§Phase 7): gathered after the walk so a variant's
    // refdes can be checked against the final component set.
    let variants = ctx.lower_variants(&root_statements, &refdes_index);

    anchor_reset_buttons(&mut components, &nets);

    // `escape { layers … }` against the copper the board actually has.
    //
    // After the walk rather than in `lower_escape`, because the layer count
    // is a statement like any other and a board may declare it after the
    // component that names a layer. An unknown name has to fail here: left
    // alone it reaches the engine and the fanout fails at route time, which
    // fails the route late and as an escape failure rather than as the typo
    // it is — the late failure the unknown-method check exists to prevent.
    let copper = copper_layer_names(layers);
    for component in &components {
        let Some(escape) = component.escape.as_ref() else {
            continue;
        };
        for layer in &escape.layers {
            if copper.iter().any(|known| known == layer) {
                continue;
            }
            ctx.diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-PROCESS-005",
                    Severity::Error,
                    "escape layer is not on this board",
                )
                .location(Location::from_span(
                    ctx.file.to_string(),
                    escape.source_span,
                ))
                .expected(format!(
                    "one of: {}",
                    copper
                        .iter()
                        .map(|l| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
                .found(format!("`{layer}`"))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-PROCESS-005")
                .build(),
            );
        }
    }

    // `netclass { layers … }` against the same copper, for the same reason: a
    // name the board does not have would reach the router and the DRC rule
    // as a layer nothing can route on, and every member net would fail.
    for class in &netclasses {
        for layer in class.layers.iter().chain(&class.plane_layers) {
            if copper.iter().any(|known| known == layer) {
                continue;
            }
            ctx.diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-NETCLASS-001",
                    Severity::Error,
                    "netclass layer is not on this board",
                )
                .location(Location::from_span(ctx.file.to_string(), class.source_span))
                .expected(format!(
                    "one of: {}",
                    copper
                        .iter()
                        .map(|l| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
                .found(format!("`{layer}` in netclass `{}`", class.name))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-NETCLASS-001")
                .build(),
            );
        }
    }

    // A `no_connect` that names no component pin is a typo, not permission to
    // ignore a floating input. It is an error so the mistake cannot silently
    // suppress nothing.
    //
    // A `no_connect` on a pin that is also wired is a contradiction: the
    // design says the pin is intentionally unused *and* connects it. The
    // wiring wins, so the suppression would hide a live finding; lowering
    // refuses the statement instead.
    for declared in &no_connects {
        let component = components
            .iter()
            .find(|component| component.refdes.eq_ignore_ascii_case(&declared.refdes));
        let pin_index = component.as_ref().and_then(|component| {
            component.part.as_ref().and_then(|part| {
                part.pins.iter().position(|pin| {
                    pin.name.eq_ignore_ascii_case(&declared.pin)
                        || pin.number.0.eq_ignore_ascii_case(&declared.pin)
                })
            })
        });
        if let (Some(component), Some(pin_index)) = (component.as_ref(), pin_index) {
            let pin = PinId(pin_index as u32);
            if nets.iter().any(|net| {
                net.endpoints
                    .iter()
                    .any(|e| e.component == component.id && e.pin == pin)
            }) {
                ctx.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-COMP-007",
                        Severity::Error,
                        "no_connect on a wired pin",
                    )
                    .location(Location::from_span(
                        ctx.file.to_string(),
                        declared.source_span,
                    ))
                    .expected("a `no_connect` pin that no net or connect reaches")
                    .found(format!(
                        "`{}.{}` is also an endpoint of a net",
                        declared.refdes, declared.pin
                    ))
                    .message(
                        "A pin cannot be both intentionally unused and wired. Remove the \
                         `no_connect` and let ERC judge the wired pin, or remove the wire.",
                    )
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-007")
                    .build(),
                );
            }
            continue;
        }
        ctx.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-COMP-006",
                Severity::Error,
                "no_connect names an unknown pin",
            )
            .location(Location::from_span(
                ctx.file.to_string(),
                declared.source_span,
            ))
            .expected("a declared component and a pin the registry part has")
            .found(format!(
                "`{}.{}` does not resolve",
                declared.refdes, declared.pin
            ))
            .message(
                "A `no_connect` must name a component and pin that exist; otherwise it \
                 suppresses nothing and hides the typo.",
            )
            .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-006")
            .build(),
        );
    }

    ctx.hold_to_minimum(&minimum, &mut netclasses);

    let board = Board {
        legends,
        labels,
        schematic_paper,
        schematic_overflow,
        placement_spacing_nm,
        minimum,
        limits,
        manufacturer_defs,
        areas,
        name: ast.board.name.clone(),
        layers,
        signal_layers,
        manufacturer,
        revision,
        company,
        waivers,
        claims,
        components,
        nets,
        diff_pairs,
        notes,
        keepouts,
        no_connects,
        ground_domains,
        pours,
        stackup,
        outline,
        netclasses,
        buses,
        modules,
        groups,
        variants,
        required_processes,
        requirements,
        source_span: ast.board.span,
    };
    let mut board = board;
    crate::modules::name_hierarchical_nets(&mut board);
    crate::modules::check_contracts(&contracts, &board, file, &mut ctx.diagnostics);
    crate::basic_parts::assign(&mut board);
    outline_from_size_limit(&mut board);

    LowerResult {
        board: Some(board),
        diagnostics: ctx.diagnostics,
    }
}

/// Anchor each reset or boot button beside the MCU it controls.
///
/// A button on a reset or boot pin is a short, noise-sensitive line, and a
/// person puts it next to the chip. Left to the author it tends to be hinted
/// only softly, against a neighbouring resistor — which is itself hinted softly
/// against another — and the chain gives the placer nothing to hold it to: on
/// the irrigation controller the reset button ended up across the board.
///
/// The MCU is found from declared pin roles, not names: a pin carrying
/// [`PinCapability::Reset`] or [`PinCapability::BootMode`] on the same net as
/// one of the switch's pins, or one resistor away from it, which is how a
/// debounced reset is wired. The switch then gets a `near` hint on that MCU.
///
/// Only a hint the author wrote is corrected. A soft one is a preference, and a
/// chain of them (button near a resistor, that near another) anchors nothing to
/// the chip, so it is replaced with a hard `near` on the MCU; whatever else it
/// said (a region, an edge) is kept. A hard hint stands. A button with no hint
/// at all is left to the placer: anchoring those was measured and moves
/// routability both ways, breaking `env_logger` when hard and `sensor_logger`
/// when soft, so it is not done on a guess.
/// A board with a size limit and no outline of its own is laid out within
/// the limit. Without this the placer sizes the board to its parts and the
/// limit is only checked afterwards, after every repair has been spent on a
/// board that was never going to fit. A target (`size about`) leaves the
/// board to size itself: it may outgrow the target.
fn outline_from_size_limit(board: &mut Board) {
    if board.outline.is_some() {
        return;
    }
    let Some(size) = board
        .requirements
        .as_ref()
        .and_then(|requirements| requirements.size.as_ref())
        .filter(|size| !size.target)
    else {
        return;
    };
    board.outline = Some(BoardOutline {
        width: size.width,
        height: size.height,
        reason: Some("the size limit in the requirements".to_string()),
        shape: BoardOutlineShape::Rect,
        source_span: size.source_span,
    });
}

fn anchor_reset_buttons(components: &mut [Component], nets: &[Net]) {
    use synth_registry::PinCapability;

    let is_control_pin = |component: &Component, pin: PinId| -> bool {
        component.part.as_ref().is_some_and(|part| {
            part.pins.get(pin.0 as usize).is_some_and(|p| {
                p.capabilities
                    .iter()
                    .any(|c| matches!(c, PinCapability::Reset | PinCapability::BootMode))
            })
        })
    };
    let find_mcu = |components: &[Component], net: &Net, skip: ComponentId| -> Option<usize> {
        net.endpoints.iter().find_map(|e| {
            let index = components.iter().position(|c| c.id == e.component)?;
            (e.component != skip
                && matches!(components[index].kind.as_str(), "mcu" | "processor")
                && is_control_pin(&components[index], e.pin))
            .then_some(index)
        })
    };

    let mut anchors: Vec<(usize, String)> = Vec::new();
    for (switch_index, switch) in components.iter().enumerate() {
        if switch.kind != "switch" {
            continue;
        }
        let mut found: Option<usize> = None;
        'nets: for net in nets
            .iter()
            .filter(|n| n.endpoints.iter().any(|e| e.component == switch.id))
        {
            if let Some(mcu) = find_mcu(components, net, switch.id) {
                found = Some(mcu);
                break 'nets;
            }
            // One series resistor away: the other side of a two-pin resistor
            // sharing this net.
            for endpoint in &net.endpoints {
                let Some(resistor) = components.iter().find(|c| c.id == endpoint.component) else {
                    continue;
                };
                if resistor.kind != "resistor" || resistor.id == switch.id {
                    continue;
                }
                for other in nets
                    .iter()
                    .filter(|n| n.id != net.id)
                    .filter(|n| n.endpoints.iter().any(|e| e.component == resistor.id))
                {
                    if let Some(mcu) = find_mcu(components, other, resistor.id) {
                        found = Some(mcu);
                        break 'nets;
                    }
                }
            }
        }
        if let Some(mcu) = found {
            anchors.push((switch_index, components[mcu].refdes.clone()));
        }
    }

    for (index, mcu_refdes) in anchors {
        // Only a hint the author wrote. A button with none is left where the
        // placer puts it: anchoring those was measured and moves routability
        // both ways (hard broke env_logger, soft broke sensor_logger).
        let Some(hint) = components[index].placement_hint.as_mut() else {
            continue;
        };
        if hint.priority == crate::PlacementPriority::Hard {
            continue;
        }
        hint.near = Some(mcu_refdes);
        hint.priority = crate::PlacementPriority::Hard;
    }
}

/// Copper layer names a board of `count` layers has, outer first.
///
/// KiCad's own naming: the two outer layers always exist, and the inner ones
/// are numbered from the top. A count below two has no copper to name.
fn copper_layer_names(count: u32) -> Vec<String> {
    if count < 2 {
        return Vec::new();
    }
    let mut names = vec!["F.Cu".to_string()];
    for inner in 1..count.saturating_sub(1) {
        names.push(format!("In{inner}.Cu"));
    }
    names.push("B.Cu".to_string());
    names
}

struct LowerCtx<'a> {
    file: &'a str,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> LowerCtx<'a> {
    fn new(file: &'a str) -> Self {
        Self {
            file,
            diagnostics: Vec::new(),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower_component(
        &mut self,
        decl: &ComponentDeclAst,
        registry: &Registry,
        next_index: usize,
        group: Option<&str>,
        sheet: Option<&str>,
    ) -> Component {
        let part_id = decl.part.as_deref().unwrap_or("");
        let mut part = registry.lookup(part_id).cloned();
        // Per-instance sourcing overrides the (shared) registry part's.
        if let Some(part) = part.as_mut() {
            if let Some(v) = decl.properties.get("lcsc_pn") {
                part.lcsc_pn = Some(v.clone());
            }
            if let Some(v) = decl.properties.get("mpn") {
                part.mpn = Some(v.clone());
            }
        }

        if let Some(obsolete) = part.as_ref().filter(|p| p.lifecycle == Lifecycle::Obsolete) {
            // Selecting an obsolete entry must not silently use a stale pin
            // model. Name the live replacement; the issue asks for an explicit
            // migration rather than a quiet fallback.
            let replacement = if obsolete.substitutes.is_empty() {
                "a supported replacement".to_string()
            } else {
                format!(
                    "`{}`",
                    obsolete
                        .substitutes
                        .iter()
                        .map(synth_registry::PartId::as_str)
                        .collect::<Vec<_>>()
                        .join("`, `")
                )
            };
            self.diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-COMP-005",
                    Severity::Error,
                    "obsolete registry part",
                )
                .location(Location::from_span(self.file.to_string(), decl.span))
                .expected(format!(
                    "a live part; migrate {} to {replacement}",
                    decl.refdes
                ))
                .found(format!("`{part_id}` is marked obsolete in the registry"))
                .message(format!(
                    "`{part_id}` is obsolete and must not be used for a new design. \
                     Replace it with {replacement} and re-check the pin map."
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-005")
                .build(),
            );
        }

        if part.is_none() {
            let mut b = DiagnosticBuilder::new("E-SYNTH-COMP-001", Severity::Error, "unknown part")
                .location(Location::from_span(self.file.to_string(), decl.span))
                .expected("a part id present in the registry")
                .found(format!(
                    "`{part_id}` not found in registry (for {})",
                    describe_decl(&decl.refdes, group)
                ))
                .message(format!(
                    "`{part_id}` is not in the registry. Author it instead of guessing pins: \
                     `synth part stub {part_id} --pins <N>` writes a skeleton into the Tier-2 \
                     registry (all pins `required = false`), then fill in the real pinout from \
                     the datasheet — or use the `synth_author_part` MCP tool."
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-001");
            for suggestion in suggest_similar_parts(part_id, registry) {
                b = b.suggested_fix(Patch {
                    confidence: 0.5,
                    rationale: Some(format!("did you mean `{suggestion}`?")),
                    patch_consequence_preview: None,
                    kind: PatchKind::ReplaceRange {
                        range: decl.span,
                        replacement: format!(
                            "component {}: {} \"{suggestion}\"",
                            decl.refdes, decl.kind,
                        ),
                    },
                });
            }
            // Unknown-part design loop (§18.8.4): the part id itself
            // isn't a text-editable fix, so offer the registry-growth
            // path as tool-call actions instead — search first, import
            // if a source match turns up, else fall back to a stub the
            // agent fills from a datasheet.
            b = b
                .suggested_action(SuggestedAction::SearchRegistryWeb {
                    query: part_id.to_string(),
                })
                .suggested_action(SuggestedAction::ImportPartStub {
                    part_id: part_id.to_string(),
                })
                .suggested_action(SuggestedAction::CreatePartStub {
                    part_id: part_id.to_string(),
                });
            self.diagnostics.push(b.build());
        }

        let placement_hint = decl
            .placement_hint
            .as_ref()
            .map(|h| self.lower_placement_hint(h));
        let escape = decl.escape.as_ref().map(|e| self.lower_escape(e));

        Component {
            id: ComponentId(next_index as u32),
            refdes: decl.refdes.clone(),
            kind: decl.kind.clone(),
            part,
            value: decl.value.clone(),
            dnp: decl.dnp,
            properties: decl.properties.clone(),
            placement_hint,
            escape,
            group: group.map(str::to_string),
            sheet: sheet.map(str::to_string),
            source_span: decl.span,
        }
    }

    /// Collect the board's design variants, checking each listed refdes
    /// against the final component set. Duplicate variant names
    /// (`E-SYNTH-VARIANT-001`) and unknown refdes
    /// (`E-SYNTH-VARIANT-002`) are reported; a variant with no valid
    /// override is dropped so it never reaches the export.
    fn lower_variants(
        &mut self,
        statements: &[StatementAst],
        refdes_index: &HashMap<String, ComponentId>,
    ) -> Vec<Variant> {
        let mut decls = Vec::new();
        collect_variant_decls(statements, &mut decls);
        let mut out = Vec::new();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for decl in decls {
            if !seen.insert(decl.name.as_str()) {
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-VARIANT-001",
                        Severity::Error,
                        "duplicate variant name",
                    )
                    .location(Location::from_span(self.file.to_string(), decl.span))
                    .expected("each variant to have a unique name")
                    .found(format!("variant `{}` declared more than once", decl.name))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-VARIANT-001")
                    .build(),
                );
                continue;
            }
            let mut dnp: Vec<String> = Vec::new();
            for refdes in &decl.dnp {
                if !refdes_index.contains_key(refdes.as_str()) {
                    self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-VARIANT-002",
                            Severity::Error,
                            "variant names an unknown component",
                        )
                        .location(Location::from_span(self.file.to_string(), decl.span))
                        .expected(format!(
                            "`{refdes}` to be declared with a `component` statement"
                        ))
                        .found(format!(
                            "variant `{}` marks undeclared refdes `{refdes}` do-not-populate",
                            decl.name
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-VARIANT-002")
                        .build(),
                    );
                    continue;
                }
                if !dnp.contains(refdes) {
                    dnp.push(refdes.clone());
                }
            }
            out.push(Variant {
                name: decl.name.clone(),
                description: decl.description.clone(),
                dnp,
            });
        }
        out
    }

    /// Lower a `group` header into its region record (Phase D1):
    /// display title, box colour, and pinned page quadrant.
    fn lower_group(&mut self, g: &synth_ast::GroupStmt) -> crate::board::Group {
        use synth_ast::GroupAttr;
        let mut title: Option<String> = None;
        let mut color: Option<[u8; 3]> = None;
        let mut region: Option<PlacementRegion> = None;
        for attr in &g.attrs {
            match attr {
                GroupAttr::Title(t) => title = Some(t.clone()),
                GroupAttr::Color(hex) => match parse_hex_color(hex) {
                    Some(rgb) => color = Some(rgb),
                    None => self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-NAME-011",
                            Severity::Warning,
                            "invalid group color",
                        )
                        .location(Location::from_span(self.file.to_string(), g.span))
                        .expected("a six-digit hex colour, e.g. \"#c2410c\"")
                        .found(format!("\"{hex}\""))
                        .message(format!(
                            "group `{}` colour `{hex}` is not `#rrggbb`; the region \
                             keeps its default palette hue",
                            g.name
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-011")
                        .build(),
                    ),
                },
                GroupAttr::Region(name) => match parse_region(name) {
                    Some(r) => region = Some(r),
                    None => self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "W-SYNTH-HINT-001",
                            Severity::Warning,
                            "unknown placement region",
                        )
                        .location(Location::from_span(self.file.to_string(), g.span))
                        .expected(
                            "one of: top_left, top_right, bottom_left, bottom_right, centre, \
                             top_edge, bottom_edge, left_edge, right_edge",
                        )
                        .found(format!("`{name}`"))
                        .message(format!(
                            "group `{}` pins to unknown region `{name}`; the region keeps \
                             its natural packing position",
                            g.name
                        ))
                        .explanation_url("synth.docs/diagnostics/W-SYNTH-HINT-001")
                        .build(),
                    ),
                },
                _ => {}
            }
        }
        crate::board::Group {
            name: g.name.clone(),
            title,
            color,
            region,
            source_span: g.span,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower_netclass(&mut self, n: &NetclassStmt) -> NetClass {
        use synth_ast::NetclassAttr;
        let mut trace_width: Option<Length> = None;
        let mut clearance: Option<Length> = None;
        let mut color: Option<[u8; 3]> = None;
        let mut impedance: Option<Impedance> = None;
        let mut current: Option<Current> = None;
        let mut via_diameter: Option<Length> = None;
        let mut via_drill: Option<Length> = None;
        let mut plane = false;
        let mut plane_layers: Vec<String> = Vec::new();
        let mut max_length: Option<Length> = None;
        let mut max_skew: Option<Length> = None;
        let mut edge_rate: Option<EdgeRate> = None;
        let mut layers: Vec<String> = Vec::new();
        let mut voltage: Option<Voltage> = None;
        let mut protected: Option<bool> = None;
        let mut target_length: Option<Length> = None;
        let mut length_reference: Option<String> = None;
        for attr in &n.attrs {
            match attr {
                NetclassAttr::TraceWidth(v) => match Length::try_from(v) {
                    Ok(l) => trace_width = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass trace_width"),
                },
                NetclassAttr::Clearance(v) => match Length::try_from(v) {
                    Ok(l) => clearance = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass clearance"),
                },
                NetclassAttr::Impedance(v) => match Impedance::try_from(v) {
                    Ok(i) => impedance = Some(i),
                    Err(e) => self.emit_unit_error(&e, "netclass impedance"),
                },
                NetclassAttr::Current(v) => match Current::try_from(v) {
                    Ok(c) => current = Some(c),
                    Err(e) => self.emit_unit_error(&e, "netclass current"),
                },
                NetclassAttr::ViaDiameter(v) => match Length::try_from(v) {
                    Ok(l) => via_diameter = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass via_diameter"),
                },
                NetclassAttr::ViaDrill(v) => match Length::try_from(v) {
                    Ok(l) => via_drill = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass via_drill"),
                },
                NetclassAttr::Plane => plane = true,
                NetclassAttr::PlaneOn { layers: names } => {
                    plane = true;
                    for name in names {
                        if !plane_layers.contains(name) {
                            plane_layers.push(name.clone());
                        }
                    }
                }
                NetclassAttr::MaxLength(v) => match Length::try_from(v) {
                    Ok(l) => max_length = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass max_length"),
                },
                NetclassAttr::MaxSkew(v) => match Length::try_from(v) {
                    Ok(l) => max_skew = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass max_skew"),
                },
                // The parser accepts only `slow`/`fast`, so this is a
                // belt-and-braces fallback to the unknown (fast) default.
                NetclassAttr::EdgeRate { rate, .. } => edge_rate = EdgeRate::parse(rate),
                NetclassAttr::Voltage(v) => match Voltage::try_from(v) {
                    Ok(volts) => voltage = Some(volts),
                    Err(e) => self.emit_unit_error(&e, "netclass voltage"),
                },
                NetclassAttr::Protection { protected: p } => protected = Some(*p),
                NetclassAttr::TargetLength(v) => match Length::try_from(v) {
                    Ok(l) => target_length = Some(l),
                    Err(e) => self.emit_unit_error(&e, "netclass target_length"),
                },
                NetclassAttr::Reference(net) => length_reference = Some(net.clone()),
                NetclassAttr::Layers { layers: names } => {
                    for name in names {
                        if !layers.contains(name) {
                            layers.push(name.clone());
                        }
                    }
                }
                NetclassAttr::Color(hex) => match parse_hex_color(hex) {
                    Some(rgb) => color = Some(rgb),
                    None => self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-NAME-011",
                            Severity::Warning,
                            "invalid netclass color",
                        )
                        .location(Location::from_span(self.file.to_string(), n.span))
                        .expected("a six-digit hex colour, e.g. \"#c2410c\"")
                        .found(format!("\"{hex}\""))
                        .message(format!(
                            "netclass `{}` colour `{hex}` is not `#rrggbb`; the class \
                             keeps its default palette hue",
                            n.name
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-011")
                        .build(),
                    ),
                },
                // Non-exhaustive enum: future attrs reach here as a
                // no-op until lowering learns about them.
                _ => {}
            }
        }
        NetClass {
            name: n.name.clone(),
            trace_width,
            clearance,
            color,
            impedance,
            current,
            via_diameter,
            via_drill,
            plane,
            plane_layers,
            max_length,
            max_skew,
            edge_rate,
            layers,
            voltage,
            protected,
            target_length,
            length_reference,
            source_span: n.span,
        }
    }

    fn lower_placement_hint(
        &mut self,
        ast: &synth_ast::PlacementHintAst,
    ) -> crate::board::PlacementConstraint {
        let mut c = crate::board::PlacementConstraint::default();
        for attr in &ast.attrs {
            match attr {
                synth_ast::PlacementHintAttr::Region(s, span) => {
                    if let Some(r) = parse_region(s) {
                        c.region = Some(r);
                    } else {
                        self.emit_hint_warning(
                            "W-SYNTH-HINT-001",
                            "unknown placement region",
                            "one of: top_left, top_right, bottom_left, bottom_right, centre, top_edge, bottom_edge, left_edge, right_edge",
                            format!("`{s}`"),
                            *span,
                        );
                    }
                }
                synth_ast::PlacementHintAttr::Edge(s, span) => {
                    if let Some(e) = parse_edge(s) {
                        c.edge = Some(e);
                    } else {
                        self.emit_hint_warning(
                            "W-SYNTH-HINT-001",
                            "unknown placement edge",
                            "one of: top, bottom, left, right",
                            format!("`{s}`"),
                            *span,
                        );
                    }
                }
                synth_ast::PlacementHintAttr::Near(s, _) => {
                    c.near = Some(s.clone());
                }
                synth_ast::PlacementHintAttr::Side(s, span) => {
                    if let Some(side) = parse_side(s) {
                        c.side = Some(side);
                    } else {
                        self.emit_hint_warning(
                            "W-SYNTH-HINT-001",
                            "unknown placement side",
                            "one of: above, below, left, right",
                            format!("`{s}`"),
                            *span,
                        );
                    }
                }
                synth_ast::PlacementHintAttr::Priority(s, span) => {
                    match s.to_lowercase().as_str() {
                        "hard" => c.priority = crate::board::PlacementPriority::Hard,
                        "soft" => c.priority = crate::board::PlacementPriority::Soft,
                        _ => {
                            self.emit_hint_warning(
                                "W-SYNTH-HINT-001",
                                "unknown placement priority",
                                "one of: hard, soft",
                                format!("`{s}`"),
                                *span,
                            );
                            c.priority = crate::board::PlacementPriority::Soft;
                        }
                    }
                }
            }
        }
        c
    }

    fn emit_hint_warning(
        &mut self,
        code: &str,
        title: &str,
        expected: &str,
        found: String,
        span: synth_diagnostics::Span,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(code, Severity::Warning, title)
                .location(Location::from_span(self.file.to_string(), span))
                .expected(expected)
                .found(found)
                .explanation_url(format!("synth.docs/diagnostics/{code}"))
                .build(),
        );
    }

    /// Lower `diff_pair` statements and resolve each leg to its
    /// real net when the leg names a declared net (`net "USB_DP"` /
    /// `connect … as "USB_DP"`). Unresolved legs keep `None` and
    /// validation falls back to endpoint-name matching for legacy
    /// designs without named nets.
    fn lower_diff_pairs(&mut self, stmts: &[DiffPairStmt], nets: &[Net]) -> Vec<DiffPair> {
        let name_to_id: HashMap<&str, NetId> =
            nets.iter().map(|n| (n.name.as_str(), n.id)).collect();
        let mut out = Vec::with_capacity(stmts.len());
        for d in stmts {
            let mut dp = self.lower_diff_pair(d);
            dp.positive_net = name_to_id.get(d.pos.as_str()).copied();
            dp.negative_net = name_to_id.get(d.neg.as_str()).copied();
            out.push(dp);
        }
        out
    }

    fn lower_diff_pair(&mut self, d: &DiffPairStmt) -> DiffPair {
        let mut impedance: Option<Impedance> = None;
        let mut max_skew: Option<Length> = None;
        let mut couple: Option<Couple> = None;
        for attr in &d.attrs {
            match attr {
                DiffPairAttr::Impedance(v) => match Impedance::try_from(v) {
                    Ok(z) => impedance = Some(z),
                    Err(e) => self.emit_unit_error(&e, "impedance"),
                },
                DiffPairAttr::MaxSkew(v) => match Length::try_from(v) {
                    Ok(l) => max_skew = Some(l),
                    Err(e) => self.emit_unit_error(&e, "max_skew"),
                },
                DiffPairAttr::Couple { mode, span } => match Couple::parse(mode) {
                    Some(c) => couple = Some(c),
                    None => {
                        // No generic diagnostic channel here; a rejected
                        // mode falls back to `loose`, which is the safe
                        // direction (it never refuses to route).
                        let _ = span;
                    }
                },
                // The AST enum is `#[non_exhaustive]`; an attribute this
                // version does not know is ignored rather than fatal.
                _ => {}
            }
        }
        DiffPair {
            positive: d.pos.clone(),
            negative: d.neg.clone(),
            // Resolved to real nets by the caller (`lower`) once the
            // net table exists; `None` until then.
            positive_net: None,
            negative_net: None,
            impedance,
            max_skew,
            couple,
            source_span: d.span,
        }
    }

    /// Lower a declared board outline, rectangle or shaped. A dimension
    /// with the wrong unit is reported here; the parser already rejected a
    /// non-positive literal. `width`/`height` always carry the shape's
    /// bounding box so rectangle-era consumers keep working.
    #[allow(clippy::too_many_lines)] // one arm per outline shape
    fn lower_outline(&mut self, st: &OutlineStmt) -> Option<BoardOutline> {
        let mut length = |value: &ValueWithUnit, side: &str| -> Option<Length> {
            match Length::try_from(value) {
                Ok(length) => Some(length),
                Err(e) => {
                    self.emit_unit_error(&e, side);
                    None
                }
            }
        };
        let (width, height, shape) = match &st.kind {
            OutlineKindAst::Rect { width, height } => (
                length(width, "outline width")?,
                length(height, "outline height")?,
                BoardOutlineShape::Rect,
            ),
            OutlineKindAst::Circle { diameter } => {
                let diameter = length(diameter, "outline diameter")?;
                (diameter, diameter, BoardOutlineShape::Circle { diameter })
            }
            OutlineKindAst::RoundedRect {
                width,
                height,
                radius,
            } => {
                let width = length(width, "outline width")?;
                let height = length(height, "outline height")?;
                let radius = length(radius, "outline corner radius")?;
                if radius.0 * 2 > width.0.min(height.0) {
                    self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-BOARD-011",
                            Severity::Error,
                            "rounded_rect corner radius is too large",
                        )
                        .location(Location::from_span(self.file.to_string(), st.span))
                        .expected("a corner radius at most half the smaller outline side")
                        .found(format!(
                            "radius {} mm on a {} x {} mm outline",
                            radius.to_mm(),
                            width.to_mm(),
                            height.to_mm()
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-011")
                        .build(),
                    );
                    return None;
                }
                (width, height, BoardOutlineShape::RoundedRect { radius })
            }
            OutlineKindAst::Polygon { points } => {
                let mut converted = Vec::with_capacity(points.len());
                for (x, y) in points {
                    converted.push((
                        length(x, "outline polygon x")?,
                        length(y, "outline polygon y")?,
                    ));
                }
                // Structural checks a fab would reject anyway: at least
                // three distinct vertices and a non-zero enclosed area.
                let distinct: std::collections::BTreeSet<(i64, i64)> =
                    converted.iter().map(|(x, y)| (x.0, y.0)).collect();
                let area2: i128 = converted
                    .iter()
                    .enumerate()
                    .map(|(i, (x, y))| {
                        let (nx, ny) = converted[(i + 1) % converted.len()];
                        i128::from(x.0) * i128::from(ny.0) - i128::from(nx.0) * i128::from(y.0)
                    })
                    .sum();
                if distinct.len() < 3 || area2 == 0 {
                    self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-BOARD-012",
                            Severity::Error,
                            "polygon outline is degenerate",
                        )
                        .location(Location::from_span(self.file.to_string(), st.span))
                        .expected(
                            "at least three distinct vertices enclosing an area, \
                             e.g. `outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`",
                        )
                        .found(format!(
                            "{} distinct vertices, enclosed area {}",
                            distinct.len(),
                            if area2 == 0 { "zero" } else { "non-zero" }
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-012")
                        .build(),
                    );
                    return None;
                }
                let min_x = converted.iter().map(|(x, _)| x.0).min().unwrap_or(0);
                let min_y = converted.iter().map(|(_, y)| y.0).min().unwrap_or(0);
                let max_x = converted.iter().map(|(x, _)| x.0).max().unwrap_or(0);
                let max_y = converted.iter().map(|(_, y)| y.0).max().unwrap_or(0);
                if max_x <= min_x || max_y <= min_y {
                    self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-BOARD-012",
                            Severity::Error,
                            "polygon outline is degenerate",
                        )
                        .location(Location::from_span(self.file.to_string(), st.span))
                        .expected("a polygon outline with a width and a height")
                        .found("a polygon outline with no width or height")
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-012")
                        .build(),
                    );
                    return None;
                }
                // Vertices are normalised to the bounding box's origin, the
                // same board origin a rectangle's corner sits at, so the
                // placer's canvas and the exported Edge.Cuts agree.
                let normalised: Vec<(Length, Length)> = converted
                    .iter()
                    .map(|(x, y)| (Length(x.0 - min_x), Length(y.0 - min_y)))
                    .collect();
                (
                    Length(max_x - min_x),
                    Length(max_y - min_y),
                    BoardOutlineShape::Polygon { points: normalised },
                )
            }
            // A shape this build does not know: no outline is better than
            // a rectangle the author never asked for.
            _ => return None,
        };
        Some(BoardOutline {
            width,
            height,
            reason: st.reason.clone(),
            shape,
            source_span: st.span,
        })
    }

    fn lower_stackup(&mut self, st: &StackupStmt) -> Stackup {
        let mut layers = Vec::new();
        for layer in &st.layers {
            match layer {
                StackupLayerAst::Copper {
                    thickness, span, ..
                } => match Length::try_from(thickness) {
                    Ok(thickness) => layers.push(StackupLayer::Copper {
                        thickness,
                        source_span: *span,
                    }),
                    Err(e) => self.emit_unit_error(&e, "stackup copper thickness"),
                },
                StackupLayerAst::Insulator {
                    thickness,
                    er,
                    material,
                    span,
                } => {
                    let thickness = match Length::try_from(thickness) {
                        Ok(l) => l,
                        Err(e) => {
                            self.emit_unit_error(&e, "stackup insulator thickness");
                            continue;
                        }
                    };
                    let Some(er) = DielectricConstant::parse(er) else {
                        let e = ConversionError::InvalidLiteral {
                            literal: er.clone(),
                            span: *span,
                        };
                        self.emit_unit_error(&e, "stackup insulator er");
                        continue;
                    };
                    layers.push(StackupLayer::Insulator {
                        thickness,
                        er,
                        material: material.clone(),
                        source_span: *span,
                    });
                }
                // Non-exhaustive enum: future layer kinds are skipped until
                // lowering learns about them.
                _ => {}
            }
        }
        Stackup {
            layers,
            source_span: st.span,
        }
    }

    fn lower_keepout(&mut self, k: &KeepoutStmt) -> Keepout {
        let mut radius: Option<Length> = None;
        let mut anchor: Option<String> = None;
        let mut at: Option<(Length, Length)> = None;
        let mut layers: Vec<String> = Vec::new();
        let mut allowed_nets: Vec<String> = Vec::new();
        for attr in &k.attrs {
            match attr {
                KeepoutAttr::Radius(v) => match Length::try_from(v) {
                    Ok(l) => radius = Some(l),
                    Err(e) => self.emit_unit_error(&e, "keepout radius"),
                },
                KeepoutAttr::Anchor { component, .. } => anchor = Some(component.clone()),
                KeepoutAttr::At { x, y } => {
                    let x = Length::try_from(x);
                    let y = Length::try_from(y);
                    match (x, y) {
                        (Ok(x), Ok(y)) => at = Some((x, y)),
                        (Err(e), _) | (_, Err(e)) => self.emit_unit_error(&e, "keepout at"),
                    }
                }
                KeepoutAttr::Layers(names) => layers.extend(names.iter().cloned()),
                KeepoutAttr::Allow { nets, .. } => allowed_nets.extend(nets.iter().cloned()),
                // Non-exhaustive: a future keepout attribute is ignored here
                // until lowering learns what it means.
                _ => {}
            }
        }
        Keepout {
            name: k.name.clone(),
            radius,
            anchor,
            at,
            layers,
            allowed_nets,
            source_span: k.span,
        }
    }

    /// Build nets by union-find over resolved endpoints, honouring
    /// explicit net names, netclass joins, and declared rail voltages.
    ///
    /// - Every `connect` joins its source with each target; every
    ///   `net`/`power` block joins its listed endpoints.
    /// - Statements naming the same net (`net "X"`, `power "X"`,
    ///   `connect … as "X"`) merge into one net even when they share
    ///   no endpoint.
    /// - Two *different* explicit names shorted together is an error
    ///   (`E-SYNTH-NAME-005`); the first-seen name wins.
    /// - `class "C"` must name a declared netclass
    ///   (`E-SYNTH-NAME-006`); conflicting joins on one net are also
    ///   `E-SYNTH-NAME-006`. The first known class wins.
    /// - Conflicting declared voltages on one net are
    ///   `E-SYNTH-POWER-007`; the first wins.
    /// - Declared names with no endpoints (bare `power "X" 3.3v`)
    ///   still materialize an (empty) named net so later joins and
    ///   power-domain inference see the rail.
    #[allow(clippy::too_many_arguments)]
    fn build_named_nets(
        &mut self,
        connections: &[ConnectionRecord],
        net_decls: &[NetDeclRecord],
        power_decls: &[PowerDeclRecord],
        components: &[Component],
        refdes_index: &HashMap<String, ComponentId>,
        netclasses: &[NetClass],
    ) -> Vec<Net> {
        let EndpointSet {
            endpoints,
            joins,
            assertions,
        } = self.collect_assertions(
            connections,
            net_decls,
            power_decls,
            components,
            refdes_index,
        );

        // Union-find with path compression, then merge members that
        // share an explicit net name even when they share no endpoint
        // (two `net "X"` blocks, or `as "X"` on disjoint connects).
        // Returns member lists in deterministic order (by minimum
        // endpoint index) so output is stable.
        let ordered_groups = union_endpoint_sets(endpoints.len(), &joins, &assertions);

        // Per-group assertions in statement order. Groups are keyed
        // by position in `ordered_groups`; `member_to_root` maps each
        // endpoint index back to its group.
        let mut group_info: HashMap<usize, GroupInfo> = HashMap::new();
        let mut member_to_root: HashMap<usize, usize> = HashMap::new();
        for (gi, members) in ordered_groups.iter().enumerate() {
            for m in members {
                member_to_root.insert(*m, gi);
            }
            group_info.insert(
                gi,
                GroupInfo {
                    members: members.clone(),
                    names: Vec::new(),
                    classes: Vec::new(),
                    voltages: Vec::new(),
                },
            );
        }
        // Name → root for bare declarations (no resolved endpoints)
        // to join, and orphan names (no group at all) to materialize
        // as empty nets, both in statement order.
        let mut name_to_root: HashMap<String, usize> = HashMap::new();
        let mut orphans: Vec<OrphanDecl> = Vec::new();
        let mut orphan_index: HashMap<String, usize> = HashMap::new();
        distribute_assertions(
            &assertions,
            &member_to_root,
            &mut group_info,
            &mut name_to_root,
            &mut orphans,
            &mut orphan_index,
        );

        // Materialize nets in `ordered_groups` order (already
        // deterministic: by minimum endpoint index).
        let known_classes: HashMap<&str, &NetClass> =
            netclasses.iter().map(|nc| (nc.name.as_str(), nc)).collect();

        let mut nets: Vec<Net> = Vec::new();

        for (idx, members) in ordered_groups.iter().enumerate() {
            let info = group_info
                .get(&member_to_root[&members[0]])
                .expect("group exists");
            nets.push(self.materialize_group(info, idx, &endpoints, &known_classes));
        }

        // Orphan names — declared (`power "X" 3.3v`, or blocks whose
        // endpoints all failed resolution) but with no populated net
        // to join — materialize as empty named nets in first-seen
        // order, with the same join diagnostics as populated nets.
        for orphan in &orphans {
            let (netclass, voltage) = self.resolve_joins(
                &orphan.name,
                &orphan.classes,
                &orphan.voltages,
                &known_classes,
            );
            let id = NetId(nets.len() as u32);
            nets.push(Net {
                id,
                name: orphan.name.clone(),
                auto_named: false,
                endpoints: Vec::new(),
                netclass,
                voltage,
            });
        }

        nets
    }

    /// Materialize one union-find group as a [`Net`]: emit the
    /// conflicting-names error (`E-SYNTH-NAME-005`) when distinct
    /// explicit names were shorted together (first-seen wins), then
    /// resolve the class/voltage joins. Unnamed groups keep the
    /// legacy `net_<idx>` auto-name.
    fn materialize_group(
        &mut self,
        info: &GroupInfo,
        idx: usize,
        endpoints: &[(ComponentId, PinId, Span)],
        known_classes: &HashMap<&str, &NetClass>,
    ) -> Net {
        let mut distinct_names: Vec<(String, Span)> = Vec::new();
        for (n, s) in &info.names {
            if !distinct_names.iter().any(|(m, _)| m == n) {
                distinct_names.push((n.clone(), *s));
            }
        }
        if distinct_names.len() > 1 {
            // A pin can only serve one peripheral function at a time.
            // When the shorted names are *function* names from different
            // protocols (`I2C1_SCL` and `UART1_TX`), that is the pin-mux
            // mistake — report it at the shared pin, and leave
            // `E-SYNTH-NAME-005` for the non-function case so exactly
            // one of the two fires.
            let mut functions: Vec<PinCapability> = Vec::new();
            for (n, _) in &distinct_names {
                if let Some(f) = PinCapability::from_net_name(n)
                    && !functions.contains(&f)
                {
                    functions.push(f);
                }
            }
            if functions.len() > 1 {
                let fn_list = functions
                    .iter()
                    .map(|f| format!("`{}`", f.canonical_name()))
                    .collect::<Vec<_>>()
                    .join(" and ");
                let pin_span = info
                    .members
                    .first()
                    .map_or(distinct_names[1].1, |m| endpoints[*m].2);
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-PINMUX-001",
                        Severity::Error,
                        "one pin asked to carry two functions",
                    )
                    .location(Location::from_span(self.file.to_string(), pin_span))
                    .expected("the pin to carry a single peripheral function")
                    .found(format!("{fn_list} shorted onto the same pin"))
                    .message(format!(
                        "this pin is shared by two function nets ({fn_list}); a pin can only \
                         serve one peripheral function at a time — route one of them to a \
                         different pin, or split the nets"
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-PINMUX-001")
                    .build(),
                );
            } else {
                let first = &distinct_names[0].0;
                for (other, span) in distinct_names.iter().skip(1) {
                    self.diagnostics.push(
                        DiagnosticBuilder::new(
                            "E-SYNTH-NAME-005",
                            Severity::Error,
                            "conflicting net names shorted together",
                        )
                        .location(Location::from_span(self.file.to_string(), *span))
                        .expected(format!("endpoints of net `{first}` only"))
                        .found(format!("net `{other}` shorted to net `{first}`"))
                        .message(format!(
                            "net `{other}` is shorted to net `{first}` by shared endpoints; give \
                             the connection one name (rename one side) or split the nets"
                        ))
                        .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-005")
                        .build(),
                    );
                }
            }
        }
        let name = distinct_names
            .first()
            .map_or_else(|| format!("net_{idx}"), |(n, _)| n.clone());
        let auto_named = distinct_names.is_empty();

        let (netclass, voltage) =
            self.resolve_joins(&name, &info.classes, &info.voltages, known_classes);

        let id = NetId(idx as u32);
        let ir_endpoints = info
            .members
            .iter()
            .map(|i| {
                let (c, p, span) = endpoints[*i];
                NetEndpoint {
                    component: c,
                    pin: p,
                    source_span: span,
                }
            })
            .collect();
        Net {
            id,
            name,
            auto_named,
            endpoints: ir_endpoints,
            netclass,
            voltage,
        }
    }

    /// Resolve every endpoint of every `connect` / `net` / `power`
    /// statement to `(ComponentId, PinId)`, intern them, and record
    /// the joins plus the per-statement name/class/voltage
    /// assertions. Endpoints that fail resolution are dropped (with
    /// a diagnostic) and do not participate in net construction.
    fn collect_assertions(
        &mut self,
        connections: &[ConnectionRecord],
        net_decls: &[NetDeclRecord],
        power_decls: &[PowerDeclRecord],
        components: &[Component],
        refdes_index: &HashMap<String, ComponentId>,
    ) -> EndpointSet {
        // Each endpoint is keyed by (ComponentId, PinId).
        let mut endpoints: Vec<(ComponentId, PinId, Span)> = Vec::new();
        let mut endpoint_index: HashMap<(ComponentId, PinId), usize> = HashMap::new();
        let mut joins: Vec<(usize, usize)> = Vec::new();

        // Per-statement name/class/voltage assertions, in statement
        // order (see [`Assertion`]).
        let mut assertions: Vec<Assertion> = Vec::new();

        for c in connections {
            // A `"NAME"` endpoint (module-port/bus bindings lowered by
            // `modules.rs`) is a reference to a *named* net, not a pin:
            // it contributes a name that merges this statement's group
            // with every other group of the same name (see
            // `union_endpoint_sets`), exactly like `as "NAME"`.
            let mut names: Vec<String> = c.net_name.clone().into_iter().collect();
            let mut members: Vec<usize> = Vec::new();
            let mut from_failed = false;
            if let Some(name) = net_endpoint_name(&c.from) {
                names.push(name);
            } else {
                match self.resolve_endpoint(&c.from, components, refdes_index) {
                    Some(f) => {
                        members.push(intern_endpoint(&f, &mut endpoints, &mut endpoint_index));
                    }
                    None => from_failed = true,
                }
            }
            // Targets join the source (or, when the source is a bare net
            // name, the first resolved target) and any `"NAME"` targets
            // contribute their name.
            let chain_root = members.first().copied();
            let targets = self.resolve_endpoint_list(
                &c.tos,
                chain_root,
                &mut names,
                components,
                refdes_index,
                &mut endpoints,
                &mut endpoint_index,
                &mut joins,
            );
            members.extend(targets);
            // Nothing resolved and no name to anchor: the source already
            // reported its own error, and the targets above were still
            // visited so their typos are not masked.
            if from_failed && members.is_empty() && names.is_empty() {
                continue;
            }
            assertions.push(Assertion {
                members,
                names,
                classes: c.netclass.clone().into_iter().collect(),
                voltages: Vec::new(),
                span: c.span,
            });
        }

        for n in net_decls {
            let mut names = vec![n.name.clone()];
            let members = self.resolve_endpoint_list(
                &n.endpoints,
                None,
                &mut names,
                components,
                refdes_index,
                &mut endpoints,
                &mut endpoint_index,
                &mut joins,
            );
            assertions.push(Assertion {
                members,
                names,
                classes: n.netclass.clone().into_iter().collect(),
                voltages: Vec::new(),
                span: n.span,
            });
        }

        for p in power_decls {
            let voltage = match Voltage::try_from(&p.voltage) {
                Ok(v) => Some(v),
                Err(e) => {
                    self.emit_unit_error(&e, "power voltage");
                    None
                }
            };
            let mut names = vec![p.name.clone()];
            let members = self.resolve_endpoint_list(
                &p.endpoints,
                None,
                &mut names,
                components,
                refdes_index,
                &mut endpoints,
                &mut endpoint_index,
                &mut joins,
            );
            assertions.push(Assertion {
                members,
                names,
                classes: p.netclass.clone().into_iter().collect(),
                voltages: voltage.into_iter().collect(),
                span: p.span,
            });
        }

        EndpointSet {
            endpoints,
            joins,
            assertions,
        }
    }

    /// Shared netclass/voltage join resolution for one net: emit
    /// unknown-class (`E-SYNTH-NAME-006`), conflicting-class
    /// (`E-SYNTH-NAME-006`), and conflicting-voltage
    /// (`E-SYNTH-POWER-007`) diagnostics, and return the winning
    /// (netclass, voltage). Used for both populated nets and empty
    /// orphan rails so the two paths cannot drift apart.
    fn resolve_joins(
        &mut self,
        net_name: &str,
        classes: &[(String, Span)],
        voltages: &[(Voltage, Span)],
        known_classes: &HashMap<&str, &NetClass>,
    ) -> (Option<String>, Option<Voltage>) {
        let mut distinct_classes: Vec<(String, Span)> = Vec::new();
        for (c, s) in classes {
            if !distinct_classes.iter().any(|(m, _)| m == c) {
                distinct_classes.push((c.clone(), *s));
            }
        }
        for (class, span) in &distinct_classes {
            if !known_classes.contains_key(class.as_str()) {
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-NAME-006",
                        Severity::Error,
                        "net joined to unknown netclass",
                    )
                    .location(Location::from_span(self.file.to_string(), *span))
                    .expected("a netclass declared with `netclass \"NAME\" { … }`")
                    .found(format!("netclass `{class}` not declared"))
                    .message(format!(
                        "net `{net_name}` joins netclass `{class}`, which is not declared; declare \
                         it with `netclass \"{class}\" {{ … }}` or fix the spelling"
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-006")
                    .build(),
                );
            }
        }
        if distinct_classes
            .iter()
            .filter(|(c, _)| known_classes.contains_key(c.as_str()))
            .count()
            > 1
        {
            let first = distinct_classes
                .iter()
                .find(|(c, _)| known_classes.contains_key(c.as_str()))
                .expect("a known class");
            for (other, span) in &distinct_classes {
                if other == &first.0 || !known_classes.contains_key(other.as_str()) {
                    continue;
                }
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-NAME-006",
                        Severity::Error,
                        "net joined to conflicting netclasses",
                    )
                    .location(Location::from_span(self.file.to_string(), *span))
                    .expected(format!("net `{net_name}` in a single netclass"))
                    .found(format!(
                        "netclasses `{}` and `{other}` both joined",
                        first.0
                    ))
                    .message(format!(
                        "net `{net_name}` joins both netclass `{}` and netclass `{other}`; keep \
                         one `class` clause",
                        first.0
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-006")
                    .build(),
                );
            }
        }
        let netclass = distinct_classes
            .iter()
            .find(|(c, _)| known_classes.contains_key(c.as_str()))
            .map(|(c, _)| c.clone());

        if voltages.len() > 1 {
            let first = voltages[0].0;
            for (other, span) in voltages.iter().skip(1) {
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-POWER-007",
                        Severity::Error,
                        "conflicting rail voltages shorted together",
                    )
                    .location(Location::from_span(self.file.to_string(), *span))
                    .expected(format!(
                        "a single nominal voltage on net `{net_name}` ({} V)",
                        first.to_v()
                    ))
                    .found(format!("{} V shorted to {} V", other.to_v(), first.to_v()))
                    .message(format!(
                        "net `{net_name}` declares both {} V and {} V; rails at different \
                         voltages must not be shorted",
                        first.to_v(),
                        other.to_v()
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-POWER-007")
                    .build(),
                );
            }
        }
        let voltage = voltages.first().map(|(v, _)| *v);
        (netclass, voltage)
    }

    /// Resolve a run of endpoints into member indices, appending any
    /// `"NAME"` references to `names`. Each resolved member joins
    /// `chain_root` when given (so a statement's targets all attach to
    /// its source), otherwise the first resolved member becomes the
    /// root and the rest join it. Unresolvable endpoints are skipped
    /// after `resolve_endpoint` has reported them.
    #[allow(clippy::too_many_arguments)]
    fn resolve_endpoint_list(
        &mut self,
        endpoints_ast: &[EndpointAst],
        chain_root: Option<usize>,
        names: &mut Vec<String>,
        components: &[Component],
        refdes_index: &HashMap<String, ComponentId>,
        endpoints: &mut Vec<(ComponentId, PinId, Span)>,
        endpoint_index: &mut HashMap<(ComponentId, PinId), usize>,
        joins: &mut Vec<(usize, usize)>,
    ) -> Vec<usize> {
        let mut members = Vec::new();
        let mut root = chain_root;
        for ep_ast in endpoints_ast {
            if let Some(name) = net_endpoint_name(ep_ast) {
                names.push(name);
                continue;
            }
            let Some(ep) = self.resolve_endpoint(ep_ast, components, refdes_index) else {
                continue;
            };
            let idx = intern_endpoint(&ep, endpoints, endpoint_index);
            if let Some(r) = root {
                joins.push((r, idx));
            }
            root = Some(idx);
            members.push(idx);
        }
        members
    }

    fn resolve_endpoint(
        &mut self,
        ep: &EndpointAst,
        components: &[Component],
        refdes_index: &HashMap<String, ComponentId>,
    ) -> Option<NetEndpoint> {
        // A `"NAME"` endpoint is a reference to a named net, not a pin.
        // It is handled by the caller (it contributes a net *name*), so
        // there is nothing to resolve here.
        if ep.ref_kind == EndpointRefKind::Net {
            return None;
        }
        let Some(&cid) = refdes_index.get(&ep.component) else {
            self.diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-COMP-004",
                    Severity::Error,
                    "undefined component refdes",
                )
                .location(Location::from_span(self.file.to_string(), ep.span))
                .expected("a refdes declared earlier in the board")
                .found(format!("`{}` not declared", ep.component))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-004")
                .build(),
            );
            return None;
        };
        let comp = &components[cid.0 as usize];
        let Some((pid, _pin)) = comp.find_pin(&ep.pin) else {
            // Either the part failed to resolve (so no pins are known)
            // or the pin name simply doesn't exist on the part. Emit a
            // pin diagnostic in both cases; the unresolved-part case is
            // also already covered by E-SYNTH-COMP-001 emitted at
            // component lowering.
            let mut b =
                DiagnosticBuilder::new("E-SYNTH-COMP-002", Severity::Error, "undefined pin")
                    .location(Location::from_span(self.file.to_string(), ep.span))
                    .expected(comp.part.as_ref().map_or_else(
                        || "part to be resolvable before pin lookup".to_string(),
                        |p| format!("a pin defined on part `{}`", p.id),
                    ))
                    .found(format!(
                        "{} — part has no pin named `{}`",
                        comp.describe_pin(&ep.pin),
                        ep.pin,
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-COMP-002");
            if let Some(part) = comp.part.as_ref() {
                for suggestion in suggest_similar_pins(&ep.pin, part) {
                    b = b.suggested_fix(Patch {
                        confidence: 0.5,
                        rationale: Some(format!("did you mean `{suggestion}`?")),
                        patch_consequence_preview: None,
                        kind: PatchKind::ReplaceRange {
                            range: ep.span,
                            replacement: format!("{}.{suggestion}", ep.component),
                        },
                    });
                }
            }
            self.diagnostics.push(b.build());
            return None;
        };
        Some(NetEndpoint {
            component: cid,
            pin: pid,
            source_span: ep.span,
        })
    }

    /// A second `layers` statement on the board. The first one stands; the
    /// duplicate is reported so the layer count cannot silently change the
    /// copper stack (E-SYNTH-BOARD-007).
    /// `signal` after the layer count names inner layers the board has.
    fn check_signal_layers(&mut self, stmt: &synth_ast::LayersStmt) {
        let copper = copper_layer_names(stmt.count);
        let inner = copper.get(1..copper.len().saturating_sub(1)).unwrap_or(&[]);
        for name in &stmt.signal {
            if !inner.contains(name) {
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-BOARD-009",
                        Severity::Error,
                        "`signal` names a layer that is not an inner layer of the board",
                    )
                    .location(Location::from_span(self.file.to_string(), stmt.span))
                    .expected(format!("one of: {}", inner.join(", ")))
                    .found(format!("`{name}`"))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-009")
                    .build(),
                );
            }
        }
    }

    fn emit_duplicate_layers(&mut self, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-007",
                Severity::Error,
                "duplicate layers statement",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected("a board declares one `layers` statement at most")
            .found(format!(
                "a second `layers` at bytes {}..{}; the first one stands",
                again.byte_start, again.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-007")
            .build(),
        );
    }

    /// A second `manufacturer` statement on the board. The first one stands;
    /// the duplicate is reported so the process floor cannot silently change
    /// (E-SYNTH-BOARD-008).
    fn emit_duplicate_manufacturer(&mut self, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-008",
                Severity::Error,
                "duplicate manufacturer statement",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected("a board declares one `manufacturer` statement at most")
            .found(format!(
                "a second `manufacturer` at bytes {}..{}; the first one stands",
                again.byte_start, again.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-008")
            .build(),
        );
    }

    /// A second `minimum` block. The first one stands (E-SYNTH-BOARD-013).
    fn emit_duplicate_minimum(&mut self, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-013",
                Severity::Error,
                "duplicate minimum statement",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected("a board declares one `minimum` block at most")
            .found("a second `minimum`; the first one stands")
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-013")
            .build(),
        );
    }

    fn lower_minimum(&mut self, m: &synth_ast::MinimumStmt) -> DesignMinimum {
        let mut length = |value: &Option<synth_ast::ValueWithUnit>, what: &str| {
            let read = Length::try_from(value.as_ref()?);
            read.map_err(|e| self.emit_unit_error(&e, what)).ok()
        };
        DesignMinimum {
            trace_width: length(&m.trace_width, "minimum trace_width"),
            clearance: length(&m.clearance, "minimum clearance"),
            via_diameter: length(&m.via_diameter, "minimum via_diameter"),
            via_drill: length(&m.via_drill, "minimum via_drill"),
        }
    }

    /// A second `limits` block. The first one stands (E-SYNTH-BOARD-015).
    fn emit_duplicate_limits(&mut self, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-015",
                Severity::Error,
                "duplicate limits statement",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected("a board declares one `limits` block at most")
            .found("a second `limits`; the first one stands")
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-015")
            .build(),
        );
    }

    /// A second definition of one manufacturer. The first one stands
    /// (E-SYNTH-BOARD-016).
    fn emit_duplicate_manufacturer_def(&mut self, name: &str, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-016",
                Severity::Error,
                "duplicate manufacturer definition",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected("one definition of each manufacturer name")
            .found(format!(
                "a second `manufacturer \"{name}\" {{ … }}`; the first one stands"
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-016")
            .build(),
        );
    }

    /// A second area of one name. The first one stands (E-SYNTH-BOARD-018):
    /// the name is what a rule of the exported board refers to.
    fn emit_duplicate_area(&mut self, name: &str, again: Span) {
        self.diagnostics.push(
            DiagnosticBuilder::new("E-SYNTH-BOARD-018", Severity::Error, "duplicate area name")
                .location(Location::from_span(self.file.to_string(), again))
                .expected("one area of each name")
                .found(format!(
                    "a second `area \"{name}\" {{ … }}`; the first one stands"
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-018")
                .build(),
        );
    }

    /// An `area`: its outline in board coordinates and the limits that hold
    /// inside it. `None` where a vertex is not a length, which is reported,
    /// and for an area the parser found no outline in.
    fn lower_area(&mut self, area: &synth_ast::AreaStmt) -> Option<crate::LimitArea> {
        // The parser has reported an area with no outline.
        if area.points.len() < 3 {
            return None;
        }
        let mut polygon = Vec::with_capacity(area.points.len());
        let mut sound = true;
        for (x, y) in &area.points {
            let mut read = |value| {
                Length::try_from(value)
                    .map_err(|e| self.emit_unit_error(&e, "area polygon vertex"))
                    .ok()
            };
            match (read(x), read(y)) {
                (Some(x), Some(y)) => polygon.push((x, y)),
                _ => sound = false,
            }
        }
        let limits = area
            .limits
            .as_ref()
            .map_or_else(DesignLimits::default, |body| {
                self.lower_limits(body, "area")
            });
        sound.then(|| crate::LimitArea {
            name: area.name.clone(),
            polygon,
            layers: area.layers.clone(),
            limits,
            source_span: area.span,
        })
    }

    /// The limits of a `limits` block or a manufacturer definition. One with
    /// a unit that is not a length is reported and left out, and so is one
    /// that is not greater than zero (E-SYNTH-BOARD-017): a limit of nothing
    /// is no limit, and would pass any copper.
    fn lower_limits(&mut self, body: &synth_ast::LimitsBody, block: &str) -> DesignLimits {
        let mut length = |value: &Option<synth_ast::ValueWithUnit>, name: &str| {
            let value = value.as_ref()?;
            let what = format!("{block} {name}");
            let read = Length::try_from(value)
                .map_err(|e| self.emit_unit_error(&e, &what))
                .ok()?;
            if read.0 > 0 {
                return Some(read);
            }
            self.diagnostics.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-BOARD-017",
                    Severity::Error,
                    "a manufacturing limit must be greater than zero",
                )
                .location(Location::from_span(self.file.to_string(), value.span))
                .expected(format!("`{name}` greater than zero"))
                .found(format!("`{name} {}{}`", value.literal, value.unit.as_str()))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-017")
                .build(),
            );
            None
        };
        DesignLimits {
            min_trace_width: length(&body.min_trace_width, "min_trace_width"),
            min_clearance: length(&body.min_clearance, "min_clearance"),
            min_via_diameter: length(&body.min_via_diameter, "min_via_diameter"),
            min_drill: length(&body.min_drill, "min_drill"),
            min_annular_ring: length(&body.min_annular_ring, "min_annular_ring"),
            min_pth_annular_ring: length(&body.min_pth_annular_ring, "min_pth_annular_ring"),
            min_hole_clearance: length(&body.min_hole_clearance, "min_hole_clearance"),
            min_edge_clearance: length(&body.min_edge_clearance, "min_edge_clearance"),
        }
    }

    /// A net class may not ask for less than the design's own minimum
    /// (E-SYNTH-BOARD-014). A via size it leaves open is at least the minimum.
    fn hold_to_minimum(&mut self, minimum: &DesignMinimum, classes: &mut [NetClass]) {
        for class in classes {
            for (what, asked, floor) in [
                ("trace_width", class.trace_width, minimum.trace_width),
                ("clearance", class.clearance, minimum.clearance),
                ("via_diameter", class.via_diameter, minimum.via_diameter),
                ("via_drill", class.via_drill, minimum.via_drill),
            ] {
                let (Some(asked), Some(floor)) = (asked, floor) else {
                    continue;
                };
                if asked.0 >= floor.0 {
                    continue;
                }
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-BOARD-014",
                        Severity::Error,
                        "net class below the design's own minimum",
                    )
                    .location(Location::from_span(
                        self.file.to_string(),
                        class.source_span,
                    ))
                    .expected(format!("{what} of at least {:.3} mm", floor.to_mm()))
                    .found(format!(
                        "netclass \"{}\" asks for {what} {:.3} mm",
                        class.name,
                        asked.to_mm()
                    ))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-014")
                    .build(),
                );
            }
            let open = |own: Option<Length>, usual: Length, floor: Option<Length>| {
                own.or(floor.filter(|f| f.0 > usual.0))
            };
            class.via_diameter = open(
                class.via_diameter,
                NetClass::DEFAULT_VIA_DIAMETER,
                minimum.via_diameter,
            );
            class.via_drill = open(
                class.via_drill,
                NetClass::DEFAULT_VIA_DRILL,
                minimum.via_drill,
            );
        }
    }

    /// A second `placement` block. The first one stands; the duplicate is
    /// reported so the later block cannot silently replace it.
    fn emit_duplicate_placement(
        &mut self,
        first: synth_diagnostics::Span,
        again: synth_diagnostics::Span,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-PLACE-006",
                Severity::Error,
                "duplicate placement statement",
            )
            .location(Location::from_span(self.file.to_string(), first))
            .expected("a board declares one `placement` block at most")
            .found(format!(
                "a second `placement` at bytes {}..{}; the first one stands",
                again.byte_start, again.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-PLACE-006")
            .build(),
        );
    }

    /// A second `outline` statement on the board. The first one stands; the
    /// duplicate is reported so the design fixes its size instead of the
    /// later statement silently winning (E-SYNTH-BOARD-003).
    /// Lower a `requirements` block. A line that fails its unit or range
    /// check is reported and left out: an unchecked requirement must not
    /// read as a stated one.
    #[allow(clippy::too_many_lines)] // one arm per requirement line
    fn lower_requirements(&mut self, st: &RequirementsStmt) -> Requirements {
        let mut out = Requirements::empty(st.span);
        for item in &st.items {
            match item {
                RequirementAst::Supply {
                    name,
                    min,
                    max,
                    assumed,
                    span,
                } => {
                    let Some((min, max)) = self.requirement_range::<Voltage>(min, max, "supply")
                    else {
                        continue;
                    };
                    if let Some(first) = out.supplies.iter().find(|s| &s.name == name) {
                        let first = first.source_span;
                        self.emit_duplicate_requirement(&format!("supply {name}"), first, *span);
                        continue;
                    }
                    out.supplies.push(SupplyRequirement {
                        name: name.clone(),
                        min,
                        max,
                        assumed: *assumed,
                        source_span: *span,
                    });
                }
                RequirementAst::Ambient {
                    min,
                    max,
                    assumed,
                    span,
                } => {
                    let Some((min, max)) =
                        self.requirement_range::<Temperature>(min, max, "ambient")
                    else {
                        continue;
                    };
                    if let Some(first) = &out.ambient {
                        self.emit_duplicate_requirement("ambient", first.source_span, *span);
                        continue;
                    }
                    out.ambient = Some(AmbientRequirement {
                        min,
                        max,
                        assumed: *assumed,
                        source_span: *span,
                    });
                }
                RequirementAst::Size {
                    width,
                    height,
                    about,
                    assumed,
                    span,
                } => {
                    let (width, height) = match (Length::try_from(width), Length::try_from(height))
                    {
                        (Ok(w), Ok(h)) => (w, h),
                        (Err(e), _) | (_, Err(e)) => {
                            self.emit_unit_error(&e, "size requirement");
                            continue;
                        }
                    };
                    if width.0 <= 0 || height.0 <= 0 {
                        self.emit_bad_requirement_range(
                            "size",
                            *span,
                            "a width and height above zero",
                        );
                        continue;
                    }
                    if let Some(first) = out
                        .size
                        .as_ref()
                        .map(|s| s.source_span)
                        .or(out.size_fit.as_ref().map(|s| s.source_span))
                    {
                        self.emit_duplicate_requirement("size", first, *span);
                        continue;
                    }
                    out.size = Some(SizeRequirement {
                        width,
                        height,
                        target: *about,
                        assumed: *assumed,
                        source_span: *span,
                    });
                }
                RequirementAst::SizeFit { assumed, span } => {
                    if let Some(first) = out
                        .size
                        .as_ref()
                        .map(|s| s.source_span)
                        .or(out.size_fit.as_ref().map(|s| s.source_span))
                    {
                        self.emit_duplicate_requirement("size", first, *span);
                        continue;
                    }
                    out.size_fit = Some(SizeFitRequirement {
                        assumed: *assumed,
                        source_span: *span,
                    });
                }
                RequirementAst::Layers {
                    count,
                    assumed,
                    span,
                } => {
                    if let Some(first) = &out.layers {
                        self.emit_duplicate_requirement("layers", first.source_span, *span);
                        continue;
                    }
                    out.layers = Some(LayersRequirement {
                        count: *count,
                        assumed: *assumed,
                        source_span: *span,
                    });
                }
                RequirementAst::Device {
                    id,
                    kind,
                    part,
                    count,
                    assumed,
                    span,
                } => {
                    if let Some(first) = out.system.iter().find(|r| r.id == *id) {
                        let span0 = first.source_span;
                        self.emit_duplicate_requirement(id, span0, *span);
                        continue;
                    }
                    out.system.push(crate::requirements::SystemRequirement {
                        version: 1,
                        id: id.clone(),
                        assumed: *assumed,
                        source_span: *span,
                        predicate: crate::requirements::SystemPredicate::Device {
                            kind: kind.clone(),
                            parts: part
                                .split('|')
                                .map(str::trim)
                                .filter(|p| !p.is_empty())
                                .map(String::from)
                                .collect(),
                            count: *count,
                        },
                    });
                }
                RequirementAst::Link {
                    id,
                    from,
                    to,
                    assumed,
                    span,
                } => {
                    if let Some(first) = out.system.iter().find(|r| r.id == *id) {
                        let span0 = first.source_span;
                        self.emit_duplicate_requirement(id, span0, *span);
                        continue;
                    }
                    out.system.push(crate::requirements::SystemRequirement {
                        version: 1,
                        id: id.clone(),
                        assumed: *assumed,
                        source_span: *span,
                        predicate: crate::requirements::SystemPredicate::Link {
                            from: from.clone(),
                            to: to.clone(),
                        },
                    });
                }
                RequirementAst::Must {
                    text,
                    assumed,
                    span,
                } => out.musts.push(MustRequirement {
                    text: text.clone(),
                    assumed: *assumed,
                    source_span: *span,
                }),
                // RequirementAst is #[non_exhaustive].
                _ => {}
            }
        }
        out
    }

    /// Convert a `<min> to <max>` pair, reporting a wrong unit or a range
    /// that runs backwards.
    fn requirement_range<T>(
        &mut self,
        min: &ValueWithUnit,
        max: &ValueWithUnit,
        what: &str,
    ) -> Option<(T, T)>
    where
        T: for<'v> TryFrom<&'v ValueWithUnit, Error = ConversionError> + PartialOrd,
    {
        let low = match T::try_from(min) {
            Ok(v) => v,
            Err(e) => {
                self.emit_unit_error(&e, &format!("{what} requirement"));
                return None;
            }
        };
        let high = match T::try_from(max) {
            Ok(v) => v,
            Err(e) => {
                self.emit_unit_error(&e, &format!("{what} requirement"));
                return None;
            }
        };
        if low > high {
            let span = synth_diagnostics::Span::new(min.span.byte_start, max.span.byte_end);
            self.emit_bad_requirement_range(what, span, "the lowest value first: `<min> to <max>`");
            return None;
        }
        Some((low, high))
    }

    fn emit_bad_requirement_range(
        &mut self,
        what: &str,
        span: synth_diagnostics::Span,
        expected: &str,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-REQ-001",
                Severity::Error,
                "requirement range is empty",
            )
            .location(Location::from_span(self.file.to_string(), span))
            .expected(expected.to_string())
            .found(format!("a `{what}` requirement no design could meet"))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-001")
            .build(),
        );
    }

    fn emit_duplicate_requirement(
        &mut self,
        what: &str,
        first: synth_diagnostics::Span,
        again: synth_diagnostics::Span,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-REQ-002",
                Severity::Error,
                "requirement stated twice",
            )
            .location(Location::from_span(self.file.to_string(), again))
            .expected(format!("one `{what}` per board"))
            .found(format!(
                "a second `{what}`; the first one, at bytes {}..{}, stands",
                first.byte_start, first.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-REQ-002")
            .build(),
        );
    }

    fn emit_duplicate_outline(
        &mut self,
        first: synth_diagnostics::Span,
        again: synth_diagnostics::Span,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-BOARD-003",
                Severity::Error,
                "duplicate outline statement",
            )
            .location(Location::from_span(self.file.to_string(), first))
            .expected("a board declares one `outline` statement at most")
            .found(format!(
                "a second `outline` at bytes {}..{}; the first one stands",
                again.byte_start, again.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-BOARD-003")
            .build(),
        );
    }

    fn emit_duplicate_refdes(
        &mut self,
        refdes: &str,
        first: synth_diagnostics::Span,
        again: synth_diagnostics::Span,
    ) {
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-NAME-001",
                Severity::Error,
                "duplicate component refdes",
            )
            .location(Location::from_span(self.file.to_string(), first))
            .expected("each refdes used at most once in a board")
            .found(format!(
                "`{refdes}` declared more than once; declared again at bytes {}..{}",
                again.byte_start, again.byte_end
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-NAME-001")
            .build(),
        );
    }

    /// Lower a component's `escape { … }` block.
    ///
    /// An unknown method is an error rather than a silent fallback: a board
    /// asking for an engine this build does not have is not a board that
    /// asked for the default one.
    fn lower_escape(&mut self, ast: &synth_ast::EscapeAst) -> crate::board::EscapeIntent {
        let method = ast.method.as_ref().and_then(|name| {
            let resolved = crate::board::EscapeMethod::from_source(name);
            if resolved.is_none() {
                let known = crate::board::EscapeMethod::ALL
                    .iter()
                    .map(|m| format!("`{}`", m.as_source()))
                    .collect::<Vec<_>>()
                    .join(", ");
                self.diagnostics.push(
                    DiagnosticBuilder::new(
                        "E-SYNTH-PROCESS-004",
                        Severity::Error,
                        "unknown escape method",
                    )
                    .location(Location::from_span(self.file.to_string(), ast.span))
                    .expected(format!("one of: {known}"))
                    .found(format!("`{name}`"))
                    .explanation_url("synth.docs/diagnostics/E-SYNTH-PROCESS-004")
                    .build(),
                );
            }
            resolved
        });
        crate::board::EscapeIntent {
            method,
            layers: ast.layers.clone(),
            off: ast.off,
            source_span: ast.span,
        }
    }

    /// A `requires` naming a process this build does not know about.
    ///
    /// An error rather than a warning: the board states it cannot be built
    /// without the process, and a requirement nothing can check is not a
    /// weaker requirement, it is an unchecked one.
    fn emit_unknown_process_requirement(
        &mut self,
        capability: &str,
        span: synth_diagnostics::Span,
    ) {
        let known = ProcessRequirement::ALL
            .iter()
            .map(|r| format!("`{}`", r.as_source()))
            .collect::<Vec<_>>()
            .join(", ");
        self.diagnostics.push(
            DiagnosticBuilder::new(
                "E-SYNTH-PROCESS-001",
                Severity::Error,
                "unknown required fabrication process",
            )
            .location(Location::from_span(self.file.to_string(), span))
            .expected(format!("one of: {known}"))
            .found(format!("`{capability}`"))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-PROCESS-001")
            .build(),
        );
    }

    fn emit_unit_error(&mut self, e: &ConversionError, context: &str) {
        let span = e.span();
        let (title, expected, found) = match e {
            ConversionError::InvalidLiteral { literal, .. } => (
                "invalid numeric literal",
                "an integer or decimal literal".to_string(),
                format!("`{literal}` ({context})"),
            ),
            ConversionError::WrongUnit {
                actual,
                expected_quantity,
                ..
            } => (
                "unit is not compatible with expected quantity",
                format!("a {expected_quantity} unit"),
                format!("unit `{}` ({context})", actual.as_str()),
            ),
            ConversionError::Overflow { literal, unit, .. } => (
                "value overflows integer base unit",
                "a value within the representable range".to_string(),
                format!("`{literal}{}` ({context})", unit.as_str()),
            ),
        };
        self.diagnostics.push(
            DiagnosticBuilder::new("E-SYNTH-UNIT-001", Severity::Error, title)
                .location(Location::from_span(self.file.to_string(), span))
                .expected(expected)
                .found(found)
                .explanation_url("synth.docs/diagnostics/E-SYNTH-UNIT-001")
                .build(),
        );
    }
}

/// Distribute per-statement assertions into their union-find
/// groups. Two passes so a bare `power "X" 3.3v` joins the named net
/// no matter whether it is written before or after the statements
/// that populate it: first every assertion with members (building
/// name → root), then the bare ones (joining by name, else becoming
/// orphans for empty-net materialization).
#[allow(clippy::too_many_arguments)]
fn distribute_assertions(
    assertions: &[Assertion],
    member_to_root: &HashMap<usize, usize>,
    group_info: &mut HashMap<usize, GroupInfo>,
    name_to_root: &mut HashMap<String, usize>,
    orphans: &mut Vec<OrphanDecl>,
    orphan_index: &mut HashMap<String, usize>,
) {
    for a in assertions.iter().filter(|a| !a.members.is_empty()) {
        let r = member_to_root[&a.members[0]];
        let info = group_info.get_mut(&r).expect("group exists");
        for name in &a.names {
            if !info.names.iter().any(|(n, _)| n == name) {
                info.names.push((name.clone(), a.span));
            }
            name_to_root.entry(name.clone()).or_insert(r);
        }
        for class in &a.classes {
            if !info.classes.iter().any(|(c, _)| c == class) {
                info.classes.push((class.clone(), a.span));
            }
        }
        for v in &a.voltages {
            if !info.voltages.iter().any(|(w, _)| w == v) {
                info.voltages.push((*v, a.span));
            }
        }
    }
    for a in assertions.iter().filter(|a| a.members.is_empty()) {
        for name in &a.names {
            if let Some(&r) = name_to_root.get(name) {
                let info = group_info.get_mut(&r).expect("group exists");
                for class in &a.classes {
                    if !info.classes.iter().any(|(c, _)| c == class) {
                        info.classes.push((class.clone(), a.span));
                    }
                }
                for v in &a.voltages {
                    if !info.voltages.iter().any(|(w, _)| w == v) {
                        info.voltages.push((*v, a.span));
                    }
                }
            } else if let Some(&oi) = orphan_index.get(name) {
                let orphan = &mut orphans[oi];
                for class in &a.classes {
                    if !orphan.classes.iter().any(|(c, _)| c == class) {
                        orphan.classes.push((class.clone(), a.span));
                    }
                }
                for v in &a.voltages {
                    if !orphan.voltages.iter().any(|(w, _)| w == v) {
                        orphan.voltages.push((*v, a.span));
                    }
                }
            } else {
                orphan_index.insert(name.clone(), orphans.len());
                orphans.push(OrphanDecl {
                    name: name.clone(),
                    classes: a.classes.iter().map(|c| (c.clone(), a.span)).collect(),
                    voltages: a.voltages.iter().map(|v| (*v, a.span)).collect(),
                });
            }
        }
    }
}

/// Union-find over endpoint indices plus merging of members that
/// share an explicit net name even when they share no endpoint (two
/// `net "X"` blocks, or `as "X"` on disjoint connects). Returns the
/// member lists in deterministic order (by minimum endpoint index)
/// so net output is stable.
fn union_endpoint_sets(
    count: usize,
    joins: &[(usize, usize)],
    assertions: &[Assertion],
) -> Vec<Vec<usize>> {
    // Union-find with path compression.
    let mut parent: Vec<usize> = (0..count).collect();
    for (a, b) in joins {
        let ra = find(&mut parent, *a);
        let rb = find(&mut parent, *b);
        if ra != rb {
            parent[ra] = rb;
        }
    }
    // Merge members sharing an explicit name. Stable iteration:
    // assertions are already in statement order and member lists in
    // endpoint order.
    let mut name_root: HashMap<&str, usize> = HashMap::new();
    for a in assertions {
        for name in &a.names {
            for m in &a.members {
                if let Some(&first) = name_root.get(name.as_str()) {
                    let rm = find(&mut parent, *m);
                    let rf = find(&mut parent, first);
                    if rm != rf {
                        parent[rm] = rf;
                    }
                } else {
                    name_root.insert(name.as_str(), *m);
                }
            }
        }
    }

    // Group endpoints by root.
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..count {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }

    // Deterministic order: sort groups by the minimum endpoint index
    // they contain.
    let mut ordered: Vec<Vec<usize>> = groups.into_values().collect();
    for g in &mut ordered {
        g.sort_unstable();
    }
    ordered.sort_by_key(|g| g[0]);
    ordered
}

/// Intern one resolved endpoint to its stable index, reusing the
/// index of an identical `(component, pin)` seen before.
fn intern_endpoint(
    ep: &NetEndpoint,
    endpoints: &mut Vec<(ComponentId, PinId, Span)>,
    endpoint_index: &mut HashMap<(ComponentId, PinId), usize>,
) -> usize {
    *endpoint_index
        .entry((ep.component, ep.pin))
        .or_insert_with(|| {
            let i = endpoints.len();
            endpoints.push((ep.component, ep.pin, ep.source_span));
            i
        })
}

/// Gather every `variant` declaration in the statement tree, in source
/// order (a variant may sit inside a group or sheet).
fn collect_variant_decls<'a>(
    statements: &'a [StatementAst],
    out: &mut Vec<&'a synth_ast::VariantDeclStmt>,
) {
    for stmt in statements {
        match stmt {
            StatementAst::Variant(v) => out.push(v),
            StatementAst::Group(g) => collect_variant_decls(&g.statements, out),
            StatementAst::Sheet(s) => collect_variant_decls(&s.statements, out),
            _ => {}
        }
    }
}

/// The net name of a `"NAME"` endpoint reference, or `None` for a
/// component-pin endpoint. Module/bus expansion emits these instead of
/// synthesizing per-instance copies of a shared net.
fn net_endpoint_name(ep: &EndpointAst) -> Option<String> {
    (ep.ref_kind == EndpointRefKind::Net).then(|| ep.component.clone())
}

/// A component refdes for lowering-time diagnostics, before the
/// [`Component`] exists: `` `U1` ``, or `` `U1` (group "Power") ``
/// when the declaration sits inside a group.
fn describe_decl(refdes: &str, group: Option<&str>) -> String {
    match group {
        Some(group) => format!("`{refdes}` (group \"{group}\")"),
        None => format!("`{refdes}`"),
    }
}

/// Record the net/notes statements of one flattened board position
/// into their lowering buffers. Pure cloning — resolution happens in
/// [`LowerCtx::collect_assertions`]. `group` is the innermost
/// enclosing group, recorded on `notes` for placement.
#[allow(clippy::too_many_arguments)]
fn push_statement_records(
    stmt: &StatementAst,
    group: Option<&str>,
    sheet: Option<&str>,
    connections: &mut Vec<ConnectionRecord>,
    net_decls: &mut Vec<NetDeclRecord>,
    power_decls: &mut Vec<PowerDeclRecord>,
    diff_pair_stmts: &mut Vec<DiffPairStmt>,
    notes: &mut Vec<Note>,
) {
    match stmt {
        StatementAst::Connection(c) => {
            let mut tos = vec![c.to.clone()];
            tos.extend(c.additional.iter().cloned());
            connections.push(ConnectionRecord {
                from: c.from.clone(),
                tos,
                span: c.span,
                net_name: c.net_name.clone(),
                netclass: c.netclass.clone(),
            });
        }
        StatementAst::Net(n) => {
            net_decls.push(NetDeclRecord {
                name: n.name.clone(),
                netclass: n.netclass.clone(),
                endpoints: n.endpoints.clone(),
                span: n.span,
            });
        }
        StatementAst::Power(p) => {
            power_decls.push(PowerDeclRecord {
                name: p.name.clone(),
                voltage: p.voltage.clone(),
                netclass: p.netclass.clone(),
                endpoints: p.endpoints.clone(),
                span: p.span,
            });
        }
        StatementAst::Notes(n) => {
            notes.push(Note {
                title: n.title.clone(),
                lines: n.lines.clone(),
                group: group.map(str::to_string),
                sheet: sheet.map(str::to_string),
                source_span: n.span,
            });
        }
        StatementAst::DiffPair(d) => diff_pair_stmts.push(d.clone()),
        // Components, metadata, keepouts, netclasses, and blocks are
        // handled by the caller; future statement kinds are ignored
        // here until lowering learns about them.
        _ => {}
    }
}

fn suggest_similar_parts(needle: &str, registry: &Registry) -> Vec<String> {
    let mut out: Vec<(usize, String)> = registry
        .ids()
        .filter_map(|id| {
            let s = id.as_str();
            let d = levenshtein(needle, s);
            (d <= 3).then(|| (d, s.to_string()))
        })
        .collect();
    out.sort_by_key(|(d, _)| *d);
    out.into_iter().take(3).map(|(_, s)| s).collect()
}

fn suggest_similar_pins(needle: &str, part: &Part) -> Vec<String> {
    let mut out: Vec<(usize, String)> = part
        .pins
        .iter()
        .filter_map(|p| {
            let d = levenshtein(needle, &p.name);
            (d <= 3).then(|| (d, p.name.clone()))
        })
        .collect();
    out.sort_by_key(|(d, _)| *d);
    out.into_iter().take(3).map(|(_, s)| s).collect()
}

fn find(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x];
    }
    x
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0usize; b.len() + 1];
    for i in 1..=a.len() {
        curr[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn parse_region(s: &str) -> Option<PlacementRegion> {
    match s.to_lowercase().as_str() {
        "top_left" => Some(PlacementRegion::TopLeft),
        "top_right" => Some(PlacementRegion::TopRight),
        "bottom_left" => Some(PlacementRegion::BottomLeft),
        "bottom_right" => Some(PlacementRegion::BottomRight),
        "centre" | "center" => Some(PlacementRegion::Centre),
        "top_edge" => Some(PlacementRegion::TopEdge),
        "bottom_edge" => Some(PlacementRegion::BottomEdge),
        "left_edge" => Some(PlacementRegion::LeftEdge),
        "right_edge" => Some(PlacementRegion::RightEdge),
        _ => None,
    }
}

fn parse_edge(s: &str) -> Option<PlacementEdge> {
    match s.to_lowercase().as_str() {
        "top" => Some(PlacementEdge::Top),
        "bottom" => Some(PlacementEdge::Bottom),
        "left" => Some(PlacementEdge::Left),
        "right" => Some(PlacementEdge::Right),
        _ => None,
    }
}

fn parse_side(s: &str) -> Option<PlacementSide> {
    match s.to_lowercase().as_str() {
        "above" => Some(PlacementSide::Above),
        "below" => Some(PlacementSide::Below),
        "left" => Some(PlacementSide::Left),
        "right" => Some(PlacementSide::Right),
        _ => None,
    }
}

/// Parse a `#rrggbb` (or bare `rrggbb`) hex colour into RGB. Returns
/// `None` for anything else — the caller reports `E-SYNTH-NAME-011`
/// and keeps the default palette hue.
fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PlacementPriority;
    use synth_parser::parse;

    #[test]
    fn test_lower_placement_hint() {
        let src = r#"board "b" {
            component U1: mcu "stm32h743" {
                placement_hint { region: top_left  priority: hard }
            }
        }"#;
        let parse_res = parse(src, "test.synth");
        let ast = parse_res.ast.unwrap();
        let registry = Registry::default();
        let lower_res = lower(&ast, &registry, "test.synth");
        let board = lower_res.board.unwrap();
        let comp = &board.components[0];
        assert!(comp.placement_hint.is_some());
        let hint = comp.placement_hint.as_ref().unwrap();
        assert_eq!(hint.region, Some(PlacementRegion::TopLeft));
        assert_eq!(hint.priority, PlacementPriority::Hard);
    }

    #[test]
    fn test_lower_revision_statement() {
        let src = r#"board "b" {
            revision "B"
            layers 2
        }"#;
        let parse_res = parse(src, "test.synth");
        let ast = parse_res.ast.unwrap();
        let registry = Registry::default();
        let lower_res = lower(&ast, &registry, "test.synth");
        let board = lower_res.board.unwrap();
        assert_eq!(board.revision.as_deref(), Some("B"));
    }

    #[test]
    fn test_lower_netclass_statement() {
        let src = r#"board "b" {
            netclass "PWR" {
                trace_width 0.5mm
                clearance 0.2mm
            }
        }"#;
        let parse_res = parse(src, "test.synth");
        assert!(
            parse_res.diagnostics.is_empty(),
            "{:?}",
            parse_res.diagnostics
        );
        let ast = parse_res.ast.unwrap();
        let registry = Registry::default();
        let lower_res = lower(&ast, &registry, "test.synth");
        assert!(
            lower_res.diagnostics.is_empty(),
            "{:?}",
            lower_res.diagnostics
        );
        let board = lower_res.board.unwrap();
        assert_eq!(board.netclasses.len(), 1);
        let nc = &board.netclasses[0];
        assert_eq!(nc.name, "PWR");
        assert_eq!(nc.trace_width, Some(Length::from_mm(0.5)));
        assert_eq!(nc.clearance, Some(Length::from_mm(0.2)));
        assert_eq!(nc.color, None, "no colour attribute → default palette");
    }

    #[test]
    fn test_lower_netclass_length_match_from_source() {
        // End-to-end from source: a `netclass { max_length / max_skew }` must
        // reach the IR. The rule tests build `NetClass` directly in Rust, so
        // this is the guard that the parser/lowering path is actually wired.
        let src = r#"board "b" {
            netclass "DDR" {
                max_length 50mm
                max_skew 1mm
            }
        }"#;
        let ast = parse(src, "test.synth").ast.unwrap();
        let res = lower(&ast, &Registry::default(), "test.synth");
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let nc = &res.board.unwrap().netclasses[0];
        assert_eq!(nc.max_length, Some(Length::from_mm(50.0)));
        assert_eq!(nc.max_skew, Some(Length::from_mm(1.0)));
    }

    #[test]
    fn test_lower_netclass_color() {
        let src = r##"board "b" {
            netclass "PWR" {
                color "#c2410c"
            }
        }"##;
        let ast = parse(src, "test.synth").ast.unwrap();
        let res = lower(&ast, &Registry::default(), "test.synth");
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        assert_eq!(
            res.board.unwrap().netclasses[0].color,
            Some([0xc2, 0x41, 0x0c])
        );
    }

    #[test]
    fn test_lower_netclass_bad_color_warns_and_keeps_default() {
        let src = r#"board "b" {
            netclass "PWR" {
                color "not-a-colour"
            }
        }"#;
        let ast = parse(src, "test.synth").ast.unwrap();
        let res = lower(&ast, &Registry::default(), "test.synth");
        assert!(
            res.diagnostics.iter().any(|d| d.code == "E-SYNTH-NAME-011"),
            "{:?}",
            res.diagnostics
        );
        assert_eq!(
            res.board.unwrap().netclasses[0].color,
            None,
            "bad colour keeps the default palette hue"
        );
    }

    #[test]
    fn test_lower_sheet_annotation() {
        let src = r#"board "b" {
            sheet "Power" {
                component C1: capacitor "c_generic_0603"
            }
            component R1: resistor "r_generic_0603"
        }"#;
        let parse_res = parse(src, "test.synth");
        let ast = parse_res.ast.unwrap();
        let registry = Registry::default();
        let lower_res = lower(&ast, &registry, "test.synth");
        let board = lower_res.board.unwrap();
        assert_eq!(board.components.len(), 2);
        assert_eq!(board.components[0].sheet.as_deref(), Some("Power"));
        assert_eq!(board.components[1].sheet, None);
    }

    #[test]
    fn test_lower_sheet_and_group_nest() {
        let src = r#"board "b" {
            sheet "Power" {
                group "LDO input" {
                    component C1: capacitor "c_generic_0603"
                }
            }
        }"#;
        let parse_res = parse(src, "test.synth");
        let ast = parse_res.ast.unwrap();
        let registry = Registry::default();
        let lower_res = lower(&ast, &registry, "test.synth");
        let board = lower_res.board.unwrap();
        let comp = &board.components[0];
        assert_eq!(comp.sheet.as_deref(), Some("Power"));
        assert_eq!(comp.group.as_deref(), Some("LDO input"));
    }

    fn seed_registry() -> Registry {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts");
        synth_registry::load_dir(&dir).expect("seed registry must load")
    }

    /// A generic MLCC gets a JLCPCB basic part rated at least twice the rail it
    /// sits on; one on a net whose voltage nothing tells the compiler gets no
    /// number at all, rather than a guessed rating.
    #[test]
    fn a_generic_capacitor_gets_a_basic_part_rated_for_its_rail() {
        let board = lower_ok(
            r#"board "caps" { layers 2
                component U1: regulator "ams1117_3v3"
                component C1: capacitor "c_generic_0603" value "100nF"
                component C2: capacitor "c_generic_0603" value "100nF"
                component R1: resistor "r_generic_0603" value "4.7k"
                net "V3V3" { U1.vout C1.p1 R1.p1 }
                net "GND" { U1.gnd C1.p2 C2.p2 }
                net "MYSTERY" { C2.p1 R1.p2 }
            }"#,
        );
        let part = |refdes: &str| {
            board
                .components
                .iter()
                .find(|c| c.refdes == refdes)
                .and_then(|c| c.part.as_ref())
                .expect("part resolved")
                .clone()
        };
        let c1 = part("C1");
        assert_eq!(c1.lcsc_pn.as_deref(), Some("C14663"), "{c1:?}");
        assert_eq!(part("R1").lcsc_pn.as_deref(), Some("C23162"));
        assert_eq!(
            part("C2").lcsc_pn,
            None,
            "no known voltage on MYSTERY, so no rating can be checked"
        );
    }

    fn lower_ok(src: &str) -> Board {
        let parse_res = parse(src, "test.synth");
        assert!(
            !parse_res.has_errors(),
            "parse diagnostics: {:?}",
            parse_res.diagnostics
        );
        let ast = parse_res.ast.expect("ast present");
        let registry = seed_registry();
        let lower_res = lower(&ast, &registry, "test.synth");
        assert!(
            !lower_res.has_errors(),
            "lower diagnostics: {:?}",
            lower_res
                .diagnostics
                .iter()
                .map(|d| (&d.code, &d.title))
                .collect::<Vec<_>>()
        );
        lower_res.board.expect("board present")
    }

    fn lower_with_diags(src: &str) -> LowerResult {
        let parse_res = parse(src, "test.synth");
        assert!(
            !parse_res.has_errors(),
            "parse diagnostics: {:?}",
            parse_res.diagnostics
        );
        let ast = parse_res.ast.expect("ast present");
        lower(&ast, &seed_registry(), "test.synth")
    }

    #[test]
    fn test_named_net_block_merges_endpoints() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                net "+3V3" {
                    U1.vout, C3.p1
                }
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        let net = &board.nets[0];
        assert_eq!(net.name, "+3V3");
        assert_eq!(net.endpoints.len(), 2);
        assert_eq!(net.netclass, None);
        assert_eq!(net.voltage, None);
    }

    #[test]
    fn test_connect_as_names_net_with_fanout() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                connect U1.vout -> C3.p1, C4.p1 as "+3V3"
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        let net = &board.nets[0];
        assert_eq!(net.name, "+3V3");
        assert_eq!(net.endpoints.len(), 3);
    }

    #[test]
    fn test_same_name_disjoint_statements_merge() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                component C5: capacitor "c_generic_0603"
                net "+3V3" { U1.vout }
                connect C3.p1 -> C4.p1 as "+3V3"
                connect C4.p1 -> C5.p1
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        let net = &board.nets[0];
        assert_eq!(net.name, "+3V3");
        assert_eq!(net.endpoints.len(), 4);
    }

    #[test]
    fn test_only_an_unnamed_net_is_auto_named() {
        let board = lower_ok(
            r#"board "b" {
                component C1: capacitor "c_generic_0603"
                component C2: capacitor "c_generic_0603"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                connect C1.p1 -> C2.p1 as "net_7"
                connect C3.p1 -> C4.p1
            }"#,
        );
        let net_named = |name: &str| board.nets.iter().find(|n| n.name == name).unwrap();
        assert!(
            !net_named("net_7").auto_named,
            "a declared net_7 is declared"
        );
        let unnamed = board
            .nets
            .iter()
            .find(|n| n.auto_named)
            .expect("one net the author never named");
        assert!(unnamed.name.starts_with("net_"));
        assert_eq!(board.nets.iter().filter(|n| n.auto_named).count(), 1);
    }

    #[test]
    fn test_auto_named_survives_json() {
        let board = lower_ok(
            r#"board "b" {
                component C1: capacitor "c_generic_0603"
                component C2: capacitor "c_generic_0603"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                connect C1.p1 -> C2.p1
                connect C3.p1 -> C4.p1 as "net_7"
            }"#,
        );
        for net in &board.nets {
            let back: Net = serde_json::from_str(&serde_json::to_string(net).unwrap()).unwrap();
            assert_eq!(&back, net, "{} must round-trip", net.name);
        }
        assert!(
            board
                .nets
                .iter()
                .any(|n| n.name == "net_7" && !n.auto_named)
        );
    }

    #[test]
    fn test_legacy_json_without_auto_named_keeps_its_old_meaning() {
        // Nets serialized before the flag existed were told apart by name:
        // `net_<n>` was the placeholder.
        let legacy = |name: &str| format!(r#"{{"id":0,"name":"{name}","endpoints":[]}}"#);
        let net = |name: &str| serde_json::from_str::<Net>(&legacy(name)).unwrap();
        assert!(net("net_7").auto_named, "legacy net_7 is the placeholder");
        assert!(!net("SIG").auto_named);
        assert!(!net("net_clk").auto_named);
        // With the flag present it wins over the name.
        let declared = r#"{"id":0,"name":"net_7","auto_named":false,"endpoints":[]}"#;
        assert!(!serde_json::from_str::<Net>(declared).unwrap().auto_named);
    }

    #[test]
    fn test_bare_power_declares_voltage_and_joins() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                power "+3V3" 3.3v
                connect U1.vout -> C3.p1 as "+3V3"
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        let net = &board.nets[0];
        assert_eq!(net.name, "+3V3");
        assert_eq!(net.endpoints.len(), 2);
        assert_eq!(net.voltage, Some(crate::units::Voltage::from_v(3.3)));
    }

    #[test]
    fn test_power_with_body_and_class() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                netclass "PWR" { trace_width 0.5mm }
                power "+3V3" 3.3v class "PWR" {
                    U1.vout, C3.p1
                }
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        let net = &board.nets[0];
        assert_eq!(net.name, "+3V3");
        assert_eq!(net.netclass.as_deref(), Some("PWR"));
        assert_eq!(net.voltage, Some(crate::units::Voltage::from_v(3.3)));
    }

    #[test]
    fn test_net_joins_netclass() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                netclass "PWR" { trace_width 0.5mm }
                net "+3V3" class "PWR" { U1.vout, C3.p1 }
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        assert_eq!(board.nets[0].netclass.as_deref(), Some("PWR"));
    }

    #[test]
    fn test_unknown_netclass_errors() {
        let res = lower_with_diags(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                connect U1.vout -> C3.p1 as "+3V3" class "NOPE"
            }"#,
        );
        assert!(res.has_errors());
        assert!(
            res.diagnostics.iter().any(|d| d.code == "E-SYNTH-NAME-006"),
            "expected E-SYNTH-NAME-006, got {:?}",
            res.diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
        let board = res.board.expect("board present");
        assert_eq!(board.nets[0].netclass, None);
    }

    #[test]
    fn test_conflicting_net_names_error() {
        let res = lower_with_diags(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                connect U1.vout -> C3.p1 as "+3V3"
                connect C3.p1 -> C4.p1 as "+5V"
            }"#,
        );
        assert!(res.has_errors());
        assert!(
            res.diagnostics.iter().any(|d| d.code == "E-SYNTH-NAME-005"),
            "expected E-SYNTH-NAME-005, got {:?}",
            res.diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
        // First-seen name wins; all three endpoints still merge.
        let board = res.board.expect("board present");
        assert_eq!(board.nets.len(), 1);
        assert_eq!(board.nets[0].name, "+3V3");
        assert_eq!(board.nets[0].endpoints.len(), 3);
    }

    #[test]
    fn test_conflicting_rail_voltages_error() {
        let res = lower_with_diags(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                power "+3V3" 3.3v
                power "+3V3" 5v
                connect U1.vout -> C3.p1 as "+3V3"
            }"#,
        );
        assert!(res.has_errors());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-POWER-007"),
            "expected E-SYNTH-POWER-007, got {:?}",
            res.diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
        let board = res.board.expect("board present");
        assert_eq!(
            board.nets[0].voltage,
            Some(crate::units::Voltage::from_v(3.3))
        );
    }

    #[test]
    fn test_diff_pair_resolves_to_named_nets() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                component C4: capacitor "c_generic_0603"
                component C5: capacitor "c_generic_0603"
                net "DP" { U1.vout, C3.p1 }
                net "DN" { U1.vin, C4.p1 }
                connect C3.p2 -> C5.p1
                diff_pair DP DN {
                    impedance 90ohm
                }
            }"#,
        );
        assert_eq!(board.diff_pairs.len(), 1);
        let dp = &board.diff_pairs[0];
        let by_name = |n: &str| {
            board
                .nets
                .iter()
                .find(|x| x.name == n)
                .expect("net exists")
                .id
        };
        assert_eq!(dp.positive_net, Some(by_name("DP")));
        assert_eq!(dp.negative_net, Some(by_name("DN")));
    }

    #[test]
    fn test_legacy_auto_names_unchanged() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component C3: capacitor "c_generic_0603"
                connect U1.vout -> C3.p1
            }"#,
        );
        assert_eq!(board.nets.len(), 1);
        assert_eq!(board.nets[0].name, "net_0");
        assert_eq!(board.nets[0].netclass, None);
        assert_eq!(board.nets[0].voltage, None);
    }

    #[test]
    fn test_legends_flag_lowered_default_off() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
            }"#,
        );
        assert!(!board.legends, "legends default off");
        let board = lower_ok(
            r#"board "b" {
                legends on
                component U1: regulator "ams1117_3v3"
            }"#,
        );
        assert!(board.legends, "legends on lowers to true");
    }

    #[test]
    fn test_labels_flag_lowered_default_on() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
            }"#,
        );
        assert!(board.labels, "labels default on");
        let board = lower_ok(
            r#"board "b" {
                labels off
                component U1: regulator "ams1117_3v3"
            }"#,
        );
        assert!(!board.labels, "labels off lowers to false");
        let board = lower_ok(
            r#"board "b" {
                labels on
                component U1: regulator "ams1117_3v3"
            }"#,
        );
        assert!(board.labels, "labels on lowers to true");
    }

    #[test]
    fn test_dnp_flag_lowered() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                component R7: resistor "r_generic_0603" dnp
                connect U1.vout -> R7.p1
                connect U1.gnd -> R7.p2
            }"#,
        );
        assert_eq!(board.components.len(), 2);
        assert!(!board.components[0].dnp);
        assert!(board.components[1].dnp);
        // DNP parts still join the net graph — ERC checks them.
        assert_eq!(board.nets.len(), 2);
    }

    #[test]
    fn test_dnp_still_checked_by_erc() {
        // A DNP part with an undefined pin still fails lowering like
        // any other part: the flag never silences checks.
        let res = lower_with_diags(
            r#"board "b" {
                component R7: resistor "r_generic_0603" dnp
                component R8: resistor "r_generic_0603"
                connect R7.nope -> R8.p1
            }"#,
        );
        assert!(res.has_errors());
        assert!(
            res.diagnostics.iter().any(|d| d.code == "E-SYNTH-COMP-002"),
            "expected E-SYNTH-COMP-002, got {:?}",
            res.diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_notes_lower_with_group() {
        let board = lower_ok(
            r#"board "b" {
                component U1: regulator "ams1117_3v3"
                group "Power" {
                    component C1: capacitor "c_generic_0603"
                    notes "Power notes" {
                        "Keep bulk caps close."
                    }
                }
                notes "General" {
                    "Assemble at JLCPCB."
                }
            }"#,
        );
        assert_eq!(board.notes.len(), 2);
        assert_eq!(board.notes[0].title, "Power notes");
        assert_eq!(board.notes[0].lines, vec!["Keep bulk caps close."]);
        assert_eq!(board.notes[0].group.as_deref(), Some("Power"));
        assert_eq!(board.notes[1].title, "General");
        assert_eq!(board.notes[1].group, None);
    }

    #[test]
    fn a_board_declares_the_process_it_cannot_be_built_without() {
        let board = lower_ok(
            r#"board "b" {
                layers 4
                requires via_in_pad
            }"#,
        );
        assert!(
            board
                .required_processes
                .contains(&ProcessRequirement::ViaInPad)
        );
    }

    /// A board that says nothing must not read as a board that asked, which
    /// is the whole point of keeping the requirement separate from the
    /// process's capability.
    #[test]
    fn a_board_that_declares_nothing_requires_nothing() {
        let board = lower_ok(
            r#"board "b" {
                layers 4
            }"#,
        );
        assert!(board.required_processes.is_empty());
    }

    #[test]
    fn declaring_the_same_process_twice_is_one_requirement() {
        let board = lower_ok(
            r#"board "b" {
                layers 4
                requires via_in_pad
                requires via_in_pad
            }"#,
        );
        assert_eq!(board.required_processes.len(), 1);
    }

    /// A misspelled requirement must not lower quietly. Reaching the router
    /// as an unknown string would read exactly like a board that asked for
    /// nothing, which is the failure this diagnostic exists to prevent.
    #[test]
    fn an_unknown_process_is_an_error_naming_what_is_known() {
        let result = lower_with_diags(
            r#"board "b" {
                layers 4
                requires blind_vias
            }"#,
        );

        let diagnostic = result
            .diagnostics
            .iter()
            .find(|d| d.code == "E-SYNTH-PROCESS-001")
            .expect("E-SYNTH-PROCESS-001");
        assert_eq!(diagnostic.severity, Severity::Error);
        assert!(
            diagnostic
                .expected
                .as_deref()
                .is_some_and(|e| e.contains("via_in_pad")),
            "the error must name what this build knows: {:?}",
            diagnostic.expected
        );
        assert!(result.board.is_none_or(|b| b.required_processes.is_empty()));
    }

    // ----- reset and boot buttons ------------------------------------------

    /// A debounced reset: the button is one series resistor away from NRST, which
    /// is how the irrigation controller wired it. `hint` is spliced into the
    /// button's declaration.
    fn reset_board(hint: &str) -> Board {
        lower_ok(&format!(
            r#"board "b" {{
                component U1: mcu "stm32g030"
                component R1: resistor "r_generic_0603" value "100"
                component SW1: switch "spst_tactile" {hint}
                component SW2: switch "spst_tactile" {{ placement_hint {{ near: R1 priority: soft }} }}
                connect U1.nrst -> R1.p1
                connect R1.p2 -> SW1.p1
                connect SW1.p2 -> U1.vss
                connect U1.pa2 -> SW2.p1
                connect SW2.p2 -> U1.vss
            }}"#
        ))
    }

    fn hint_of<'a>(
        board: &'a Board,
        refdes: &str,
    ) -> Option<&'a crate::board::PlacementConstraint> {
        board
            .components
            .iter()
            .find(|c| c.refdes == refdes)
            .and_then(|c| c.placement_hint.as_ref())
    }

    /// A button the author gave no hint is left to the placer. Anchoring those
    /// was measured and moves routability both ways.
    #[test]
    fn a_reset_button_with_no_hint_is_left_alone() {
        let board = reset_board("");
        assert!(hint_of(&board, "SW1").is_none());
    }

    /// A soft hint against a neighbouring resistor is a preference, and a chain
    /// of them anchors nothing to the chip. It is replaced with a hard hint on
    /// the MCU, and what else it said is kept.
    #[test]
    fn a_soft_hint_does_not_keep_a_reset_button_from_its_mcu() {
        let board = reset_board("{ placement_hint { near: R1 region: top_left priority: soft } }");
        let hint = hint_of(&board, "SW1").expect("SW1 is anchored");
        assert_eq!(hint.near.as_deref(), Some("U1"));
        assert_eq!(hint.priority, PlacementPriority::Hard);
        assert_eq!(hint.region, Some(PlacementRegion::TopLeft));
    }

    /// An author's hard hint stands.
    #[test]
    fn an_authored_hard_hint_on_a_reset_button_is_kept() {
        let board = reset_board("{ placement_hint { near: R1 priority: hard } }");
        let hint = hint_of(&board, "SW1").expect("SW1 has a hint");
        assert_eq!(hint.near.as_deref(), Some("R1"));
    }

    /// A button on an ordinary GPIO is not a reset button.
    #[test]
    fn a_button_on_a_gpio_is_left_alone() {
        let board = reset_board("");
        let hint = hint_of(&board, "SW2").expect("SW2 keeps its hint");
        assert_eq!(hint.near.as_deref(), Some("R1"));
        assert_eq!(hint.priority, PlacementPriority::Soft);
    }
}
