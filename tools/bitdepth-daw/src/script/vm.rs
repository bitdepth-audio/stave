//! Sandboxed tree-walking JavaScript virtual machine with deterministic fuel,
//! wall-clock timeout, call-stack depth, and heap allocation bounds.

use std::rc::Rc;

use crate::Instant;

use serde_json::{json, Map, Value};

use super::ast::*;
use super::tx::SessionTx;
use super::value::{num_to_string, primitive_to_json, Closure, DawHandle, JsObject, Val};
use super::{ErrorKind, Limits, ScriptError};

/// Control-flow signal for statements inside a function or loop.
pub(super) enum Flow {
    None,
    ExprVal(Val),
    Return(Val),
    Break,
    Continue,
}

/// Distinguishes catchable JS exceptions from uncatchable sandbox resource aborts.
pub enum VmError {
    /// Normal runtime/DAW exception (`try / catch` may intercept it).
    Throw(Val, Span),
    /// Hard resource limit or timeout (`try / catch` never intercepts it).
    Abort(ScriptError),
}

#[derive(Clone, Debug)]
struct Binding {
    name: String,
    val: Val,
    is_const: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Scope {
    parent: Option<usize>,
    is_fn_root: bool,
    this_val: Option<Val>,
    bindings: Vec<Binding>,
}

pub struct Vm<'tx, 'st> {
    pub(crate) tx: &'tx mut SessionTx<'st>,
    pub(crate) limits: Limits,
    started: Instant,
    pub(crate) steps: usize,
    pub(super) call_depth: usize,
    heap_items: usize,
    rng: u64,
    pub(crate) arrays: Vec<Vec<Val>>,
    pub(crate) objects: Vec<JsObject>,
    pub(crate) funcs: Vec<Closure>,
    scopes: Vec<Scope>,
    pub(crate) logs: Vec<String>,
    pub(crate) log_bytes: usize,
    pub(super) frames: Vec<(String, Span)>,
}

impl<'tx, 'st> Vm<'tx, 'st> {
    pub fn new(tx: &'tx mut SessionTx<'st>, limits: Limits) -> Self {
        Self {
            tx,
            limits,
            started: Instant::now(),
            steps: 0,
            call_depth: 0,
            heap_items: 0,
            // Fixed non-zero seed so `Math.random()` is deterministic between dry-run and commit.
            rng: 0x9E37_79B9_7F4A_7C15,
            arrays: Vec::new(),
            objects: Vec::new(),
            funcs: Vec::new(),
            scopes: Vec::new(),
            logs: Vec::new(),
            log_bytes: 0,
            frames: Vec::new(),
        }
    }

    pub fn eval_program(
        &mut self,
        program: &Program,
        args_json: &Value,
    ) -> Result<Value, ScriptError> {
        let root = self.push_scope(None, true, Some(Val::Handle(DawHandle::Root)));
        if let Err(e) = self.install_globals(root, args_json) {
            return Err(self.format_vm_error(e));
        }
        if let Err(e) = self.hoist_stmts(&program.body, root) {
            return Err(self.format_vm_error(e));
        }
        let mut last = Val::Undefined;
        for stmt in &program.body {
            match self.exec_stmt(stmt, root) {
                Ok(Flow::None) => {}
                Ok(Flow::ExprVal(v)) => last = v,
                Ok(Flow::Return(v)) => {
                    last = v;
                    break;
                }
                Ok(Flow::Break) => {
                    return Err(ScriptError::new(
                        ErrorKind::Syntax,
                        "illegal `break` outside loop or switch",
                        Some(stmt.span),
                    ))
                }
                Ok(Flow::Continue) => {
                    return Err(ScriptError::new(
                        ErrorKind::Syntax,
                        "illegal `continue` outside loop",
                        Some(stmt.span),
                    ))
                }
                Err(e) => return Err(self.format_vm_error(e)),
            }
        }
        self.val_to_json(&last, Span::new(1, 1))
            .map_err(|e| self.format_vm_error(e))
    }

    pub fn steps(&self) -> usize {
        self.steps
    }

    pub fn take_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    pub(crate) fn next_random(&mut self) -> f64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }

    pub(crate) fn tick(&mut self, span: Span) -> Result<(), VmError> {
        self.steps += 1;
        if self.steps > self.limits.max_steps {
            return Err(self.limit_err(
                format!("step limit exceeded ({} steps)", self.limits.max_steps),
                span,
            ));
        }
        if (self.steps & 63) == 0 && self.started.elapsed() > self.limits.timeout {
            return Err(VmError::Abort(ScriptError::new(
                ErrorKind::Timeout,
                format!(
                    "script timed out after {} ms",
                    self.limits.timeout.as_millis()
                ),
                Some(span),
            )));
        }
        Ok(())
    }

    pub(crate) fn grow_heap(&mut self, delta: usize, span: Span) -> Result<(), VmError> {
        self.heap_items = self.heap_items.saturating_add(delta);
        if self.heap_items > self.limits.max_heap_items {
            return Err(self.limit_err(
                format!(
                    "memory limit exceeded ({} heap items)",
                    self.limits.max_heap_items
                ),
                span,
            ));
        }
        Ok(())
    }

    pub(crate) fn check_string_len(&self, bytes: usize, span: Span) -> Result<(), VmError> {
        if bytes > self.limits.max_string_bytes {
            return Err(self.limit_err(
                format!(
                    "string size limit exceeded ({} bytes)",
                    self.limits.max_string_bytes
                ),
                span,
            ));
        }
        Ok(())
    }

    pub(crate) fn make_str(&self, s: String, span: Span) -> Result<Val, VmError> {
        self.check_string_len(s.len(), span)?;
        Ok(Val::Str(Rc::from(s.as_str())))
    }

    pub(crate) fn alloc_array(&mut self, items: Vec<Val>, span: Span) -> Result<Val, VmError> {
        self.grow_heap(1 + items.len(), span)?;
        let id = self.arrays.len();
        self.arrays.push(items);
        Ok(Val::Array(id))
    }

    pub(crate) fn alloc_object(&mut self, obj: JsObject, span: Span) -> Result<Val, VmError> {
        self.grow_heap(1 + obj.entries.len(), span)?;
        let id = self.objects.len();
        self.objects.push(obj);
        Ok(Val::Object(id))
    }

    pub(super) fn alloc_closure(
        &mut self,
        def: FnDef,
        env: usize,
        is_arrow: bool,
        span: Span,
    ) -> Result<Val, VmError> {
        self.grow_heap(1, span)?;
        let id = self.funcs.len();
        self.funcs.push(Closure {
            def: Rc::new(def),
            env,
            is_arrow,
        });
        Ok(Val::Func(id))
    }

    pub(crate) fn limit_err(&self, msg: impl Into<String>, span: Span) -> VmError {
        VmError::Abort(ScriptError::new(ErrorKind::Limit, msg.into(), Some(span)))
    }

    pub(crate) fn runtime_err(&mut self, msg: impl Into<String>, span: Span) -> VmError {
        let m = msg.into();
        let mut obj = JsObject {
            entries: Vec::new(),
            error_kind: Some("Error"),
        };
        obj.set("name".into(), Val::str("Error"));
        obj.set("message".into(), Val::str(&m));
        match self.alloc_object(obj, span) {
            Ok(val) => VmError::Throw(val, span),
            Err(abort) => abort,
        }
    }

    pub(crate) fn daw_err(&mut self, msg: impl Into<String>, span: Span) -> VmError {
        let m = msg.into();
        let mut obj = JsObject {
            entries: Vec::new(),
            error_kind: Some("DawError"),
        };
        obj.set("name".into(), Val::str("DawError"));
        obj.set("message".into(), Val::str(&m));
        match self.alloc_object(obj, span) {
            Ok(val) => VmError::Throw(val, span),
            Err(abort) => abort,
        }
    }

    fn format_vm_error(&mut self, err: VmError) -> ScriptError {
        match err {
            VmError::Abort(mut se) => {
                se.stack = self.format_stack();
                se
            }
            VmError::Throw(val, span) => {
                let mut kind = ErrorKind::Runtime;
                let msg = match &val {
                    Val::Object(id) => {
                        if self.objects[*id].error_kind == Some("DawError") {
                            kind = ErrorKind::Daw;
                        }
                        match self.objects[*id].get("message").cloned() {
                            Some(Val::Str(s)) => s.to_string(),
                            Some(other) => self
                                .val_to_string(&other, span)
                                .unwrap_or_else(|_| "script error".into()),
                            None => self
                                .val_to_string(&val, span)
                                .unwrap_or_else(|_| "script error".into()),
                        }
                    }
                    _ => self
                        .val_to_string(&val, span)
                        .unwrap_or_else(|_| "script error".into()),
                };
                let mut se = ScriptError::new(kind, msg, Some(span));
                se.stack = self.format_stack();
                se
            }
        }
    }

    fn format_stack(&self) -> Vec<String> {
        self.frames
            .iter()
            .rev()
            .map(|(name, sp)| format!("at {name} (line {}, col {})", sp.line, sp.col))
            .collect()
    }

    pub(super) fn push_scope(
        &mut self,
        parent: Option<usize>,
        is_fn_root: bool,
        this_val: Option<Val>,
    ) -> usize {
        let id = self.scopes.len();
        self.scopes.push(Scope {
            parent,
            is_fn_root,
            this_val,
            bindings: Vec::new(),
        });
        id
    }

    fn fn_root_scope(&self, mut env: usize) -> usize {
        while !self.scopes[env].is_fn_root {
            let Some(p) = self.scopes[env].parent else {
                break;
            };
            env = p;
        }
        env
    }

    pub(crate) fn define_in(&mut self, env: usize, name: &str, val: Val, is_const: bool) {
        if let Some(b) = self.scopes[env]
            .bindings
            .iter_mut()
            .find(|b| b.name == name)
        {
            b.val = val;
            b.is_const = is_const;
        } else {
            self.scopes[env].bindings.push(Binding {
                name: name.to_string(),
                val,
                is_const,
            });
        }
    }

    pub(super) fn lookup(&self, mut env: usize, name: &str) -> Option<Val> {
        loop {
            if let Some(b) = self.scopes[env].bindings.iter().find(|b| b.name == name) {
                return Some(b.val.clone());
            }
            env = self.scopes[env].parent?;
        }
    }

    pub(super) fn lookup_this(&self, mut env: usize) -> Val {
        loop {
            if let Some(ref t) = self.scopes[env].this_val {
                return t.clone();
            }
            let Some(p) = self.scopes[env].parent else {
                return Val::Undefined;
            };
            env = p;
        }
    }

    pub(super) fn assign_var(
        &mut self,
        mut env: usize,
        name: &str,
        val: Val,
        span: Span,
    ) -> Result<(), VmError> {
        loop {
            if let Some(b) = self.scopes[env]
                .bindings
                .iter_mut()
                .find(|b| b.name == name)
            {
                if b.is_const {
                    return Err(
                        self.runtime_err(format!("cannot reassign constant `{name}`"), span)
                    );
                }
                b.val = val;
                return Ok(());
            }
            let Some(p) = self.scopes[env].parent else {
                return Err(self.runtime_err(format!("`{name}` is not defined"), span));
            };
            env = p;
        }
    }

    pub(super) fn hoist_stmts(&mut self, stmts: &[Stmt], env: usize) -> Result<(), VmError> {
        for s in stmts {
            if let StmtKind::FnDecl(def) = &s.kind {
                if let Some(ref name) = def.name {
                    let f = self.alloc_closure(def.clone(), env, false, s.span)?;
                    self.define_in(env, name, f, false);
                }
            }
        }
        Ok(())
    }

    pub(super) fn bind_pattern(
        &mut self,
        pat: &Pattern,
        val: Val,
        env: usize,
        vk: Option<VarKind>,
        span: Span,
    ) -> Result<(), VmError> {
        let target_env = match vk {
            Some(VarKind::Var) => self.fn_root_scope(env),
            _ => env,
        };
        match pat {
            Pattern::Ident(name) => match vk {
                Some(k) => {
                    self.define_in(target_env, name, val, k == VarKind::Const);
                    Ok(())
                }
                None => self.assign_var(env, name, val, span),
            },
            Pattern::Array { items, rest } => {
                let elems: Vec<Val> = match val {
                    Val::Array(id) => self.arrays[id].clone(),
                    Val::Str(s) => s.chars().map(|c| Val::str(c.to_string())).collect(),
                    _ => {
                        return Err(
                            self.runtime_err("cannot array-destructure a non-iterable value", span)
                        )
                    }
                };
                for (i, slot) in items.iter().enumerate() {
                    let Some((sub_pat, def_expr)) = slot else {
                        continue;
                    };
                    let mut elem = elems.get(i).cloned().unwrap_or(Val::Undefined);
                    if matches!(elem, Val::Undefined) {
                        if let Some(d) = def_expr {
                            elem = self.eval_expr(d, env)?;
                        }
                    }
                    self.bind_pattern(sub_pat, elem, env, vk, span)?;
                }
                if let Some(rest_pat) = rest {
                    let tail = if items.len() < elems.len() {
                        elems[items.len()..].to_vec()
                    } else {
                        Vec::new()
                    };
                    let rest_arr = self.alloc_array(tail, span)?;
                    self.bind_pattern(rest_pat, rest_arr, env, vk, span)?;
                }
                Ok(())
            }
            Pattern::Object { props, rest } => {
                if val.is_nullish() {
                    return Err(self.runtime_err("cannot destructure `null` or `undefined`", span));
                }
                let mut taken = Vec::new();
                for p in props {
                    taken.push(p.key.clone());
                    let mut v = self.get_prop(&val, &p.key, span)?;
                    if matches!(v, Val::Undefined) {
                        if let Some(ref d) = p.default {
                            v = self.eval_expr(d, env)?;
                        }
                    }
                    self.bind_pattern(&p.target, v, env, vk, span)?;
                }
                if let Some(rest_name) = rest {
                    let mut rem = JsObject::default();
                    for k in self.own_keys(&val) {
                        if !taken.contains(&k) {
                            let kv = self.get_prop(&val, &k, span)?;
                            rem.set(k, kv);
                        }
                    }
                    let rest_obj = self.alloc_object(rem, span)?;
                    self.bind_pattern(&Pattern::Ident(rest_name.clone()), rest_obj, env, vk, span)?;
                }
                Ok(())
            }
        }
    }

    fn exec_block(&mut self, stmts: &[Stmt], parent_env: usize) -> Result<Flow, VmError> {
        let block_env = self.push_scope(Some(parent_env), false, None);
        self.hoist_stmts(stmts, block_env)?;
        let mut last = Flow::None;
        for s in stmts {
            match self.exec_stmt(s, block_env)? {
                Flow::None => {}
                Flow::ExprVal(v) => last = Flow::ExprVal(v),
                ctrl @ (Flow::Return(_) | Flow::Break | Flow::Continue) => return Ok(ctrl),
            }
        }
        Ok(last)
    }

    pub(super) fn exec_stmt(&mut self, stmt: &Stmt, env: usize) -> Result<Flow, VmError> {
        self.tick(stmt.span)?;
        match &stmt.kind {
            StmtKind::Empty | StmtKind::FnDecl(_) => Ok(Flow::None),
            StmtKind::Block(stmts) => self.exec_block(stmts, env),
            StmtKind::Var(vk, decls) => {
                for d in decls {
                    let init = match &d.init {
                        Some(e) => self.eval_expr(e, env)?,
                        None => Val::Undefined,
                    };
                    self.bind_pattern(&d.pat, init, env, Some(*vk), stmt.span)?;
                }
                Ok(Flow::None)
            }
            StmtKind::Expr(e) => Ok(Flow::ExprVal(self.eval_expr(e, env)?)),
            StmtKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if self.eval_expr(cond, env)?.truthy() {
                    self.exec_stmt(then_branch, env)
                } else if let Some(eb) = else_branch {
                    self.exec_stmt(eb, env)
                } else {
                    Ok(Flow::None)
                }
            }
            StmtKind::While { cond, body } => {
                while self.eval_expr(cond, env)?.truthy() {
                    self.tick(stmt.span)?;
                    match self.exec_stmt(body, env)? {
                        Flow::None | Flow::ExprVal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        ret @ Flow::Return(_) => return Ok(ret),
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::DoWhile { body, cond } => {
                loop {
                    self.tick(stmt.span)?;
                    match self.exec_stmt(body, env)? {
                        Flow::None | Flow::ExprVal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        ret @ Flow::Return(_) => return Ok(ret),
                    }
                    if !self.eval_expr(cond, env)?.truthy() {
                        break;
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                let loop_env = self.push_scope(Some(env), false, None);
                match init.as_ref() {
                    ForInit::None => {}
                    ForInit::Var(vk, decls) => {
                        for d in decls {
                            let v = match &d.init {
                                Some(e) => self.eval_expr(e, loop_env)?,
                                None => Val::Undefined,
                            };
                            self.bind_pattern(&d.pat, v, loop_env, Some(*vk), stmt.span)?;
                        }
                    }
                    ForInit::Expr(e) => {
                        self.eval_expr(e, loop_env)?;
                    }
                }
                loop {
                    self.tick(stmt.span)?;
                    if let Some(c) = cond {
                        if !self.eval_expr(c, loop_env)?.truthy() {
                            break;
                        }
                    }
                    match self.exec_stmt(body, loop_env)? {
                        Flow::None | Flow::ExprVal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        ret @ Flow::Return(_) => return Ok(ret),
                    }
                    if let Some(st) = step {
                        self.eval_expr(st, loop_env)?;
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::ForOf {
                var_kind,
                pat,
                iter,
                body,
            } => {
                let seq = self.eval_expr(iter, env)?;
                let items: Vec<Val> = match seq {
                    Val::Array(id) => self.arrays[id].clone(),
                    Val::Str(s) => s.chars().map(|c| Val::str(c.to_string())).collect(),
                    _ => {
                        return Err(
                            self.runtime_err("`for ... of` requires an array or string", stmt.span)
                        )
                    }
                };
                for item in items {
                    self.tick(stmt.span)?;
                    let iter_env = self.push_scope(Some(env), false, None);
                    self.bind_pattern(pat, item, iter_env, *var_kind, stmt.span)?;
                    match self.exec_stmt(body, iter_env)? {
                        Flow::None | Flow::ExprVal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        ret @ Flow::Return(_) => return Ok(ret),
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::ForIn {
                var_kind,
                pat,
                object,
                body,
            } => {
                let target = self.eval_expr(object, env)?;
                if target.is_nullish() {
                    return Ok(Flow::None);
                }
                for key in self.own_keys(&target) {
                    self.tick(stmt.span)?;
                    let iter_env = self.push_scope(Some(env), false, None);
                    let kv = self.make_str(key, stmt.span)?;
                    self.bind_pattern(pat, kv, iter_env, *var_kind, stmt.span)?;
                    match self.exec_stmt(body, iter_env)? {
                        Flow::None | Flow::ExprVal(_) | Flow::Continue => {}
                        Flow::Break => break,
                        ret @ Flow::Return(_) => return Ok(ret),
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::Switch {
                discriminant,
                cases,
            } => {
                let disc = self.eval_expr(discriminant, env)?;
                let sw_env = self.push_scope(Some(env), false, None);
                let mut matched = false;
                let mut default_idx = None;
                for (idx, c) in cases.iter().enumerate() {
                    if let Some(ref test) = c.test {
                        if !matched && self.eval_expr(test, sw_env)?.strict_eq(&disc) {
                            matched = true;
                        }
                    } else {
                        default_idx = Some(idx);
                    }
                    if matched {
                        for s in &c.body {
                            match self.exec_stmt(s, sw_env)? {
                                Flow::None | Flow::ExprVal(_) => {}
                                Flow::Break => return Ok(Flow::None),
                                ctrl @ (Flow::Return(_) | Flow::Continue) => return Ok(ctrl),
                            }
                        }
                    }
                }
                if !matched {
                    if let Some(di) = default_idx {
                        for c in &cases[di..] {
                            for s in &c.body {
                                match self.exec_stmt(s, sw_env)? {
                                    Flow::None | Flow::ExprVal(_) => {}
                                    Flow::Break => return Ok(Flow::None),
                                    ctrl @ (Flow::Return(_) | Flow::Continue) => return Ok(ctrl),
                                }
                            }
                        }
                    }
                }
                Ok(Flow::None)
            }
            StmtKind::Return(expr) => {
                let v = match expr {
                    Some(e) => self.eval_expr(e, env)?,
                    None => Val::Undefined,
                };
                Ok(Flow::Return(v))
            }
            StmtKind::Break => Ok(Flow::Break),
            StmtKind::Continue => Ok(Flow::Continue),
            StmtKind::Throw(e) => {
                let v = self.eval_expr(e, env)?;
                Err(VmError::Throw(v, stmt.span))
            }
            StmtKind::Try {
                block,
                catch_param,
                catch_block,
                finally_block,
            } => {
                let mut outcome = self.exec_block(block, env);
                if let Err(VmError::Throw(thrown, _)) = outcome {
                    if let Some(cb) = catch_block {
                        let catch_env = self.push_scope(Some(env), false, None);
                        if let Some(pat) = catch_param {
                            self.bind_pattern(
                                pat,
                                thrown,
                                catch_env,
                                Some(VarKind::Let),
                                stmt.span,
                            )?;
                        }
                        self.hoist_stmts(cb, catch_env)?;
                        outcome = Ok(Flow::None);
                        for s in cb {
                            match self.exec_stmt(s, catch_env) {
                                Ok(Flow::None) => {}
                                Ok(Flow::ExprVal(v)) => outcome = Ok(Flow::ExprVal(v)),
                                Ok(ctrl) => {
                                    outcome = Ok(ctrl);
                                    break;
                                }
                                Err(e) => {
                                    outcome = Err(e);
                                    break;
                                }
                            }
                        }
                    } else {
                        outcome = Err(VmError::Throw(thrown, stmt.span));
                    }
                }
                if let Some(fb) = finally_block {
                    if !matches!(outcome, Err(VmError::Abort(_))) {
                        match self.exec_block(fb, env) {
                            Ok(Flow::None | Flow::ExprVal(_)) => {}
                            Ok(override_flow) => return Ok(override_flow),
                            Err(override_err) => return Err(override_err),
                        }
                    }
                }
                outcome
            }
        }
    }

    pub(crate) fn own_keys(&self, target: &Val) -> Vec<String> {
        match target {
            Val::Object(id) => self.objects[*id]
                .entries
                .iter()
                .map(|(k, _)| k.clone())
                .collect(),
            Val::Array(id) => (0..self.arrays[*id].len()).map(|i| i.to_string()).collect(),
            Val::Handle(h) => self.daw_own_keys(*h),
            _ => Vec::new(),
        }
    }

    pub(crate) fn val_to_string(&mut self, v: &Val, span: Span) -> Result<String, VmError> {
        self.tick(span)?;
        Ok(match v {
            Val::Undefined => "undefined".into(),
            Val::Null => "null".into(),
            Val::Bool(b) => b.to_string(),
            Val::Num(n) => num_to_string(*n),
            Val::Str(s) => s.to_string(),
            Val::Array(id) => {
                let items = self.arrays[*id].clone();
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    if item.is_nullish() {
                        parts.push(String::new());
                    } else {
                        parts.push(self.val_to_string(&item, span)?);
                    }
                }
                parts.join(",")
            }
            Val::Object(id) => {
                if self.objects[*id].error_kind.is_some() {
                    let name = self.objects[*id]
                        .get("name")
                        .and_then(|v| {
                            if let Val::Str(s) = v {
                                Some(s.as_ref())
                            } else {
                                None
                            }
                        })
                        .unwrap_or("Error");
                    let msg = self.objects[*id]
                        .get("message")
                        .and_then(|v| {
                            if let Val::Str(s) = v {
                                Some(s.as_ref())
                            } else {
                                None
                            }
                        })
                        .unwrap_or("");
                    if msg.is_empty() {
                        name.to_string()
                    } else {
                        format!("{name}: {msg}")
                    }
                } else {
                    "[object Object]".into()
                }
            }
            Val::Func(_) | Val::Native(_) => "[Function]".into(),
            Val::Handle(h) => format!("[DAW {}]", self.daw_handle_label(*h)),
        })
    }

    pub(crate) fn val_to_json(&mut self, v: &Val, span: Span) -> Result<Value, VmError> {
        let mut seen_arr = Vec::new();
        let mut seen_obj = Vec::new();
        self.val_to_json_inner(v, &mut seen_arr, &mut seen_obj, span)
    }

    fn val_to_json_inner(
        &mut self,
        v: &Val,
        seen_arr: &mut Vec<usize>,
        seen_obj: &mut Vec<usize>,
        span: Span,
    ) -> Result<Value, VmError> {
        if let Some(p) = primitive_to_json(v) {
            return Ok(p);
        }
        match v {
            Val::Array(id) => {
                if seen_arr.contains(id) {
                    return Err(self.runtime_err("cannot convert circular structure to JSON", span));
                }
                seen_arr.push(*id);
                let items = self.arrays[*id].clone();
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.val_to_json_inner(&item, seen_arr, seen_obj, span)?);
                }
                seen_arr.pop();
                Ok(Value::Array(out))
            }
            Val::Object(id) => {
                if seen_obj.contains(id) {
                    return Err(self.runtime_err("cannot convert circular structure to JSON", span));
                }
                seen_obj.push(*id);
                let entries = self.objects[*id].entries.clone();
                let mut map = Map::new();
                for (k, val) in entries {
                    if matches!(val, Val::Undefined | Val::Func(_) | Val::Native(_)) {
                        continue;
                    }
                    map.insert(k, self.val_to_json_inner(&val, seen_arr, seen_obj, span)?);
                }
                seen_obj.pop();
                Ok(Value::Object(map))
            }
            Val::Handle(h) => Ok(self.daw_to_json(*h)),
            _ => Ok(json!(null)),
        }
    }
}
