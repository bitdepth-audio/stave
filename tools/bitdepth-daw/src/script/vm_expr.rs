//! Expression, operator, property, and function-call evaluation for the script VM.

use super::ast::*;
use super::value::{JsObject, NativeFn, Val};
use super::vm::{Flow, Vm, VmError};

impl<'tx, 'st> Vm<'tx, 'st> {
    pub(crate) fn eval_expr(&mut self, expr: &Expr, env: usize) -> Result<Val, VmError> {
        self.tick(expr.span)?;
        let span = expr.span;
        match &expr.kind {
            ExprKind::Undefined => Ok(Val::Undefined),
            ExprKind::Null => Ok(Val::Null),
            ExprKind::Bool(b) => Ok(Val::Bool(*b)),
            ExprKind::Num(n) => Ok(Val::Num(*n)),
            ExprKind::Str(s) => self.make_str(s.clone(), span),
            ExprKind::This => Ok(self.lookup_this(env)),
            ExprKind::Ident(name) => self
                .lookup(env, name)
                .ok_or_else(|| self.runtime_err(format!("`{name}` is not defined"), span)),
            ExprKind::Template(parts) => {
                let mut out = String::new();
                for p in parts {
                    match p {
                        TemplatePart::Lit(s) => out.push_str(s),
                        TemplatePart::Expr(e) => {
                            let v = self.eval_expr(e, env)?;
                            out.push_str(&self.val_to_string(&v, e.span)?);
                        }
                    }
                    self.check_string_len(out.len(), span)?;
                }
                self.make_str(out, span)
            }
            ExprKind::Array(elems) => {
                let mut items = Vec::with_capacity(elems.len());
                for el in elems {
                    match el {
                        ArrayElem::Empty => items.push(Val::Undefined),
                        ArrayElem::Expr(e) => items.push(self.eval_expr(e, env)?),
                        ArrayElem::Spread(e) => {
                            let v = self.eval_expr(e, env)?;
                            match v {
                                Val::Array(id) => items.extend(self.arrays[id].iter().cloned()),
                                Val::Str(s) => {
                                    items.extend(s.chars().map(|c| Val::str(c.to_string())))
                                }
                                _ => {
                                    return Err(self.runtime_err(
                                        "spread in array requires an array or string",
                                        e.span,
                                    ))
                                }
                            }
                        }
                    }
                }
                self.alloc_array(items, span)
            }
            ExprKind::Object(props) => {
                let mut obj = JsObject::default();
                for p in props {
                    match p {
                        ObjProp::KeyVal(key, val_expr) => {
                            let k = self.eval_prop_key(key, env)?;
                            let v = self.eval_expr(val_expr, env)?;
                            obj.set(k, v);
                        }
                        ObjProp::Method(key, def) => {
                            let k = self.eval_prop_key(key, env)?;
                            let f = self.alloc_closure(def.clone(), env, false, def.span)?;
                            obj.set(k, f);
                        }
                        ObjProp::Spread(e) => {
                            let v = self.eval_expr(e, env)?;
                            if !v.is_nullish() {
                                for k in self.own_keys(&v) {
                                    let kv = self.get_prop(&v, &k, e.span)?;
                                    obj.set(k, kv);
                                }
                            }
                        }
                    }
                }
                self.alloc_object(obj, span)
            }
            ExprKind::Fn(def) => {
                let is_arrow = def.name.is_none();
                self.alloc_closure((**def).clone(), env, is_arrow, span)
            }
            ExprKind::Member {
                object,
                prop,
                optional,
            } => {
                let target = self.eval_expr(object, env)?;
                if *optional && target.is_nullish() {
                    return Ok(Val::Undefined);
                }
                self.get_prop(&target, prop, span)
            }
            ExprKind::Index {
                object,
                index,
                optional,
            } => {
                let target = self.eval_expr(object, env)?;
                if *optional && target.is_nullish() {
                    return Ok(Val::Undefined);
                }
                let idx_val = self.eval_expr(index, env)?;
                let key = self.val_to_string(&idx_val, index.span)?;
                self.get_prop(&target, &key, span)
            }
            ExprKind::Call {
                callee,
                args,
                optional,
            } => {
                let (fn_val, this_val) = match &callee.kind {
                    ExprKind::Member {
                        object,
                        prop,
                        optional: mem_opt,
                    } => {
                        let recv = self.eval_expr(object, env)?;
                        if *mem_opt && recv.is_nullish() {
                            return Ok(Val::Undefined);
                        }
                        (self.get_prop(&recv, prop, callee.span)?, recv)
                    }
                    ExprKind::Index {
                        object,
                        index,
                        optional: idx_opt,
                    } => {
                        let recv = self.eval_expr(object, env)?;
                        if *idx_opt && recv.is_nullish() {
                            return Ok(Val::Undefined);
                        }
                        let k = self.eval_expr(index, env)?;
                        let ks = self.val_to_string(&k, index.span)?;
                        (self.get_prop(&recv, &ks, callee.span)?, recv)
                    }
                    _ => (self.eval_expr(callee, env)?, Val::Undefined),
                };
                if *optional && fn_val.is_nullish() {
                    return Ok(Val::Undefined);
                }
                let argv = self.eval_call_args(args, env)?;
                self.call_val(fn_val, this_val, argv, span)
            }
            ExprKind::New { callee, args } => {
                let ctor = self.eval_expr(callee, env)?;
                let argv = self.eval_call_args(args, env)?;
                match ctor {
                    Val::Native(NativeFn::ErrorCtor(_)) => {
                        self.call_val(ctor, Val::Undefined, argv, span)
                    }
                    Val::Object(id) => {
                        if self.objects[id].get("isArray").is_some() {
                            if argv.len() == 1 {
                                if let Val::Num(n) = argv[0] {
                                    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
                                        return Err(self.runtime_err("Invalid array length", span));
                                    }
                                    let len = n as usize;
                                    self.grow_heap(len, span)?;
                                    return self.alloc_array(vec![Val::Undefined; len], span);
                                }
                            }
                            return self.alloc_array(argv, span);
                        }
                        Err(self.runtime_err("value is not a constructor", span))
                    }
                    Val::Func(_) => {
                        let inst = self.alloc_object(JsObject::default(), span)?;
                        let r = self.call_val(ctor, inst.clone(), argv, span)?;
                        Ok(
                            if matches!(r, Val::Object(_) | Val::Array(_) | Val::Handle(_)) {
                                r
                            } else {
                                inst
                            },
                        )
                    }
                    _ => Err(self.runtime_err("value is not a constructor", span)),
                }
            }
            ExprKind::Unary { op, expr: inner } => match op {
                UnaryOp::Typeof => {
                    if let ExprKind::Ident(name) = &inner.kind {
                        if self.lookup(env, name).is_none() {
                            return Ok(Val::str("undefined"));
                        }
                    }
                    let v = self.eval_expr(inner, env)?;
                    Ok(Val::str(v.typeof_str()))
                }
                UnaryOp::Void => {
                    let _ = self.eval_expr(inner, env)?;
                    Ok(Val::Undefined)
                }
                UnaryOp::Delete => match &inner.kind {
                    ExprKind::Member { object, prop, .. } => {
                        let t = self.eval_expr(object, env)?;
                        if let Val::Object(id) = t {
                            self.objects[id].remove(prop);
                        }
                        Ok(Val::Bool(true))
                    }
                    ExprKind::Index { object, index, .. } => {
                        let t = self.eval_expr(object, env)?;
                        let k = self.eval_expr(index, env)?;
                        let ks = self.val_to_string(&k, index.span)?;
                        if let Val::Object(id) = t {
                            self.objects[id].remove(&ks);
                        }
                        Ok(Val::Bool(true))
                    }
                    _ => Ok(Val::Bool(true)),
                },
                UnaryOp::Not => Ok(Val::Bool(!self.eval_expr(inner, env)?.truthy())),
                UnaryOp::Neg => Ok(Val::Num(-self.eval_expr(inner, env)?.to_num())),
                UnaryOp::Pos => Ok(Val::Num(self.eval_expr(inner, env)?.to_num())),
                UnaryOp::BitNot => Ok(Val::Num((!self.eval_expr(inner, env)?.to_i32()) as f64)),
            },
            ExprKind::Update { op, prefix, target } => {
                let delta = if *op == UpdateOp::Inc { 1.0 } else { -1.0 };
                let (old, new) = self.update_target(target, env, delta, span)?;
                Ok(if *prefix { new } else { old })
            }
            ExprKind::Binary { op, left, right } => self.eval_binary(*op, left, right, env, span),
            ExprKind::Assign { op, target, value } => {
                self.eval_assign(*op, target, value, env, span)
            }
            ExprKind::Ternary {
                cond,
                then_expr,
                else_expr,
            } => {
                if self.eval_expr(cond, env)?.truthy() {
                    self.eval_expr(then_expr, env)
                } else {
                    self.eval_expr(else_expr, env)
                }
            }
            ExprKind::Seq(items) => {
                let mut last = Val::Undefined;
                for it in items {
                    last = self.eval_expr(it, env)?;
                }
                Ok(last)
            }
        }
    }

    fn eval_prop_key(&mut self, key: &PropKey, env: usize) -> Result<String, VmError> {
        match key {
            PropKey::Static(s) => Ok(s.clone()),
            PropKey::Computed(e) => {
                let v = self.eval_expr(e, env)?;
                self.val_to_string(&v, e.span)
            }
        }
    }

    fn eval_call_args(&mut self, args: &[CallArg], env: usize) -> Result<Vec<Val>, VmError> {
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            match a {
                CallArg::Expr(e) => out.push(self.eval_expr(e, env)?),
                CallArg::Spread(e) => {
                    let v = self.eval_expr(e, env)?;
                    match v {
                        Val::Array(id) => out.extend(self.arrays[id].iter().cloned()),
                        Val::Str(s) => out.extend(s.chars().map(|c| Val::str(c.to_string()))),
                        _ => {
                            return Err(self.runtime_err(
                                "spread argument requires an array or string",
                                e.span,
                            ))
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    pub(crate) fn call_val(
        &mut self,
        callee: Val,
        this_val: Val,
        args: Vec<Val>,
        span: Span,
    ) -> Result<Val, VmError> {
        self.tick(span)?;
        match callee {
            Val::Native(nf) => self.call_native(nf, args, span),
            Val::Func(fid) => {
                if self.call_depth >= self.limits.max_call_depth {
                    return Err(self.limit_err(
                        format!(
                            "maximum call stack depth exceeded ({})",
                            self.limits.max_call_depth
                        ),
                        span,
                    ));
                }
                let closure = self.funcs[fid].clone();
                let fn_name = closure
                    .def
                    .name
                    .clone()
                    .unwrap_or_else(|| "<anonymous>".into());
                self.call_depth += 1;
                self.frames.push((fn_name, span));
                let call_this = if closure.is_arrow {
                    None
                } else {
                    Some(this_val)
                };
                let fn_env = self.push_scope(Some(closure.env), true, call_this);
                let res = (|| {
                    for (i, p) in closure.def.params.iter().enumerate() {
                        let mut arg = args.get(i).cloned().unwrap_or(Val::Undefined);
                        if matches!(arg, Val::Undefined) {
                            if let Some(ref d) = p.default {
                                arg = self.eval_expr(d, fn_env)?;
                            }
                        }
                        self.bind_pattern(
                            &p.pat,
                            arg,
                            fn_env,
                            Some(VarKind::Let),
                            closure.def.span,
                        )?;
                    }
                    if let Some(ref rest_pat) = closure.def.rest {
                        let tail = if closure.def.params.len() < args.len() {
                            args[closure.def.params.len()..].to_vec()
                        } else {
                            Vec::new()
                        };
                        let rest_arr = self.alloc_array(tail, closure.def.span)?;
                        self.bind_pattern(
                            rest_pat,
                            rest_arr,
                            fn_env,
                            Some(VarKind::Let),
                            closure.def.span,
                        )?;
                    }
                    self.hoist_stmts(&closure.def.body, fn_env)?;
                    for s in &closure.def.body {
                        match self.exec_stmt(s, fn_env)? {
                            Flow::None | Flow::ExprVal(_) => {}
                            Flow::Return(v) => return Ok(v),
                            Flow::Break => {
                                return Err(self.runtime_err("illegal `break` in function", s.span))
                            }
                            Flow::Continue => {
                                return Err(
                                    self.runtime_err("illegal `continue` in function", s.span)
                                )
                            }
                        }
                    }
                    Ok(Val::Undefined)
                })();
                self.frames.pop();
                self.call_depth -= 1;
                res
            }
            other => {
                Err(self.runtime_err(format!("{} is not a function", other.typeof_str()), span))
            }
        }
    }

    fn eval_binary(
        &mut self,
        op: BinOp,
        left: &Expr,
        right: &Expr,
        env: usize,
        span: Span,
    ) -> Result<Val, VmError> {
        match op {
            BinOp::And => {
                let l = self.eval_expr(left, env)?;
                return if l.truthy() {
                    self.eval_expr(right, env)
                } else {
                    Ok(l)
                };
            }
            BinOp::Or => {
                let l = self.eval_expr(left, env)?;
                return if l.truthy() {
                    Ok(l)
                } else {
                    self.eval_expr(right, env)
                };
            }
            BinOp::Nullish => {
                let l = self.eval_expr(left, env)?;
                return if l.is_nullish() {
                    self.eval_expr(right, env)
                } else {
                    Ok(l)
                };
            }
            _ => {}
        }
        let l = self.eval_expr(left, env)?;
        let r = self.eval_expr(right, env)?;
        Ok(match op {
            BinOp::Add => {
                if matches!(l, Val::Str(_)) || matches!(r, Val::Str(_)) {
                    let ls = self.val_to_string(&l, left.span)?;
                    let rs = self.val_to_string(&r, right.span)?;
                    self.check_string_len(ls.len().saturating_add(rs.len()), span)?;
                    return self.make_str(format!("{ls}{rs}"), span);
                }
                Val::Num(l.to_num() + r.to_num())
            }
            BinOp::Sub => Val::Num(l.to_num() - r.to_num()),
            BinOp::Mul => Val::Num(l.to_num() * r.to_num()),
            BinOp::Div => Val::Num(l.to_num() / r.to_num()),
            BinOp::Rem => Val::Num(l.to_num() % r.to_num()),
            BinOp::Pow => Val::Num(l.to_num().powf(r.to_num())),
            BinOp::Eq => Val::Bool(l.loose_eq(&r)),
            BinOp::Ne => Val::Bool(!l.loose_eq(&r)),
            BinOp::StrictEq => Val::Bool(l.strict_eq(&r)),
            BinOp::StrictNe => Val::Bool(!l.strict_eq(&r)),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmp = match (&l, &r) {
                    (Val::Str(a), Val::Str(b)) => a.partial_cmp(b),
                    _ => l.to_num().partial_cmp(&r.to_num()),
                };
                let ok = matches!(
                    (op, cmp),
                    (BinOp::Lt, Some(std::cmp::Ordering::Less))
                        | (
                            BinOp::Le,
                            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                        )
                        | (BinOp::Gt, Some(std::cmp::Ordering::Greater))
                        | (
                            BinOp::Ge,
                            Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                        )
                );
                Val::Bool(ok)
            }
            BinOp::BitAnd => Val::Num((l.to_i32() & r.to_i32()) as f64),
            BinOp::BitOr => Val::Num((l.to_i32() | r.to_i32()) as f64),
            BinOp::BitXor => Val::Num((l.to_i32() ^ r.to_i32()) as f64),
            BinOp::Shl => Val::Num((l.to_i32().wrapping_shl(r.to_u32() & 31)) as f64),
            BinOp::Shr => Val::Num((l.to_i32().wrapping_shr(r.to_u32() & 31)) as f64),
            BinOp::UShr => Val::Num((l.to_u32().wrapping_shr(r.to_u32() & 31)) as f64),
            BinOp::In => {
                if r.is_nullish() {
                    return Err(
                        self.runtime_err("cannot use `in` operator on null or undefined", span)
                    );
                }
                let key = self.val_to_string(&l, left.span)?;
                let has = match &r {
                    Val::Array(id) => {
                        key == "length"
                            || key
                                .parse::<usize>()
                                .is_ok_and(|i| i < self.arrays[*id].len())
                    }
                    Val::Object(id) => self.objects[*id].has(&key),
                    Val::Handle(_) => self.own_keys(&r).iter().any(|k| k == &key),
                    _ => false,
                };
                Val::Bool(has)
            }
            BinOp::Instanceof => {
                let is_err = matches!((&l, &r), (Val::Object(id), Val::Native(NativeFn::ErrorCtor(_))) if self.objects[*id].error_kind.is_some());
                let is_arr = matches!((&l, &r), (Val::Array(_), Val::Object(id)) if self.objects[*id].get("isArray").is_some());
                Val::Bool(is_err || is_arr)
            }
            BinOp::And | BinOp::Or | BinOp::Nullish => unreachable!("handled above"),
        })
    }

    fn eval_assign(
        &mut self,
        op: AssignOp,
        target: &AssignTarget,
        rhs_expr: &Expr,
        env: usize,
        span: Span,
    ) -> Result<Val, VmError> {
        if let AssignTarget::Pattern(pat) = target {
            let v = self.eval_expr(rhs_expr, env)?;
            self.bind_pattern(pat, v.clone(), env, None, span)?;
            return Ok(v);
        }
        if op == AssignOp::Assign {
            match target {
                AssignTarget::Ident(name) => {
                    let v = self.eval_expr(rhs_expr, env)?;
                    self.assign_var(env, name, v.clone(), span)?;
                    return Ok(v);
                }
                AssignTarget::Member { object, prop } => {
                    let obj = self.eval_expr(object, env)?;
                    let v = self.eval_expr(rhs_expr, env)?;
                    self.set_prop(&obj, prop, v.clone(), span)?;
                    return Ok(v);
                }
                AssignTarget::Index { object, index } => {
                    let obj = self.eval_expr(object, env)?;
                    let idx = self.eval_expr(index, env)?;
                    let key = self.val_to_string(&idx, index.span)?;
                    let v = self.eval_expr(rhs_expr, env)?;
                    self.set_prop(&obj, &key, v.clone(), span)?;
                    return Ok(v);
                }
                AssignTarget::Pattern(_) => unreachable!(),
            }
        }
        match target {
            AssignTarget::Ident(name) => {
                let cur = self
                    .lookup(env, name)
                    .ok_or_else(|| self.runtime_err(format!("`{name}` is not defined"), span))?;
                if let Some(short) = short_circuit_assign(op, &cur) {
                    return Ok(short);
                }
                let rhs = self.eval_expr(rhs_expr, env)?;
                let next = self.combine_assign(op, cur, rhs, span)?;
                self.assign_var(env, name, next.clone(), span)?;
                Ok(next)
            }
            AssignTarget::Member { object, prop } => {
                let obj = self.eval_expr(object, env)?;
                let cur = self.get_prop(&obj, prop, span)?;
                if let Some(short) = short_circuit_assign(op, &cur) {
                    return Ok(short);
                }
                let rhs = self.eval_expr(rhs_expr, env)?;
                let next = self.combine_assign(op, cur, rhs, span)?;
                self.set_prop(&obj, prop, next.clone(), span)?;
                Ok(next)
            }
            AssignTarget::Index { object, index } => {
                let obj = self.eval_expr(object, env)?;
                let idx = self.eval_expr(index, env)?;
                let key = self.val_to_string(&idx, index.span)?;
                let cur = self.get_prop(&obj, &key, span)?;
                if let Some(short) = short_circuit_assign(op, &cur) {
                    return Ok(short);
                }
                let rhs = self.eval_expr(rhs_expr, env)?;
                let next = self.combine_assign(op, cur, rhs, span)?;
                self.set_prop(&obj, &key, next.clone(), span)?;
                Ok(next)
            }
            AssignTarget::Pattern(_) => Err(self.runtime_err(
                "compound assignment cannot target a destructuring pattern",
                span,
            )),
        }
    }

    fn combine_assign(
        &mut self,
        op: AssignOp,
        cur: Val,
        rhs: Val,
        span: Span,
    ) -> Result<Val, VmError> {
        Ok(match op {
            AssignOp::Assign | AssignOp::Nullish | AssignOp::And | AssignOp::Or => rhs,
            AssignOp::Add => {
                if matches!(cur, Val::Str(_)) || matches!(rhs, Val::Str(_)) {
                    let ls = self.val_to_string(&cur, span)?;
                    let rs = self.val_to_string(&rhs, span)?;
                    self.check_string_len(ls.len().saturating_add(rs.len()), span)?;
                    return self.make_str(format!("{ls}{rs}"), span);
                }
                Val::Num(cur.to_num() + rhs.to_num())
            }
            AssignOp::Sub => Val::Num(cur.to_num() - rhs.to_num()),
            AssignOp::Mul => Val::Num(cur.to_num() * rhs.to_num()),
            AssignOp::Div => Val::Num(cur.to_num() / rhs.to_num()),
            AssignOp::Rem => Val::Num(cur.to_num() % rhs.to_num()),
        })
    }

    fn update_target(
        &mut self,
        target: &AssignTarget,
        env: usize,
        delta: f64,
        span: Span,
    ) -> Result<(Val, Val), VmError> {
        match target {
            AssignTarget::Ident(name) => {
                let cur = self
                    .lookup(env, name)
                    .ok_or_else(|| self.runtime_err(format!("`{name}` is not defined"), span))?;
                let old = Val::Num(cur.to_num());
                let new = Val::Num(cur.to_num() + delta);
                self.assign_var(env, name, new.clone(), span)?;
                Ok((old, new))
            }
            AssignTarget::Member { object, prop } => {
                let obj = self.eval_expr(object, env)?;
                let cur = self.get_prop(&obj, prop, span)?;
                let old = Val::Num(cur.to_num());
                let new = Val::Num(cur.to_num() + delta);
                self.set_prop(&obj, prop, new.clone(), span)?;
                Ok((old, new))
            }
            AssignTarget::Index { object, index } => {
                let obj = self.eval_expr(object, env)?;
                let idx = self.eval_expr(index, env)?;
                let key = self.val_to_string(&idx, index.span)?;
                let cur = self.get_prop(&obj, &key, span)?;
                let old = Val::Num(cur.to_num());
                let new = Val::Num(cur.to_num() + delta);
                self.set_prop(&obj, &key, new.clone(), span)?;
                Ok((old, new))
            }
            AssignTarget::Pattern(_) => Err(self.runtime_err("invalid update target", span)),
        }
    }

    pub(crate) fn get_prop(
        &mut self,
        target: &Val,
        prop: &str,
        span: Span,
    ) -> Result<Val, VmError> {
        match target {
            Val::Undefined | Val::Null => Err(self.runtime_err(
                format!("cannot read property `{prop}` of {}", target.typeof_str()),
                span,
            )),
            Val::Array(id) => {
                if let Ok(idx) = prop.parse::<usize>() {
                    return Ok(self.arrays[*id].get(idx).cloned().unwrap_or(Val::Undefined));
                }
                Ok(self.array_prop(*id, prop).unwrap_or(Val::Undefined))
            }
            Val::Str(s) => {
                if let Ok(idx) = prop.parse::<usize>() {
                    return Ok(s
                        .chars()
                        .nth(idx)
                        .map(|c| Val::str(c.to_string()))
                        .unwrap_or(Val::Undefined));
                }
                Ok(self.string_prop(s, prop).unwrap_or(Val::Undefined))
            }
            Val::Object(id) => Ok(self.objects[*id]
                .get(prop)
                .cloned()
                .unwrap_or(Val::Undefined)),
            Val::Handle(h) => self.get_daw_prop(*h, prop, span),
            Val::Native(NativeFn::Global("Number")) => Ok(match prop {
                "isFinite" => Val::Native(NativeFn::Number("isFinite")),
                "isNaN" => Val::Native(NativeFn::Number("isNaN")),
                "parseInt" => Val::Native(NativeFn::Number("parseInt")),
                "parseFloat" => Val::Native(NativeFn::Number("parseFloat")),
                "isInteger" => Val::Native(NativeFn::Number("isInteger")),
                _ => Val::Undefined,
            }),
            Val::Native(NativeFn::Global("String")) => Ok(match prop {
                "fromCharCode" => Val::Native(NativeFn::StringStatic("fromCharCode")),
                _ => Val::Undefined,
            }),
            _ => Ok(Val::Undefined),
        }
    }

    pub(crate) fn set_prop(
        &mut self,
        target: &Val,
        prop: &str,
        val: Val,
        span: Span,
    ) -> Result<(), VmError> {
        match target {
            Val::Undefined | Val::Null => Err(self.runtime_err(
                format!("cannot set property `{prop}` on null or undefined"),
                span,
            )),
            Val::Object(id) => {
                if self.objects[*id].set(prop.to_string(), val) {
                    self.grow_heap(1, span)?;
                }
                Ok(())
            }
            Val::Array(id) => {
                if prop == "length" {
                    let n = val.to_num();
                    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
                        return Err(self.runtime_err("Invalid array length", span));
                    }
                    let new_len = n as usize;
                    if new_len > self.arrays[*id].len() {
                        self.grow_heap(new_len - self.arrays[*id].len(), span)?;
                    }
                    self.arrays[*id].resize(new_len, Val::Undefined);
                    return Ok(());
                }
                if let Ok(idx) = prop.parse::<usize>() {
                    if idx >= self.arrays[*id].len() {
                        self.grow_heap(idx + 1 - self.arrays[*id].len(), span)?;
                        self.arrays[*id].resize(idx + 1, Val::Undefined);
                    }
                    self.arrays[*id][idx] = val;
                    return Ok(());
                }
                Err(self.runtime_err(
                    format!("cannot assign arbitrary property `{prop}` on an array"),
                    span,
                ))
            }
            Val::Handle(h) => self.set_daw_prop(*h, prop, val, span),
            _ => Err(self.runtime_err(
                format!("cannot set property `{prop}` on {}", target.typeof_str()),
                span,
            )),
        }
    }
}

fn short_circuit_assign(op: AssignOp, cur: &Val) -> Option<Val> {
    match op {
        AssignOp::Nullish if !cur.is_nullish() => Some(cur.clone()),
        AssignOp::Or if cur.truthy() => Some(cur.clone()),
        AssignOp::And if !cur.truthy() => Some(cur.clone()),
        _ => None,
    }
}
