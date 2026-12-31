// SPDX-License-Identifier: Apache-2.0

//! Recursive-descent parser for SynthSpec.
//!
//! Consumes a stream of [`Token`]s from the lexer and produces a
//! [`ProgramAst`] plus zero or more [`Diagnostic`]s.
//!
//! Error recovery: on a syntax error inside the board body, the parser
//! emits a diagnostic, then skips tokens until it finds either `}` or
//! the start of a known statement (`layers`, `component`, `connect`,
//! `diff_pair`, `keepout`, `manufacturer`), at which point it resumes.
//! This keeps cascading errors bounded: one underlying mistake produces
//! at most one diagnostic per statement.

use std::collections::BTreeMap;
use synth_ast::{
    AreaStmt, BindStmt, BoardAst, BusDeclStmt, ClaimStmt, CompanyStmt, ComponentDeclAst,
    ConnectionAst, DiffPairAttr, DiffPairStmt, EndpointAst, EscapeAst, GroundCrossingAst,
    GroundDomainStmt, GroupAttr, GroupStmt, ImportAst, InterfaceDeclStmt, KeepoutAttr, KeepoutStmt,
    LabelsStmt, LayersStmt, LegendsStmt, LimitsBody, LimitsStmt, ManufacturerStmt, MinimumStmt,
    ModuleDeclStmt, NetDeclAst, NetclassAttr, NetclassStmt, NoConnectStmt, NotesDeclAst,
    OutlineKindAst, OutlineStmt, ParamDeclAst, PlacementHintAst, PlacementHintAttr, PlacementStmt,
    PortBindingAst, PortDeclAst, PourStmt, PowerDeclAst, ProgramAst, RequirementAst,
    RequirementsStmt, RequiresStmt, RevisionStmt, SchematicOverflowAst, SchematicPaperAst,
    SchematicStmt, SheetStmt, StackupLayerAst, StackupStmt, StatementAst, UseStmt, ValueWithUnit,
    VariantDeclStmt, WaiveStmt,
};

use synth_diagnostics::{
    Diagnostic, DiagnosticBuilder, Location, Patch, PatchKind, Severity, Span,
};

use crate::token::{LexError, Token, TokenKind};

pub struct ParseResult {
    pub ast: Option<ProgramAst>,
    pub diagnostics: Vec<Diagnostic>,
}

/// The values `edge_rate` accepts inside a netclass.
const EDGE_RATES: [&str; 3] = ["slow", "medium", "fast"];

/// Maximum number of nested `group`, `sheet` and `module` bodies.
///
/// Each body is one native stack frame of the recursive descent. A deeper
/// design gets `E-SYNTH-PARSE-051` and its body is skipped iteratively,
/// so no input can overflow the parser's stack (BUG-013). Real designs
/// nest a handful of levels; 64 leaves room for machine-generated source.
pub const MAX_NESTED_BLOCKS: usize = 64;

impl std::fmt::Debug for ParseResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParseResult")
            .field("ast", &self.ast.is_some())
            .field(
                "diagnostic_codes",
                &self.diagnostics.iter().map(|d| &d.code).collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl ParseResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.severity.is_blocking())
    }
}

pub fn parse(tokens: Vec<Token>, file: String) -> ParseResult {
    let mut p = Parser {
        tokens,
        pos: 0,
        file,
        diagnostics: Vec::new(),
        module_depth: 0,
        block_depth: 0,
    };
    p.surface_lexer_errors();
    let ast = p.parse_program();
    ParseResult {
        ast,
        diagnostics: p.diagnostics,
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    file: String,
    diagnostics: Vec<Diagnostic>,
    /// Nesting depth of `module` bodies. Bare-identifier endpoints are
    /// port references only inside a module, where a port is declared;
    /// at board level a bare identifier stays the `E-SYNTH-PARSE-007`
    /// error it has always been.
    module_depth: usize,
    /// Nesting depth of `group` / `sheet` / `module` bodies, capped at
    /// [`MAX_NESTED_BLOCKS`] so recursive descent cannot overflow the stack.
    block_depth: usize,
}

#[derive(Default)]
struct ParsedPourBody {
    around: Vec<String>,
    polygon: Vec<(ValueWithUnit, ValueWithUnit)>,
    polygon_seen: bool,
    duplicate_polygon: bool,
    layers: Vec<String>,
    margin: Option<ValueWithUnit>,
}

impl Parser {
    fn surface_lexer_errors(&mut self) {
        // Lexer errors travel as Error tokens; convert them to diagnostics
        // up front. The parser will subsequently see them as Eof for the
        // purpose of synchronizing (handled by skip_error_tokens during the
        // main parse loop).
        let mut errs = Vec::new();
        for (i, t) in self.tokens.iter().enumerate() {
            if let TokenKind::Error(e) = &t.kind {
                errs.push((i, t.span, e.clone()));
            }
        }
        for (_, span, e) in errs {
            self.emit_lex_diagnostic(span, &e);
        }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    /// The kind of the token `n` places past the current one, if any.
    fn peek_nth_kind(&self, n: usize) -> Option<&TokenKind> {
        self.tokens.get(self.pos + n).map(|t| &t.kind)
    }

    fn bump(&mut self) -> &Token {
        let i = self.pos;
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        &self.tokens[i]
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::Eof)
    }

    fn skip_error_tokens(&mut self) {
        while matches!(self.peek_kind(), TokenKind::Error(_)) {
            self.pos += 1;
        }
    }

    fn parse_program(&mut self) -> Option<ProgramAst> {
        self.skip_error_tokens();
        let prog_start = self.peek().span.byte_start;

        let mut imports = Vec::new();
        while matches!(self.peek_kind(), TokenKind::KwImport) {
            if let Some(imp) = self.parse_import() {
                imports.push(imp);
            }
            self.skip_error_tokens();
        }

        let board = self.parse_board()?;

        self.skip_error_tokens();
        if !self.at_eof() {
            let span = self.peek().span;
            // Find the end of the trailing content: byte_end of the
            // last non-Eof token in the stream. `last_offset()`
            // points at the end of the LAST CONSUMED token, which is
            // BEFORE `span.byte_start` here — using it would produce
            // a backwards Span and trip the debug assertion.
            let trailing_end = self
                .tokens
                .iter()
                .rev()
                .find(|t| !matches!(t.kind, TokenKind::Eof))
                .map_or(span.byte_end, |t| t.span.byte_end);
            self.emit(
                span,
                "E-SYNTH-PARSE-005",
                "unexpected trailing input after board",
                "end of file",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.7,
                    rationale: Some("remove trailing input".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::DeleteRange {
                        range: Span::new(span.byte_start, trailing_end),
                    },
                }),
            );
        }

        let prog_end = self.last_offset();
        Some(ProgramAst {
            imports,
            board,
            span: Span::new(prog_start, prog_end),
        })
    }

    fn parse_import(&mut self) -> Option<ImportAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `import`
        let path =
            self.expect_string("E-SYNTH-PARSE-014", "expected import path (quoted string)")?;
        let end = self.last_offset();
        Some(ImportAst {
            path,
            span: Span::new(start, end),
        })
    }

    fn parse_board(&mut self) -> Option<BoardAst> {
        let start = self.peek().span.byte_start;

        // `board` keyword.
        if !matches!(self.peek_kind(), TokenKind::KwBoard) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-001",
                "expected `board` keyword",
                "`board` to begin program",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.5,
                    rationale: Some("insert a minimal board declaration".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "board \"unnamed\" {}\n".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();

        // Name.
        let name =
            self.expect_string("E-SYNTH-PARSE-002", "expected board name (quoted string)")?;

        // `{`.
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open board body",
                "`{`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.6,
                    rationale: Some("open the board body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "{".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();

        // Statements.
        let mut statements = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwPlacementHint => {
                    self.attach_board_hint(&mut statements);
                }
                _ => {
                    if let Some(stmt) = self.parse_statement() {
                        statements.push(stmt);
                    } else {
                        self.synchronize();
                    }
                }
            }
        }

        // A board-level named hint immediately following the final component
        // can be consumed by the component parser as if it were inline. Move
        // any such deferred hints to their actual target now.
        rehome_deferred_hints(&mut statements);

        // `}`.
        let close_span = self.peek().span;
        if !matches!(self.peek_kind(), TokenKind::RBrace) {
            self.emit(
                close_span,
                "E-SYNTH-PARSE-004",
                "expected `}` to close board body",
                "`}`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.4,
                    rationale: Some("close the board body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: close_span.byte_start,
                        text: "}".into(),
                    },
                }),
            );
            let end = self.last_offset();
            return Some(BoardAst {
                name,
                statements,
                span: Span::new(start, end),
            });
        }
        self.bump();

        let end = self.last_offset();
        Some(BoardAst {
            name,
            statements,
            span: Span::new(start, end),
        })
    }

    fn parse_statement(&mut self) -> Option<StatementAst> {
        match self.peek_kind() {
            TokenKind::KwLayers => self.parse_layers().map(StatementAst::Layers),
            TokenKind::KwOutline => self.parse_outline().map(StatementAst::Outline),
            TokenKind::KwManufacturer => self.parse_manufacturer().map(StatementAst::Manufacturer),
            TokenKind::KwRevision => self.parse_revision().map(StatementAst::Revision),
            TokenKind::Ident(name) if name == "waive" || name == "override" => {
                self.parse_waive().map(StatementAst::Waive)
            }
            TokenKind::Ident(name) if name == "claim" => {
                self.parse_claim().map(StatementAst::Claim)
            }
            TokenKind::KwCompany => self.parse_company().map(StatementAst::Company),
            TokenKind::KwLegends => self.parse_legends().map(StatementAst::Legends),
            TokenKind::KwLabels => self.parse_labels().map(StatementAst::Labels),
            TokenKind::KwComponent => self.parse_component().map(StatementAst::Component),
            TokenKind::KwVariant => self.parse_variant().map(StatementAst::Variant),
            TokenKind::KwConnect => self.parse_connection().map(StatementAst::Connection),
            TokenKind::KwNet => self.parse_net().map(StatementAst::Net),
            TokenKind::KwPower => self.parse_power().map(StatementAst::Power),
            TokenKind::KwNotes => self.parse_notes().map(StatementAst::Notes),
            TokenKind::KwModule => self.parse_module().map(StatementAst::Module),
            TokenKind::KwInterface => self.parse_interface().map(StatementAst::Interface),
            TokenKind::KwBus => self.parse_bus().map(StatementAst::Bus),
            TokenKind::KwUse => self.parse_use().map(StatementAst::Use),
            TokenKind::KwBind => self.parse_bind().map(StatementAst::Bind),
            TokenKind::KwDiffPair => self.parse_diff_pair().map(StatementAst::DiffPair),
            TokenKind::KwNetclass => self.parse_netclass().map(StatementAst::Netclass),
            TokenKind::KwKeepout => self.parse_keepout().map(StatementAst::Keepout),
            TokenKind::KwGroup => self.parse_group().map(StatementAst::Group),
            TokenKind::KwSheet => self.parse_sheet().map(StatementAst::Sheet),
            TokenKind::KwSchematic => self.parse_schematic().map(StatementAst::Schematic),
            TokenKind::KwStackup => self.parse_stackup().map(StatementAst::Stackup),
            // Contextual, not reserved, so `placement` stays usable as a name.
            TokenKind::Ident(name) if name == "placement" => {
                self.parse_placement().map(StatementAst::Placement)
            }
            TokenKind::KwRequires => self.parse_requires().map(StatementAst::Requires),
            // Contextual, like `placement`: `requirements` stays usable as a
            // name elsewhere (ADR 0003).
            TokenKind::Ident(name) if name == "requirements" => {
                self.parse_requirements().map(StatementAst::Requirements)
            }
            TokenKind::Ident(name) if name == "no_connect" => {
                Some(StatementAst::NoConnect(self.parse_no_connect()))
            }
            // Contextual, like `placement`: `minimum` stays usable as a name.
            TokenKind::Ident(name) if name == "minimum" => {
                self.parse_minimum().map(StatementAst::Minimum)
            }
            // Contextual, like `minimum`: `limits` stays usable as a name.
            TokenKind::Ident(name) if name == "limits" => {
                self.parse_limits().map(StatementAst::Limits)
            }
            // Contextual, like `limits`: `area` stays usable as a name.
            TokenKind::Ident(name) if name == "area" => self.parse_area().map(StatementAst::Area),
            // Contextual, like `placement`: `ground_domain` stays usable as
            // a name elsewhere (absmach/synth#464).
            TokenKind::Ident(name) if name == "ground_domain" => {
                self.parse_ground_domain().map(StatementAst::GroundDomain)
            }
            // Contextual, like `ground_domain`: `pour` stays usable as a name.
            TokenKind::Ident(name) if name == "pour" => self.parse_pour().map(StatementAst::Pour),
            _ => {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-011",
                    "expected statement keyword",
                    "one of: layers, manufacturer, revision, company, legends, labels, schematic, stackup, component, variant, connect, net, power, notes, module, interface, bus, use, bind, diff_pair, netclass, keepout, group, sheet, requires, requirements, minimum, limits, area, ground_domain, pour",
                    self.describe_current(),
                    None,
                );
                None
            }
        }
    }

    /// Attach a board-scope `placement_hint { component: "U1" … }`
    /// to its named component. Agents commonly emit named hints at
    /// board scope after the component declarations; attaching them
    /// keeps placement constraints from being silently discarded.
    /// Emits `E-SYNTH-PARSE-031` when no declared component matches.
    fn attach_board_hint(&mut self, statements: &mut [StatementAst]) {
        let Some(hint) = self.parse_placement_hint() else {
            return;
        };
        let Some(refdes) = hint.component.as_deref() else {
            return;
        };
        if let Some(StatementAst::Component(component)) = statements.iter_mut().find(|stmt| {
            matches!(stmt, StatementAst::Component(c) if c.refdes.eq_ignore_ascii_case(refdes))
        }) {
            component.placement_hint = Some(PlacementHintAst {
                component: None,
                attrs: hint.attrs,
                span: hint.span,
            });
        } else {
            self.emit(
                hint.span,
                "E-SYNTH-PARSE-031",
                "placement_hint names an unknown component",
                "a declared component reference designator",
                refdes.to_string(),
                None,
            );
        }
    }

    fn parse_layers(&mut self) -> Option<LayersStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `layers`
        let span = self.peek().span;
        let TokenKind::IntLit(n) = *self.peek_kind() else {
            self.emit(
                span,
                "E-SYNTH-PARSE-017",
                "expected layer count (positive integer)",
                "a positive integer",
                self.describe_current(),
                None,
            );
            return None;
        };
        self.bump();
        if !(1..=64).contains(&n) {
            self.emit(
                span,
                "E-SYNTH-PARSE-018",
                "layer count out of range",
                "an integer in [1, 64]",
                format!("{n}"),
                None,
            );
            return None;
        }
        let end = self.last_offset();
        Some(LayersStmt {
            count: u32::try_from(n).unwrap(),
            span: Span::new(start, end),
        })
    }

    /// `outline <width> x <height> [reason "<text>"]` — a fixed board
    /// rectangle whose bottom-left corner is the board origin — and its
    /// shaped forms: `outline circle <diameter>`, `outline rounded_rect
    /// <width> x <height> radius <r>`, and `outline polygon (<x>, <y>) …`.
    /// A non-rectangular board used to be expressible only as a polygon
    /// hand-written into the placement sidecar, which the placer never
    /// saw; all three forms are statements of the source instead.
    #[allow(clippy::too_many_lines)] // one arm per outline shape
    fn parse_outline(&mut self) -> Option<OutlineStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `outline`
        let shape_word = match self.peek_kind() {
            TokenKind::Ident(name) => Some(name.clone()),
            _ => None,
        };
        let kind = match shape_word.as_deref() {
            Some("circle" | "round") => {
                self.bump();
                let diameter = self.expect_value()?;
                let diameter = self.outline_dimension(diameter, "diameter")?;
                OutlineKindAst::Circle { diameter }
            }
            Some("rounded_rect" | "rounded") => {
                self.bump();
                let (width, height) = self.parse_outline_pair()?;
                if !matches!(self.peek_kind(), TokenKind::KwRadius)
                    && !matches!(self.peek_kind(), TokenKind::Ident(name) if name == "radius")
                {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-052",
                        "expected `radius` after a rounded_rect outline",
                        "`radius <r>`, e.g. `outline rounded_rect 60mm x 30mm radius 3mm`",
                        self.describe_current(),
                        None,
                    );
                    return None;
                }
                self.bump();
                let radius = self.expect_value()?;
                let radius = self.outline_dimension(radius, "corner radius")?;
                OutlineKindAst::RoundedRect {
                    width,
                    height,
                    radius,
                }
            }
            Some("polygon") => {
                self.bump();
                let points = self.parse_polygon_vertices(
                    "a polygon outline",
                    "`outline polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`",
                )?;
                OutlineKindAst::Polygon { points }
            }
            _ => {
                let (width, height) = self.parse_outline_pair()?;
                OutlineKindAst::Rect { width, height }
            }
        };
        let mut reason = None;
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "reason") {
            self.bump();
            let TokenKind::StringLit(text) = self.peek_kind().clone() else {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-047",
                    "expected a quoted, non-empty outline reason",
                    "a quoted reason, e.g. `reason \"fits the enclosure\"`",
                    self.describe_current(),
                    None,
                );
                return None;
            };
            if text.trim().is_empty() {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-047",
                    "outline reason must not be empty",
                    "a non-empty quoted reason, e.g. `reason \"fits the enclosure\"`",
                    "an empty string".to_string(),
                    None,
                );
                return None;
            }
            self.bump();
            reason = Some(text);
        }
        let end = self.last_offset();
        Some(OutlineStmt {
            kind,
            reason,
            span: Span::new(start, end),
        })
    }

    /// `<width> x <height>` — the dimension pair a rectangle or rounded
    /// rectangle outline is written with.
    fn parse_outline_pair(&mut self) -> Option<(ValueWithUnit, ValueWithUnit)> {
        let width = self.expect_value()?;
        let width = self.outline_dimension(width, "width")?;
        if !matches!(self.peek_kind(), TokenKind::Ident(name) if name == "x") {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-041",
                "expected `x` between the outline width and height",
                "`x`, e.g. `outline 60mm x 30mm`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let height = self.expect_value()?;
        let height = self.outline_dimension(height, "height")?;
        Some((width, height))
    }

    /// Reject a non-positive outline dimension where it was written; the
    /// unit itself is checked during lowering.
    fn outline_dimension(&mut self, value: ValueWithUnit, side: &str) -> Option<ValueWithUnit> {
        if value.literal.parse::<f64>().is_ok_and(|v| v > 0.0) {
            return Some(value);
        }
        self.emit(
            value.span,
            "E-SYNTH-PARSE-042",
            "outline dimension must be positive",
            "a positive length, e.g. `60mm`",
            format!(
                "`{}{}` as the outline {side}",
                value.literal,
                value.unit.as_str()
            ),
            None,
        );
        None
    }

    fn parse_manufacturer(&mut self) -> Option<ManufacturerStmt> {
        let start = self.peek().span.byte_start;
        self.bump();
        let name = self.expect_string(
            "E-SYNTH-PARSE-015",
            "expected manufacturer name (quoted string)",
        )?;
        // A body makes it a definition: `manufacturer "MyFab" { … }`.
        let limits = if matches!(self.peek_kind(), TokenKind::LBrace) {
            self.bump();
            Some(self.parse_limits_body("manufacturer", &LimitsBody::NAMES))
        } else {
            None
        };
        let end = self.last_offset();
        Some(ManufacturerStmt {
            name,
            limits,
            span: Span::new(start, end),
        })
    }

    /// `limits { min_via_diameter 0.4mm min_annular_ring 0.1mm }`: the
    /// manufacturing limits the board states for itself.
    fn parse_limits(&mut self) -> Option<LimitsStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `limits`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open limits body",
                "`limits { min_via_diameter 0.4mm }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let body = self.parse_limits_body("limits", &LimitsBody::NAMES);
        Some(LimitsStmt {
            body,
            span: Span::new(start, self.last_offset()),
        })
    }

    /// The limits between the braces of a `limits` block or a `manufacturer`
    /// definition, the opening brace already consumed. `block` names the
    /// statement in the messages, and `names` are the limits it may state.
    fn parse_limits_body(&mut self, block: &str, names: &[&str]) -> LimitsBody {
        let mut body = LimitsBody::default();
        loop {
            self.skip_error_tokens();
            let name = match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(name) if names.contains(&name.as_str()) => name.clone(),
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-012",
                        &format!("unknown {block} limit"),
                        &format!("one of: {}", names.join(", ")),
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                    // The value of a limit that is not one, so it is not
                    // reported as a second unknown limit.
                    if matches!(self.peek_kind(), TokenKind::Value { .. }) {
                        self.bump();
                    }
                    continue;
                }
            };
            let Some(slot) = body.slot(&name) else {
                self.bump();
                continue;
            };
            if slot.is_some() {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-046",
                    &format!("duplicate `{name}` limit"),
                    &format!("one `{name}` per {block} block"),
                    format!("a second `{name}`; the first one stands"),
                    None,
                );
            }
            self.bump();
            let value = self.expect_value();
            if let Some(slot) = body.slot(&name).filter(|slot| slot.is_none()) {
                *slot = value;
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        body
    }

    /// `area "NAME" { polygon (x, y) …  layers "F.Cu", …  limits { … } }`: a
    /// named part of the board and the limits that hold inside it.
    #[allow(clippy::too_many_lines)] // one arm per part of the block
    fn parse_area(&mut self) -> Option<AreaStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `area`
        let name = self.expect_string(
            "E-SYNTH-PARSE-057",
            "expected the area's name (quoted string)",
        )?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open area body",
                "`area \"NAME\" { polygon (0mm, 0mm) (10mm, 0mm) (10mm, 10mm) }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut points: Option<Vec<(ValueWithUnit, ValueWithUnit)>> = None;
        let mut layers = Vec::new();
        let mut limits: Option<LimitsBody> = None;
        loop {
            self.skip_error_tokens();
            match self.peek_kind().clone() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(word) if word == "polygon" => {
                    let again = points.is_some().then(|| self.peek().span);
                    self.bump();
                    let Some(read) = self.parse_polygon_vertices(
                        "an area polygon",
                        "`polygon (0mm, 0mm) (10mm, 0mm) (10mm, 10mm)`",
                    ) else {
                        // Leave the block, so its other parts are not read
                        // as board statements and reported again.
                        self.skip_to_block_end();
                        return None;
                    };
                    if let Some(again) = again {
                        self.emit(
                            again,
                            "E-SYNTH-PARSE-057",
                            "an area has one polygon",
                            "one `polygon` in an area; write a second area for a second shape",
                            "a second `polygon`; the first one stands".to_string(),
                            None,
                        );
                    } else {
                        points = Some(read);
                    }
                }
                TokenKind::KwLayers => {
                    self.bump();
                    while let Some(layer) = self.expect_string_optional() {
                        layers.push(layer);
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
                TokenKind::Ident(word) if word == "limits" => {
                    let again = limits.is_some().then(|| self.peek().span);
                    self.bump();
                    if !matches!(self.peek_kind(), TokenKind::LBrace) {
                        self.emit(
                            self.peek().span,
                            "E-SYNTH-PARSE-003",
                            "expected `{` to open the area's limits",
                            "`limits { min_clearance 0.1mm }`",
                            self.describe_current(),
                            None,
                        );
                        continue;
                    }
                    self.bump();
                    let read = self.parse_limits_body("area", &AreaStmt::LIMIT_NAMES);
                    if let Some(again) = again {
                        self.emit(
                            again,
                            "E-SYNTH-PARSE-057",
                            "an area has one limits block",
                            "one `limits { … }` in an area",
                            "a second `limits`; the first one stands".to_string(),
                            None,
                        );
                    } else {
                        limits = Some(read);
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-057",
                        "unexpected attribute inside area",
                        "`polygon (<x>, <y>) …`, `layers \"F.Cu\", …` or `limits { … }`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        let points = points.unwrap_or_default();
        if points.is_empty() {
            self.emit(
                Span::new(start, end),
                "E-SYNTH-PARSE-057",
                "an area needs a polygon",
                "`polygon (0mm, 0mm) (10mm, 0mm) (10mm, 10mm)` inside the area",
                "an area with no `polygon`".to_string(),
                None,
            );
            // Reported, and still a statement: the block was read to its
            // closing brace, so there is nothing to skip past. Lowering
            // leaves out an area with no outline.
        }
        Some(AreaStmt {
            name,
            points,
            layers,
            limits,
            span: Span::new(start, end),
        })
    }

    /// `requires via_in_pad` — a fabrication process the board needs.
    ///
    /// The capability is taken as a bare identifier and not resolved here.
    /// A board naming a process this build does not know about is still a
    /// board worth checking, so the unknown name is a lowering diagnostic
    /// rather than a parse error that discards everything after it.
    fn parse_requires(&mut self) -> Option<RequiresStmt> {
        let start = self.peek().span.byte_start;
        self.bump();
        let capability = self.expect_ident(
            "E-SYNTH-PARSE-039",
            "expected the name of a required fabrication process",
        )?;
        let end = self.last_offset();
        Some(RequiresStmt {
            capability,
            span: Span::new(start, end),
        })
    }

    /// `requirements { ... }`: what the board must meet (ADR 0003).
    ///
    /// A malformed line is reported and skipped up to the next line, so one
    /// typo does not hide the rest of the block.
    fn parse_requirements(&mut self) -> Option<RequirementsStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `requirements`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open requirements body",
                "`requirements { supply usb 4.75V to 5.25V }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_error_tokens();
            let entry_start = self.peek().span.byte_start;
            let entry = match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(name) if name == "supply" => {
                    self.bump();
                    self.parse_requirement_supply(entry_start)
                }
                TokenKind::Ident(name) if name == "ambient" => {
                    self.bump();
                    self.parse_requirement_ambient(entry_start)
                }
                TokenKind::Ident(name) if name == "size" => {
                    self.bump();
                    self.parse_requirement_size(entry_start)
                }
                TokenKind::KwLayers => {
                    self.bump();
                    self.parse_requirement_layers(entry_start)
                }
                TokenKind::Ident(name) if name == "device" || name == "link" => {
                    let device = name == "device";
                    self.bump();
                    self.parse_system_requirement(entry_start, device)
                }
                TokenKind::Ident(name) if name == "must" => {
                    self.bump();
                    self.parse_requirement_must(entry_start)
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-049",
                        "unknown requirement",
                        "`supply`, `ambient`, `size`, `layers` or `must`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                    None
                }
            };
            match entry {
                Some(item) => items.push(item),
                None => self.skip_to_requirement(),
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(RequirementsStmt {
            items,
            span: Span::new(start, end),
        })
    }

    /// After a malformed requirement, skip to the next line's keyword or the
    /// closing brace.
    fn skip_to_requirement(&mut self) {
        while !matches!(
            self.peek_kind(),
            TokenKind::RBrace | TokenKind::Eof | TokenKind::KwLayers
        ) && !matches!(
            self.peek_kind(),
            TokenKind::Ident(name) if matches!(name.as_str(), "supply" | "ambient" | "size" | "must" | "device" | "link")
        ) {
            self.bump();
        }
    }

    /// The optional trailing `assumed` marker.
    fn eat_assumed(&mut self) -> bool {
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "assumed") {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Report a malformed requirement line.
    fn requirement_error(&mut self, title: &str, expected: &str) {
        self.emit(
            self.peek().span,
            "E-SYNTH-PARSE-050",
            title,
            expected,
            self.describe_current(),
            None,
        );
    }

    /// `<min> to <max>`, or one value when `single` allows it.
    fn parse_requirement_range(
        &mut self,
        single: bool,
        example: &str,
    ) -> Option<(synth_ast::ValueWithUnit, synth_ast::ValueWithUnit)> {
        let min = self.expect_value()?;
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "to") {
            self.bump();
            let max = self.expect_value()?;
            Some((min, max))
        } else if single {
            Some((min.clone(), min))
        } else {
            self.requirement_error(
                "expected `to` between the lowest and highest value",
                example,
            );
            None
        }
    }

    fn parse_requirement_supply(&mut self, entry_start: u32) -> Option<RequirementAst> {
        let name = self.expect_ident(
            "E-SYNTH-PARSE-050",
            "expected the supply's name, e.g. `usb` or `battery`",
        )?;
        let (min, max) = self.parse_requirement_range(true, "`supply usb 4.75V to 5.25V`")?;
        let assumed = self.eat_assumed();
        Some(RequirementAst::Supply {
            name,
            min,
            max,
            assumed,
            span: Span::new(entry_start, self.last_offset()),
        })
    }

    fn parse_requirement_ambient(&mut self, entry_start: u32) -> Option<RequirementAst> {
        let (min, max) = self.parse_requirement_range(false, "`ambient -20C to 70C`")?;
        let assumed = self.eat_assumed();
        Some(RequirementAst::Ambient {
            min,
            max,
            assumed,
            span: Span::new(entry_start, self.last_offset()),
        })
    }

    fn parse_requirement_size(&mut self, entry_start: u32) -> Option<RequirementAst> {
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "fit") {
            self.bump();
            let assumed = self.eat_assumed();
            return Some(RequirementAst::SizeFit {
                assumed,
                span: Span::new(entry_start, self.last_offset()),
            });
        }
        let about = matches!(self.peek_kind(), TokenKind::Ident(name) if name == "about");
        if about {
            self.bump();
        }
        let width = self.expect_value()?;
        if !matches!(self.peek_kind(), TokenKind::Ident(name) if name == "x") {
            self.requirement_error(
                "expected `x` between the largest width and height",
                "`size 50mm x 30mm`",
            );
            return None;
        }
        self.bump();
        let height = self.expect_value()?;
        let assumed = self.eat_assumed();
        Some(RequirementAst::Size {
            width,
            height,
            about,
            assumed,
            span: Span::new(entry_start, self.last_offset()),
        })
    }

    fn parse_requirement_layers(&mut self, entry_start: u32) -> Option<RequirementAst> {
        let count = match self.peek_kind() {
            TokenKind::IntLit(n) if *n > 0 => u32::try_from(*n).ok(),
            _ => None,
        };
        let Some(count) = count else {
            self.requirement_error(
                "expected the required copper layer count",
                "a positive whole number, e.g. `layers 2`",
            );
            return None;
        };
        self.bump();
        let assumed = self.eat_assumed();
        Some(RequirementAst::Layers {
            count,
            assumed,
            span: Span::new(entry_start, self.last_offset()),
        })
    }

    fn parse_system_requirement(&mut self, start: u32, device: bool) -> Option<RequirementAst> {
        let id = self.expect_string("E-SYNTH-PARSE-049", "expected system requirement ID")?;
        let first =
            self.expect_string("E-SYNTH-PARSE-049", "expected quoted kind or source pin")?;
        let second = self.expect_string(
            "E-SYNTH-PARSE-049",
            "expected quoted part ID or destination pin",
        )?;
        let count = if device {
            let count = match self.peek_kind() {
                TokenKind::IntLit(n) if *n > 0 => u32::try_from(*n).ok(),
                _ => None,
            };
            let Some(count) = count else {
                self.requirement_error(
                    "expected a positive device count",
                    "a positive whole number",
                );
                return None;
            };
            self.bump();
            count
        } else {
            0
        };
        let assumed = self.eat_assumed();
        let span = Span::new(start, self.last_offset());
        if id.trim().is_empty() || first.trim().is_empty() || second.trim().is_empty() {
            self.requirement_error("system fields cannot be empty", "quoted non-empty strings");
            return None;
        }
        Some(if device {
            RequirementAst::Device {
                id,
                kind: first,
                part: second,
                count,
                assumed,
                span,
            }
        } else {
            RequirementAst::Link {
                id,
                from: first,
                to: second,
                assumed,
                span,
            }
        })
    }

    fn parse_requirement_must(&mut self, entry_start: u32) -> Option<RequirementAst> {
        let text = match self.peek_kind() {
            TokenKind::StringLit(text) if !text.trim().is_empty() => text.clone(),
            _ => {
                self.requirement_error(
                    "expected the requirement as a quoted, non-empty sentence",
                    "`must \"ESD protection on the USB data lines\"`",
                );
                return None;
            }
        };
        self.bump();
        let assumed = self.eat_assumed();
        Some(RequirementAst::Must {
            text,
            assumed,
            span: Span::new(entry_start, self.last_offset()),
        })
    }

    fn parse_revision(&mut self) -> Option<RevisionStmt> {
        let start = self.peek().span.byte_start;
        self.bump();
        let rev =
            self.expect_string("E-SYNTH-PARSE-019", "expected revision tag (quoted string)")?;
        let end = self.last_offset();
        Some(RevisionStmt {
            rev,
            span: Span::new(start, end),
        })
    }

    /// Parse `waive "CODE" "target" "reason"`, or the same written
    /// `override` for a blocking finding of the board check. The validator
    /// decides which codes each may name; this only records the declaration.
    fn parse_waive(&mut self) -> Option<WaiveStmt> {
        let start = self.peek().span.byte_start;
        let overrides = matches!(self.peek_kind(), TokenKind::Ident(name) if name == "override");
        self.bump(); // consume `waive` or `override`
        let code = self.expect_string(
            "E-SYNTH-PARSE-001",
            if overrides {
                "expected diagnostic code (quoted string) after `override`"
            } else {
                "expected diagnostic code (quoted string) after `waive`"
            },
        )?;
        let target = self.expect_string(
            "E-SYNTH-PARSE-001",
            "expected waiver target (quoted string)",
        )?;
        let reason = self.expect_string(
            "E-SYNTH-PARSE-001",
            "expected waiver reason (quoted string)",
        )?;
        let end = self.last_offset();
        Some(WaiveStmt {
            code,
            target,
            reason,
            overrides,
            span: Span::new(start, end),
        })
    }

    /// Parse a board-level `claim "name"` with an optional `experimental`
    /// marker. The allow-list is empty, so validation decides whether the
    /// claim is accepted; this only records what the author declared.
    fn parse_claim(&mut self) -> Option<ClaimStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `claim`
        let name =
            self.expect_string("E-SYNTH-PARSE-001", "expected claim name (quoted string)")?;
        let mut experimental = false;
        if let TokenKind::Ident(word) = self.peek_kind()
            && word == "experimental"
        {
            experimental = true;
            self.bump();
        }
        let end = self.last_offset();
        Some(ClaimStmt {
            name,
            experimental,
            span: Span::new(start, end),
        })
    }

    fn parse_company(&mut self) -> Option<CompanyStmt> {
        let start = self.peek().span.byte_start;
        self.bump();
        let name =
            self.expect_string("E-SYNTH-PARSE-015", "expected company name (quoted string)")?;
        let end = self.last_offset();
        Some(CompanyStmt {
            name,
            span: Span::new(start, end),
        })
    }

    /// Parse a `legends on|off` board statement (schematic-quality
    /// plan Phase A3). Anything but the bare identifiers `on`/`off`
    /// is `E-SYNTH-PARSE-033` with a patch inserting the valid form.
    fn parse_legends(&mut self) -> Option<LegendsStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `legends`
        let val_span = self.peek().span;
        let word = self.expect_ident(
            "E-SYNTH-PARSE-033",
            "expected `on` or `off` after `legends`",
        )?;
        let enabled = match word.as_str() {
            "on" => true,
            "off" => false,
            _ => {
                self.emit(
                    val_span,
                    "E-SYNTH-PARSE-033",
                    "expected `on` or `off` after `legends`",
                    "`on` or `off`",
                    word,
                    Some(Patch {
                        confidence: 0.8,
                        rationale: Some("legends takes only `on` or `off`".into()),
                        patch_consequence_preview: None,
                        kind: PatchKind::ReplaceRange {
                            range: val_span,
                            replacement: "off".into(),
                        },
                    }),
                );
                return None;
            }
        };
        let end = self.last_offset();
        Some(LegendsStmt {
            enabled,
            span: Span::new(start, end),
        })
    }

    /// Parse a `labels on|off` board statement (absmach/synth#374). The
    /// default is `on`; anything but the bare identifiers `on`/`off` is
    /// `E-SYNTH-PARSE-033` with a patch inserting the valid form, as
    /// `legends` does.
    fn parse_labels(&mut self) -> Option<LabelsStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `labels`
        let val_span = self.peek().span;
        let word =
            self.expect_ident("E-SYNTH-PARSE-033", "expected `on` or `off` after `labels`")?;
        let enabled = match word.as_str() {
            "on" => true,
            "off" => false,
            _ => {
                self.emit(
                    val_span,
                    "E-SYNTH-PARSE-033",
                    "expected `on` or `off` after `labels`",
                    "`on` or `off`",
                    word,
                    Some(Patch {
                        confidence: 0.8,
                        rationale: Some("labels takes only `on` or `off`".into()),
                        patch_consequence_preview: None,
                        kind: PatchKind::ReplaceRange {
                            range: val_span,
                            replacement: "on".into(),
                        },
                    }),
                );
                return None;
            }
        };
        let end = self.last_offset();
        Some(LabelsStmt {
            enabled,
            span: Span::new(start, end),
        })
    }

    fn parse_component(&mut self) -> Option<ComponentDeclAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `component`
        let refdes =
            self.expect_ident("E-SYNTH-PARSE-010", "expected component refdes identifier")?;
        if !matches!(self.peek_kind(), TokenKind::Colon) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-012",
                "expected `:` after refdes",
                "`:`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.7,
                    rationale: Some("insert `:` separator".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: ":".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();
        let kind = self.expect_ident("E-SYNTH-PARSE-013", "expected component kind identifier")?;
        let part = self.expect_string(
            "E-SYNTH-PARSE-016",
            "expected part identifier (quoted string)",
        )?;
        // Trailing attributes may appear in any order, before and/or
        // after a `{ … }` body: `value`, the structured-value fields
        // (`tolerance`, `voltage`, `power`, `dielectric`), per-instance
        // sourcing, voltage-clearance approval, `dnp`, and `placement_hint`.
        // Redundant repetition is harmless.
        let mut value = None;
        let mut properties: BTreeMap<String, String> = BTreeMap::new();
        let mut dnp = false;
        let mut placement_hint = None;
        let mut escape = None;
        loop {
            if self.parse_component_attribute(&mut value, &mut properties, &mut dnp) {
                continue;
            }
            match self.peek_kind() {
                TokenKind::KwPlacementHint => {
                    placement_hint = self.parse_placement_hint();
                }
                TokenKind::Ident(name) if name == "escape" => {
                    escape = self.parse_escape();
                }
                TokenKind::LBrace => {
                    self.bump(); // consume `{`
                    loop {
                        self.skip_error_tokens();
                        match self.peek_kind() {
                            TokenKind::RBrace | TokenKind::Eof => break,
                            TokenKind::KwPlacementHint => {
                                placement_hint = self.parse_placement_hint();
                            }
                            TokenKind::Ident(name) if name == "escape" => {
                                escape = self.parse_escape();
                            }
                            _ => {
                                if !self.parse_component_attribute(
                                    &mut value,
                                    &mut properties,
                                    &mut dnp,
                                ) {
                                    self.emit(
                                        self.peek().span,
                                        "E-SYNTH-PARSE-029",
                                        "unexpected keyword inside component body",
                                        "`placement_hint`, `escape`, `tolerance`, `voltage`, \
                                         `power_rating`, `dielectric`, or `dnp`",
                                        self.describe_current(),
                                        None,
                                    );
                                    self.bump();
                                }
                            }
                        }
                    }
                    if matches!(self.peek_kind(), TokenKind::RBrace) {
                        self.bump();
                    }
                }
                _ => break,
            }
        }
        let end = self.last_offset();
        Some(ComponentDeclAst {
            refdes,
            kind,
            part: Some(part),
            value,
            dnp,
            properties,
            placement_hint,
            escape,
            span: Span::new(start, end),
        })
    }

    /// `escape { method underpad  layers "In1.Cu", "In2.Cu" }`, or
    /// `escape { off }`.
    ///
    /// Attribute names are taken as identifiers rather than reserved
    /// keywords, so a design already using `escape`, `method` or `off` as a
    /// name keeps parsing — the same treatment `current`, `plane` and
    /// `color` get inside a netclass.
    fn parse_escape(&mut self) -> Option<EscapeAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `escape`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open escape body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `{`

        let mut method = None;
        let mut layers = Vec::new();
        let mut off = false;
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(name) if name == "method" => {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::Colon) {
                        self.bump();
                    }
                    method = self.expect_ident(
                        "E-SYNTH-PARSE-040",
                        "expected an escape method (`channel` or `underpad`)",
                    );
                }
                // `layers` is a reserved keyword — `layers 4` declares the
                // board's copper count — so it arrives as KwLayers, not as an
                // identifier like `method` and `off` do.
                TokenKind::KwLayers => {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::Colon) {
                        self.bump();
                    }
                    while let TokenKind::StringLit(_) = self.peek_kind() {
                        if let Some(layer) =
                            self.expect_string("E-SYNTH-PARSE-040", "expected a copper layer name")
                        {
                            layers.push(layer);
                        }
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.bump();
                        }
                    }
                }
                TokenKind::Ident(name) if name == "off" => {
                    self.bump();
                    off = true;
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-040",
                        "unexpected attribute inside escape",
                        "`method <channel|underpad>`, `layers \"<layer>\", …`, or `off`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(EscapeAst {
            method,
            layers,
            off,
            span: Span::new(start, end),
        })
    }

    /// Consume one component attribute (`value`, a structured-value
    /// field, voltage-clearance approval, or `dnp`). Returns `false` when the current token is not
    /// one of them, leaving the cursor untouched.
    fn parse_component_attribute(
        &mut self,
        value: &mut Option<String>,
        properties: &mut BTreeMap<String, String>,
        dnp: &mut bool,
    ) -> bool {
        // A quoted string is a literal; `$name` is a parameter
        // reference resolved when a module is instantiated. Stored with
        // the `$` retained so the two never collide.
        if matches!(self.peek_kind(), TokenKind::KwValue) {
            self.bump(); // consume `value`
            if matches!(self.peek_kind(), TokenKind::Dollar) {
                self.bump();
                if let Some(name) =
                    self.expect_ident("E-SYNTH-PARSE-027", "expected parameter name after `$`")
                {
                    *value = Some(format!("${name}"));
                }
            } else if matches!(self.peek_kind(), TokenKind::StringLit(_)) {
                if let Some(s) = self.expect_string(
                    "E-SYNTH-PARSE-027",
                    "expected component value after `value`",
                ) {
                    *value = Some(s);
                }
            } else if matches!(self.peek_kind(), TokenKind::Value { .. }) {
                // Phase D4 (syntax half): a parametric literal
                // (`value 10kohm`, `value 100nF`) is normalised to the
                // display string KiCad and the BOM render. Resolving it
                // against the registry to pick a concrete E-series part
                // is the remaining work.
                if let Some(v) = self.expect_value() {
                    *value = Some(format!("{}{}", v.literal, v.unit.as_str()));
                }
            } else {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-027",
                    "expected component value after `value`",
                    "a quoted string (`value \"10k\"`) or a unit literal (`value 10kohm`)",
                    self.describe_current(),
                    None,
                );
            }
            return true;
        }
        if let Some(field) = structured_field(self.peek_kind()) {
            self.bump(); // consume the field keyword
            if let Some(s) = self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected a quoted value after the field keyword",
            ) {
                properties.insert(field.to_string(), s);
            }
            return true;
        }
        // Per-instance sourcing. Plain identifiers, not reserved words, so a
        // design that already uses `mpn` as a name keeps parsing. Stored
        // lowercase, which never collides with the capitalised KiCad fields.
        if let TokenKind::Ident(name) = self.peek_kind()
            && matches!(
                name.as_str(),
                "lcsc_pn"
                    | "mpn"
                    | "tempco"
                    | "temp_range"
                    | "vout_margin"
                    | "covers"
                    | "voltage_clearance_approval"
            )
        {
            let key = name.clone();
            self.bump();
            if let Some(s) = self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected a quoted value after the field keyword",
            ) {
                if key == "voltage_clearance_approval" && s.trim().is_empty() {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-002",
                        "voltage-clearance approval needs a reason",
                        "a non-empty reason citing the component's voltage/creepage rating",
                        "an empty approval reason".to_string(),
                        None,
                    );
                } else {
                    properties.insert(key, s);
                }
            }
            return true;
        }
        if matches!(self.peek_kind(), TokenKind::KwDnp) {
            self.bump(); // consume `dnp`
            *dnp = true;
            return true;
        }
        false
    }

    #[allow(clippy::too_many_lines)]
    fn parse_placement_hint(&mut self) -> Option<PlacementHintAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `placement_hint`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open placement_hint body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `{`
        let mut component = None;
        let mut attrs = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwRegion => {
                    if let Some((v, sp)) = self.parse_placement_ident_attr("region") {
                        attrs.push(PlacementHintAttr::Region(v, sp));
                    }
                }
                TokenKind::KwComponent => {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::Colon) {
                        self.bump();
                    }
                    component = match self.peek_kind() {
                        TokenKind::StringLit(_) => self.expect_string(
                            "E-SYNTH-PARSE-028",
                            "expected component reference designator",
                        ),
                        _ => self.expect_ident(
                            "E-SYNTH-PARSE-028",
                            "expected component reference designator",
                        ),
                    };
                }
                TokenKind::KwEdge => {
                    if let Some((v, sp)) = self.parse_placement_ident_attr("edge") {
                        attrs.push(PlacementHintAttr::Edge(v, sp));
                    }
                }
                TokenKind::KwNear => {
                    self.bump();
                    if matches!(self.peek_kind(), TokenKind::Colon) {
                        self.bump();
                    }
                    let val_span = self.peek().span;
                    let v = match self.peek_kind() {
                        TokenKind::StringLit(_) => self.expect_string(
                            "E-SYNTH-PARSE-028",
                            "expected near component identifier",
                        ),
                        _ => self.expect_ident(
                            "E-SYNTH-PARSE-028",
                            "expected near component identifier",
                        ),
                    };
                    // `near: U1.dvdd` names a pin as well as the component,
                    // matching how `connect J1.dp` spells an endpoint. The two
                    // halves are joined back into one string so the rest of the
                    // pipeline carries `near` unchanged.
                    let v = match v {
                        Some(component) if matches!(self.peek_kind(), TokenKind::Dot) => {
                            self.bump();
                            self.expect_ident(
                                "E-SYNTH-PARSE-028",
                                "expected pin identifier after `.` in near",
                            )
                            .map(|pin| format!("{component}.{pin}"))
                        }
                        other => other,
                    };
                    if let Some(v) = v {
                        attrs.push(PlacementHintAttr::Near(v, val_span));
                    }
                }
                TokenKind::KwSide => {
                    if let Some((v, sp)) = self.parse_placement_ident_attr("side") {
                        attrs.push(PlacementHintAttr::Side(v, sp));
                    }
                }
                TokenKind::KwPriority => {
                    if let Some((v, sp)) = self.parse_placement_ident_attr("priority") {
                        attrs.push(PlacementHintAttr::Priority(v, sp));
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-030",
                        "unexpected attribute inside placement_hint",
                        "one of: region, edge, near, side, priority",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(PlacementHintAst {
            component,
            attrs,
            span: Span::new(start, end),
        })
    }

    /// Shared body of the four ident-valued placement_hint attributes
    /// (`region`, `edge`, `side`, `priority`): consume the keyword,
    /// an optional `:`, then one identifier. `what` names the
    /// attribute for the diagnostic message.
    fn parse_placement_ident_attr(&mut self, what: &str) -> Option<(String, Span)> {
        self.bump(); // consume the attribute keyword
        if matches!(self.peek_kind(), TokenKind::Colon) {
            self.bump();
        }
        let val_span = self.peek().span;
        self.expect_ident("E-SYNTH-PARSE-028", &format!("expected {what} identifier"))
            .map(|v| (v, val_span))
    }

    fn parse_connection(&mut self) -> Option<ConnectionAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `connect`
        let allow_port = self.module_depth > 0;
        let from = self.parse_endpoint(allow_port)?;
        if !matches!(self.peek_kind(), TokenKind::Arrow) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-008",
                "expected `->` between endpoints",
                "`->`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.7,
                    rationale: Some("insert `->`".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: " -> ".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();
        let to = self.parse_endpoint(allow_port)?;
        // One-to-many fanout: `connect U1.vout -> C3.p1, U2.vdd, C4.p1`.
        let mut additional = Vec::new();
        while matches!(self.peek_kind(), TokenKind::Comma) {
            self.bump(); // consume `,`
            // Allow a trailing comma before `as` / `class` / EOL.
            if matches!(
                self.peek_kind(),
                TokenKind::KwAs | TokenKind::KwClass | TokenKind::RBrace | TokenKind::Eof
            ) {
                break;
            }
            additional.push(self.parse_endpoint(allow_port)?);
        }
        // Optional `as "NET"` naming and `class "CLASS"` join, in
        // either order (`as` then `class` is the documented form).
        let mut net_name = None;
        let mut netclass = None;
        for _ in 0..2 {
            match self.peek_kind() {
                TokenKind::KwAs if net_name.is_none() => {
                    self.bump(); // consume `as`
                    net_name = Some(self.expect_string(
                        "E-SYNTH-PARSE-002",
                        "expected net name (quoted string) after `as`",
                    )?);
                }
                TokenKind::KwClass if netclass.is_none() => {
                    self.bump(); // consume `class`
                    netclass = Some(self.expect_string(
                        "E-SYNTH-PARSE-002",
                        "expected netclass name (quoted string) after `class`",
                    )?);
                }
                _ => break,
            }
        }
        let end = self.last_offset();
        Some(ConnectionAst {
            from,
            to,
            additional,
            net_name,
            netclass,
            span: Span::new(start, end),
        })
    }

    /// `net "+3V3" [class "PWR"] { U1.vout, C3.p1, ... }`.
    ///
    /// The name is a quoted string so rails like `+3V3` stay spellable.
    /// An optional `class "NAME"` may appear after the name and/or as
    /// a line inside the body; endpoints are comma-separated (a
    /// trailing comma is tolerated).
    fn parse_net(&mut self) -> Option<NetDeclAst> {
        let allow_port = self.module_depth > 0;
        let start = self.peek().span.byte_start;
        self.bump(); // consume `net`
        let name = self.expect_string("E-SYNTH-PARSE-002", "expected net name (quoted string)")?;
        let mut netclass = None;
        if matches!(self.peek_kind(), TokenKind::KwClass) {
            self.bump(); // consume `class`
            netclass = Some(self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected netclass name (quoted string) after `class`",
            )?);
        }
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open net body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `{`
        let mut endpoints = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::KwClass => {
                    self.bump(); // consume `class`
                    netclass = Some(self.expect_string(
                        "E-SYNTH-PARSE-002",
                        "expected netclass name (quoted string) after `class`",
                    )?);
                }
                _ => match self.parse_endpoint(allow_port) {
                    Some(ep) => endpoints.push(ep),
                    None => {
                        self.synchronize_net_body();
                    }
                },
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(NetDeclAst {
            name,
            netclass,
            endpoints,
            span: Span::new(start, end),
        })
    }

    /// `power "+3V3" 3.3v [class "PWR"] [{ endpoints }]`.
    ///
    /// A named net with a declared nominal voltage. The endpoint body
    /// is optional: a bare declaration still materializes the rail so
    /// later `connect … as "+3V3"` lines join it.
    fn parse_power(&mut self) -> Option<PowerDeclAst> {
        let allow_port = self.module_depth > 0;
        let start = self.peek().span.byte_start;
        self.bump(); // consume `power`
        let name = self.expect_string(
            "E-SYNTH-PARSE-002",
            "expected power rail name (quoted string)",
        )?;
        let voltage = self.expect_value()?;
        let mut netclass = None;
        if matches!(self.peek_kind(), TokenKind::KwClass) {
            self.bump(); // consume `class`
            netclass = Some(self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected netclass name (quoted string) after `class`",
            )?);
        }
        let mut endpoints = Vec::new();
        if matches!(self.peek_kind(), TokenKind::LBrace) {
            self.bump(); // consume `{`
            loop {
                self.skip_error_tokens();
                match self.peek_kind() {
                    TokenKind::RBrace | TokenKind::Eof => break,
                    TokenKind::Comma => {
                        self.bump();
                    }
                    TokenKind::KwClass => {
                        self.bump(); // consume `class`
                        netclass = Some(self.expect_string(
                            "E-SYNTH-PARSE-002",
                            "expected netclass name (quoted string) after `class`",
                        )?);
                    }
                    _ => match self.parse_endpoint(allow_port) {
                        Some(ep) => endpoints.push(ep),
                        None => {
                            self.synchronize_net_body();
                        }
                    },
                }
            }
            if matches!(self.peek_kind(), TokenKind::RBrace) {
                self.bump();
            }
        }
        let end = self.last_offset();
        Some(PowerDeclAst {
            name,
            voltage,
            netclass,
            endpoints,
            span: Span::new(start, end),
        })
    }

    /// Skip to the next endpoint, `class` attr, comma, or `}` inside
    /// a `net`/`power` body so one bad entry does not poison the rest.
    fn synchronize_net_body(&mut self) {
        self.bump();
        while !self.at_eof() {
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Comma | TokenKind::KwClass | TokenKind::Ident(_) => {
                    return;
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// `notes "Title" { "line one" "line two" }`.
    ///
    /// Free-text design notes rendered on the schematic as a titled
    /// block (§21.1). Each quoted string is one line; an empty body
    /// renders the title alone.
    fn parse_notes(&mut self) -> Option<NotesDeclAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `notes`
        let title =
            self.expect_string("E-SYNTH-PARSE-002", "expected notes title (quoted string)")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open notes body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `{`
        let mut lines = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::StringLit(_) => {
                    if let Some(line) = self
                        .expect_string("E-SYNTH-PARSE-002", "expected note line (quoted string)")
                    {
                        lines.push(line);
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-019",
                        "unexpected entry inside notes",
                        "a quoted string (one line of note text)",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(NotesDeclAst {
            title,
            lines,
            span: Span::new(start, end),
        })
    }
    /// `variant "lite" [description "…"] { dnp U3 U5 }`.
    ///
    /// A variant lists the refdes left unpopulated in it; the export
    /// maps that onto KiCad's native design variants.
    fn parse_variant(&mut self) -> Option<VariantDeclStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `variant`
        let name =
            self.expect_string("E-SYNTH-PARSE-002", "expected variant name (quoted string)")?;
        let description = if matches!(self.peek_kind(), TokenKind::KwDescription) {
            self.bump(); // consume `description`
            self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected variant description (quoted string)",
            )
        } else {
            None
        };
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open variant body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `{`
        let mut dnp = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwDnp => {
                    self.bump(); // consume `dnp`
                    // One or more refdes until the body closes.
                    while let TokenKind::Ident(_) = self.peek_kind() {
                        if let Some(refdes) =
                            self.expect_ident("E-SYNTH-PARSE-010", "expected component refdes")
                        {
                            dnp.push(refdes);
                        }
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-032",
                        "unexpected keyword inside variant body",
                        "`dnp` followed by one or more component refdes",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(VariantDeclStmt {
            name,
            description,
            dnp,
            span: Span::new(start, end),
        })
    }

    /// One endpoint: `C.pin`, a quoted net name (`"I2C0.sda"`), or — only
    /// where a port can be declared (`allow_port`, i.e. inside a module)
    /// — a bare port identifier.
    fn parse_endpoint(&mut self, allow_port: bool) -> Option<EndpointAst> {
        let start = self.peek().span.byte_start;
        if let TokenKind::StringLit(_) = self.peek_kind() {
            let name =
                self.expect_string("E-SYNTH-PARSE-002", "expected net name (quoted string)")?;
            let end = self.last_offset();
            return Some(EndpointAst::net(name, Span::new(start, end)));
        }
        let component = self.expect_ident("E-SYNTH-PARSE-010", "expected component identifier")?;
        if !matches!(self.peek_kind(), TokenKind::Dot) && allow_port {
            let end = self.last_offset();
            return Some(EndpointAst::port(component, Span::new(start, end)));
        }
        if !matches!(self.peek_kind(), TokenKind::Dot) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-007",
                "expected `.` between component and pin",
                "`.`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let pin = self.expect_ident("E-SYNTH-PARSE-010", "expected pin identifier")?;
        let end = self.last_offset();
        Some(EndpointAst::pin(component, pin, Span::new(start, end)))
    }

    fn parse_diff_pair(&mut self) -> Option<DiffPairStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `diff_pair`
        // Legs reference named nets, so accept both bare idents
        // (`diff_pair USB_DP USB_DN`) and quoted names
        // (`diff_pair "USB_DP" "USB_DN"`) for rails like `+3V3`.
        let pos = self.expect_net_ref("expected positive net identifier")?;
        let neg = self.expect_net_ref("expected negative net identifier")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open diff_pair body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut attrs = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwImpedance => {
                    self.bump();
                    if let Some(v) = self.expect_value() {
                        attrs.push(DiffPairAttr::Impedance(v));
                    }
                }
                // Length between the two halves beyond which the pair stops
                // behaving as a pair. A declared tolerance is checkable; an
                // undeclared one is a promise the router cannot keep track of.
                TokenKind::KwMaxSkew => {
                    self.bump();
                    if let Some(v) = self.expect_value() {
                        attrs.push(DiffPairAttr::MaxSkew(v));
                    }
                }
                // How hard the router should try to keep the halves coupled
                // and matched: `loose` tolerates whatever routes, `tight`
                // asks for the coupled run.
                TokenKind::KwCouple => {
                    // `parse_placement_ident_attr` consumes the keyword
                    // itself, like `side` and `priority` do.
                    if let Some((v, sp)) = self.parse_placement_ident_attr("couple") {
                        attrs.push(DiffPairAttr::Couple { mode: v, span: sp });
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-019",
                        "unexpected attribute inside diff_pair",
                        "`impedance <value><unit>`, `max_skew <value><unit>`, `couple <mode>`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(DiffPairStmt {
            pos,
            neg,
            attrs,
            span: Span::new(start, end),
        })
    }

    /// The quoted copper layer names that follow, separated by commas or not.
    fn parse_layer_names(&mut self) -> Vec<String> {
        let mut layers = Vec::new();
        while let TokenKind::StringLit(_) = self.peek_kind() {
            if let Some(layer) =
                self.expect_string("E-SYNTH-PARSE-019", "expected a copper layer name")
            {
                layers.push(layer);
            }
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            }
        }
        layers
    }

    /// The layer list after a netclass's `layers`, `None` when it names none
    /// (having reported that).
    fn parse_netclass_layers(&mut self) -> Option<NetclassAttr> {
        let layers = self.parse_layer_names();
        if layers.is_empty() {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-019",
                "netclass layers names no layer",
                "`layers \"<layer>\", …`",
                self.describe_current(),
                None,
            );
            return None;
        }
        Some(NetclassAttr::Layers { layers })
    }

    /// One attribute inside a `netclass { … }` body.
    ///
    /// Lifted out of [`Self::parse_netclass`] so the loop there stays short
    /// enough to read: the body is a flat list of attributes and grows by one
    /// arm every time the language gains one.
    ///
    /// `None` when the token is not an attribute, having already reported it.
    #[allow(clippy::too_many_lines)]
    fn parse_netclass_attribute(&mut self) -> Option<NetclassAttr> {
        match self.peek_kind() {
            TokenKind::KwTraceWidth => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::TraceWidth(v));
                }
            }
            TokenKind::KwClearance => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::Clearance(v));
                }
            }
            TokenKind::KwImpedance => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::Impedance(v));
                }
            }
            // `color`, `current` and `plane` are parsed contextually
            // (identifiers, not reserved keywords) so existing designs
            // that use the words as names keep parsing.
            TokenKind::Ident(name) if name == "current" => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::Current(v));
                }
            }
            TokenKind::Ident(name) if name == "plane" => {
                self.bump();
                let layers = self.parse_layer_names();
                return Some(if layers.is_empty() {
                    NetclassAttr::Plane
                } else {
                    NetclassAttr::PlaneOn { layers }
                });
            }
            TokenKind::Ident(name) if name == "max_length" => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::MaxLength(v));
                }
            }
            // `max_skew` is a reserved keyword (it is also a `diff_pair`
            // attribute), so the lexer emits `KwMaxSkew`, never
            // `Ident("max_skew")`. Matching the identifier here would be
            // dead code and the attribute would fall through to the
            // catch-all.
            TokenKind::KwMaxSkew => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::MaxSkew(v));
                }
            }
            // Escape geometry. Contextual, unlike `max_skew` above, because
            // these two are not reserved: a design already using the words
            // as names keeps parsing.
            TokenKind::Ident(name) if name == "via_diameter" => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::ViaDiameter(v));
                }
            }
            TokenKind::Ident(name) if name == "via_drill" => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::ViaDrill(v));
                }
            }
            // The signal's edge rate, which decides whether a missing ground
            // return via is an advisory or holds the board back. Contextual,
            // like `current` and `plane`, so the words keep working as names.
            TokenKind::Ident(name) if name == "edge_rate" => {
                self.bump();
                let span = self.peek().span;
                match self.expect_ident("E-SYNTH-PARSE-028", "expected `edge_rate` value") {
                    Some(rate) if EDGE_RATES.contains(&rate.to_ascii_lowercase().as_str()) => {
                        return Some(NetclassAttr::EdgeRate {
                            rate: rate.to_ascii_lowercase(),
                            span,
                        });
                    }
                    Some(rate) => self.emit(
                        span,
                        "E-SYNTH-PARSE-019",
                        "unexpected value for `edge_rate` inside netclass",
                        "`slow`, `medium` or `fast`",
                        format!("`{rate}`"),
                        None,
                    ),
                    None => {}
                }
            }
            // `voltage` is the reserved structured-value keyword; inside a
            // netclass it takes a unit literal.
            TokenKind::KwVoltage => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::Voltage(v));
                }
            }
            TokenKind::Ident(name) if name == "target_length" => {
                self.bump();
                if let Some(v) = self.expect_value() {
                    return Some(NetclassAttr::TargetLength(v));
                }
            }
            TokenKind::Ident(name) if name == "reference" => {
                self.bump();
                if let Some(net) =
                    self.expect_string("E-SYNTH-PARSE-002", "expected the reference net name")
                {
                    return Some(NetclassAttr::Reference(net));
                }
            }
            TokenKind::Ident(name) if name == "protected" || name == "unprotected" => {
                let protected = name == "protected";
                self.bump();
                return Some(NetclassAttr::Protection { protected });
            }
            TokenKind::Ident(name) if name == "color" => {
                self.bump();
                if let Some(hex) = self.expect_string(
                    "E-SYNTH-PARSE-002",
                    "expected colour hex string (e.g. \"#c2410c\")",
                ) {
                    return Some(NetclassAttr::Color(hex));
                }
            }
            // `layers` is the reserved keyword `layers 4` uses, as inside
            // `escape { … }`, and takes the same quoted, comma-separated list.
            TokenKind::KwLayers => {
                self.bump();
                return self.parse_netclass_layers();
            }
            _ => {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-019",
                    "unexpected attribute inside netclass",
                    "`trace_width <value><unit>`, `clearance <value><unit>`, `impedance <value><unit>`, `current <value><unit>`, `max_length <value><unit>`, `max_skew <value><unit>`, `via_diameter <value><unit>`, `via_drill <value><unit>`, `edge_rate slow|medium|fast`, `layers \"<layer>\", …`, `voltage <value><unit>`, `protected`, `unprotected`, `target_length <value><unit>`, `reference \"<net>\"`, `plane`, or `color \"#rrggbb\"`",
                    self.describe_current(),
                    None,
                );
                self.bump();
            }
        }
        None
    }

    fn parse_netclass(&mut self) -> Option<NetclassStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `netclass`
        let name = self.expect_string(
            "E-SYNTH-PARSE-002",
            "expected netclass name (quoted string)",
        )?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open netclass body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut attrs = Vec::new();
        loop {
            self.skip_error_tokens();
            if matches!(self.peek_kind(), TokenKind::RBrace | TokenKind::Eof) {
                break;
            }
            if let Some(attr) = self.parse_netclass_attribute() {
                attrs.push(attr);
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(NetclassStmt {
            name,
            attrs,
            span: Span::new(start, end),
        })
    }

    /// `group "<name>" { <statement>* }` — a named sub-circuit.
    ///
    /// The body accepts the same statements a board body does, parsed
    /// by the same `parse_statement`, so a group nests (and a stray
    /// `layers` inside one is a lowering concern, not a parse error).
    fn parse_group(&mut self) -> Option<GroupStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `group`
        let name =
            self.expect_string("E-SYNTH-PARSE-002", "expected group name (quoted string)")?;
        // Optional header attributes before the body (Phase D1):
        // `color "#rrggbb"`, `region <quadrant>`, `title "…"`.
        let attrs = self.parse_group_attrs();
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open group body",
                "`{`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.6,
                    rationale: Some("open the group body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "{".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();

        if !self.enter_block(start, "group") {
            let end = self.last_offset();
            return Some(GroupStmt {
                name,
                attrs,
                statements: Vec::new(),
                span: Span::new(start, end),
            });
        }

        let mut statements = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                _ => {
                    if let Some(stmt) = self.parse_statement() {
                        statements.push(stmt);
                    } else {
                        self.synchronize();
                    }
                }
            }
        }

        self.block_depth -= 1;

        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        } else {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-004",
                "expected `}` to close group body",
                "`}`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.4,
                    rationale: Some("close the group body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "}".into(),
                    },
                }),
            );
        }

        let end = self.last_offset();
        Some(GroupStmt {
            name,
            attrs,
            statements,
            span: Span::new(start, end),
        })
    }

    /// Parse the optional `color` / `region` / `title` attributes of a
    /// `group` header (Phase D1), stopping at `{` or anything
    /// unrecognised. `color` and `title` are contextual identifiers so
    /// they stay usable as ordinary names elsewhere; `region` is
    /// already a keyword.
    fn parse_group_attrs(&mut self) -> Vec<GroupAttr> {
        let mut attrs = Vec::new();
        loop {
            match self.peek_kind() {
                TokenKind::KwRegion => {
                    self.bump();
                    if let Some(v) = self.expect_ident("E-SYNTH-PARSE-034", "expected region name")
                    {
                        attrs.push(GroupAttr::Region(v));
                    }
                }
                TokenKind::Ident(word) if word == "color" => {
                    self.bump();
                    if let Some(hex) = self.expect_string(
                        "E-SYNTH-PARSE-034",
                        "expected colour hex string (e.g. \"#c2410c\")",
                    ) {
                        attrs.push(GroupAttr::Color(hex));
                    }
                }
                TokenKind::Ident(word) if word == "title" => {
                    self.bump();
                    if let Some(title) =
                        self.expect_string("E-SYNTH-PARSE-034", "expected group title string")
                    {
                        attrs.push(GroupAttr::Title(title));
                    }
                }
                _ => break,
            }
        }
        attrs
    }

    /// `schematic { paper = "A4", overflow = "grow" }`.
    ///
    /// Both settings are parsed as bare identifiers rather than reserved
    /// keywords so a design that already uses `paper` or `overflow` as a
    /// component or group name keeps parsing. Values are validated here, at
    /// the span that actually holds the typo, instead of being carried down
    /// to lowering where a bad value would have no useful span to point at.
    fn parse_schematic(&mut self) -> Option<SchematicStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `schematic`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open schematic body",
                "`schematic { paper = \"A4\" }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut paper = None;
        let mut overflow = None;
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                // The setting name is consumed here, not in the helper: a
                // helper that returned without consuming would leave the
                // loop re-reading the same token and emitting diagnostics
                // forever.
                TokenKind::Ident(name) if name == "paper" => {
                    self.bump();
                    paper = self.parse_schematic_paper();
                }
                TokenKind::Ident(name) if name == "overflow" => {
                    self.bump();
                    overflow = self.parse_schematic_overflow();
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-012",
                        "unknown schematic setting",
                        "`paper` or `overflow`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(SchematicStmt {
            paper,
            overflow,
            span: Span::new(start, end),
        })
    }

    /// `placement { spacing = 2.0mm }`. The setting name is a bare identifier,
    /// like the `schematic` settings.
    fn parse_placement(&mut self) -> Option<PlacementStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `placement`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open placement body",
                "`placement { spacing = 2.0mm }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut spacing = None;
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(name) if name == "spacing" => {
                    self.bump();
                    if spacing.is_some() {
                        self.emit(
                            self.peek().span,
                            "E-SYNTH-PARSE-046",
                            "duplicate `spacing` setting",
                            "one `spacing` setting per placement block",
                            "a second `spacing`; the first one stands".to_string(),
                            None,
                        );
                    }
                    if self.consume_eq_after_setting() && spacing.is_none() {
                        spacing = self.expect_value();
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-012",
                        "unknown placement setting",
                        "`spacing`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(PlacementStmt {
            spacing,
            span: Span::new(start, end),
        })
    }

    /// `minimum { trace_width 0.2mm clearance 0.2mm hole_clearance 0.3mm edge_clearance 0.5mm
    /// via_diameter 0.8mm via_drill 0.4mm microvia_diameter 0.2mm
    /// microvia_drill 0.1mm }`.
    fn parse_minimum(&mut self) -> Option<MinimumStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `minimum`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open minimum body",
                "`minimum { via_diameter 0.8mm }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut minimum = MinimumStmt {
            trace_width: None,
            clearance: None,
            hole_clearance: None,
            edge_clearance: None,
            via_diameter: None,
            via_drill: None,
            annular_ring: None,
            microvia_diameter: None,
            microvia_drill: None,
            span: Span::new(start, start),
        };
        loop {
            self.skip_error_tokens();
            let (name, slot) = match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwTraceWidth => ("trace_width", &mut minimum.trace_width),
                TokenKind::KwClearance => ("clearance", &mut minimum.clearance),
                TokenKind::Ident(name) if name == "hole_clearance" => {
                    ("hole_clearance", &mut minimum.hole_clearance)
                }
                TokenKind::Ident(name) if name == "edge_clearance" => {
                    ("edge_clearance", &mut minimum.edge_clearance)
                }
                TokenKind::Ident(name) if name == "via_diameter" => {
                    ("via_diameter", &mut minimum.via_diameter)
                }
                TokenKind::Ident(name) if name == "via_drill" => {
                    ("via_drill", &mut minimum.via_drill)
                }
                TokenKind::Ident(name) if name == "annular_ring" => {
                    ("annular_ring", &mut minimum.annular_ring)
                }
                TokenKind::Ident(name) if name == "microvia_diameter" => {
                    ("microvia_diameter", &mut minimum.microvia_diameter)
                }
                TokenKind::Ident(name) if name == "microvia_drill" => {
                    ("microvia_drill", &mut minimum.microvia_drill)
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-012",
                        "unknown minimum",
                        "one of: trace_width, clearance, hole_clearance, edge_clearance, via_diameter, via_drill, annular_ring, microvia_diameter, microvia_drill",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                    continue;
                }
            };
            if slot.is_some() {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-046",
                    &format!("duplicate `{name}` minimum"),
                    &format!("one `{name}` per minimum block"),
                    format!("a second `{name}`; the first one stands"),
                    None,
                );
            }
            self.bump();
            let value = self.expect_value();
            if slot.is_none() {
                *slot = value;
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        minimum.span = Span::new(start, self.last_offset());
        Some(minimum)
    }

    /// `stackup { copper 0.035mm insulator 0.2mm er 4.2 material "FR4" … }`.
    ///
    /// The entry names (`copper`, `insulator`, `er`, `material`) are bare
    /// identifiers, like the `schematic` settings, so they stay usable as
    /// component and net names; only `stackup` itself is reserved.
    fn parse_stackup(&mut self) -> Option<StackupStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `stackup`
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open stackup body",
                "`stackup { copper 0.035mm insulator 0.2mm er 4.2 copper 0.035mm }`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut layers = Vec::new();
        loop {
            self.skip_error_tokens();
            let entry_start = self.peek().span.byte_start;
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(name) if name == "copper" => {
                    self.bump();
                    if let Some(thickness) = self.expect_value() {
                        let span = Span::new(entry_start, self.last_offset());
                        layers.push(StackupLayerAst::Copper { thickness, span });
                    }
                }
                TokenKind::Ident(name) if name == "insulator" => {
                    self.bump();
                    if let Some(layer) = self.parse_stackup_insulator(entry_start) {
                        layers.push(layer);
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-037",
                        "unknown stackup entry",
                        "`copper` or `insulator`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(StackupStmt {
            layers,
            span: Span::new(start, end),
        })
    }

    /// The part of an `insulator <thickness> er <number> [material "<name>"]`
    /// entry after the keyword.
    fn parse_stackup_insulator(&mut self, entry_start: u32) -> Option<StackupLayerAst> {
        let thickness = self.expect_value()?;
        if !matches!(self.peek_kind(), TokenKind::Ident(name) if name == "er") {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-038",
                "expected `er <number>` after the insulator thickness",
                "`er <number>`, e.g. `er 4.2`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `er`
        let er = match self.peek_kind() {
            TokenKind::IntLit(n) => n.to_string(),
            TokenKind::DecimalLit(d) => d.clone(),
            _ => {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-038",
                    "expected a plain number for the dielectric constant",
                    "a number without a unit, e.g. `4.2`",
                    self.describe_current(),
                    None,
                );
                if matches!(
                    self.peek_kind(),
                    TokenKind::StringLit(_) | TokenKind::Value { .. }
                ) {
                    self.bump();
                }
                return None;
            }
        };
        self.bump();
        let mut material = None;
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "material") {
            self.bump();
            material = self.expect_string(
                "E-SYNTH-PARSE-002",
                "expected material name (quoted string)",
            );
            if material.is_none() {
                let next_entry = matches!(self.peek_kind(), TokenKind::RBrace | TokenKind::Eof)
                    || matches!(
                        self.peek_kind(),
                        TokenKind::Ident(n) if n == "copper" || n == "insulator"
                    );
                if !next_entry {
                    self.bump();
                }
            }
        }
        let mut loss_tangent = None;
        if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "loss_tangent") {
            self.bump();
            loss_tangent = match self.peek_kind() {
                TokenKind::IntLit(n) => Some(n.to_string()),
                TokenKind::DecimalLit(d) => Some(d.clone()),
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-038",
                        "expected a plain number for the dielectric loss tangent",
                        "a number without a unit, e.g. `0.02`",
                        self.describe_current(),
                        None,
                    );
                    None
                }
            };
            if loss_tangent.is_some() {
                self.bump();
            }
        }
        let span = Span::new(entry_start, self.last_offset());
        Some(StackupLayerAst::Insulator {
            thickness,
            er,
            material,
            loss_tangent,
            span,
        })
    }

    /// `paper = "A4"` inside a `schematic { … }` body. The `paper`
    /// identifier is already consumed.
    fn parse_schematic_paper(&mut self) -> Option<SchematicPaperAst> {
        if !self.consume_eq_after_setting() {
            return None;
        }
        let value_span = self.peek().span;
        // Trim: `paper = " A4 "` is a typo, not a request for a page called
        // " A4 ", and rejecting it would send the author looking for a
        // grammar rule that does not exist.
        let raw = self.expect_string(
            "E-SYNTH-PARSE-002",
            "expected a quoted page size (e.g. \"A4\")",
        )?;
        match raw.trim().to_ascii_uppercase().as_str() {
            "A5" => Some(SchematicPaperAst::A5),
            "A4" => Some(SchematicPaperAst::A4),
            "A3" => Some(SchematicPaperAst::A3),
            "A2" => Some(SchematicPaperAst::A2),
            "A1" => Some(SchematicPaperAst::A1),
            "A0" => Some(SchematicPaperAst::A0),
            _ => {
                self.emit(
                    value_span,
                    "E-SYNTH-PARSE-035",
                    "unknown schematic page size",
                    "one of: A5, A4, A3, A2, A1, A0",
                    raw,
                    Some(Patch {
                        confidence: 0.9,
                        rationale: Some("A4 is the default page and fits most designs".into()),
                        patch_consequence_preview: None,
                        kind: PatchKind::ReplaceRange {
                            range: value_span,
                            replacement: "\"A4\"".into(),
                        },
                    }),
                );
                None
            }
        }
    }

    /// `overflow = "grow"` inside a `schematic { … }` body. The `overflow`
    /// identifier is already consumed.
    fn parse_schematic_overflow(&mut self) -> Option<SchematicOverflowAst> {
        if !self.consume_eq_after_setting() {
            return None;
        }
        let value_span = self.peek().span;
        let raw = self.expect_string(
            "E-SYNTH-PARSE-002",
            "expected a quoted overflow policy (\"grow\" or \"hierarchy\")",
        )?;
        match raw.trim().to_ascii_lowercase().as_str() {
            "grow" => Some(SchematicOverflowAst::Grow),
            // The aliases are what people actually type.
            "hierarchy" | "hierarchical" | "sheets" => Some(SchematicOverflowAst::Hierarchy),
            _ => {
                self.emit(
                    value_span,
                    "E-SYNTH-PARSE-036",
                    "unknown schematic overflow policy",
                    "one of: grow, hierarchy",
                    raw,
                    Some(Patch {
                        confidence: 0.8,
                        rationale: Some(
                            "`grow` keeps one sheet and enlarges the page; `hierarchy` splits \
                             the design into a sheet per group instead of enlarging"
                                .into(),
                        ),
                        patch_consequence_preview: None,
                        kind: PatchKind::ReplaceRange {
                            range: value_span,
                            replacement: "\"grow\"".into(),
                        },
                    }),
                );
                None
            }
        }
    }

    /// Consume the `=` after a `key = value` setting, reporting the missing
    /// token in this block's own error vocabulary.
    ///
    /// Always makes progress: on failure the offending token is skipped, so
    /// a malformed setting cannot spin the enclosing loop.
    fn consume_eq_after_setting(&mut self) -> bool {
        if matches!(self.peek_kind(), TokenKind::Eq) {
            self.bump();
            return true;
        }
        self.emit(
            self.peek().span,
            "E-SYNTH-PARSE-002",
            "expected `=` after this setting",
            "`paper = \"A4\"`",
            self.describe_current(),
            None,
        );
        if !matches!(self.peek_kind(), TokenKind::RBrace | TokenKind::Eof) {
            self.bump();
        }
        false
    }

    fn parse_sheet(&mut self) -> Option<SheetStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `sheet`
        let name =
            self.expect_string("E-SYNTH-PARSE-002", "expected sheet name (quoted string)")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open sheet body",
                "`{`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.6,
                    rationale: Some("open the sheet body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "{".into(),
                    },
                }),
            );
            return None;
        }
        self.bump();

        if !self.enter_block(start, "sheet") {
            let end = self.last_offset();
            return Some(SheetStmt {
                name,
                statements: Vec::new(),
                span: Span::new(start, end),
            });
        }

        let mut statements = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                _ => {
                    if let Some(stmt) = self.parse_statement() {
                        statements.push(stmt);
                    } else {
                        self.synchronize();
                    }
                }
            }
        }

        self.block_depth -= 1;

        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        } else {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-004",
                "expected `}` to close sheet body",
                "`}`",
                self.describe_current(),
                Some(Patch {
                    confidence: 0.4,
                    rationale: Some("close the sheet body".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: self.peek().span.byte_start,
                        text: "}".into(),
                    },
                }),
            );
        }

        let end = self.last_offset();
        Some(SheetStmt {
            name,
            statements,
            span: Span::new(start, end),
        })
    }

    /// `ground_domain <net> { join <refdes> crossing <net> stitch <join|refdes> }`.
    fn parse_ground_domain(&mut self) -> Option<GroundDomainStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `ground_domain`
        let net = self.expect_net_ref("expected the ground domain's net")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open ground_domain body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut join = None;
        let mut crossings = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind().clone() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(word) if word == "join" => {
                    let join_span = self.peek().span;
                    self.bump();
                    if let Some(refdes) =
                        self.expect_ident("E-SYNTH-PARSE-048", "expected the join part's refdes")
                    {
                        // A domain joins the other grounds at exactly one
                        // point; a second `join` must not silently replace
                        // the first.
                        if let Some(first) = &join {
                            self.emit(
                                join_span,
                                "E-SYNTH-PARSE-048",
                                "a ground_domain takes one `join`",
                                "one `join` per ground_domain",
                                format!("a second `join {refdes}` after `join {first}`"),
                                None,
                            );
                        } else {
                            join = Some(refdes);
                        }
                    }
                }
                TokenKind::Ident(word) if word == "crossing" => {
                    let item_start = self.peek().span.byte_start;
                    self.bump();
                    let Some(crossing) = self.expect_net_ref("expected the crossing signal's net")
                    else {
                        continue;
                    };
                    if !matches!(self.peek_kind(), TokenKind::Ident(w) if w == "stitch") {
                        self.emit(
                            self.peek().span,
                            "E-SYNTH-PARSE-048",
                            "expected `stitch` after the crossing net",
                            "`stitch join` or `stitch <refdes>`",
                            self.describe_current(),
                            None,
                        );
                        continue;
                    }
                    self.bump();
                    if let Some(stitch) = self.expect_ident(
                        "E-SYNTH-PARSE-048",
                        "expected `join` or the stitching part's refdes",
                    ) {
                        crossings.push(GroundCrossingAst {
                            net: crossing,
                            stitch,
                            span: Span::new(item_start, self.last_offset()),
                        });
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-048",
                        "unexpected item inside ground_domain",
                        "`join <refdes>` or `crossing <net> stitch <join|refdes>`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        Some(GroundDomainStmt {
            net,
            join,
            crossings,
            span: Span::new(start, self.last_offset()),
        })
    }

    fn parse_no_connect(&mut self) -> NoConnectStmt {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `no_connect`
        let mut pins = Vec::new();
        loop {
            let Some(pin) = self.parse_endpoint(false) else {
                self.synchronize();
                break;
            };
            pins.push(pin);
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        if pins.is_empty() {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-044",
                "`no_connect` names no pin",
                "one or more `REFDES.PIN` endpoints",
                self.describe_current(),
                None,
            );
        }
        let end = self.last_offset();
        NoConnectStmt {
            pins,
            span: Span::new(start, end),
        }
    }

    /// The `(x, y) (x, y) …` vertex list after a `polygon` keyword, already
    /// consumed, as an `outline polygon`, a `pour` and an `area` write it.
    /// `what` names the polygon in the too-few-vertices message ("a polygon
    /// outline") and `example` shows a whole statement.
    fn parse_polygon_vertices(
        &mut self,
        what: &str,
        example: &str,
    ) -> Option<Vec<(ValueWithUnit, ValueWithUnit)>> {
        let mut points = Vec::new();
        while matches!(self.peek_kind(), TokenKind::LParen) {
            self.bump();
            let x = self.expect_value()?;
            if !matches!(self.peek_kind(), TokenKind::Comma) {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-053",
                    "expected `,` between a polygon vertex's coordinates",
                    "`(<x>, <y>)`, e.g. `(40mm, 20mm)`",
                    self.describe_current(),
                    None,
                );
                return None;
            }
            self.bump();
            let y = self.expect_value()?;
            if !matches!(self.peek_kind(), TokenKind::RParen) {
                self.emit(
                    self.peek().span,
                    "E-SYNTH-PARSE-054",
                    "expected `)` after a polygon vertex",
                    "`(<x>, <y>)`, e.g. `(40mm, 20mm)`",
                    self.describe_current(),
                    None,
                );
                return None;
            }
            self.bump();
            points.push((x, y));
        }
        if points.len() < 3 {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-055",
                &format!("{what} needs at least three vertices"),
                example,
                format!("{} vertex(es)", points.len()),
                None,
            );
            return None;
        }
        Some(points)
    }

    /// Skip the rest of a `{ … }` body and its closing brace.
    fn skip_to_block_end(&mut self) {
        while !matches!(self.peek_kind(), TokenKind::RBrace | TokenKind::Eof) {
            self.bump();
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
    }

    /// `pour "NET" { around REF, REF  layers "F.Cu", …  margin 0.4mm }`, or
    /// `pour "NET" { polygon (x, y) (x, y) (x, y) …  layers "In2.Cu", … }`.
    fn parse_pour(&mut self) -> Option<PourStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `pour`
        let net = self.expect_net_ref("expected the net to pour")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open pour body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let body = self.parse_pour_body()?;
        let end = self.last_offset();
        if body.duplicate_polygon {
            return None;
        }
        // The region is given exactly one way; each other shape of the block
        // is refused here, so nothing later has to guess what was meant.
        let refusal = match (body.around.is_empty(), body.polygon.is_empty()) {
            (true, true) => Some((
                "pour names no region to fill",
                "`around REF, …` with at least one part on the net, or `polygon (x, y) …`",
                "neither an `around` list nor a `polygon`",
            )),
            (false, false) => Some((
                "pour gives its region twice",
                "either `around REF, …` or `polygon (x, y) …`, not both",
                "both an `around` list and a `polygon`",
            )),
            (true, false) if body.margin.is_some() => Some((
                "pour gives a margin to a polygon",
                "`margin` only with `around`; a polygon is filled exactly as drawn",
                "`margin` beside `polygon`",
            )),
            (true, false) if body.layers.is_empty() => Some((
                "pour gives a polygon and no layer",
                "`layers \"<copper layer>\", …` naming the layers the polygon is on",
                "a `polygon` with no `layers`",
            )),
            _ => None,
        };
        if let Some((title, expected, found)) = refusal {
            self.emit(
                Span::new(start, end),
                "E-SYNTH-PARSE-056",
                title,
                expected,
                found.to_string(),
                None,
            );
            return None;
        }
        Some(PourStmt {
            net,
            around: body.around,
            polygon: body.polygon,
            layers: body.layers,
            margin: body.margin,
            span: Span::new(start, end),
        })
    }

    fn parse_pour_body(&mut self) -> Option<ParsedPourBody> {
        let mut body = ParsedPourBody::default();
        loop {
            self.skip_error_tokens();
            match self.peek_kind().clone() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Ident(word) if word == "around" => {
                    self.bump();
                    while let Some(refdes) = self
                        .expect_ident("E-SYNTH-PARSE-056", "expected a part refdes after `around`")
                    {
                        body.around.push(refdes);
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
                TokenKind::Ident(word) if word == "polygon" => {
                    let clause_span = self.peek().span;
                    self.bump();
                    let Some(points) = self.parse_polygon_vertices(
                        "a pour polygon",
                        "`polygon (0mm, 0mm) (40mm, 0mm) (40mm, 20mm)`",
                    ) else {
                        // Leave the block, so its other attributes are not
                        // read as board statements and reported again.
                        self.skip_to_block_end();
                        return None;
                    };
                    if body.polygon_seen {
                        self.emit(
                            clause_span,
                            "E-SYNTH-PARSE-056",
                            "pour repeats its polygon",
                            "one `polygon` clause in a pour",
                            "a second `polygon` clause".to_string(),
                            None,
                        );
                        body.duplicate_polygon = true;
                    } else {
                        body.polygon = points;
                        body.polygon_seen = true;
                    }
                }
                TokenKind::KwLayers => {
                    self.bump();
                    while let Some(layer) = self.expect_string_optional() {
                        body.layers.push(layer);
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
                TokenKind::Ident(word) if word == "margin" => {
                    self.bump();
                    body.margin = self.expect_value();
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-056",
                        "unexpected attribute inside pour",
                        "`around REF, …` or `polygon (x, y) …`, `layers \"F.Cu\", …` or `margin <length>`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        Some(body)
    }

    fn parse_keepout(&mut self) -> Option<KeepoutStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `keepout`
        let name = self.expect_ident("E-SYNTH-PARSE-010", "expected keepout name identifier")?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open keepout body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut attrs = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwRadius => {
                    self.bump();
                    if let Some(v) = self.expect_value() {
                        attrs.push(KeepoutAttr::Radius(v));
                    }
                }
                TokenKind::Ident(name) if name == "anchor" => {
                    let span = self.peek().span;
                    self.bump();
                    if let Some(component) = self.expect_string(
                        "E-SYNTH-PARSE-043",
                        "expected a component refdes after `anchor`",
                    ) {
                        attrs.push(KeepoutAttr::Anchor { component, span });
                    }
                }
                TokenKind::Ident(name) if name == "at" => {
                    self.bump();
                    let Some(x) = self.expect_value() else {
                        continue;
                    };
                    let Some(y) = self.expect_value() else {
                        continue;
                    };
                    attrs.push(KeepoutAttr::At { x, y });
                }
                TokenKind::KwLayers => {
                    self.bump();
                    let mut layers = Vec::new();
                    while let Some(layer) = self.expect_string_optional() {
                        layers.push(layer);
                        if matches!(self.peek_kind(), TokenKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    attrs.push(KeepoutAttr::Layers(layers));
                }
                TokenKind::Ident(word) if word == "allow" => {
                    if let Some(attr) = self.parse_keepout_allow() {
                        attrs.push(attr);
                    }
                }
                _ => {
                    self.emit(
                        self.peek().span,
                        "E-SYNTH-PARSE-020",
                        "unexpected attribute inside keepout",
                        "`radius <value><unit>`, `anchor \"REFDES\"`, `allow \"NET\", …`",
                        self.describe_current(),
                        None,
                    );
                    self.bump();
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(KeepoutStmt {
            name,
            attrs,
            span: Span::new(start, end),
        })
    }

    /// `anchor "U1"` — the component the keepout is centred on.
    /// `allow "TMDS_D2+", "TMDS_D2-"` — the nets the keepout must let
    /// through. One or more quoted net names, comma-separated like a
    /// netclass `layers` list.
    fn parse_keepout_allow(&mut self) -> Option<KeepoutAttr> {
        let word = self.peek().span;
        self.bump(); // consume `allow`
        let mut nets = Vec::new();
        while let TokenKind::StringLit(_) = self.peek_kind() {
            if let Some(net) = self.expect_string("E-SYNTH-PARSE-002", "expected a net name") {
                nets.push(net);
            }
            if matches!(self.peek_kind(), TokenKind::Comma) {
                self.bump();
            }
        }
        if nets.is_empty() {
            self.emit(
                word,
                "E-SYNTH-PARSE-045",
                "keepout allow names no net",
                "`allow \"<net>\", …`",
                "no quoted net name followed `allow`".to_string(),
                None,
            );
            return None;
        }
        Some(KeepoutAttr::Allow { nets, span: word })
    }

    /// `module "N" (port: type, …) { param …; <statement>* }`.
    fn parse_module(&mut self) -> Option<ModuleDeclStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `module`
        let name =
            self.expect_string("E-SYNTH-PARSE-002", "expected module name (quoted string)")?;
        let ports = self.parse_port_list()?;
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open module body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        if !self.enter_block(start, "module") {
            let end = self.last_offset();
            return Some(ModuleDeclStmt {
                name,
                ports,
                params: Vec::new(),
                statements: Vec::new(),
                span: Span::new(start, end),
            });
        }
        self.module_depth += 1;
        let mut params = Vec::new();
        let mut statements = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::KwParam => {
                    if let Some(param) = self.parse_param() {
                        params.push(param);
                    }
                }
                _ => {
                    if let Some(stmt) = self.parse_statement() {
                        statements.push(stmt);
                    } else {
                        self.synchronize();
                    }
                }
            }
        }
        self.module_depth -= 1;
        self.block_depth -= 1;
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        } else {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-004",
                "expected `}` to close module body",
                "`}`",
                self.describe_current(),
                None,
            );
        }
        let end = self.last_offset();
        Some(ModuleDeclStmt {
            name,
            ports,
            params,
            statements,
            span: Span::new(start, end),
        })
    }

    /// `interface "N" (member: type, …)`.
    fn parse_interface(&mut self) -> Option<InterfaceDeclStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `interface`
        let name = self.expect_string(
            "E-SYNTH-PARSE-002",
            "expected interface name (quoted string)",
        )?;
        let members = self.parse_port_list()?;
        let end = self.last_offset();
        Some(InterfaceDeclStmt {
            name,
            members,
            span: Span::new(start, end),
        })
    }

    /// `bus "N" (member, member, …)`.
    fn parse_bus(&mut self) -> Option<BusDeclStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `bus`
        let name = self.expect_string("E-SYNTH-PARSE-002", "expected bus name (quoted string)")?;
        if !matches!(self.peek_kind(), TokenKind::LParen) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `(` to open bus member list",
                "`(`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut members = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RParen | TokenKind::Eof => break,
                TokenKind::Comma => {
                    self.bump();
                }
                _ => {
                    if let Some(m) =
                        self.expect_ident("E-SYNTH-PARSE-010", "expected bus member name")
                    {
                        members.push(m);
                    }
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RParen) {
            self.bump();
        }
        let end = self.last_offset();
        Some(BusDeclStmt {
            name,
            members,
            span: Span::new(start, end),
        })
    }

    /// `use "Module" as Label (prefix "P", param = value) { port -> target }`.
    #[allow(clippy::too_many_lines)]
    fn parse_use(&mut self) -> Option<UseStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `use`
        let module =
            self.expect_string("E-SYNTH-PARSE-002", "expected module name (quoted string)")?;
        if !matches!(self.peek_kind(), TokenKind::KwAs) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-011",
                "expected `as` after the module name",
                "`as <label>`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump(); // consume `as`
        let label = self.expect_ident("E-SYNTH-PARSE-010", "expected instance label")?;
        // Optional `( prefix "…", param = value )`.
        let mut prefix = None;
        let mut params = Vec::new();
        let mut deviations = Vec::new();
        if matches!(self.peek_kind(), TokenKind::LParen) {
            self.bump();
            loop {
                self.skip_error_tokens();
                match self.peek_kind() {
                    TokenKind::RParen | TokenKind::Eof => break,
                    TokenKind::Comma => {
                        self.bump();
                    }
                    TokenKind::KwPrefix => {
                        self.bump();
                        prefix = Some(self.expect_string(
                            "E-SYNTH-PARSE-002",
                            "expected refdes prefix (quoted string after `prefix`)",
                        )?);
                    }
                    // `deviation "reason"` on its own: an instance-level
                    // exception to the reference.
                    TokenKind::Ident(name)
                        if name == "deviation"
                            && matches!(self.peek_nth_kind(1), Some(TokenKind::StringLit(_))) =>
                    {
                        let span = self.peek().span;
                        self.bump();
                        if let Some(reason) =
                            self.expect_string("E-SYNTH-PARSE-002", "expected the deviation reason")
                        {
                            deviations.push(synth_ast::DeviationAst {
                                param: None,
                                reason,
                                span: Span::new(span.byte_start, self.last_offset()),
                            });
                        }
                    }
                    _ => {
                        let span = self.peek().span;
                        let Some(name) =
                            self.expect_ident("E-SYNTH-PARSE-010", "expected parameter name")
                        else {
                            self.bump();
                            continue;
                        };
                        if !matches!(self.peek_kind(), TokenKind::Eq) {
                            self.emit(
                                span,
                                "E-SYNTH-PARSE-008",
                                "expected `=` after the parameter name",
                                "`=`",
                                self.describe_current(),
                                None,
                            );
                            continue;
                        }
                        self.bump();
                        if let Some(v) = self.expect_value() {
                            params.push((name.clone(), v));
                        }
                        // `c_out = 47uF deviation "reason"`.
                        if matches!(self.peek_kind(), TokenKind::Ident(word) if word == "deviation")
                        {
                            let dev_start = self.peek().span.byte_start;
                            self.bump();
                            if let Some(reason) = self
                                .expect_string("E-SYNTH-PARSE-002", "expected the deviation reason")
                            {
                                deviations.push(synth_ast::DeviationAst {
                                    param: Some(name),
                                    reason,
                                    span: Span::new(dev_start, self.last_offset()),
                                });
                            }
                        }
                    }
                }
            }
            if matches!(self.peek_kind(), TokenKind::RParen) {
                self.bump();
            }
        }
        // Binding body.
        let mut bindings = Vec::new();
        if matches!(self.peek_kind(), TokenKind::LBrace) {
            self.bump();
            loop {
                self.skip_error_tokens();
                match self.peek_kind() {
                    TokenKind::RBrace | TokenKind::Eof => break,
                    TokenKind::Comma => {
                        self.bump();
                    }
                    _ => match self.parse_port_binding() {
                        Some(b) => bindings.push(b),
                        None => self.synchronize_binding_body(),
                    },
                }
            }
            if matches!(self.peek_kind(), TokenKind::RBrace) {
                self.bump();
            }
        }
        let end = self.last_offset();
        Some(UseStmt {
            module,
            label,
            prefix,
            params,
            bindings,
            deviations,
            span: Span::new(start, end),
        })
    }

    /// `bind "Bus" [: Interface] { member -> endpoint, … }`.
    fn parse_bind(&mut self) -> Option<BindStmt> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `bind`
        let bus = self.expect_string("E-SYNTH-PARSE-002", "expected bus name (quoted string)")?;
        let mut interface = None;
        if matches!(self.peek_kind(), TokenKind::Colon) {
            self.bump();
            interface =
                Some(self.expect_ident("E-SYNTH-PARSE-010", "expected interface type name")?);
        }
        if !matches!(self.peek_kind(), TokenKind::LBrace) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `{` to open bind body",
                "`{`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut connections = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Eof => break,
                TokenKind::Comma => {
                    self.bump();
                }
                _ => match self.parse_port_binding() {
                    Some(b) => connections.push(b),
                    None => self.synchronize_binding_body(),
                },
            }
        }
        if matches!(self.peek_kind(), TokenKind::RBrace) {
            self.bump();
        }
        let end = self.last_offset();
        Some(BindStmt {
            bus,
            interface,
            connections,
            span: Span::new(start, end),
        })
    }

    /// `( name: type, … )` — shared by `module` and `interface`.
    fn parse_port_list(&mut self) -> Option<Vec<PortDeclAst>> {
        if !matches!(self.peek_kind(), TokenKind::LParen) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-003",
                "expected `(` to open the port list",
                "`(`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        let mut ports = Vec::new();
        loop {
            self.skip_error_tokens();
            match self.peek_kind() {
                TokenKind::RParen | TokenKind::Eof => break,
                TokenKind::Comma => {
                    self.bump();
                }
                _ => {
                    let span = self.peek().span;
                    let Some(name) = self.expect_ident("E-SYNTH-PARSE-010", "expected port name")
                    else {
                        self.bump();
                        continue;
                    };
                    if !matches!(self.peek_kind(), TokenKind::Colon) {
                        self.emit(
                            span,
                            "E-SYNTH-PARSE-012",
                            "expected `:` between the port name and its type",
                            "`:`",
                            self.describe_current(),
                            None,
                        );
                        continue;
                    }
                    self.bump();
                    // A type is an identifier; an interface name is an
                    // identifier too, so both spell the same way. A few
                    // direction words (`power`) are lexer keywords, so
                    // those are accepted by keyword as well.
                    let ty = match self.peek_kind() {
                        TokenKind::StringLit(_) => {
                            match self.expect_string("E-SYNTH-PARSE-010", "expected port type") {
                                Some(t) => t,
                                None => continue,
                            }
                        }
                        TokenKind::KwPower => {
                            self.bump();
                            "power".to_string()
                        }
                        _ => match self.expect_ident("E-SYNTH-PARSE-010", "expected port type") {
                            Some(t) => t,
                            None => continue,
                        },
                    };
                    ports.push(PortDeclAst {
                        name,
                        ty,
                        span: Span::new(span.byte_start, self.last_offset()),
                    });
                }
            }
        }
        if matches!(self.peek_kind(), TokenKind::RParen) {
            self.bump();
        }
        Some(ports)
    }

    /// `param name[: type] = value`.
    fn parse_param(&mut self) -> Option<ParamDeclAst> {
        let start = self.peek().span.byte_start;
        self.bump(); // consume `param`
        let name = self.expect_ident("E-SYNTH-PARSE-010", "expected parameter name")?;
        let mut ty = None;
        if matches!(self.peek_kind(), TokenKind::Colon) {
            self.bump();
            ty = self.expect_ident("E-SYNTH-PARSE-010", "expected parameter type");
        }
        let mut default = None;
        if matches!(self.peek_kind(), TokenKind::Eq) {
            self.bump();
            default = self.expect_value();
        }
        let fixed = matches!(self.peek_kind(), TokenKind::Ident(word) if word == "fixed");
        if fixed {
            self.bump();
        }
        let end = self.last_offset();
        Some(ParamDeclAst {
            name,
            ty,
            default,
            fixed,
            span: Span::new(start, end),
        })
    }

    /// `port[.member] -> target`, where the target is a quoted net name,
    /// a bare net name, or a `component.pin`.
    fn parse_port_binding(&mut self) -> Option<PortBindingAst> {
        let start = self.peek().span.byte_start;
        let head = self.expect_ident("E-SYNTH-PARSE-010", "expected port or member name")?;
        let mut port = head;
        if matches!(self.peek_kind(), TokenKind::Dot) {
            self.bump();
            let member =
                self.expect_ident("E-SYNTH-PARSE-010", "expected interface member name")?;
            port = format!("{port}.{member}");
        }
        if !matches!(self.peek_kind(), TokenKind::Arrow) {
            self.emit(
                self.peek().span,
                "E-SYNTH-PARSE-008",
                "expected `->` in the binding",
                "`->`",
                self.describe_current(),
                None,
            );
            return None;
        }
        self.bump();
        // Target: quoted net, `component.pin`, or a bare net name.
        let target_span = self.peek().span;
        let target = match self.peek_kind() {
            TokenKind::StringLit(_) => {
                let name =
                    self.expect_string("E-SYNTH-PARSE-002", "expected net name (quoted string)")?;
                EndpointAst::net(name, target_span)
            }
            TokenKind::Ident(_) => {
                let first = self.expect_ident("E-SYNTH-PARSE-010", "expected target")?;
                if matches!(self.peek_kind(), TokenKind::Dot) {
                    self.bump();
                    let pin = self.expect_ident("E-SYNTH-PARSE-010", "expected pin name")?;
                    EndpointAst::pin(first, pin, target_span)
                } else {
                    // A bare name on the right is a net name.
                    EndpointAst::net(first, target_span)
                }
            }
            _ => {
                self.emit(
                    target_span,
                    "E-SYNTH-PARSE-010",
                    "expected a binding target",
                    "a net name or `component.pin`",
                    self.describe_current(),
                    None,
                );
                return None;
            }
        };
        Some(PortBindingAst {
            port,
            target,
            span: Span::new(start, self.last_offset()),
        })
    }

    /// Skip to the next binding entry after a malformed one.
    fn synchronize_binding_body(&mut self) {
        self.bump();
        while !self.at_eof() {
            match self.peek_kind() {
                TokenKind::RBrace | TokenKind::Ident(_) => return,
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn expect_ident(&mut self, code: &str, title: &str) -> Option<String> {
        let span = self.peek().span;
        if let TokenKind::Ident(_) = self.peek_kind() {
            let TokenKind::Ident(s) = self.bump().kind.clone() else {
                unreachable!()
            };
            Some(s)
        } else {
            self.emit(
                span,
                code,
                title,
                "an identifier",
                self.describe_current(),
                None,
            );
            None
        }
    }

    /// A diff_pair leg: either a bare ident (`USB_DP`) or a quoted
    /// net name (`"+3V3"`). Accepts both so legs can name any
    /// declared net.
    fn expect_net_ref(&mut self, title: &str) -> Option<String> {
        match self.peek_kind() {
            TokenKind::Ident(_) => self.expect_ident("E-SYNTH-PARSE-010", title),
            TokenKind::StringLit(_) => self.expect_string("E-SYNTH-PARSE-002", title),
            _ => {
                let span = self.peek().span;
                let found = self.describe_current();
                self.emit(
                    span,
                    "E-SYNTH-PARSE-010",
                    title,
                    "a net identifier or quoted net name",
                    found,
                    None,
                );
                None
            }
        }
    }

    fn expect_string(&mut self, code: &str, title: &str) -> Option<String> {
        let span = self.peek().span;
        if let TokenKind::StringLit(_) = self.peek_kind() {
            let TokenKind::StringLit(s) = self.bump().kind.clone() else {
                unreachable!()
            };
            Some(s)
        } else {
            self.emit(
                span,
                code,
                title,
                "a quoted string",
                self.describe_current(),
                None,
            );
            None
        }
    }

    fn expect_string_optional(&mut self) -> Option<String> {
        if let TokenKind::StringLit(_) = self.peek_kind() {
            let TokenKind::StringLit(s) = self.bump().kind.clone() else {
                unreachable!()
            };
            Some(s)
        } else {
            None
        }
    }

    fn expect_value(&mut self) -> Option<ValueWithUnit> {
        let tok_span = self.peek().span;
        if let TokenKind::Value { literal, unit } = self.peek_kind() {
            let v = ValueWithUnit {
                literal: literal.clone(),
                unit: *unit,
                span: tok_span,
            };
            self.bump();
            Some(v)
        } else {
            self.emit(
                tok_span,
                "E-SYNTH-PARSE-026",
                "expected number with unit",
                "a number followed by a unit (e.g., `20mm`, `90ohm`)",
                self.describe_current(),
                None,
            );
            None
        }
    }

    /// On parse error, advance to the next safe recovery point so that
    /// one syntactic mistake doesn't poison the rest of the parse.
    fn synchronize(&mut self) {
        // First, always consume at least one token so we make progress.
        self.bump();
        while !self.at_eof() {
            match self.peek_kind() {
                TokenKind::RBrace
                | TokenKind::KwLayers
                | TokenKind::KwOutline
                | TokenKind::KwManufacturer
                | TokenKind::KwComponent
                | TokenKind::KwConnect
                | TokenKind::KwNet
                | TokenKind::KwPower
                | TokenKind::KwNotes
                | TokenKind::KwLabels
                | TokenKind::KwModule
                | TokenKind::KwInterface
                | TokenKind::KwBus
                | TokenKind::KwUse
                | TokenKind::KwBind
                | TokenKind::KwDiffPair
                | TokenKind::KwNetclass
                | TokenKind::KwKeepout
                | TokenKind::KwStackup
                | TokenKind::KwGroup
                | TokenKind::KwSheet
                | TokenKind::KwPlacementHint => return,
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// Enter the body of a `group`, `sheet` or `module` whose `{` was just
    /// consumed. Returns `false` when that body would exceed
    /// [`MAX_NESTED_BLOCKS`]: `E-SYNTH-PARSE-051` is emitted and the body is
    /// skipped iteratively, so the caller yields a block with no statements
    /// instead of one stack frame per level.
    fn enter_block(&mut self, start: u32, kind: &str) -> bool {
        if self.block_depth >= MAX_NESTED_BLOCKS {
            let end = self.skip_block_body();
            let expected =
                format!("at most {MAX_NESTED_BLOCKS} nested `group`, `sheet` or `module` blocks");
            self.emit(
                Span::new(start, end),
                "E-SYNTH-PARSE-051",
                "nesting depth limit exceeded",
                &expected,
                format!("a `{kind}` nested {} levels deep", self.block_depth + 1),
                None,
            );
            return false;
        }
        self.block_depth += 1;
        true
    }

    /// Consume tokens through the `}` closing the block whose `{` was just
    /// consumed, without recursing. Returns that `}`'s byte end.
    fn skip_block_body(&mut self) -> u32 {
        let mut depth = 0usize;
        while !self.at_eof() {
            let opens = matches!(self.peek_kind(), TokenKind::LBrace);
            let closes = matches!(self.peek_kind(), TokenKind::RBrace);
            if closes && depth == 0 {
                let end = self.peek().span.byte_end;
                self.bump();
                return end;
            }
            if opens {
                depth += 1;
            } else if closes {
                depth -= 1;
            }
            self.bump();
        }
        self.last_offset()
    }

    fn last_offset(&self) -> u32 {
        if self.pos == 0 {
            return 0;
        }
        self.tokens[self.pos - 1].span.byte_end
    }

    fn describe_current(&self) -> String {
        match self.peek_kind() {
            TokenKind::Eof => "end of file".to_string(),
            TokenKind::LBrace => "`{`".to_string(),
            TokenKind::RBrace => "`}`".to_string(),
            TokenKind::Colon => "`:`".to_string(),
            TokenKind::Dot => "`.`".to_string(),
            TokenKind::Arrow => "`->`".to_string(),
            TokenKind::KwBoard => "`board`".to_string(),
            TokenKind::KwImport => "`import`".to_string(),
            TokenKind::KwLayers => "`layers`".to_string(),
            TokenKind::KwOutline => "`outline`".to_string(),
            TokenKind::KwManufacturer => "`manufacturer`".to_string(),
            TokenKind::KwRevision => "`revision`".to_string(),
            TokenKind::KwCompany => "`company`".to_string(),
            TokenKind::KwSchematic => "`schematic`".to_string(),
            TokenKind::KwStackup => "`stackup`".to_string(),
            TokenKind::KwRequires => "`requires`".to_string(),
            TokenKind::KwLegends => "`legends`".to_string(),
            TokenKind::KwLabels => "`labels`".to_string(),
            TokenKind::KwComponent => "`component`".to_string(),
            TokenKind::KwConnect => "`connect`".to_string(),
            TokenKind::KwNet => "`net`".to_string(),
            TokenKind::KwPower => "`power`".to_string(),
            TokenKind::KwNotes => "`notes`".to_string(),
            TokenKind::KwDnp => "`dnp`".to_string(),
            TokenKind::KwModule => "`module`".to_string(),
            TokenKind::KwInterface => "`interface`".to_string(),
            TokenKind::KwBus => "`bus`".to_string(),
            TokenKind::KwUse => "`use`".to_string(),
            TokenKind::KwBind => "`bind`".to_string(),
            TokenKind::KwPrefix => "`prefix`".to_string(),
            TokenKind::KwParam => "`param`".to_string(),
            TokenKind::KwAs => "`as`".to_string(),
            TokenKind::KwClass => "`class`".to_string(),
            TokenKind::KwDiffPair => "`diff_pair`".to_string(),
            TokenKind::KwNetclass => "`netclass`".to_string(),
            TokenKind::KwKeepout => "`keepout`".to_string(),
            TokenKind::KwGroup => "`group`".to_string(),
            TokenKind::KwSheet => "`sheet`".to_string(),
            TokenKind::KwImpedance => "`impedance`".to_string(),
            TokenKind::KwMaxSkew => "`max_skew`".to_string(),
            TokenKind::KwCouple => "`couple`".to_string(),
            TokenKind::KwTraceWidth => "`trace_width`".to_string(),
            TokenKind::KwClearance => "`clearance`".to_string(),
            TokenKind::KwRadius => "`radius`".to_string(),
            TokenKind::KwValue => "`value`".to_string(),
            TokenKind::KwTolerance => "`tolerance`".to_string(),
            TokenKind::KwVoltage => "`voltage`".to_string(),
            TokenKind::KwPowerRating => "`power_rating`".to_string(),
            TokenKind::KwDielectric => "`dielectric`".to_string(),
            TokenKind::KwVariant => "`variant`".to_string(),
            TokenKind::KwDescription => "`description`".to_string(),
            TokenKind::KwPlacementHint => "`placement_hint`".to_string(),
            TokenKind::KwRegion => "`region`".to_string(),
            TokenKind::KwEdge => "`edge`".to_string(),
            TokenKind::KwNear => "`near`".to_string(),
            TokenKind::KwSide => "`side`".to_string(),
            TokenKind::KwPriority => "`priority`".to_string(),
            TokenKind::Ident(s) => format!("identifier `{s}`"),
            TokenKind::Comma => "`,`".to_string(),
            TokenKind::LParen => "`(`".to_string(),
            TokenKind::RParen => "`)`".to_string(),
            TokenKind::Eq => "`=`".to_string(),
            TokenKind::Dollar => "`$`".to_string(),
            TokenKind::StringLit(_) => "a string literal".to_string(),
            TokenKind::IntLit(n) => format!("integer `{n}`"),
            TokenKind::DecimalLit(d) => format!("number `{d}`"),
            TokenKind::Value { literal, unit } => format!("`{literal}{}`", unit.as_str()),
            TokenKind::Error(_) => "an unrecognized token".to_string(),
        }
    }

    fn emit(
        &mut self,
        span: Span,
        code: &str,
        title: &str,
        expected: &str,
        found: String,
        fix: Option<Patch>,
    ) {
        let mut b = DiagnosticBuilder::new(code, Severity::Error, title)
            .location(Location::from_span(self.file.clone(), span))
            .expected(expected)
            .found(found)
            .explanation_url(format!("synth.docs/diagnostics/{code}"));
        if let Some(p) = fix {
            b = b.suggested_fix(p);
        }
        self.diagnostics.push(b.build());
    }

    fn emit_lex_diagnostic(&mut self, span: Span, e: &LexError) {
        let (code, title, expected, found, fix) = match e {
            LexError::UnterminatedString => (
                "E-SYNTH-PARSE-021",
                "unterminated string literal",
                "a closing `\"`",
                "end of line or end of file".to_string(),
                Some(Patch {
                    confidence: 0.4,
                    rationale: Some("close the string".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::InsertAt {
                        at: span.byte_end,
                        text: "\"".into(),
                    },
                }),
            ),
            LexError::InvalidEscape(c) => (
                "E-SYNTH-PARSE-022",
                "invalid escape sequence in string",
                "one of `\\\\`, `\\\"`, `\\n`, `\\t`, `\\r`",
                format!("`\\{c}`"),
                None,
            ),
            LexError::UnknownUnit(u) => (
                "E-SYNTH-PARSE-023",
                "unknown engineering unit",
                "one of: mm, mil, ohm, kohm, mohm, v, mv, a, ma, mhz, ghz, pf, nf, uf",
                format!("`{u}`"),
                None,
            ),
            LexError::InvalidNumber(s) => (
                "E-SYNTH-PARSE-024",
                "invalid number literal",
                "an integer or decimal",
                format!("`{s}`"),
                None,
            ),
            LexError::UnexpectedChar(c) => (
                "E-SYNTH-PARSE-006",
                "unexpected character",
                "a valid token",
                // `escape_debug` keeps a printable character as itself and
                // renders an invisible one (a BOM) legibly.
                format!("`{}`", c.escape_debug()),
                Some(Patch {
                    confidence: 0.5,
                    rationale: Some("remove the unexpected character".into()),
                    patch_consequence_preview: None,
                    kind: PatchKind::DeleteRange { range: span },
                }),
            ),
            LexError::UnterminatedBlockComment => (
                "E-SYNTH-PARSE-025",
                "unterminated block comment",
                "a closing `*/`",
                "end of file".to_string(),
                None,
            ),
        };
        let mut b = DiagnosticBuilder::new(code, Severity::Error, title)
            .location(Location::from_span(self.file.clone(), span))
            .expected(expected)
            .found(found)
            .explanation_url(format!("synth.docs/diagnostics/{code}"));
        if let Some(p) = fix {
            b = b.suggested_fix(p);
        }
        self.diagnostics.push(b.build());
    }
}

/// Move deferred board-level named hints to their target component.
///
/// A `placement_hint { component: "U1" … }` immediately following the
/// final component can be consumed by the component parser as if it
/// were inline; this pass re-homes any such hint to the component it
/// names. Pure statement reshuffling — no diagnostics.
fn rehome_deferred_hints(statements: &mut [StatementAst]) {
    let deferred_hints: Vec<(String, PlacementHintAst)> = statements
        .iter_mut()
        .filter_map(|stmt| {
            let StatementAst::Component(component) = stmt else {
                return None;
            };
            if !matches!(
                component.placement_hint.as_ref(),
                Some(hint) if hint.component.is_some()
            ) {
                return None;
            }
            let hint = component.placement_hint.take()?;
            let target = hint.component.clone()?;
            Some((
                target,
                PlacementHintAst {
                    component: None,
                    attrs: hint.attrs,
                    span: hint.span,
                },
            ))
        })
        .collect();
    for (target, hint) in deferred_hints {
        if let Some(StatementAst::Component(component)) = statements.iter_mut().find(|stmt| {
            matches!(stmt, StatementAst::Component(c) if c.refdes.eq_ignore_ascii_case(&target))
        }) {
            component.placement_hint = Some(hint);
        }
    }
}

/// Canonical KiCad field name for a structured-value keyword, or `None`
/// when the token is not one.
fn structured_field(kind: &TokenKind) -> Option<&'static str> {
    match kind {
        TokenKind::KwTolerance => Some("Tolerance"),
        TokenKind::KwVoltage => Some("Voltage"),
        TokenKind::KwPowerRating => Some("Power"),
        TokenKind::KwDielectric => Some("Dielectric"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::token::lex;

    #[test]
    fn parse_net_declaration() {
        let src = r#"board "b" {
            net "+3V3" {
                U1.vout, C3.p1, U2.vdd
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Net(n) = &ast.board.statements[0] else {
            panic!("Expected net statement")
        };
        assert_eq!(n.name, "+3V3");
        assert_eq!(n.endpoints.len(), 3);
        assert_eq!(n.endpoints[0].component, "U1");
        assert_eq!(n.endpoints[0].pin, "vout");
    }

    #[test]
    fn parse_net_with_class() {
        let src = r#"board "b" {
            net "+3V3" class "PWR" {
                U1.vout
                class "PWR"
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Net(n) = &ast.board.statements[0] else {
            panic!("Expected net statement")
        };
        assert_eq!(n.netclass.as_deref(), Some("PWR"));
        assert_eq!(n.endpoints.len(), 1);
    }

    #[test]
    fn parse_power_declaration() {
        let src = r#"board "b" {
            power "+3V3" 3.3v
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Power(p) = &ast.board.statements[0] else {
            panic!("Expected power statement")
        };
        assert_eq!(p.name, "+3V3");
        assert_eq!(p.voltage.literal, "3.3");
        assert!(p.endpoints.is_empty());
    }

    #[test]
    fn parse_power_with_body_and_class() {
        let src = r#"board "b" {
            power "+3V3" 3.3v class "PWR" {
                U1.vout, C3.p1
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Power(p) = &ast.board.statements[0] else {
            panic!("Expected power statement")
        };
        assert_eq!(p.netclass.as_deref(), Some("PWR"));
        assert_eq!(p.endpoints.len(), 2);
    }

    #[test]
    fn parse_connect_one_to_many_with_name() {
        let src = r#"board "b" {
            connect U1.vout -> C3.p1, U2.vdd as "+3V3"
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Connection(c) = &ast.board.statements[0] else {
            panic!("Expected connection statement")
        };
        assert_eq!(c.from.component, "U1");
        assert_eq!(c.to.pin, "p1");
        assert_eq!(c.additional.len(), 1);
        assert_eq!(c.additional[0].component, "U2");
        assert_eq!(c.net_name.as_deref(), Some("+3V3"));
    }

    #[test]
    fn parse_diff_pair_quoted_names() {
        let src = r#"board "b" {
            diff_pair "USB_DP" "USB_DN" {
                impedance 90ohm
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::DiffPair(d) = &ast.board.statements[0] else {
            panic!("Expected diff_pair statement")
        };
        assert_eq!(d.pos, "USB_DP");
        assert_eq!(d.neg, "USB_DN");
    }

    #[test]
    fn parse_module_and_use() {
        let src = r#"board "b" {
            module "Sensor" (vdd: power, gnd: ground, i2c: I2C, alert: output) {
                param r_pull: resistance = 4.7kohm
                component U1: sensor "bmp280_pressure"
                component R1: resistor "r_generic_0603" value $r_pull
                connect U1.vdd -> vdd
                connect U1.sda -> i2c.sda
                connect U1.int -> alert
                connect U1.sda -> R1.p1
            }
            interface "I2C" (sda: i2c_sda, scl: i2c_scl)
            bus "I2C0" (sda, scl)
            use "Sensor" as CH1 (prefix "CH1_") {
                vdd -> "3V3"
                i2c -> "I2C0"
                alert -> "ALERT_1"
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Module(m) = &ast.board.statements[0] else {
            panic!("expected module")
        };
        assert_eq!(m.name, "Sensor");
        assert_eq!(m.ports.len(), 4);
        assert_eq!(m.params.len(), 1);
        assert_eq!(m.statements.len(), 6, "2 components + 4 connects");
        let StatementAst::Use(u) = &ast.board.statements[3] else {
            panic!("expected use")
        };
        assert_eq!(u.module, "Sensor");
        assert_eq!(u.label, "CH1");
        assert_eq!(u.prefix.as_deref(), Some("CH1_"));
        assert_eq!(u.bindings.len(), 3);
        assert_eq!(u.bindings[1].port, "i2c");
    }

    #[test]
    fn bare_endpoint_is_still_an_error_at_board_level() {
        let src = r#"board "b" {
            component U1: mcu "rp2350"
            component U2: mcu "rp2350"
            connect U1.gp0 -> U2
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-007"),
            "a bare endpoint at board level is not a port: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_component_structured_values() {
        let res = parse(
            lex(
                r#"board "b" { component C1: capacitor "c_generic_0603" value "100nF" tolerance "10%" voltage "25V" power_rating "0.1W" dielectric "X7R" }"#,
            ),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Component(c) = &ast.board.statements[0] else {
            panic!("Expected component statement")
        };
        assert_eq!(c.value.as_deref(), Some("100nF"));
        assert_eq!(
            c.properties.get("Tolerance").map(String::as_str),
            Some("10%")
        );
        assert_eq!(c.properties.get("Voltage").map(String::as_str), Some("25V"));
        assert_eq!(c.properties.get("Power").map(String::as_str), Some("0.1W"));
        assert_eq!(
            c.properties.get("Dielectric").map(String::as_str),
            Some("X7R")
        );
    }

    #[test]
    fn parse_component_instance_sourcing() {
        let res = parse(
            lex(
                r#"board "b" { component R1: resistor "r_generic_0603" value "1k" lcsc_pn "C110776" mpn "RT0603BRD071KL" }"#,
            ),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Component(c) = &ast.board.statements[0] else {
            panic!("Expected component statement")
        };
        assert_eq!(
            c.properties.get("lcsc_pn").map(String::as_str),
            Some("C110776")
        );
        assert_eq!(
            c.properties.get("mpn").map(String::as_str),
            Some("RT0603BRD071KL")
        );
    }

    #[test]
    fn parse_component_voltage_clearance_approval_requires_a_reason() {
        let accepted = parse(
            lex(
                r#"board "b" { component U1: ic "part" voltage_clearance_approval "datasheet rates the adjacent pins" }"#,
            ),
            "test.synth".into(),
        );
        assert!(
            accepted.diagnostics.is_empty(),
            "{:?}",
            accepted.diagnostics
        );
        let ast = accepted.ast.unwrap();
        let StatementAst::Component(component) = &ast.board.statements[0] else {
            panic!("Expected component statement")
        };
        assert_eq!(
            component
                .properties
                .get("voltage_clearance_approval")
                .map(String::as_str),
            Some("datasheet rates the adjacent pins")
        );

        let empty = parse(
            lex(r#"board "b" { component U1: ic "part" voltage_clearance_approval "  " }"#),
            "test.synth".into(),
        );
        assert!(
            empty
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "E-SYNTH-PARSE-002"),
            "{:?}",
            empty.diagnostics
        );
    }

    #[test]
    fn parse_component_unit_literal_value() {
        // Phase D4 (syntax half): `value 10kohm` / `value 100nF`
        // normalise to the display string, and units are
        // case-insensitive.
        let res = parse(
            lex(r#"board "b" {
                    component R1: resistor "r_generic_0603" value 10kohm
                    component C1: capacitor "c_generic_0603" value 100nF
                }"#),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Component(r) = &ast.board.statements[0] else {
            panic!("Expected component statement")
        };
        assert_eq!(r.value.as_deref(), Some("10kohm"));
        let StatementAst::Component(c) = &ast.board.statements[1] else {
            panic!("Expected component statement")
        };
        assert_eq!(c.value.as_deref(), Some("100nf"));
    }

    #[test]
    fn parse_variant_block() {
        let res = parse(
            lex(r#"board "b" {
                component U3: sensor "bmp280_pressure"
                variant "lite" description "no extras" { dnp U3 U5 }
            }"#),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Variant(v) = &ast.board.statements[1] else {
            panic!("Expected variant statement")
        };
        assert_eq!(v.name, "lite");
        assert_eq!(v.description.as_deref(), Some("no extras"));
        assert_eq!(v.dnp, vec!["U3", "U5"]);
    }

    #[test]
    fn parse_component_with_dnp() {
        for src in [
            r#"board "b" { component R7: resistor "r_generic_0603" dnp }"#,
            r#"board "b" { component R7: resistor "r_generic_0603" value "10k" dnp }"#,
            r#"board "b" { component R7: resistor "r_generic_0603" { placement_hint { near: "U1" } } dnp }"#,
        ] {
            let res = parse(lex(src), "test.synth".into());
            assert!(res.diagnostics.is_empty(), "{src}: {:?}", res.diagnostics);
            let ast = res.ast.unwrap();
            let StatementAst::Component(c) = &ast.board.statements[0] else {
                panic!("Expected component statement")
            };
            assert!(c.dnp, "{src}");
        }
        // Absence of the flag lowers to false (and serializes away).
        let res = parse(
            lex(r#"board "b" { component R7: resistor "r_generic_0603" }"#),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Component(c) = &ast.board.statements[0] else {
            panic!("Expected component statement")
        };
        assert!(!c.dnp);
        let v = serde_json::to_value(&ast).unwrap();
        assert!(v["board"]["statements"][0].get("dnp").is_none());
    }

    #[test]
    fn parse_notes_block() {
        let src = r#"board "b" {
            notes "Power" {
                "3V3 rail powers the MCU."
                "Keep bulk caps close to U1."
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Notes(n) = &ast.board.statements[0] else {
            panic!("Expected notes statement")
        };
        assert_eq!(n.title, "Power");
        assert_eq!(n.lines.len(), 2);
        assert_eq!(n.lines[0], "3V3 rail powers the MCU.");
    }

    #[test]
    fn parse_component_with_placement_hint() {
        let src = r#"board "b" {
            component U1: mcu "stm32h743" {
                placement_hint { region: top_left  priority: hard }
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.ast.is_some(),
            "AST should be parsed: {:?}",
            res.diagnostics
        );
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let stmt = &ast.board.statements[0];
        let StatementAst::Component(c) = stmt else {
            panic!("Expected component statement")
        };
        assert!(c.placement_hint.is_some());
        let hint = c.placement_hint.as_ref().unwrap();
        assert_eq!(hint.attrs.len(), 2);
    }

    #[test]
    fn parse_board_level_named_placement_hint() {
        let src = r#"board "b" {
            component J2: connector "header_1x20"
            placement_hint { component: "J2" edge: right priority: hard }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Component(component) = &ast.board.statements[0] else {
            panic!("expected component statement")
        };
        let hint = component
            .placement_hint
            .as_ref()
            .expect("named hint attached");
        assert!(hint.component.is_none());
        assert!(
            hint.attrs
                .iter()
                .any(|attr| matches!(attr, PlacementHintAttr::Edge(edge, _) if edge == "right"))
        );
    }

    #[test]
    fn parse_outline_statement() {
        let res = parse(
            lex(r#"board "b" { outline 60mm x 30mm }"#),
            "test.synth".into(),
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.expect("outline parses");
        let StatementAst::Outline(outline) = &ast.board.statements[0] else {
            panic!("expected an outline statement")
        };
        let synth_ast::OutlineKindAst::Rect { width, height } = &outline.kind else {
            panic!("a bare dimension pair is a rectangle outline");
        };
        assert_eq!(width.literal, "60");
        assert_eq!(width.unit, synth_ast::Unit::Mm);
        assert_eq!(height.literal, "30");
    }

    #[test]
    fn outline_requires_an_x_between_the_dimensions() {
        let res = parse(
            lex(r#"board "b" { outline 60mm 30mm }"#),
            "test.synth".into(),
        );
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-041"),
            "{:?}",
            res.diagnostics
        );
    }

    #[test]
    fn outline_dimensions_need_a_unit() {
        let res = parse(
            lex(r#"board "b" { outline 60 x 30mm }"#),
            "test.synth".into(),
        );
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-026"),
            "{:?}",
            res.diagnostics
        );
    }

    #[test]
    fn a_zero_outline_dimension_is_rejected() {
        let res = parse(
            lex(r#"board "b" { outline 0mm x 30mm }"#),
            "test.synth".into(),
        );
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-042"),
            "{:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_revision_statement() {
        let src = r#"board "b" {
            revision "A"
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let stmt = &ast.board.statements[0];
        let StatementAst::Revision(r) = stmt else {
            panic!("Expected revision statement")
        };
        assert_eq!(r.rev, "A");
    }

    #[test]
    fn parse_waive_statement() {
        let src = r#"board "b" {
            waive "W-SYNTH-CONNECT-009" "D1" "LED sinks current, no pull-up needed"
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Waive(stmt) = &ast.board.statements[0] else {
            panic!("expected waive");
        };
        assert!(!stmt.overrides);
        assert_eq!(stmt.code, "W-SYNTH-CONNECT-009");
        assert_eq!(stmt.target, "D1");
        assert_eq!(stmt.reason, "LED sinks current, no pull-up needed");
    }

    #[test]
    fn parse_override_statement() {
        let src = r#"board "b" {
            override "courtyards_overlap" "J1 H102" "the hole sits in the socket's cut-out"
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Waive(stmt) = &ast.board.statements[0] else {
            panic!("expected override");
        };
        assert!(stmt.overrides);
        assert_eq!(stmt.code, "courtyards_overlap");
        assert_eq!(stmt.target, "J1 H102");
    }

    #[test]
    fn parse_claim_statement() {
        let src = r#"board "b" {
            claim "iec61508_sil3"
            claim "iso13849_ple" experimental
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Claim(first) = &ast.board.statements[0] else {
            panic!("expected claim");
        };
        assert_eq!(first.name, "iec61508_sil3");
        assert!(!first.experimental);
        let StatementAst::Claim(second) = &ast.board.statements[1] else {
            panic!("expected claim");
        };
        assert_eq!(second.name, "iso13849_ple");
        assert!(second.experimental);
    }

    #[test]
    fn parse_company_statement() {
        let src = r#"board "b" {
            company "Absmach"
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let stmt = &ast.board.statements[0];
        let StatementAst::Company(c) = stmt else {
            panic!("Expected company statement")
        };
        assert_eq!(c.name, "Absmach");
    }

    #[test]
    fn parse_schematic_paper_accepts_the_whole_ladder() {
        for paper in ["A5", "A4", "A3", "A2", "a4", " A4 "] {
            let src = format!("board \"b\" {{\n schematic {{ paper = \"{paper}\" }}\n}}");
            let res = parse(lex(&src), "test.synth".into());
            assert!(
                res.diagnostics.is_empty(),
                "{paper} should parse: {:?}",
                res.diagnostics
            );
            let ast = res.ast.unwrap();
            let StatementAst::Schematic(sc) = &ast.board.statements[0] else {
                panic!("expected a schematic statement for {paper}");
            };
            assert!(sc.paper.is_some(), "{paper} should yield a paper");
        }
    }

    #[test]
    fn parse_schematic_paper_is_case_insensitive() {
        let src = "board \"b\" {\n schematic { paper = \"a3\" }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Schematic(sc) = &ast.board.statements[0] else {
            panic!("expected schematic");
        };
        assert_eq!(sc.paper, Some(SchematicPaperAst::A3));
    }

    #[test]
    fn parse_schematic_overflow_policies() {
        for (text, want) in [
            ("grow", Some(SchematicOverflowAst::Grow)),
            ("hierarchy", Some(SchematicOverflowAst::Hierarchy)),
            ("HIERARCHICAL", Some(SchematicOverflowAst::Hierarchy)),
            ("sheets", Some(SchematicOverflowAst::Hierarchy)),
        ] {
            let src = format!("board \"b\" {{\n schematic {{ overflow = \"{text}\" }}\n}}");
            let res = parse(lex(&src), "t.synth".into());
            assert!(res.diagnostics.is_empty(), "{text}: {:?}", res.diagnostics);
            let ast = res.ast.unwrap();
            let StatementAst::Schematic(sc) = &ast.board.statements[0] else {
                panic!("expected schematic for {text}");
            };
            assert_eq!(sc.overflow, want, "{text}");
        }
    }

    #[test]
    fn parse_schematic_rejects_an_unknown_overflow_policy() {
        let src = "board \"b\" {\n schematic { overflow = \"shrink\" }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-036"),
            "expected E-SYNTH-PARSE-036, got {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn a_setting_without_an_equals_sign_terminates() {
        // The body loop must always make progress: a helper that returns
        // without consuming would re-read the same token and emit
        // diagnostics until the process ran out of memory.
        for body in ["paper", "overflow", "paper paper", "overflow overflow"] {
            let src = format!("board \"b\" {{\n schematic {{ {body} }}\n}}");
            let res = parse(lex(&src), "t.synth".into());
            assert!(!res.diagnostics.is_empty(), "{body} should be an error");
            assert!(
                res.diagnostics.len() < 10,
                "{body} produced {} diagnostics, so the parser is looping",
                res.diagnostics.len()
            );
        }
    }

    #[test]
    fn parse_schematic_paper_accepts_a1_and_a0() {
        for want in ["A1", "A0"] {
            let src = format!("board \"b\" {{\n schematic {{ paper = \"{want}\" }}\n}}");
            let res = parse(lex(&src), "t.synth".into());
            assert!(res.diagnostics.is_empty(), "{want}: {:?}", res.diagnostics);
            let ast = res.ast.unwrap();
            let StatementAst::Schematic(sc) = &ast.board.statements[0] else {
                panic!("expected schematic");
            };
            assert!(sc.paper.is_some());
        }
    }

    #[test]
    fn parse_schematic_rejects_an_unknown_paper_size() {
        let src = "board \"b\" {\n schematic { paper = \"A9\" }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-035"),
            "expected E-SYNTH-PARSE-035, got {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_schematic_rejects_a_non_quoted_paper_size() {
        let src = "board \"b\" {\n schematic { paper = A4 }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert!(!res.diagnostics.is_empty(), "bare A4 must be an error");
    }

    #[test]
    fn parse_schematic_with_an_empty_body_is_legal_and_leaves_the_default() {
        let src = "board \"b\" {\n schematic { }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Schematic(sc) = &ast.board.statements[0] else {
            panic!("expected schematic");
        };
        assert_eq!(sc.paper, None, "an empty block must not pick a size");
    }

    #[test]
    fn parse_legends_on_and_off() {
        for (word, enabled) in [("on", true), ("off", false)] {
            let src = format!("board \"b\" {{\n legends {word}\n}}");
            let tokens = lex(&src);
            let res = parse(tokens, "test.synth".into());
            assert!(
                res.diagnostics.is_empty(),
                "Diagnostics should be empty: {:?}",
                res.diagnostics
            );
            let ast = res.ast.unwrap();
            let StatementAst::Legends(l) = &ast.board.statements[0] else {
                panic!("Expected legends statement");
            };
            assert_eq!(l.enabled, enabled);
        }
    }

    #[test]
    fn parse_labels_on_and_off() {
        for (word, enabled) in [("on", true), ("off", false)] {
            let src = format!("board \"b\" {{\n labels {word}\n}}");
            let tokens = lex(&src);
            let res = parse(tokens, "test.synth".into());
            assert!(
                res.diagnostics.is_empty(),
                "Diagnostics should be empty: {:?}",
                res.diagnostics
            );
            let ast = res.ast.unwrap();
            let StatementAst::Labels(l) = &ast.board.statements[0] else {
                panic!("Expected labels statement");
            };
            assert_eq!(l.enabled, enabled);
        }
    }

    #[test]
    fn parse_labels_rejects_other_words() {
        let src = r#"board "b" {
            labels maybe
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-033"),
            "expected E-SYNTH-PARSE-033, got {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_legends_rejects_other_words() {
        let src = r#"board "b" {
            legends maybe
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-033"),
            "expected E-SYNTH-PARSE-033, got {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_netclass_statement() {
        let src = r#"board "b" {
            netclass "PWR" {
                trace_width 0.5mm
                clearance 0.2mm
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let stmt = &ast.board.statements[0];
        let StatementAst::Netclass(n) = stmt else {
            panic!("Expected netclass statement")
        };
        assert_eq!(n.name, "PWR");
        assert_eq!(n.attrs.len(), 2);
    }

    #[test]
    fn parse_netclass_impedance_and_current_attributes() {
        let src = r#"board "b" {
            netclass "RF" {
                trace_width 0.3mm
                impedance 50ohm
                current 1.5A
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(n) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            n.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::Impedance(v) if v.literal == "50")),
            "impedance attr must parse: {:?}",
            n.attrs
        );
        assert!(
            n.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::Current(v) if v.literal == "1.5")),
            "current attr must parse: {:?}",
            n.attrs
        );
    }

    #[test]
    fn parse_netclass_plane_attribute() {
        let src = r#"board "b" {
            netclass "PWR" {
                trace_width 0.5mm
                plane
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(n) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            n.attrs.iter().any(|a| matches!(a, NetclassAttr::Plane)),
            "plane attr must parse: {:?}",
            n.attrs
        );
    }

    #[test]
    fn parse_netclass_edge_rate_medium() {
        let src = r#"board "b" {
            netclass "SDRAM" {
                edge_rate medium
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(class) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            class
                .attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::EdgeRate { rate, .. } if rate == "medium")),
            "edge_rate medium must parse: {:?}",
            class.attrs
        );
    }

    #[test]
    fn parse_netclass_edge_rate_attribute() {
        // Contextual, not a keyword: the words must keep working as names.
        let src = r#"board "b" {
            netclass "I2C" {
                edge_rate slow
            }
            netclass "SPI" {
                edge_rate fast
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(slow) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            slow.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::EdgeRate { rate, .. } if rate == "slow")),
            "edge_rate attr must parse: {:?}",
            slow.attrs
        );
        let StatementAst::Netclass(fast) = &ast.board.statements[1] else {
            panic!("Expected netclass statement")
        };
        assert!(
            fast.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::EdgeRate { rate, .. } if rate == "fast")),
            "edge_rate attr must parse: {:?}",
            fast.attrs
        );
    }

    #[test]
    fn parse_netclass_layers_attribute() {
        let src = r#"board "b" {
            netclass "ETH" {
                impedance 50ohm
                layers "F.Cu", "B.Cu"
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(n) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            n.attrs.iter().any(|a| matches!(
                a,
                NetclassAttr::Layers { layers } if layers == &["F.Cu".to_string(), "B.Cu".to_string()]
            )),
            "layers attr must parse: {:?}",
            n.attrs
        );
    }

    #[test]
    fn an_unknown_edge_rate_is_rejected() {
        let src = r#"board "b" {
            netclass "I2C" {
                edge_rate sometimes
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-019"),
            "an unknown edge rate must be rejected: {:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_netclass_layers_without_a_layer_is_an_error() {
        let src = r#"board "b" {
            netclass "ETH" {
                layers
            }
        }"#;
        let res = parse(lex(src), "test.synth".into());
        assert!(
            res.diagnostics
                .iter()
                .any(|d| d.code == "E-SYNTH-PARSE-019"),
            "{:?}",
            res.diagnostics
        );
    }

    #[test]
    fn parse_netclass_color_attribute() {
        let src = r##"board "b" {
            netclass "PWR" {
                trace_width 0.5mm
                color "#c2410c"
            }
        }"##;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(n) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            n.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::Color(c) if c == "#c2410c")),
            "colour attr must parse: {:?}",
            n.attrs
        );
    }

    #[test]
    fn parse_netclass_length_match_attributes() {
        // `max_skew` is a reserved keyword, so this is the regression guard
        // that the netclass arm matches `KwMaxSkew` rather than an identifier
        // the lexer never emits.
        let src = r#"board "b" {
            netclass "DDR" {
                trace_width 0.2mm
                max_length 50mm
                max_skew 1mm
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Netclass(n) = &ast.board.statements[0] else {
            panic!("Expected netclass statement")
        };
        assert!(
            n.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::MaxLength(v) if v.literal == "50")),
            "max_length attr must parse: {:?}",
            n.attrs
        );
        assert!(
            n.attrs
                .iter()
                .any(|a| matches!(a, NetclassAttr::MaxSkew(v) if v.literal == "1")),
            "max_skew attr must parse: {:?}",
            n.attrs
        );
    }

    #[test]
    fn parse_sheet_statement() {
        let src = r#"board "b" {
            sheet "Power" {
                component C1: capacitor "c_generic_0603"
            }
        }"#;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let stmt = &ast.board.statements[0];
        let StatementAst::Sheet(s) = stmt else {
            panic!("Expected sheet statement")
        };
        assert_eq!(s.name, "Power");
        assert_eq!(s.statements.len(), 1);
    }

    #[test]
    fn parse_group_with_header_attributes() {
        let src = r##"board "b" {
            group "3.3V LDO" color "#c2410c" region top_left title "3.3 V regulator" {
                component U1: regulator "ams1117_3v3"
            }
        }"##;
        let tokens = lex(src);
        let res = parse(tokens, "test.synth".into());
        assert!(
            res.diagnostics.is_empty(),
            "Diagnostics should be empty: {:?}",
            res.diagnostics
        );
        let ast = res.ast.unwrap();
        let StatementAst::Group(g) = &ast.board.statements[0] else {
            panic!("Expected group statement");
        };
        assert_eq!(g.name, "3.3V LDO");
        assert_eq!(g.statements.len(), 1);
        assert!(
            g.attrs
                .iter()
                .any(|a| matches!(a, GroupAttr::Color(c) if c == "#c2410c")),
            "{:?}",
            g.attrs
        );
        assert!(
            g.attrs
                .iter()
                .any(|a| matches!(a, GroupAttr::Region(r) if r == "top_left")),
            "{:?}",
            g.attrs
        );
        assert!(
            g.attrs
                .iter()
                .any(|a| matches!(a, GroupAttr::Title(t) if t == "3.3 V regulator")),
            "{:?}",
            g.attrs
        );
    }

    /// BUG-013: 4000 nested groups used to abort the process with a stack
    /// overflow. The parser stops at the documented nesting limit instead.
    #[test]
    fn deeply_nested_groups_are_a_diagnostic_not_a_stack_overflow() {
        let n = 4000;
        let src = format!(
            "board \"deep\" {{\n{}layers 2\n{}}}\n",
            "group \"g\" {\n".repeat(n),
            "}\n".repeat(n)
        );
        let res = parse(lex(&src), "deep.synth".into());
        let codes: Vec<&str> = res.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["E-SYNTH-PARSE-051"], "{:?}", res.diagnostics);
        let found = res.diagnostics[0].found.as_deref().unwrap_or_default();
        let expected = res.diagnostics[0].expected.as_deref().unwrap_or_default();
        assert!(
            found.contains(&(MAX_NESTED_BLOCKS + 1).to_string()),
            "found must name the depth: {found}"
        );
        assert!(
            expected.contains(&MAX_NESTED_BLOCKS.to_string()),
            "expected must name the limit: {expected}"
        );
        assert!(res.ast.is_some(), "the rest of the design still parses");
    }

    #[test]
    fn nested_groups_at_the_limit_parse_clean() {
        let n = MAX_NESTED_BLOCKS;
        let src = format!(
            "board \"deep\" {{\n{}layers 2\n{}}}\n",
            "group \"g\" {\n".repeat(n),
            "}\n".repeat(n)
        );
        let res = parse(lex(&src), "deep.synth".into());
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let mut stmt = &ast.board.statements[0];
        for _ in 0..n {
            let StatementAst::Group(g) = stmt else {
                panic!("expected a group at every level");
            };
            assert_eq!(g.statements.len(), 1);
            stmt = &g.statements[0];
        }
        assert!(matches!(stmt, StatementAst::Layers(_)));
    }

    #[test]
    fn nested_sheets_and_modules_hit_the_same_limit() {
        let n = MAX_NESTED_BLOCKS + 1;
        let src = format!(
            "board \"deep\" {{\n{}layers 2\n{}{}layers 2\n{}}}\n",
            "sheet \"s\" {\n".repeat(n),
            "}\n".repeat(n),
            "module \"m\" (a: in) {\n".repeat(n),
            "}\n".repeat(n)
        );
        let res = parse(lex(&src), "deep.synth".into());
        let codes: Vec<&str> = res.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["E-SYNTH-PARSE-051"; 2], "{:?}", res.diagnostics);
        assert!(res.ast.is_some());
    }

    #[test]
    fn bare_group_has_no_attributes() {
        let src = r#"board "b" {
            group "Input" {
                component R1: resistor "r_generic_0603"
            }
        }"#;
        let ast = parse(lex(src), "test.synth".into()).ast.unwrap();
        let StatementAst::Group(g) = &ast.board.statements[0] else {
            panic!("Expected group statement");
        };
        assert!(g.attrs.is_empty(), "{:?}", g.attrs);
    }

    fn parse_stackup(body: &str) -> ParseResult {
        let src = format!("board \"b\" {{\n stackup {{ {body} }}\n}}");
        parse(lex(&src), "t.synth".into())
    }

    #[test]
    fn parse_stackup_lists_layers_in_written_order() {
        let res = parse_stackup(
            "copper 0.035mm insulator 0.2mm er 4.2 material \"FR4\" loss_tangent 0.02 copper 1.4mil",
        );
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Stackup(st) = &ast.board.statements[0] else {
            panic!("expected stackup");
        };
        assert_eq!(st.layers.len(), 3);
        assert!(matches!(
            &st.layers[0],
            StackupLayerAst::Copper { thickness, .. } if thickness.literal == "0.035"
        ));
        assert!(matches!(
            &st.layers[1],
            StackupLayerAst::Insulator { thickness, er, material, loss_tangent, .. }
                if thickness.literal == "0.2"
                    && er == "4.2"
                    && material.as_deref() == Some("FR4")
                    && loss_tangent.as_deref() == Some("0.02")
        ));
        assert!(matches!(
            &st.layers[2],
            StackupLayerAst::Copper { thickness, .. }
                if thickness.literal == "1.4" && thickness.unit == synth_ast::Unit::Mil
        ));
    }

    #[test]
    fn parse_stackup_accepts_an_integer_dielectric_constant() {
        let res = parse_stackup("insulator 0.2mm er 4");
        assert!(res.diagnostics.is_empty(), "{:?}", res.diagnostics);
        let ast = res.ast.unwrap();
        let StatementAst::Stackup(st) = &ast.board.statements[0] else {
            panic!("expected stackup");
        };
        assert!(matches!(&st.layers[0], StackupLayerAst::Insulator { er, .. } if er == "4"));
    }

    #[test]
    fn an_unquoted_material_is_one_error_and_keeps_the_layer() {
        let res = parse_stackup("insulator 1.5mm er 4.2 material FR4 copper 0.035mm");
        assert_eq!(
            res.diagnostics
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>(),
            ["E-SYNTH-PARSE-002"]
        );
        let ast = res.ast.unwrap();
        let StatementAst::Stackup(st) = &ast.board.statements[0] else {
            panic!("expected stackup");
        };
        assert!(matches!(
            &st.layers[0],
            StackupLayerAst::Insulator { material: None, .. }
        ));
        assert_eq!(st.layers.len(), 2);
    }

    #[test]
    fn a_stackup_after_an_earlier_error_is_still_parsed() {
        let src = "board \"b\" {\n layers x\n stackup { copper 0.035mm }\n}";
        let res = parse(lex(src), "t.synth".into());
        assert_eq!(
            res.diagnostics
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>(),
            ["E-SYNTH-PARSE-017"]
        );
        let ast = res.ast.unwrap();
        assert!(matches!(ast.board.statements[0], StatementAst::Stackup(_)));
    }

    #[test]
    fn parse_stackup_requires_a_dielectric_constant_on_an_insulator() {
        for body in [
            "insulator 0.2mm",
            "insulator 0.2mm er",
            "insulator 0.2mm er \"4.2\"",
        ] {
            let res = parse_stackup(body);
            assert!(
                res.diagnostics
                    .iter()
                    .any(|d| d.code == "E-SYNTH-PARSE-038"),
                "{body}: expected E-SYNTH-PARSE-038, got {:?}",
                res.diagnostics
            );
        }
    }

    #[test]
    fn a_stackup_entry_without_a_thickness_terminates() {
        for body in ["copper", "insulator", "copper copper", "insulator er 4"] {
            let res = parse_stackup(body);
            assert!(!res.diagnostics.is_empty(), "{body} should be an error");
            assert!(
                res.diagnostics.len() < 10,
                "{body} produced {} diagnostics, so the parser is looping",
                res.diagnostics.len()
            );
        }
    }
}
