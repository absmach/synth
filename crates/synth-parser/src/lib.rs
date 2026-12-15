// SPDX-License-Identifier: Apache-2.0

//! Lexer and parser for SynthSpec.
//!
//! The frontend is split in two:
//!
//! - [`token`]: hand-rolled lexer producing a stream of [`Token`]s with
//!   byte-accurate spans, including string escapes, comments (line and
//!   block), and engineering unit suffixes (`20mm`, `90ohm`, ...).
//! - [`parser`]: recursive-descent parser consuming the token stream
//!   and producing a [`ProgramAst`](synth_ast::ProgramAst) plus zero
//!   or more [`Diagnostic`](synth_diagnostics::Diagnostic)s.
//!   Recovers to statement boundaries on errors so one mistake produces
//!   at most one cascade diagnostic per statement.
//!
//! Phase 1 grammar covers the PRD Chapter 25 core plus Phase 1
//! named nets:
//!
//! ```text
//! program     = import* board ;
//! import      = "import" string ;
//! board       = "board" string "{" stmt* "}" ;
//! stmt        = layers | manufacturer | component | connection | net_decl
//!             | power_decl | notes | diff_pair | keepout ;
//! component   = "component" ident ":" ident string [ "value" string ] ["dnp"] ;
//! connection  = "connect" endpoint "->" endpoint ("," endpoint)*
//!               ["as" string] ["class" string] ;
//! net_decl    = "net" string ["class" string] "{" [endpoint ("," endpoint)*] ["class" string]* "}" ;
//! power_decl  = "power" string value ["class" string] ["{" [endpoint ("," endpoint)*] ["class" string]* "}"] ;
//! notes       = "notes" string "{" [string*] "}" ;
//! diff_pair   = "diff_pair" net_ref net_ref "{" impedance? "}" ;
//! net_ref     = ident | string ;
//! keepout     = "keepout" ident "{" attr* "}" ;
//! keepout_attr = "radius" value | "anchor" string | "allow" string ("," string)* ;
//! ```
//!
//! `group`, `sheet` and `module` bodies nest at most
//! [`parser::MAX_NESTED_BLOCKS`] deep. A deeper design gets
//! `E-SYNTH-PARSE-051` and the offending body is skipped, so no input can
//! overflow the parser's stack.
//!
//! Abstract components, modules, variants, zones, and netclasses are
//! deferred to later phases.

#![forbid(unsafe_code)]

pub mod json;
pub mod parser;
pub mod token;

pub use json::parse_json;
pub use parser::{ParseResult, parse as parse_tokens};
pub use token::{LexError, Token, TokenKind, lex};

/// One-shot convenience: lex and parse a source string.
pub fn parse(source: &str, file: impl Into<String>) -> ParseResult {
    let tokens = lex(source);
    parse_tokens(tokens, file.into())
}
