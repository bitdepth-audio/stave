//! Lexer for Bloom's sandboxed JavaScript subset (including nested template literals).

use super::ast::Span;
use super::{ErrorKind, ScriptError};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Eof,
    Num(f64),
    Str(String),
    Ident(String),
    /// `` `no interpolation` ``
    TplNoSub(String),
    /// `` `head ${ ``
    TplHead(String),
    /// `` } middle ${ ``
    TplMid(String),
    /// `` } tail` ``
    TplTail(String),
    // Keywords
    Const,
    Let,
    Var,
    Function,
    Return,
    If,
    Else,
    For,
    While,
    Do,
    Switch,
    Case,
    Default,
    Break,
    Continue,
    Try,
    Catch,
    Finally,
    Throw,
    New,
    Typeof,
    Void,
    Delete,
    In,
    Instanceof,
    This,
    True,
    False,
    Null,
    Undefined,
    // Punctuation & operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Comma,
    Colon,
    Dot,
    Ellipsis,
    Question,
    QuestionDot,
    QuestionQuestion,
    QuestionQuestionEq,
    Arrow,
    Plus,
    PlusPlus,
    PlusEq,
    Minus,
    MinusMinus,
    MinusEq,
    Star,
    StarStar,
    StarEq,
    Slash,
    SlashEq,
    Percent,
    PercentEq,
    Eq,
    EqEq,
    EqEqEq,
    Bang,
    BangEq,
    BangEqEq,
    Lt,
    LtEq,
    Shl,
    Gt,
    GtEq,
    Shr,
    UShr,
    Amp,
    AmpAmp,
    AmpAmpEq,
    Pipe,
    PipePipe,
    PipePipeEq,
    Caret,
    Tilde,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Tok,
    pub span: Span,
    /// Whether a newline occurred between the previous token and this one (for ASI).
    pub after_newline: bool,
}

pub fn tokenize(src: &str) -> Result<Vec<Token>, ScriptError> {
    Lexer::new(src).run()
}

struct Lexer<'a> {
    chars: Vec<char>,
    src: &'a str,
    pos: usize,
    line: u32,
    col: u32,
    saw_newline: bool,
    /// Brace depth stack for active `${ ... }` template interpolations.
    tpl_braces: Vec<usize>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            chars: src.chars().collect(),
            src,
            pos: 0,
            line: 1,
            col: 1,
            saw_newline: false,
            tpl_braces: Vec::new(),
        }
    }

    fn span(&self) -> Span {
        Span::new(self.line, self.col)
    }

    fn err(&self, span: Span, msg: impl Into<String>) -> ScriptError {
        let _ = self.src;
        ScriptError::syntax(msg.into(), span)
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        if ch == '\n' {
            self.line += 1;
            self.col = 1;
            self.saw_newline = true;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn match_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), ScriptError> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.peek_at(1) == Some('*') => {
                    let start = self.span();
                    self.bump();
                    self.bump();
                    let mut closed = false;
                    while let Some(c) = self.bump() {
                        if c == '*' && self.peek() == Some('/') {
                            self.bump();
                            closed = true;
                            break;
                        }
                    }
                    if !closed {
                        return Err(self.err(start, "unterminated block comment"));
                    }
                }
                _ => break,
            }
        }
        Ok(())
    }

    fn run(mut self) -> Result<Vec<Token>, ScriptError> {
        let mut out = Vec::new();
        // Optional UTF-8 BOM or shebang.
        if self.peek() == Some('\u{feff}') {
            self.bump();
        }
        if self.peek() == Some('#') && self.peek_at(1) == Some('!') {
            while let Some(c) = self.peek() {
                if c == '\n' {
                    break;
                }
                self.bump();
            }
        }
        loop {
            self.skip_ws_and_comments()?;
            let after_newline = std::mem::replace(&mut self.saw_newline, false);
            let span = self.span();
            let Some(ch) = self.peek() else {
                out.push(Token {
                    kind: Tok::Eof,
                    span,
                    after_newline,
                });
                break;
            };
            let kind = match ch {
                '`' => {
                    self.bump();
                    self.read_template(span, true)?
                }
                '}' if self.tpl_braces.last() == Some(&0) => {
                    self.bump();
                    self.tpl_braces.pop();
                    self.read_template(span, false)?
                }
                '{' => {
                    self.bump();
                    if let Some(d) = self.tpl_braces.last_mut() {
                        *d += 1;
                    }
                    Tok::LBrace
                }
                '}' => {
                    self.bump();
                    if let Some(d) = self.tpl_braces.last_mut() {
                        *d -= 1;
                    }
                    Tok::RBrace
                }
                '(' => {
                    self.bump();
                    Tok::LParen
                }
                ')' => {
                    self.bump();
                    Tok::RParen
                }
                '[' => {
                    self.bump();
                    Tok::LBracket
                }
                ']' => {
                    self.bump();
                    Tok::RBracket
                }
                ';' => {
                    self.bump();
                    Tok::Semi
                }
                ',' => {
                    self.bump();
                    Tok::Comma
                }
                ':' => {
                    self.bump();
                    Tok::Colon
                }
                '~' => {
                    self.bump();
                    Tok::Tilde
                }
                '^' => {
                    self.bump();
                    Tok::Caret
                }
                '\'' | '"' => self.read_string(span)?,
                '0'..='9' => self.read_number(span)?,
                '.' if self.peek_at(1).is_some_and(|d| d.is_ascii_digit()) => {
                    self.read_number(span)?
                }
                '.' => {
                    self.bump();
                    if self.peek() == Some('.') && self.peek_at(1) == Some('.') {
                        self.bump();
                        self.bump();
                        Tok::Ellipsis
                    } else {
                        Tok::Dot
                    }
                }
                '?' => {
                    self.bump();
                    if self.peek() == Some('.')
                        && !self.peek_at(1).is_some_and(|d| d.is_ascii_digit())
                    {
                        self.bump();
                        Tok::QuestionDot
                    } else if self.match_char('?') {
                        if self.match_char('=') {
                            Tok::QuestionQuestionEq
                        } else {
                            Tok::QuestionQuestion
                        }
                    } else {
                        Tok::Question
                    }
                }
                '+' => {
                    self.bump();
                    if self.match_char('+') {
                        Tok::PlusPlus
                    } else if self.match_char('=') {
                        Tok::PlusEq
                    } else {
                        Tok::Plus
                    }
                }
                '-' => {
                    self.bump();
                    if self.match_char('-') {
                        Tok::MinusMinus
                    } else if self.match_char('=') {
                        Tok::MinusEq
                    } else {
                        Tok::Minus
                    }
                }
                '*' => {
                    self.bump();
                    if self.match_char('*') {
                        Tok::StarStar
                    } else if self.match_char('=') {
                        Tok::StarEq
                    } else {
                        Tok::Star
                    }
                }
                '/' => {
                    self.bump();
                    if self.match_char('=') {
                        Tok::SlashEq
                    } else {
                        Tok::Slash
                    }
                }
                '%' => {
                    self.bump();
                    if self.match_char('=') {
                        Tok::PercentEq
                    } else {
                        Tok::Percent
                    }
                }
                '=' => {
                    self.bump();
                    if self.match_char('>') {
                        Tok::Arrow
                    } else if self.match_char('=') {
                        if self.match_char('=') {
                            Tok::EqEqEq
                        } else {
                            Tok::EqEq
                        }
                    } else {
                        Tok::Eq
                    }
                }
                '!' => {
                    self.bump();
                    if self.match_char('=') {
                        if self.match_char('=') {
                            Tok::BangEqEq
                        } else {
                            Tok::BangEq
                        }
                    } else {
                        Tok::Bang
                    }
                }
                '<' => {
                    self.bump();
                    if self.match_char('<') {
                        Tok::Shl
                    } else if self.match_char('=') {
                        Tok::LtEq
                    } else {
                        Tok::Lt
                    }
                }
                '>' => {
                    self.bump();
                    if self.match_char('>') {
                        if self.match_char('>') {
                            Tok::UShr
                        } else {
                            Tok::Shr
                        }
                    } else if self.match_char('=') {
                        Tok::GtEq
                    } else {
                        Tok::Gt
                    }
                }
                '&' => {
                    self.bump();
                    if self.match_char('&') {
                        if self.match_char('=') {
                            Tok::AmpAmpEq
                        } else {
                            Tok::AmpAmp
                        }
                    } else {
                        Tok::Amp
                    }
                }
                '|' => {
                    self.bump();
                    if self.match_char('|') {
                        if self.match_char('=') {
                            Tok::PipePipeEq
                        } else {
                            Tok::PipePipe
                        }
                    } else {
                        Tok::Pipe
                    }
                }
                c if is_ident_start(c) => self.read_ident(),
                other => {
                    return Err(ScriptError::new(
                        ErrorKind::Syntax,
                        format!("unexpected character `{other}`"),
                        Some(span),
                    ))
                }
            };
            out.push(Token {
                kind,
                span,
                after_newline,
            });
        }
        Ok(out)
    }

    fn read_escape(&mut self, span: Span) -> Result<char, ScriptError> {
        let Some(esc) = self.bump() else {
            return Err(self.err(span, "unterminated escape sequence"));
        };
        Ok(match esc {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '0' => '\0',
            '\\' => '\\',
            '\'' => '\'',
            '"' => '"',
            '`' => '`',
            '$' => '$',
            'x' => {
                let h1 = self
                    .bump()
                    .ok_or_else(|| self.err(span, "incomplete \\x escape"))?;
                let h2 = self
                    .bump()
                    .ok_or_else(|| self.err(span, "incomplete \\x escape"))?;
                let v = u8::from_str_radix(&format!("{h1}{h2}"), 16)
                    .map_err(|_| self.err(span, "invalid \\x hex escape"))?;
                v as char
            }
            'u' => {
                if self.match_char('{') {
                    let mut hex = String::new();
                    while let Some(c) = self.peek() {
                        if c == '}' {
                            break;
                        }
                        hex.push(self.bump().unwrap());
                    }
                    if !self.match_char('}') || hex.is_empty() {
                        return Err(self.err(span, "invalid \\u{...} unicode escape"));
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| self.err(span, "invalid unicode hex"))?;
                    char::from_u32(code)
                        .ok_or_else(|| self.err(span, "unicode code point out of range"))?
                } else {
                    let mut hex = String::new();
                    for _ in 0..4 {
                        hex.push(
                            self.bump()
                                .ok_or_else(|| self.err(span, "incomplete \\u escape"))?,
                        );
                    }
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|_| self.err(span, "invalid \\u hex escape"))?;
                    char::from_u32(code)
                        .ok_or_else(|| self.err(span, "unicode code point out of range"))?
                }
            }
            other => other,
        })
    }

    fn read_string(&mut self, span: Span) -> Result<Tok, ScriptError> {
        let quote = self.bump().unwrap();
        let mut s = String::new();
        loop {
            match self.bump() {
                None | Some('\n') => return Err(self.err(span, "unterminated string literal")),
                Some(c) if c == quote => return Ok(Tok::Str(s)),
                Some('\\') => s.push(self.read_escape(span)?),
                Some(c) => s.push(c),
            }
        }
    }

    fn read_template(&mut self, span: Span, head: bool) -> Result<Tok, ScriptError> {
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return Err(self.err(span, "unterminated template literal")),
                Some('`') => {
                    return Ok(if head {
                        Tok::TplNoSub(s)
                    } else {
                        Tok::TplTail(s)
                    })
                }
                Some('$') if self.peek() == Some('{') => {
                    self.bump();
                    self.tpl_braces.push(0);
                    return Ok(if head {
                        Tok::TplHead(s)
                    } else {
                        Tok::TplMid(s)
                    });
                }
                Some('\\') => s.push(self.read_escape(span)?),
                Some('\r') => {
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                    s.push('\n');
                }
                Some(c) => s.push(c),
            }
        }
    }

    fn read_number(&mut self, span: Span) -> Result<Tok, ScriptError> {
        if self.peek() == Some('0') {
            match self.peek_at(1) {
                Some('x' | 'X') => {
                    self.bump();
                    self.bump();
                    return self.read_radix_int(span, 16);
                }
                Some('b' | 'B') => {
                    self.bump();
                    self.bump();
                    return self.read_radix_int(span, 2);
                }
                Some('o' | 'O') => {
                    self.bump();
                    self.bump();
                    return self.read_radix_int(span, 8);
                }
                _ => {}
            }
        }
        let mut raw = String::new();
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                raw.push(self.bump().unwrap());
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        if self.peek() == Some('.') {
            raw.push(self.bump().unwrap());
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    raw.push(self.bump().unwrap());
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            raw.push(self.bump().unwrap());
            if matches!(self.peek(), Some('+' | '-')) {
                raw.push(self.bump().unwrap());
            }
            let mut has_exp = false;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    has_exp = true;
                    raw.push(self.bump().unwrap());
                } else if c == '_' {
                    self.bump();
                } else {
                    break;
                }
            }
            if !has_exp {
                return Err(self.err(span, format!("invalid numeric exponent in `{raw}`")));
            }
        }
        let n: f64 = raw
            .parse()
            .map_err(|_| self.err(span, format!("invalid number `{raw}`")))?;
        Ok(Tok::Num(n))
    }

    fn read_radix_int(&mut self, span: Span, radix: u32) -> Result<Tok, ScriptError> {
        let mut raw = String::new();
        while let Some(c) = self.peek() {
            if c.is_digit(radix) {
                raw.push(self.bump().unwrap());
            } else if c == '_' {
                self.bump();
            } else {
                break;
            }
        }
        if raw.is_empty() {
            return Err(self.err(span, "expected digits after radix prefix"));
        }
        let v = u64::from_str_radix(&raw, radix)
            .map_err(|_| self.err(span, "integer literal out of range"))?;
        Ok(Tok::Num(v as f64))
    }

    fn read_ident(&mut self) -> Tok {
        let mut s = String::new();
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                s.push(self.bump().unwrap());
            } else {
                break;
            }
        }
        match s.as_str() {
            "const" => Tok::Const,
            "let" => Tok::Let,
            "var" => Tok::Var,
            "function" => Tok::Function,
            "return" => Tok::Return,
            "if" => Tok::If,
            "else" => Tok::Else,
            "for" => Tok::For,
            "while" => Tok::While,
            "do" => Tok::Do,
            "switch" => Tok::Switch,
            "case" => Tok::Case,
            "default" => Tok::Default,
            "break" => Tok::Break,
            "continue" => Tok::Continue,
            "try" => Tok::Try,
            "catch" => Tok::Catch,
            "finally" => Tok::Finally,
            "throw" => Tok::Throw,
            "new" => Tok::New,
            "typeof" => Tok::Typeof,
            "void" => Tok::Void,
            "delete" => Tok::Delete,
            "in" => Tok::In,
            "instanceof" => Tok::Instanceof,
            "this" => Tok::This,
            "true" => Tok::True,
            "false" => Tok::False,
            "null" => Tok::Null,
            "undefined" => Tok::Undefined,
            _ => Tok::Ident(s),
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_ident_continue(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}
