// SPDX-License-Identifier: Apache-2.0

//! Tokens and lexer for SynthSpec.
//!
//! The lexer produces a stream of [`Token`]s with byte-accurate
//! [`Span`]s. Comments (`// line` and `/* block */`) and whitespace are
//! discarded silently. Lexer errors are returned as `TokenKind::Error`
//! tokens so the parser can recover; the host converts them into
//! [`Diagnostic`](synth_diagnostics::Diagnostic)s.
//!
//! Strings support `\\`, `\"`, `\n`, `\t`, `\r` escapes. Block comments
//! do not nest in Phase 1.

use synth_ast::Unit;
use synth_diagnostics::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenKind {
    // Keywords
    KwBoard,
    KwImport,
    KwLayers,
    KwOutline,
    KwManufacturer,
    KwRevision,
    KwCompany,
    KwSchematic,
    KwStackup,
    KwRequires,
    KwLegends,
    KwLabels,
    KwComponent,
    KwConnect,
    KwNet,
    KwPower,
    KwNotes,
    KwDnp,
    KwModule,
    KwInterface,
    KwBus,
    KwUse,
    KwBind,
    KwPrefix,
    KwParam,
    KwAs,
    KwClass,
    KwDiffPair,
    KwNetclass,
    KwKeepout,
    KwGroup,
    KwSheet,
    KwImpedance,
    KwMaxSkew,
    KwCouple,
    KwTraceWidth,
    KwClearance,
    KwRadius,
    KwValue,
    KwTolerance,
    KwVoltage,
    KwPowerRating,
    KwDielectric,
    KwVariant,
    KwDescription,
    KwPlacementHint,
    KwRegion,
    KwEdge,
    KwNear,
    KwSide,
    KwPriority,

    // Punctuation
    LBrace, // {
    RBrace, // }
    Colon,  // :
    Dot,    // .
    Arrow,  // ->
    Comma,  // ,
    LParen, // (
    RParen, // )
    Eq,     // =
    Dollar, // $

    // Literals
    Ident(String),
    StringLit(String),
    IntLit(i64),
    DecimalLit(String),
    Value { literal: String, unit: Unit },

    // Special
    Error(LexError),
    Eof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LexError {
    UnterminatedString,
    InvalidEscape(char),
    UnknownUnit(String),
    InvalidNumber(String),
    UnexpectedChar(char),
    UnterminatedBlockComment,
}

pub fn lex(source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut cur = Lexer::new(source);
    loop {
        match cur.next_token() {
            tok if matches!(tok.kind, TokenKind::Eof) => {
                tokens.push(tok);
                break;
            }
            tok => tokens.push(tok),
        }
    }
    tokens
}

struct Lexer<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(s: &'a str) -> Self {
        Self { src: s, pos: 0 }
    }

    fn offset(&self) -> u32 {
        self.pos as u32
    }

    /// Skip whitespace and comments (`// line` and `/* block */`).
    /// Returns an error token for an unterminated block comment;
    /// otherwise `None` once the next real token is in reach.
    fn skip_trivia(&mut self) -> Option<Token> {
        loop {
            // Skip whitespace.
            while let Some(c) = self.peek() {
                if (c as char).is_ascii_whitespace() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            // Skip line comments.
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'/') {
                while let Some(c) = self.peek() {
                    self.pos += 1;
                    if c == b'\n' {
                        break;
                    }
                }
                continue;
            }
            // Skip block comments.
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'*') {
                let start = self.offset();
                self.pos += 2;
                loop {
                    match (self.peek(), self.peek_at(1)) {
                        (None, _) => {
                            return Some(Token {
                                kind: TokenKind::Error(LexError::UnterminatedBlockComment),
                                span: Span::new(start, self.offset()),
                            });
                        }
                        (Some(b'*'), Some(b'/')) => {
                            self.pos += 2;
                            break;
                        }
                        _ => self.pos += 1,
                    }
                }
                continue;
            }
            break;
        }
        None
    }

    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + n).copied()
    }

    fn bump_char(&mut self) -> char {
        let ch = self.src[self.pos..]
            .chars()
            .next()
            .expect("peeked character");
        self.pos += ch.len_utf8();
        ch
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn next_token(&mut self) -> Token {
        if let Some(err) = self.skip_trivia() {
            return err;
        }

        if self.at_eof() {
            return Token {
                kind: TokenKind::Eof,
                span: Span::new(self.offset(), self.offset()),
            };
        }

        let start = self.offset();
        let c = self.peek().unwrap();

        // Punctuation.
        match c {
            b'{' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::LBrace,
                    span: Span::new(start, self.offset()),
                };
            }
            b'}' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::RBrace,
                    span: Span::new(start, self.offset()),
                };
            }
            b':' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::Colon,
                    span: Span::new(start, self.offset()),
                };
            }
            b'.' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::Dot,
                    span: Span::new(start, self.offset()),
                };
            }
            b',' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::Comma,
                    span: Span::new(start, self.offset()),
                };
            }
            b'(' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::LParen,
                    span: Span::new(start, self.offset()),
                };
            }
            b')' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::RParen,
                    span: Span::new(start, self.offset()),
                };
            }
            b'=' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::Eq,
                    span: Span::new(start, self.offset()),
                };
            }
            b'$' => {
                self.pos += 1;
                return Token {
                    kind: TokenKind::Dollar,
                    span: Span::new(start, self.offset()),
                };
            }
            b'-' if self.peek_at(1) == Some(b'>') => {
                self.pos += 2;
                return Token {
                    kind: TokenKind::Arrow,
                    span: Span::new(start, self.offset()),
                };
            }
            b'"' => return self.lex_string(start),
            _ => {}
        }

        if c.is_ascii_digit() || (c == b'-' && self.peek_at(1).is_some_and(|d| d.is_ascii_digit()))
        {
            return self.lex_number(start);
        }

        if is_ident_start(c) {
            return self.lex_ident(start);
        }

        self.lex_unexpected(start)
    }

    /// Report an unknown character, consuming every byte of it: the next
    /// token must start on a UTF-8 boundary, and a span that ends inside a
    /// character is not a valid patch range.
    fn lex_unexpected(&mut self, start: u32) -> Token {
        let ch = self.src[self.pos..]
            .chars()
            .next()
            .unwrap_or(char::REPLACEMENT_CHARACTER);
        self.pos += ch.len_utf8();
        Token {
            kind: TokenKind::Error(LexError::UnexpectedChar(ch)),
            span: Span::new(start, self.offset()),
        }
    }

    fn lex_string(&mut self, start: u32) -> Token {
        // Consume opening quote.
        self.pos += 1;
        let mut s = String::new();
        loop {
            match self.peek() {
                None | Some(b'\n') => {
                    return Token {
                        kind: TokenKind::Error(LexError::UnterminatedString),
                        span: Span::new(start, self.offset()),
                    };
                }
                Some(b'"') => {
                    self.pos += 1;
                    return Token {
                        kind: TokenKind::StringLit(s),
                        span: Span::new(start, self.offset()),
                    };
                }
                Some(b'\\') => {
                    self.pos += 1;
                    let escaped = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'n') => '\n',
                        Some(b't') => '\t',
                        Some(b'r') => '\r',
                        Some(_) => {
                            let ch = self.bump_char();
                            return Token {
                                kind: TokenKind::Error(LexError::InvalidEscape(ch)),
                                span: Span::new(start, self.offset()),
                            };
                        }
                        None => {
                            return Token {
                                kind: TokenKind::Error(LexError::UnterminatedString),
                                span: Span::new(start, self.offset()),
                            };
                        }
                    };
                    self.pos += 1;
                    s.push(escaped);
                }
                Some(_) => s.push(self.bump_char()),
            }
        }
    }

    fn lex_number(&mut self, start: u32) -> Token {
        let num_start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut seen_dot = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else if c == b'.' && !seen_dot && self.peek_at(1).is_some_and(|d| d.is_ascii_digit())
            {
                self.pos += 1;
                seen_dot = true;
            } else {
                break;
            }
        }
        let literal = self.src[num_start..self.pos].to_string();

        // Optional unit suffix immediately following the digits.
        let unit_start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphabetic() {
                self.pos += 1;
            } else {
                break;
            }
        }
        let unit_str = &self.src[unit_start..self.pos];

        if unit_str.is_empty() {
            if seen_dot {
                return Token {
                    kind: TokenKind::DecimalLit(literal),
                    span: Span::new(start, self.offset()),
                };
            }
            return match literal.parse::<i64>() {
                Ok(n) => Token {
                    kind: TokenKind::IntLit(n),
                    span: Span::new(start, self.offset()),
                },
                Err(_) => Token {
                    kind: TokenKind::Error(LexError::InvalidNumber(literal)),
                    span: Span::new(start, self.offset()),
                },
            };
        }

        // Case-insensitive fallback: `100nF` and `100nf` are the same
        // unit, and EE notation mixes the two freely. Exact case still
        // wins so existing spellings are untouched.
        let unit = unit_str
            .parse::<Unit>()
            .or_else(|_| unit_str.to_ascii_lowercase().parse::<Unit>());
        let Ok(unit) = unit else {
            return Token {
                kind: TokenKind::Error(LexError::UnknownUnit(unit_str.to_string())),
                span: Span::new(start, self.offset()),
            };
        };

        Token {
            kind: TokenKind::Value { literal, unit },
            span: Span::new(start, self.offset()),
        }
    }

    fn lex_ident(&mut self, start: u32) -> Token {
        let id_start = self.pos;
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let s = self.src[id_start..self.pos].to_string();
        let kind = match s.as_str() {
            "board" => TokenKind::KwBoard,
            "import" => TokenKind::KwImport,
            "layers" => TokenKind::KwLayers,
            "outline" => TokenKind::KwOutline,
            "manufacturer" => TokenKind::KwManufacturer,
            "revision" => TokenKind::KwRevision,
            "company" => TokenKind::KwCompany,
            "schematic" => TokenKind::KwSchematic,
            "stackup" => TokenKind::KwStackup,
            "requires" => TokenKind::KwRequires,
            "legends" => TokenKind::KwLegends,
            "labels" => TokenKind::KwLabels,
            "component" => TokenKind::KwComponent,
            "connect" => TokenKind::KwConnect,
            "net" => TokenKind::KwNet,
            "power" => TokenKind::KwPower,
            "notes" => TokenKind::KwNotes,
            "dnp" => TokenKind::KwDnp,
            "module" => TokenKind::KwModule,
            "interface" => TokenKind::KwInterface,
            "bus" => TokenKind::KwBus,
            "use" => TokenKind::KwUse,
            "bind" => TokenKind::KwBind,
            "prefix" => TokenKind::KwPrefix,
            "param" => TokenKind::KwParam,
            "as" => TokenKind::KwAs,
            "class" => TokenKind::KwClass,
            "diff_pair" => TokenKind::KwDiffPair,
            "netclass" => TokenKind::KwNetclass,
            "keepout" => TokenKind::KwKeepout,
            "group" => TokenKind::KwGroup,
            "sheet" => TokenKind::KwSheet,
            "impedance" => TokenKind::KwImpedance,
            "max_skew" => TokenKind::KwMaxSkew,
            "couple" => TokenKind::KwCouple,
            "trace_width" => TokenKind::KwTraceWidth,
            "clearance" => TokenKind::KwClearance,
            "radius" => TokenKind::KwRadius,
            "value" => TokenKind::KwValue,
            "tolerance" => TokenKind::KwTolerance,
            "voltage" => TokenKind::KwVoltage,
            "power_rating" => TokenKind::KwPowerRating,
            "dielectric" => TokenKind::KwDielectric,
            "variant" => TokenKind::KwVariant,
            "description" => TokenKind::KwDescription,
            "placement_hint" => TokenKind::KwPlacementHint,
            "region" => TokenKind::KwRegion,
            "edge" => TokenKind::KwEdge,
            "near" => TokenKind::KwNear,
            "side" => TokenKind::KwSide,
            "priority" => TokenKind::KwPriority,
            _ => TokenKind::Ident(s),
        };
        Token {
            kind,
            span: Span::new(start, self.offset()),
        }
    }
}

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_'
}

fn is_ident_continue(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'/'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src).into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn empty_input_is_just_eof() {
        assert_eq!(kinds(""), vec![TokenKind::Eof]);
    }

    #[test]
    fn keywords_recognized() {
        let ks = kinds(
            "board import layers outline manufacturer revision company schematic stackup requires legends labels component connect net power notes dnp module interface bus use bind prefix param as class diff_pair netclass keepout group sheet impedance max_skew couple trace_width clearance radius value tolerance voltage power_rating dielectric variant description",
        );
        assert_eq!(
            ks,
            vec![
                TokenKind::KwBoard,
                TokenKind::KwImport,
                TokenKind::KwLayers,
                TokenKind::KwOutline,
                TokenKind::KwManufacturer,
                TokenKind::KwRevision,
                TokenKind::KwCompany,
                TokenKind::KwSchematic,
                TokenKind::KwStackup,
                TokenKind::KwRequires,
                TokenKind::KwLegends,
                TokenKind::KwLabels,
                TokenKind::KwComponent,
                TokenKind::KwConnect,
                TokenKind::KwNet,
                TokenKind::KwPower,
                TokenKind::KwNotes,
                TokenKind::KwDnp,
                TokenKind::KwModule,
                TokenKind::KwInterface,
                TokenKind::KwBus,
                TokenKind::KwUse,
                TokenKind::KwBind,
                TokenKind::KwPrefix,
                TokenKind::KwParam,
                TokenKind::KwAs,
                TokenKind::KwClass,
                TokenKind::KwDiffPair,
                TokenKind::KwNetclass,
                TokenKind::KwKeepout,
                TokenKind::KwGroup,
                TokenKind::KwSheet,
                TokenKind::KwImpedance,
                TokenKind::KwMaxSkew,
                TokenKind::KwCouple,
                TokenKind::KwTraceWidth,
                TokenKind::KwClearance,
                TokenKind::KwRadius,
                TokenKind::KwValue,
                TokenKind::KwTolerance,
                TokenKind::KwVoltage,
                TokenKind::KwPowerRating,
                TokenKind::KwDielectric,
                TokenKind::KwVariant,
                TokenKind::KwDescription,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn idents_vs_keywords() {
        let ks = kinds("boards board_name BOARD");
        assert_eq!(
            ks,
            vec![
                TokenKind::Ident("boards".into()),
                TokenKind::Ident("board_name".into()),
                TokenKind::Ident("BOARD".into()),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn datasheet_pin_aliases_are_single_identifiers() {
        assert_eq!(
            kinds("GPIO26/ADC0"),
            vec![TokenKind::Ident("GPIO26/ADC0".into()), TokenKind::Eof]
        );
    }

    #[test]
    fn string_with_escapes() {
        let ks = kinds(r#""a\"b\\c\n""#);
        assert_eq!(
            ks,
            vec![TokenKind::StringLit("a\"b\\c\n".into()), TokenKind::Eof]
        );
    }

    #[test]
    fn unterminated_string_errors() {
        let ks = kinds("\"oops");
        assert!(matches!(
            ks[0],
            TokenKind::Error(LexError::UnterminatedString)
        ));
    }

    #[test]
    fn newline_breaks_string() {
        let ks = kinds("\"a\nb\"");
        assert!(matches!(
            ks[0],
            TokenKind::Error(LexError::UnterminatedString)
        ));
    }

    #[test]
    fn invalid_escape() {
        let ks = kinds(r#""\q""#);
        assert!(matches!(
            ks[0],
            TokenKind::Error(LexError::InvalidEscape('q'))
        ));
    }

    #[test]
    fn bare_decimal_is_a_decimal_literal() {
        assert_eq!(
            kinds("4.2 4"),
            vec![
                TokenKind::DecimalLit("4.2".into()),
                TokenKind::IntLit(4),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn integer_literal() {
        assert_eq!(kinds("42"), vec![TokenKind::IntLit(42), TokenKind::Eof]);
        assert_eq!(kinds("-7"), vec![TokenKind::IntLit(-7), TokenKind::Eof]);
    }

    #[test]
    fn value_with_unit() {
        assert_eq!(
            kinds("20mm 90ohm 3.3v"),
            vec![
                TokenKind::Value {
                    literal: "20".into(),
                    unit: Unit::Mm
                },
                TokenKind::Value {
                    literal: "90".into(),
                    unit: Unit::Ohm
                },
                TokenKind::Value {
                    literal: "3.3".into(),
                    unit: Unit::V
                },
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn unknown_unit_errors() {
        let ks = kinds("20parsec");
        assert!(matches!(ks[0], TokenKind::Error(LexError::UnknownUnit(ref u)) if u == "parsec"));
    }

    #[test]
    fn punctuation() {
        assert_eq!(
            kinds("{}:.->,"),
            vec![
                TokenKind::LBrace,
                TokenKind::RBrace,
                TokenKind::Colon,
                TokenKind::Dot,
                TokenKind::Arrow,
                TokenKind::Comma,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn line_comments_skipped() {
        assert_eq!(
            kinds("board // a comment\n\"x\""),
            vec![
                TokenKind::KwBoard,
                TokenKind::StringLit("x".into()),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn block_comments_skipped() {
        assert_eq!(
            kinds("board /* nested? no\n still skipping */ \"x\""),
            vec![
                TokenKind::KwBoard,
                TokenKind::StringLit("x".into()),
                TokenKind::Eof
            ]
        );
    }

    #[test]
    fn unterminated_block_comment() {
        let ks = kinds("/* never closed");
        assert!(matches!(
            ks[0],
            TokenKind::Error(LexError::UnterminatedBlockComment)
        ));
    }

    #[test]
    fn spans_are_byte_accurate() {
        let toks = lex("board \"x\"");
        assert_eq!(toks[0].span, Span::new(0, 5));
        assert_eq!(toks[1].span, Span::new(6, 9));
    }

    #[test]
    fn unexpected_char_recovered_byte_by_byte() {
        let toks = lex("@board");
        assert!(matches!(
            toks[0].kind,
            TokenKind::Error(LexError::UnexpectedChar('@'))
        ));
        assert_eq!(toks[1].kind, TokenKind::KwBoard);
    }

    #[test]
    fn invalid_escape_of_a_multibyte_character_keeps_byte_boundaries() {
        let toks = lex("\"\\\u{3a9}\"");
        assert_eq!(
            toks[0].kind,
            TokenKind::Error(LexError::InvalidEscape('\u{3a9}'))
        );
        assert_eq!(toks[0].span, Span::new(0, 4));
        // Resumes on a character boundary rather than slicing through one.
        assert!(matches!(
            toks[1].kind,
            TokenKind::Error(LexError::UnterminatedString)
        ));
    }

    #[test]
    fn non_ascii_characters_are_one_error_spanning_their_bytes() {
        // A UTF-8 BOM is one character, not three `UnexpectedChar` errors
        // whose spans split it: a patch on such a span panics.
        let toks = lex("\u{feff}board");
        assert_eq!(
            toks[0].kind,
            TokenKind::Error(LexError::UnexpectedChar('\u{feff}'))
        );
        assert_eq!(toks[0].span, Span::new(0, 3));
        assert_eq!(toks[1].span, Span::new(3, 8));

        let toks = lex("layers \u{3a9}");
        assert_eq!(
            toks[1].kind,
            TokenKind::Error(LexError::UnexpectedChar('\u{3a9}'))
        );
        assert_eq!(toks[1].span, Span::new(7, 9));
        assert_eq!(
            toks.iter()
                .filter(|t| matches!(t.kind, TokenKind::Error(LexError::UnexpectedChar(_))))
                .count(),
            1
        );
    }
}
