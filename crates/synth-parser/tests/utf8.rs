// SPDX-License-Identifier: Apache-2.0

//! Non-ASCII string literals are UTF-8 text from the source file, not a
//! Latin-1 byte-to-char expansion.

use synth_ast::StatementAst;
use synth_parser::{LexError, TokenKind};

#[test]
fn lex_decodes_string_literals_as_utf8_and_keeps_byte_spans() {
    let src = "\"10µF 1kΩ 😀\" \"escaped \\\"µ\\\"\\nΩ\" \"ascii\"";
    let tokens = synth_parser::lex(src);
    let strings: Vec<&str> = tokens
        .iter()
        .filter_map(|t| match &t.kind {
            TokenKind::StringLit(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(strings, vec!["10µF 1kΩ 😀", "escaped \"µ\"\nΩ", "ascii"]);

    let literal = tokens
        .iter()
        .find(|t| matches!(&t.kind, TokenKind::StringLit(_)))
        .expect("string token");
    assert_eq!(
        &src[literal.span.byte_start as usize..literal.span.byte_end as usize],
        "\"10µF 1kΩ 😀\""
    );
}

#[test]
fn invalid_escape_reports_the_utf8_character() {
    let tokens = synth_parser::lex("\"\\µ\"");
    assert!(
        matches!(
            tokens[0].kind,
            TokenKind::Error(LexError::InvalidEscape('µ'))
        ),
        "{:?}",
        tokens[0]
    );
    assert_eq!(
        &"\"\\µ\""[tokens[0].span.byte_start as usize..tokens[0].span.byte_end as usize],
        "\"\\µ"
    );
}

#[test]
fn parse_preserves_utf8_in_board_name_value_and_notes() {
    let src = "board \"utf8_µF\" {
    layers 2
    component C1: capacitor \"c_generic_0805\" value \"10µF 1kΩ 😀\"
    component R1: resistor \"r_generic_0805\" value \"1k\"
    notes \"µF Ω é\" {
        \"😀 line\"
    }
}
";
    let result = synth_parser::parse(src, "utf8.synth");
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    let ast = result.ast.expect("ast");
    assert_eq!(ast.board.name, "utf8_µF");

    let mut values = std::collections::BTreeMap::new();
    let mut notes = None;
    for stmt in &ast.board.statements {
        match stmt {
            StatementAst::Component(c) => {
                values.insert(c.refdes.clone(), c.value.clone());
            }
            StatementAst::Notes(n) => notes = Some((n.title.clone(), n.lines.clone())),
            _ => {}
        }
    }
    assert_eq!(values["C1"].as_deref(), Some("10µF 1kΩ 😀"));
    assert_eq!(values["R1"].as_deref(), Some("1k"));
    assert_eq!(
        notes,
        Some(("µF Ω é".to_string(), vec!["😀 line".to_string()]))
    );
}
