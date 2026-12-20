//! Recursive-descent JavaScript parser for Bloom's sandboxed script engine.

use super::ast::*;
use super::lexer::{Tok, Token};
use super::ScriptError;

/// Maximum AST nesting depth during parsing so adversarial inputs cannot blow the Rust call stack.
const MAX_PARSE_DEPTH: usize = 96;

pub fn parse(tokens: Vec<Token>) -> Result<Program, ScriptError> {
    let mut p = Parser {
        tokens,
        pos: 0,
        depth: 0,
    };
    let mut body = Vec::new();
    while !p.at(&Tok::Eof) {
        body.push(p.parse_stmt()?);
    }
    Ok(Program { body })
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn enter(&mut self, span: Span) -> Result<(), ScriptError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(ScriptError::syntax(
                "expression or block nested too deeply",
                span,
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn cur(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("eof token"))
    }

    fn span(&self) -> Span {
        self.cur().span
    }

    fn at(&self, kind: &Tok) -> bool {
        &self.cur().kind == kind
    }

    fn bump(&mut self) -> Token {
        let tok = self.cur().clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &Tok) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &Tok, what: &str) -> Result<Span, ScriptError> {
        if self.at(kind) {
            Ok(self.bump().span)
        } else {
            Err(ScriptError::syntax(
                format!("expected {what}, found {}", describe_tok(&self.cur().kind)),
                self.span(),
            ))
        }
    }

    /// Automatic semicolon insertion: `;`, before `}` or EOF, or after a line break.
    fn eat_semi(&mut self) -> Result<(), ScriptError> {
        if self.eat(&Tok::Semi)
            || self.at(&Tok::RBrace)
            || self.at(&Tok::Eof)
            || self.cur().after_newline
        {
            Ok(())
        } else {
            Err(ScriptError::syntax(
                format!(
                    "expected `;` or newline before {}",
                    describe_tok(&self.cur().kind)
                ),
                self.span(),
            ))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<String, ScriptError> {
        match &self.cur().kind {
            Tok::Ident(s) => {
                let name = s.clone();
                self.bump();
                Ok(name)
            }
            other => Err(ScriptError::syntax(
                format!("expected {what}, found {}", describe_tok(other)),
                self.span(),
            )),
        }
    }

    /// Property names after `.` or in `{ key: ... }` allow identifiers and reserved words (e.g. `{ in: 0.1 }`).
    fn expect_prop_name(&mut self) -> Result<String, ScriptError> {
        if let Some(name) = tok_as_prop_name(&self.cur().kind) {
            self.bump();
            Ok(name)
        } else {
            Err(ScriptError::syntax(
                format!(
                    "expected property name, found {}",
                    describe_tok(&self.cur().kind)
                ),
                self.span(),
            ))
        }
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ScriptError> {
        let span = self.span();
        self.enter(span)?;
        let res = self.parse_stmt_inner(span);
        self.leave();
        res
    }

    fn parse_stmt_inner(&mut self, span: Span) -> Result<Stmt, ScriptError> {
        let kind = match &self.cur().kind {
            Tok::Semi => {
                self.bump();
                StmtKind::Empty
            }
            Tok::LBrace => StmtKind::Block(self.parse_block()?),
            Tok::Const => {
                self.bump();
                let decls = self.parse_var_list(true, true)?;
                self.eat_semi()?;
                StmtKind::Var(VarKind::Const, decls)
            }
            Tok::Let => {
                self.bump();
                let decls = self.parse_var_list(false, true)?;
                self.eat_semi()?;
                StmtKind::Var(VarKind::Let, decls)
            }
            Tok::Var => {
                self.bump();
                let decls = self.parse_var_list(false, true)?;
                self.eat_semi()?;
                StmtKind::Var(VarKind::Var, decls)
            }
            Tok::Function => {
                let def = self.parse_fn_def(true)?;
                StmtKind::FnDecl(def)
            }
            Tok::If => {
                self.bump();
                self.expect(&Tok::LParen, "`(` after `if`")?;
                let cond = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)` after condition")?;
                let then_branch = Box::new(self.parse_stmt()?);
                let else_branch = if self.eat(&Tok::Else) {
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    None
                };
                StmtKind::If {
                    cond,
                    then_branch,
                    else_branch,
                }
            }
            Tok::While => {
                self.bump();
                self.expect(&Tok::LParen, "`(` after `while`")?;
                let cond = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)` after condition")?;
                let body = Box::new(self.parse_stmt()?);
                StmtKind::While { cond, body }
            }
            Tok::Do => {
                self.bump();
                let body = Box::new(self.parse_stmt()?);
                self.expect(&Tok::While, "`while` after `do` body")?;
                self.expect(&Tok::LParen, "`(` after `while`")?;
                let cond = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)` after `do ... while` condition")?;
                let _ = self.eat(&Tok::Semi);
                StmtKind::DoWhile { body, cond }
            }
            Tok::For => self.parse_for()?,
            Tok::Switch => self.parse_switch()?,
            Tok::Return => {
                self.bump();
                if self.eat(&Tok::Semi)
                    || self.at(&Tok::RBrace)
                    || self.at(&Tok::Eof)
                    || self.cur().after_newline
                {
                    StmtKind::Return(None)
                } else {
                    let v = self.parse_expr(true)?;
                    self.eat_semi()?;
                    StmtKind::Return(Some(v))
                }
            }
            Tok::Break => {
                self.bump();
                self.eat_semi()?;
                StmtKind::Break
            }
            Tok::Continue => {
                self.bump();
                self.eat_semi()?;
                StmtKind::Continue
            }
            Tok::Throw => {
                self.bump();
                if self.cur().after_newline {
                    return Err(ScriptError::syntax(
                        "newline is not allowed between `throw` and its expression",
                        self.span(),
                    ));
                }
                let e = self.parse_expr(true)?;
                self.eat_semi()?;
                StmtKind::Throw(e)
            }
            Tok::Try => self.parse_try()?,
            _ => {
                let expr = self.parse_expr(true)?;
                self.eat_semi()?;
                StmtKind::Expr(expr)
            }
        };
        Ok(Stmt { kind, span })
    }

    fn parse_block(&mut self) -> Result<Vec<Stmt>, ScriptError> {
        self.expect(&Tok::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            stmts.push(self.parse_stmt()?);
        }
        self.expect(&Tok::RBrace, "`}`")?;
        Ok(stmts)
    }

    fn parse_var_list(
        &mut self,
        require_init: bool,
        allow_in: bool,
    ) -> Result<Vec<VarDeclItem>, ScriptError> {
        let mut items = Vec::new();
        loop {
            let pat = self.parse_pattern()?;
            let init = if self.eat(&Tok::Eq) {
                Some(self.parse_assign(allow_in)?)
            } else if require_init {
                return Err(ScriptError::syntax(
                    "`const` declaration requires an initializer",
                    self.span(),
                ));
            } else {
                None
            };
            items.push(VarDeclItem { pat, init });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(items)
    }

    fn parse_for(&mut self) -> Result<StmtKind, ScriptError> {
        self.bump(); // `for`
        self.expect(&Tok::LParen, "`(` after `for`")?;
        if self.eat(&Tok::Semi) {
            return self.finish_c_for(ForInit::None);
        }
        let var_kind = match &self.cur().kind {
            Tok::Const => Some(VarKind::Const),
            Tok::Let => Some(VarKind::Let),
            Tok::Var => Some(VarKind::Var),
            _ => None,
        };
        if let Some(vk) = var_kind {
            self.bump();
            let saved = self.pos;
            if let Ok(pat) = self.parse_pattern() {
                if matches!(&self.cur().kind, Tok::Ident(s) if s == "of") {
                    self.bump();
                    let iter = self.parse_expr(true)?;
                    self.expect(&Tok::RParen, "`)` after `for ... of`")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(StmtKind::ForOf {
                        var_kind: Some(vk),
                        pat,
                        iter,
                        body,
                    });
                }
                if self.eat(&Tok::In) {
                    let object = self.parse_expr(true)?;
                    self.expect(&Tok::RParen, "`)` after `for ... in`")?;
                    let body = Box::new(self.parse_stmt()?);
                    return Ok(StmtKind::ForIn {
                        var_kind: Some(vk),
                        pat,
                        object,
                        body,
                    });
                }
            }
            self.pos = saved;
            let decls = self.parse_var_list(vk == VarKind::Const, false)?;
            self.expect(&Tok::Semi, "`;` in `for` header")?;
            return self.finish_c_for(ForInit::Var(vk, decls));
        }

        // Try `for (pat of expr)` or `for (pat in expr)` without var/let/const.
        let saved = self.pos;
        if let Ok(pat) = self.parse_pattern() {
            if matches!(&self.cur().kind, Tok::Ident(s) if s == "of") {
                self.bump();
                let iter = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)` after `for ... of`")?;
                let body = Box::new(self.parse_stmt()?);
                return Ok(StmtKind::ForOf {
                    var_kind: None,
                    pat,
                    iter,
                    body,
                });
            }
            if self.eat(&Tok::In) {
                let object = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)` after `for ... in`")?;
                let body = Box::new(self.parse_stmt()?);
                return Ok(StmtKind::ForIn {
                    var_kind: None,
                    pat,
                    object,
                    body,
                });
            }
        }
        self.pos = saved;
        let init_expr = self.parse_expr(false)?;
        self.expect(&Tok::Semi, "`;` after `for` initializer")?;
        self.finish_c_for(ForInit::Expr(init_expr))
    }

    fn finish_c_for(&mut self, init: ForInit) -> Result<StmtKind, ScriptError> {
        let cond = if self.at(&Tok::Semi) {
            None
        } else {
            Some(self.parse_expr(true)?)
        };
        self.expect(&Tok::Semi, "`;` after `for` condition")?;
        let step = if self.at(&Tok::RParen) {
            None
        } else {
            Some(self.parse_expr(true)?)
        };
        self.expect(&Tok::RParen, "`)` after `for` clauses")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(StmtKind::For {
            init: Box::new(init),
            cond,
            step,
            body,
        })
    }

    fn parse_switch(&mut self) -> Result<StmtKind, ScriptError> {
        self.bump(); // `switch`
        self.expect(&Tok::LParen, "`(` after `switch`")?;
        let discriminant = self.parse_expr(true)?;
        self.expect(&Tok::RParen, "`)` after `switch` expression")?;
        self.expect(&Tok::LBrace, "`{` starting `switch` body")?;
        let mut cases = Vec::new();
        while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            let test = if self.eat(&Tok::Case) {
                let e = self.parse_expr(true)?;
                self.expect(&Tok::Colon, "`:` after `case` value")?;
                Some(e)
            } else if self.eat(&Tok::Default) {
                self.expect(&Tok::Colon, "`:` after `default`")?;
                None
            } else {
                return Err(ScriptError::syntax(
                    "expected `case` or `default` inside `switch`",
                    self.span(),
                ));
            };
            let mut body = Vec::new();
            while !self.at(&Tok::Case)
                && !self.at(&Tok::Default)
                && !self.at(&Tok::RBrace)
                && !self.at(&Tok::Eof)
            {
                body.push(self.parse_stmt()?);
            }
            cases.push(SwitchCase { test, body });
        }
        self.expect(&Tok::RBrace, "`}` closing `switch`")?;
        Ok(StmtKind::Switch {
            discriminant,
            cases,
        })
    }

    fn parse_try(&mut self) -> Result<StmtKind, ScriptError> {
        self.bump(); // `try`
        let block = self.parse_block()?;
        let mut catch_param = None;
        let catch_block = if self.eat(&Tok::Catch) {
            if self.eat(&Tok::LParen) {
                catch_param = Some(self.parse_pattern()?);
                self.expect(&Tok::RParen, "`)` after `catch` parameter")?;
            }
            Some(self.parse_block()?)
        } else {
            None
        };
        let finally_block = if self.eat(&Tok::Finally) {
            Some(self.parse_block()?)
        } else {
            None
        };
        if catch_block.is_none() && finally_block.is_none() {
            return Err(ScriptError::syntax(
                "`try` requires `catch` and/or `finally`",
                self.span(),
            ));
        }
        Ok(StmtKind::Try {
            block,
            catch_param,
            catch_block,
            finally_block,
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ScriptError> {
        match &self.cur().kind {
            Tok::Ident(_) => Ok(Pattern::Ident(self.expect_ident("identifier")?)),
            Tok::LBracket => {
                self.bump();
                let mut items = Vec::new();
                let mut rest = None;
                while !self.at(&Tok::RBracket) && !self.at(&Tok::Eof) {
                    if self.eat(&Tok::Comma) {
                        items.push(None);
                        continue;
                    }
                    if self.eat(&Tok::Ellipsis) {
                        rest = Some(Box::new(self.parse_pattern()?));
                        let _ = self.eat(&Tok::Comma);
                        break;
                    }
                    let pat = self.parse_pattern()?;
                    let default = if self.eat(&Tok::Eq) {
                        Some(self.parse_assign(true)?)
                    } else {
                        None
                    };
                    items.push(Some((pat, default)));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBracket, "`]` closing array pattern")?;
                Ok(Pattern::Array { items, rest })
            }
            Tok::LBrace => {
                self.bump();
                let mut props = Vec::new();
                let mut rest = None;
                while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
                    if self.eat(&Tok::Ellipsis) {
                        rest = Some(self.expect_ident("rest binding identifier")?);
                        let _ = self.eat(&Tok::Comma);
                        break;
                    }
                    let key = match &self.cur().kind {
                        Tok::Str(s) => {
                            let k = s.clone();
                            self.bump();
                            k
                        }
                        _ => self.expect_prop_name()?,
                    };
                    let target = if self.eat(&Tok::Colon) {
                        self.parse_pattern()?
                    } else {
                        Pattern::Ident(key.clone())
                    };
                    let default = if self.eat(&Tok::Eq) {
                        Some(self.parse_assign(true)?)
                    } else {
                        None
                    };
                    props.push(ObjPatProp {
                        key,
                        target,
                        default,
                    });
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(&Tok::RBrace, "`}` closing object pattern")?;
                Ok(Pattern::Object { props, rest })
            }
            other => Err(ScriptError::syntax(
                format!("expected binding pattern, found {}", describe_tok(other)),
                self.span(),
            )),
        }
    }

    fn parse_fn_def(&mut self, require_name: bool) -> Result<FnDef, ScriptError> {
        let span = self.expect(&Tok::Function, "`function`")?;
        let name = if matches!(&self.cur().kind, Tok::Ident(_)) {
            Some(self.expect_ident("function name")?)
        } else if require_name {
            return Err(ScriptError::syntax(
                "function declaration requires a name",
                self.span(),
            ));
        } else {
            None
        };
        let (params, rest) = self.parse_param_list()?;
        let body = self.parse_block()?;
        Ok(FnDef {
            name,
            params,
            rest,
            body,
            span,
        })
    }

    fn parse_param_list(&mut self) -> Result<(Vec<ParamSpec>, Option<Pattern>), ScriptError> {
        self.expect(&Tok::LParen, "`(`")?;
        let mut params = Vec::new();
        let mut rest = None;
        while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
            if self.eat(&Tok::Ellipsis) {
                rest = Some(self.parse_pattern()?);
                let _ = self.eat(&Tok::Comma);
                break;
            }
            let pat = self.parse_pattern()?;
            let default = if self.eat(&Tok::Eq) {
                Some(self.parse_assign(true)?)
            } else {
                None
            };
            params.push(ParamSpec { pat, default });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen, "`)`")?;
        Ok((params, rest))
    }

    fn parse_expr(&mut self, allow_in: bool) -> Result<Expr, ScriptError> {
        let first = self.parse_assign(allow_in)?;
        if !self.at(&Tok::Comma) {
            return Ok(first);
        }
        let span = first.span;
        let mut items = vec![first];
        while self.eat(&Tok::Comma) {
            items.push(self.parse_assign(allow_in)?);
        }
        Ok(Expr {
            kind: ExprKind::Seq(items),
            span,
        })
    }

    fn parse_assign(&mut self, allow_in: bool) -> Result<Expr, ScriptError> {
        let span = self.span();
        self.enter(span)?;
        let res = self.parse_assign_inner(allow_in);
        self.leave();
        res
    }

    fn parse_assign_inner(&mut self, allow_in: bool) -> Result<Expr, ScriptError> {
        // 1. Single-ident arrow function: `x => ...`
        if let Tok::Ident(name) = &self.cur().kind {
            if self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| t.kind == Tok::Arrow && !t.after_newline)
            {
                let span = self.span();
                let ident = name.clone();
                self.bump();
                self.bump(); // `=>`
                return self.finish_arrow(
                    span,
                    vec![ParamSpec {
                        pat: Pattern::Ident(ident),
                        default: None,
                    }],
                    None,
                    allow_in,
                );
            }
        }
        // 2. Parenthesized arrow function: `(a, b = 1, ...rest) => ...`
        if self.at(&Tok::LParen) {
            let saved = self.pos;
            let span = self.span();
            if let Ok((params, rest)) = self.parse_param_list() {
                if !self.cur().after_newline && self.eat(&Tok::Arrow) {
                    return self.finish_arrow(span, params, rest, allow_in);
                }
            }
            self.pos = saved;
        }

        // 3. Destructuring assignment: `[a, b] = rhs` or `({ a } = rhs)`
        if matches!(&self.cur().kind, Tok::LBracket | Tok::LBrace) {
            let saved = self.pos;
            if let Ok(pat) = self.parse_pattern() {
                if self.eat(&Tok::Eq) {
                    let span = self.tokens[saved].span;
                    let value = self.parse_assign(allow_in)?;
                    return Ok(Expr {
                        kind: ExprKind::Assign {
                            op: AssignOp::Assign,
                            target: Box::new(AssignTarget::Pattern(pat)),
                            value: Box::new(value),
                        },
                        span,
                    });
                }
            }
            self.pos = saved;
        }

        let lhs = self.parse_ternary(allow_in)?;
        let assign_op = match &self.cur().kind {
            Tok::Eq => Some(AssignOp::Assign),
            Tok::PlusEq => Some(AssignOp::Add),
            Tok::MinusEq => Some(AssignOp::Sub),
            Tok::StarEq => Some(AssignOp::Mul),
            Tok::SlashEq => Some(AssignOp::Div),
            Tok::PercentEq => Some(AssignOp::Rem),
            Tok::QuestionQuestionEq => Some(AssignOp::Nullish),
            Tok::AmpAmpEq => Some(AssignOp::And),
            Tok::PipePipeEq => Some(AssignOp::Or),
            _ => None,
        };
        if let Some(op) = assign_op {
            let span = lhs.span;
            let target = expr_to_target(lhs)?;
            self.bump();
            let value = self.parse_assign(allow_in)?;
            return Ok(Expr {
                kind: ExprKind::Assign {
                    op,
                    target: Box::new(target),
                    value: Box::new(value),
                },
                span,
            });
        }
        Ok(lhs)
    }

    fn finish_arrow(
        &mut self,
        span: Span,
        params: Vec<ParamSpec>,
        rest: Option<Pattern>,
        allow_in: bool,
    ) -> Result<Expr, ScriptError> {
        let body = if self.at(&Tok::LBrace) {
            self.parse_block()?
        } else {
            let expr = self.parse_assign(allow_in)?;
            let es = expr.span;
            vec![Stmt {
                kind: StmtKind::Return(Some(expr)),
                span: es,
            }]
        };
        Ok(Expr {
            kind: ExprKind::Fn(Box::new(FnDef {
                name: None,
                params,
                rest,
                body,
                span,
            })),
            span,
        })
    }

    fn parse_ternary(&mut self, allow_in: bool) -> Result<Expr, ScriptError> {
        let cond = self.parse_binary(0, allow_in)?;
        if self.eat(&Tok::Question) {
            let span = cond.span;
            let then_expr = self.parse_assign(true)?;
            self.expect(&Tok::Colon, "`:` in ternary expression")?;
            let else_expr = self.parse_assign(allow_in)?;
            Ok(Expr {
                kind: ExprKind::Ternary {
                    cond: Box::new(cond),
                    then_expr: Box::new(then_expr),
                    else_expr: Box::new(else_expr),
                },
                span,
            })
        } else {
            Ok(cond)
        }
    }

    fn parse_binary(&mut self, min_prec: u8, allow_in: bool) -> Result<Expr, ScriptError> {
        let mut left = self.parse_unary()?;
        while let Some((op, prec, right_assoc)) = bin_prec(&self.cur().kind, allow_in) {
            if prec < min_prec {
                break;
            }
            let span = left.span;
            self.bump();
            let next_min = if right_assoc { prec } else { prec + 1 };
            let right = self.parse_binary(next_min, allow_in)?;
            left = Expr {
                kind: ExprKind::Binary {
                    op,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ScriptError> {
        let span = self.span();
        match &self.cur().kind {
            Tok::Bang => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Minus => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Neg,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Plus => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Pos,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Tilde => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::BitNot,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Typeof => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Typeof,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Void => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Void,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::Delete => {
                self.bump();
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Delete,
                        expr: Box::new(self.parse_unary()?),
                    },
                    span,
                })
            }
            Tok::PlusPlus => {
                self.bump();
                let target = expr_to_target(self.parse_unary()?)?;
                Ok(Expr {
                    kind: ExprKind::Update {
                        op: UpdateOp::Inc,
                        prefix: true,
                        target: Box::new(target),
                    },
                    span,
                })
            }
            Tok::MinusMinus => {
                self.bump();
                let target = expr_to_target(self.parse_unary()?)?;
                Ok(Expr {
                    kind: ExprKind::Update {
                        op: UpdateOp::Dec,
                        prefix: true,
                        target: Box::new(target),
                    },
                    span,
                })
            }
            _ => self.parse_postfix(),
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_call_member()?;
        if !self.cur().after_newline {
            let op = match &self.cur().kind {
                Tok::PlusPlus => Some(UpdateOp::Inc),
                Tok::MinusMinus => Some(UpdateOp::Dec),
                _ => None,
            };
            if let Some(op) = op {
                let span = expr.span;
                let target = expr_to_target(expr)?;
                self.bump();
                expr = Expr {
                    kind: ExprKind::Update {
                        op,
                        prefix: false,
                        target: Box::new(target),
                    },
                    span,
                };
            }
        }
        Ok(expr)
    }

    fn parse_call_member(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = if self.eat(&Tok::New) {
            let span = self.span();
            let callee = self.parse_member_only()?;
            let args = if self.at(&Tok::LParen) {
                self.parse_call_args()?
            } else {
                Vec::new()
            };
            Expr {
                kind: ExprKind::New {
                    callee: Box::new(callee),
                    args,
                },
                span,
            }
        } else {
            self.parse_primary()?
        };

        loop {
            let span = expr.span;
            match &self.cur().kind {
                Tok::Dot => {
                    self.bump();
                    let prop = self.expect_prop_name()?;
                    expr = Expr {
                        kind: ExprKind::Member {
                            object: Box::new(expr),
                            prop,
                            optional: false,
                        },
                        span,
                    };
                }
                Tok::QuestionDot => {
                    self.bump();
                    if self.at(&Tok::LBracket) {
                        self.bump();
                        let index = self.parse_expr(true)?;
                        self.expect(&Tok::RBracket, "`]`")?;
                        expr = Expr {
                            kind: ExprKind::Index {
                                object: Box::new(expr),
                                index: Box::new(index),
                                optional: true,
                            },
                            span,
                        };
                    } else if self.at(&Tok::LParen) {
                        let args = self.parse_call_args()?;
                        expr = Expr {
                            kind: ExprKind::Call {
                                callee: Box::new(expr),
                                args,
                                optional: true,
                            },
                            span,
                        };
                    } else {
                        let prop = self.expect_prop_name()?;
                        expr = Expr {
                            kind: ExprKind::Member {
                                object: Box::new(expr),
                                prop,
                                optional: true,
                            },
                            span,
                        };
                    }
                }
                Tok::LBracket => {
                    self.bump();
                    let index = self.parse_expr(true)?;
                    self.expect(&Tok::RBracket, "`]`")?;
                    expr = Expr {
                        kind: ExprKind::Index {
                            object: Box::new(expr),
                            index: Box::new(index),
                            optional: false,
                        },
                        span,
                    };
                }
                Tok::LParen => {
                    let args = self.parse_call_args()?;
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee: Box::new(expr),
                            args,
                            optional: false,
                        },
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    /// Member chain without consuming `(args)` (for `new Foo.Bar(x)`).
    fn parse_member_only(&mut self) -> Result<Expr, ScriptError> {
        let mut expr = self.parse_primary()?;
        loop {
            let span = expr.span;
            match &self.cur().kind {
                Tok::Dot => {
                    self.bump();
                    let prop = self.expect_prop_name()?;
                    expr = Expr {
                        kind: ExprKind::Member {
                            object: Box::new(expr),
                            prop,
                            optional: false,
                        },
                        span,
                    };
                }
                Tok::LBracket => {
                    self.bump();
                    let index = self.parse_expr(true)?;
                    self.expect(&Tok::RBracket, "`]`")?;
                    expr = Expr {
                        kind: ExprKind::Index {
                            object: Box::new(expr),
                            index: Box::new(index),
                            optional: false,
                        },
                        span,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<CallArg>, ScriptError> {
        self.expect(&Tok::LParen, "`(`")?;
        let mut args = Vec::new();
        while !self.at(&Tok::RParen) && !self.at(&Tok::Eof) {
            if self.eat(&Tok::Ellipsis) {
                args.push(CallArg::Spread(self.parse_assign(true)?));
            } else {
                args.push(CallArg::Expr(self.parse_assign(true)?));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen, "`)`")?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> Result<Expr, ScriptError> {
        let span = self.span();
        self.enter(span)?;
        let res = self.parse_primary_inner(span);
        self.leave();
        res
    }

    fn parse_primary_inner(&mut self, span: Span) -> Result<Expr, ScriptError> {
        let kind = match &self.cur().kind {
            Tok::Undefined => {
                self.bump();
                ExprKind::Undefined
            }
            Tok::Null => {
                self.bump();
                ExprKind::Null
            }
            Tok::True => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::False => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::This => {
                self.bump();
                ExprKind::This
            }
            Tok::Num(n) => {
                let v = *n;
                self.bump();
                ExprKind::Num(v)
            }
            Tok::Str(s) => {
                let v = s.clone();
                self.bump();
                ExprKind::Str(v)
            }
            Tok::TplNoSub(s) => {
                let v = s.clone();
                self.bump();
                ExprKind::Str(v)
            }
            Tok::TplHead(_) => self.parse_template()?,
            Tok::Ident(name) => {
                let v = name.clone();
                self.bump();
                ExprKind::Ident(v)
            }
            Tok::Function => ExprKind::Fn(Box::new(self.parse_fn_def(false)?)),
            Tok::LParen => {
                self.bump();
                let inner = self.parse_expr(true)?;
                self.expect(&Tok::RParen, "`)`")?;
                return Ok(inner);
            }
            Tok::LBracket => self.parse_array()?,
            Tok::LBrace => self.parse_object()?,
            other => {
                return Err(ScriptError::syntax(
                    format!("unexpected token {}", describe_tok(other)),
                    span,
                ))
            }
        };
        Ok(Expr { kind, span })
    }

    fn parse_template(&mut self) -> Result<ExprKind, ScriptError> {
        let Tok::TplHead(head) = self.bump().kind else {
            return Err(ScriptError::syntax(
                "expected template literal",
                self.span(),
            ));
        };
        let mut parts = Vec::new();
        if !head.is_empty() {
            parts.push(TemplatePart::Lit(head));
        }
        loop {
            let expr = self.parse_expr(true)?;
            parts.push(TemplatePart::Expr(expr));
            match self.cur().kind.clone() {
                Tok::TplMid(mid) => {
                    self.bump();
                    if !mid.is_empty() {
                        parts.push(TemplatePart::Lit(mid));
                    }
                }
                Tok::TplTail(tail) => {
                    self.bump();
                    if !tail.is_empty() {
                        parts.push(TemplatePart::Lit(tail));
                    }
                    break;
                }
                other => {
                    return Err(ScriptError::syntax(
                        format!(
                            "expected `}}` closing template expression, found {}",
                            describe_tok(&other)
                        ),
                        self.span(),
                    ));
                }
            }
        }
        Ok(ExprKind::Template(parts))
    }

    fn parse_array(&mut self) -> Result<ExprKind, ScriptError> {
        self.expect(&Tok::LBracket, "`[`")?;
        let mut elems = Vec::new();
        while !self.at(&Tok::RBracket) && !self.at(&Tok::Eof) {
            if self.eat(&Tok::Comma) {
                elems.push(ArrayElem::Empty);
                continue;
            }
            if self.eat(&Tok::Ellipsis) {
                elems.push(ArrayElem::Spread(self.parse_assign(true)?));
            } else {
                elems.push(ArrayElem::Expr(self.parse_assign(true)?));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBracket, "`]`")?;
        Ok(ExprKind::Array(elems))
    }

    fn parse_object(&mut self) -> Result<ExprKind, ScriptError> {
        self.expect(&Tok::LBrace, "`{`")?;
        let mut props = Vec::new();
        while !self.at(&Tok::RBrace) && !self.at(&Tok::Eof) {
            if self.eat(&Tok::Ellipsis) {
                props.push(ObjProp::Spread(self.parse_assign(true)?));
                if !self.eat(&Tok::Comma) {
                    break;
                }
                continue;
            }
            let prop_span = self.span();
            let (key, shorthand_ident) = match &self.cur().kind {
                Tok::LBracket => {
                    self.bump();
                    let k = self.parse_assign(true)?;
                    self.expect(&Tok::RBracket, "`]` after computed property key")?;
                    (PropKey::Computed(k), None)
                }
                Tok::Str(s) => {
                    let k = s.clone();
                    self.bump();
                    (PropKey::Static(k), None)
                }
                Tok::Num(n) => {
                    let k = super::value::num_to_string(*n);
                    self.bump();
                    (PropKey::Static(k), None)
                }
                Tok::Ident(name) => {
                    let k = name.clone();
                    self.bump();
                    (PropKey::Static(k.clone()), Some(k))
                }
                _ => (PropKey::Static(self.expect_prop_name()?), None),
            };

            if self.eat(&Tok::Colon) {
                let val = self.parse_assign(true)?;
                props.push(ObjProp::KeyVal(key, val));
            } else if self.at(&Tok::LParen) {
                let (params, rest) = self.parse_param_list()?;
                let body = self.parse_block()?;
                props.push(ObjProp::Method(
                    key,
                    FnDef {
                        name: shorthand_ident,
                        params,
                        rest,
                        body,
                        span: prop_span,
                    },
                ));
            } else if let Some(ident) = shorthand_ident {
                props.push(ObjProp::KeyVal(
                    key,
                    Expr {
                        kind: ExprKind::Ident(ident),
                        span: prop_span,
                    },
                ));
            } else {
                return Err(ScriptError::syntax(
                    "expected `:` or `(` after object property key",
                    self.span(),
                ));
            }
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RBrace, "`}`")?;
        Ok(ExprKind::Object(props))
    }
}

fn expr_to_target(expr: Expr) -> Result<AssignTarget, ScriptError> {
    let span = expr.span;
    match expr.kind {
        ExprKind::Ident(name) => Ok(AssignTarget::Ident(name)),
        ExprKind::Member {
            object,
            prop,
            optional: false,
        } => Ok(AssignTarget::Member { object, prop }),
        ExprKind::Index {
            object,
            index,
            optional: false,
        } => Ok(AssignTarget::Index { object, index }),
        _ => Err(ScriptError::syntax("invalid assignment target", span)),
    }
}

fn bin_prec(tok: &Tok, allow_in: bool) -> Option<(BinOp, u8, bool)> {
    Some(match tok {
        Tok::QuestionQuestion => (BinOp::Nullish, 1, false),
        Tok::PipePipe => (BinOp::Or, 2, false),
        Tok::AmpAmp => (BinOp::And, 3, false),
        Tok::Pipe => (BinOp::BitOr, 4, false),
        Tok::Caret => (BinOp::BitXor, 5, false),
        Tok::Amp => (BinOp::BitAnd, 6, false),
        Tok::EqEq => (BinOp::Eq, 7, false),
        Tok::BangEq => (BinOp::Ne, 7, false),
        Tok::EqEqEq => (BinOp::StrictEq, 7, false),
        Tok::BangEqEq => (BinOp::StrictNe, 7, false),
        Tok::Lt => (BinOp::Lt, 8, false),
        Tok::LtEq => (BinOp::Le, 8, false),
        Tok::Gt => (BinOp::Gt, 8, false),
        Tok::GtEq => (BinOp::Ge, 8, false),
        Tok::In if allow_in => (BinOp::In, 8, false),
        Tok::Instanceof => (BinOp::Instanceof, 8, false),
        Tok::Shl => (BinOp::Shl, 9, false),
        Tok::Shr => (BinOp::Shr, 9, false),
        Tok::UShr => (BinOp::UShr, 9, false),
        Tok::Plus => (BinOp::Add, 10, false),
        Tok::Minus => (BinOp::Sub, 10, false),
        Tok::Star => (BinOp::Mul, 11, false),
        Tok::Slash => (BinOp::Div, 11, false),
        Tok::Percent => (BinOp::Rem, 11, false),
        Tok::StarStar => (BinOp::Pow, 12, true),
        _ => return None,
    })
}

fn tok_as_prop_name(tok: &Tok) -> Option<String> {
    Some(
        match tok {
            Tok::Ident(s) => return Some(s.clone()),
            Tok::Const => "const",
            Tok::Let => "let",
            Tok::Var => "var",
            Tok::Function => "function",
            Tok::Return => "return",
            Tok::If => "if",
            Tok::Else => "else",
            Tok::For => "for",
            Tok::While => "while",
            Tok::Do => "do",
            Tok::Switch => "switch",
            Tok::Case => "case",
            Tok::Default => "default",
            Tok::Break => "break",
            Tok::Continue => "continue",
            Tok::Try => "try",
            Tok::Catch => "catch",
            Tok::Finally => "finally",
            Tok::Throw => "throw",
            Tok::New => "new",
            Tok::Typeof => "typeof",
            Tok::Void => "void",
            Tok::Delete => "delete",
            Tok::In => "in",
            Tok::Instanceof => "instanceof",
            Tok::This => "this",
            Tok::True => "true",
            Tok::False => "false",
            Tok::Null => "null",
            Tok::Undefined => "undefined",
            _ => return None,
        }
        .to_string(),
    )
}

fn describe_tok(tok: &Tok) -> String {
    match tok {
        Tok::Eof => "end of script".into(),
        Tok::Ident(s) => format!("identifier `{s}`"),
        Tok::Num(n) => format!("number `{n}`"),
        Tok::Str(_) => "string literal".into(),
        other => format!("{other:?}"),
    }
}
