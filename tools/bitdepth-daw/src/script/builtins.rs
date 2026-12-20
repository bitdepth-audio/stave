//! Standard sandboxed JavaScript builtins (`Math`, `JSON`, `Array`, `String`,
//! `Object`, `Number`, `Error`, `console`) with strict memory and step accounting.

use std::rc::Rc;

use serde_json::Value;

use super::ast::Span;
use super::value::{json_to_val, num_to_string, DawHandle, JsObject, NativeFn, Val};
use super::vm::{Vm, VmError};

impl<'tx, 'st> Vm<'tx, 'st> {
    pub(crate) fn install_globals(
        &mut self,
        root: usize,
        args_json: &Value,
    ) -> Result<(), VmError> {
        let span = Span::new(1, 1);
        // Primary DAW globals
        self.define_in(root, "daw", Val::Handle(DawHandle::Root), true);
        self.define_in(root, "bloom", Val::Handle(DawHandle::Root), true);
        self.define_in(root, "music", Val::Handle(DawHandle::Music), true);

        // Caller-supplied arguments object (`args` and `params`)
        let args_val = self.import_json(args_json, span)?;
        self.define_in(root, "args", args_val.clone(), true);
        self.define_in(root, "params", args_val, true);

        // Numeric constants & global functions
        self.define_in(root, "NaN", Val::Num(f64::NAN), true);
        self.define_in(root, "Infinity", Val::Num(f64::INFINITY), true);
        for g in [
            "parseInt",
            "parseFloat",
            "isNaN",
            "isFinite",
            "Number",
            "String",
            "Boolean",
            "print",
            "range",
        ] {
            self.define_in(root, g, Val::Native(NativeFn::Global(g)), true);
        }
        for err in ["Error", "TypeError", "RangeError"] {
            self.define_in(root, err, Val::Native(NativeFn::ErrorCtor(err)), true);
        }

        // Math namespace
        let mut math = JsObject::default();
        math.set("PI".into(), Val::Num(std::f64::consts::PI));
        math.set("E".into(), Val::Num(std::f64::consts::E));
        math.set("LN2".into(), Val::Num(std::f64::consts::LN_2));
        math.set("LN10".into(), Val::Num(std::f64::consts::LN_10));
        math.set("SQRT2".into(), Val::Num(std::f64::consts::SQRT_2));
        for m in [
            "abs", "min", "max", "floor", "ceil", "round", "trunc", "sqrt", "pow", "sin", "cos",
            "tan", "atan2", "asin", "acos", "atan", "log", "log2", "log10", "exp", "sign", "hypot",
            "clamp", "random",
        ] {
            math.set(m.into(), Val::Native(NativeFn::Math(m)));
        }
        let math_val = self.alloc_object(math, span)?;
        self.define_in(root, "Math", math_val, true);

        // JSON namespace
        let mut json_ns = JsObject::default();
        json_ns.set("stringify".into(), Val::Native(NativeFn::Json("stringify")));
        json_ns.set("parse".into(), Val::Native(NativeFn::Json("parse")));
        let json_val = self.alloc_object(json_ns, span)?;
        self.define_in(root, "JSON", json_val, true);

        // Array constructor + static helpers
        let mut arr_ns = JsObject::default();
        for m in ["isArray", "from", "of"] {
            arr_ns.set(m.into(), Val::Native(NativeFn::ArrayStatic(m)));
        }
        let arr_val = self.alloc_object(arr_ns, span)?;
        self.define_in(root, "Array", arr_val, true);

        // Object static helpers
        let mut obj_ns = JsObject::default();
        for m in [
            "keys",
            "values",
            "entries",
            "fromEntries",
            "assign",
            "hasOwn",
        ] {
            obj_ns.set(m.into(), Val::Native(NativeFn::ObjectStatic(m)));
        }
        let obj_val = self.alloc_object(obj_ns, span)?;
        self.define_in(root, "Object", obj_val, true);

        // console namespace
        let mut console = JsObject::default();
        for m in ["log", "info", "warn", "error"] {
            console.set(m.into(), Val::Native(NativeFn::Console(m)));
        }
        let console_val = self.alloc_object(console, span)?;
        self.define_in(root, "console", console_val, true);
        Ok(())
    }

    pub(crate) fn import_json(&mut self, v: &Value, span: Span) -> Result<Val, VmError> {
        let mut arrays_to_add = Vec::new();
        let mut objs_to_add = Vec::new();
        let base_arr = self.arrays.len();
        let base_obj = self.objects.len();
        let res = json_to_val(
            v,
            &mut |items| {
                let id = base_arr + arrays_to_add.len();
                arrays_to_add.push(items);
                Ok(Val::Array(id))
            },
            &mut |obj| {
                let id = base_obj + objs_to_add.len();
                objs_to_add.push(obj);
                Ok(Val::Object(id))
            },
        )
        .map_err(|e| self.runtime_err(e, span))?;
        let cost: usize = arrays_to_add.iter().map(|a| 1 + a.len()).sum::<usize>()
            + objs_to_add
                .iter()
                .map(|o| 1 + o.entries.len())
                .sum::<usize>();
        self.grow_heap(cost, span)?;
        self.arrays.extend(arrays_to_add);
        self.objects.extend(objs_to_add);
        Ok(res)
    }

    pub(crate) fn array_prop(&self, arr_id: usize, prop: &str) -> Option<Val> {
        match prop {
            "length" => Some(Val::Num(self.arrays[arr_id].len() as f64)),
            "map" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "map"))),
            "filter" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "filter"))),
            "find" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "find"))),
            "findIndex" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "findIndex"))),
            "some" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "some"))),
            "every" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "every"))),
            "forEach" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "forEach"))),
            "reduce" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "reduce"))),
            "flat" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "flat"))),
            "flatMap" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "flatMap"))),
            "slice" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "slice"))),
            "concat" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "concat"))),
            "push" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "push"))),
            "pop" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "pop"))),
            "shift" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "shift"))),
            "unshift" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "unshift"))),
            "splice" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "splice"))),
            "reverse" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "reverse"))),
            "sort" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "sort"))),
            "includes" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "includes"))),
            "indexOf" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "indexOf"))),
            "join" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "join"))),
            "at" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "at"))),
            "entries" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "entries"))),
            "keys" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "keys"))),
            "values" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "values"))),
            "fill" => Some(Val::Native(NativeFn::ArrayMethod(arr_id, "fill"))),
            _ => None,
        }
    }

    pub(crate) fn string_prop(&self, s: &Rc<str>, prop: &str) -> Option<Val> {
        match prop {
            "length" => Some(Val::Num(s.chars().count() as f64)),
            "trim" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "trim"))),
            "trimStart" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "trimStart"))),
            "trimEnd" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "trimEnd"))),
            "split" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "split"))),
            "slice" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "slice"))),
            "substring" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "substring"))),
            "includes" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "includes"))),
            "startsWith" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "startsWith"))),
            "endsWith" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "endsWith"))),
            "indexOf" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "indexOf"))),
            "toLowerCase" => Some(Val::Native(NativeFn::StringMethod(
                s.clone(),
                "toLowerCase",
            ))),
            "toUpperCase" => Some(Val::Native(NativeFn::StringMethod(
                s.clone(),
                "toUpperCase",
            ))),
            "replace" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "replace"))),
            "replaceAll" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "replaceAll"))),
            "repeat" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "repeat"))),
            "padStart" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "padStart"))),
            "padEnd" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "padEnd"))),
            "charAt" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "charAt"))),
            "charCodeAt" => Some(Val::Native(NativeFn::StringMethod(s.clone(), "charCodeAt"))),
            _ => None,
        }
    }

    pub(crate) fn call_native(
        &mut self,
        nf: NativeFn,
        args: Vec<Val>,
        span: Span,
    ) -> Result<Val, VmError> {
        self.tick(span)?;
        match nf {
            NativeFn::Global(name) => self.call_global(name, &args, span),
            NativeFn::Math(name) => self.call_math(name, &args),
            NativeFn::Json(name) => self.call_json(name, &args, span),
            NativeFn::Number(name) => self.call_global(name, &args, span),
            NativeFn::StringStatic("fromCharCode") => {
                let mut out = String::new();
                for a in &args {
                    if let Some(c) = char::from_u32(a.to_u32() & 0xffff) {
                        out.push(c);
                    }
                }
                self.make_str(out, span)
            }
            NativeFn::StringStatic(_) => Ok(Val::Undefined),
            NativeFn::ArrayStatic(name) => self.call_array_static(name, &args, span),
            NativeFn::ObjectStatic(name) => self.call_object_static(name, &args, span),
            NativeFn::Console(level) => {
                self.write_log(level, &args, span)?;
                Ok(Val::Undefined)
            }
            NativeFn::ErrorCtor(kind) => {
                let msg = match args.first() {
                    Some(Val::Undefined) | None => String::new(),
                    Some(v) => self.val_to_string(v, span)?,
                };
                let mut obj = JsObject {
                    entries: Vec::new(),
                    error_kind: Some(kind),
                };
                obj.set("name".into(), Val::str(kind));
                obj.set("message".into(), self.make_str(msg, span)?);
                self.alloc_object(obj, span)
            }
            NativeFn::ArrayMethod(id, name) => self.call_array_method(id, name, &args, span),
            NativeFn::StringMethod(s, name) => self.call_string_method(&s, name, &args, span),
            NativeFn::HandleMethod(h, name) => self.call_daw_method(h, name, &args, span),
        }
    }

    fn call_global(&mut self, name: &str, args: &[Val], span: Span) -> Result<Val, VmError> {
        let a0 = args.first().cloned().unwrap_or(Val::Undefined);
        Ok(match name {
            "Number" => {
                if args.is_empty() {
                    Val::Num(0.0)
                } else {
                    Val::Num(a0.to_num())
                }
            }
            "String" => {
                if args.is_empty() {
                    Val::str("")
                } else {
                    let s = self.val_to_string(&a0, span)?;
                    self.make_str(s, span)?
                }
            }
            "Boolean" => Val::Bool(a0.truthy()),
            "isNaN" => Val::Bool(a0.to_num().is_nan()),
            "isFinite" => Val::Bool(a0.to_num().is_finite()),
            "isInteger" => {
                let n = a0.to_num();
                Val::Bool(n.is_finite() && n.fract() == 0.0)
            }
            "parseFloat" => {
                let s = self.val_to_string(&a0, span)?;
                let trimmed = s.trim_start();
                let end = trimmed
                    .char_indices()
                    .take_while(|&(i, c)| {
                        c.is_ascii_digit()
                            || c == '.'
                            || ((c == '+' || c == '-') && i == 0)
                            || c == 'e'
                            || c == 'E'
                    })
                    .map(|(i, c)| i + c.len_utf8())
                    .last()
                    .unwrap_or(0);
                Val::Num(trimmed[..end].parse::<f64>().unwrap_or(f64::NAN))
            }
            "parseInt" => {
                let s = self.val_to_string(&a0, span)?;
                let mut t = s.trim_start();
                let neg = if let Some(rest) = t.strip_prefix('-') {
                    t = rest;
                    true
                } else {
                    if let Some(rest) = t.strip_prefix('+') {
                        t = rest;
                    }
                    false
                };
                let mut radix = args.get(1).map(Val::to_i32).unwrap_or(0);
                if radix == 0 {
                    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                        t = hex;
                        radix = 16;
                    } else {
                        radix = 10;
                    }
                } else if radix == 16 {
                    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                        t = hex;
                    }
                }
                if !(2..=36).contains(&radix) {
                    return Ok(Val::Num(f64::NAN));
                }
                let digits: String = t.chars().take_while(|c| c.is_digit(radix as u32)).collect();
                if digits.is_empty() {
                    Val::Num(f64::NAN)
                } else {
                    let v = i64::from_str_radix(&digits, radix as u32)
                        .map(|n| n as f64)
                        .unwrap_or(f64::NAN);
                    Val::Num(if neg { -v } else { v })
                }
            }
            "print" => {
                self.write_log("log", args, span)?;
                Val::Undefined
            }
            "range" => {
                let (start, end, step) = match args.len() {
                    0 => (0.0, 0.0, 1.0),
                    1 => (0.0, args[0].to_num(), 1.0),
                    2 => (args[0].to_num(), args[1].to_num(), 1.0),
                    _ => (args[0].to_num(), args[1].to_num(), args[2].to_num()),
                };
                if !start.is_finite() || !end.is_finite() || !step.is_finite() || step == 0.0 {
                    return Err(
                        self.runtime_err("range requires finite numbers and a non-zero step", span)
                    );
                }
                let mut out = Vec::new();
                let mut cur = start;
                while (step > 0.0 && cur < end) || (step < 0.0 && cur > end) {
                    self.tick(span)?;
                    self.grow_heap(1, span)?;
                    out.push(Val::Num(cur));
                    cur += step;
                }
                self.alloc_array(out, span)?
            }
            _ => Val::Undefined,
        })
    }

    fn call_math(&mut self, name: &str, args: &[Val]) -> Result<Val, VmError> {
        let n = |i: usize| args.get(i).map_or(f64::NAN, Val::to_num);
        let v = match name {
            "abs" => n(0).abs(),
            "floor" => n(0).floor(),
            "ceil" => n(0).ceil(),
            "round" => {
                let x = n(0);
                if x.is_nan() || x.is_infinite() {
                    x
                } else {
                    (x + 0.5).floor()
                }
            }
            "trunc" => n(0).trunc(),
            "sqrt" => n(0).sqrt(),
            "pow" => n(0).powf(n(1)),
            "sin" => n(0).sin(),
            "cos" => n(0).cos(),
            "tan" => n(0).tan(),
            "asin" => n(0).asin(),
            "acos" => n(0).acos(),
            "atan" => n(0).atan(),
            "atan2" => n(0).atan2(n(1)),
            "log" => n(0).ln(),
            "log2" => n(0).log2(),
            "log10" => n(0).log10(),
            "exp" => n(0).exp(),
            "sign" => {
                let x = n(0);
                if x.is_nan() || x == 0.0 {
                    x
                } else if x > 0.0 {
                    1.0
                } else {
                    -1.0
                }
            }
            "hypot" => {
                let mut sum = 0.0;
                for a in args {
                    let x = a.to_num();
                    if x.is_nan() {
                        return Ok(Val::Num(f64::NAN));
                    }
                    sum += x * x;
                }
                sum.sqrt()
            }
            "min" => {
                let mut best = f64::INFINITY;
                for a in args {
                    let x = a.to_num();
                    if x.is_nan() {
                        return Ok(Val::Num(f64::NAN));
                    }
                    if x < best {
                        best = x;
                    }
                }
                best
            }
            "max" => {
                let mut best = f64::NEG_INFINITY;
                for a in args {
                    let x = a.to_num();
                    if x.is_nan() {
                        return Ok(Val::Num(f64::NAN));
                    }
                    if x > best {
                        best = x;
                    }
                }
                best
            }
            "clamp" => {
                let (x, lo, hi) = (n(0), n(1), n(2));
                if x.is_nan() || lo.is_nan() || hi.is_nan() {
                    f64::NAN
                } else {
                    x.clamp(lo.min(hi), lo.max(hi))
                }
            }
            "random" => self.next_random(),
            _ => f64::NAN,
        };
        Ok(Val::Num(v))
    }

    fn call_json(&mut self, name: &str, args: &[Val], span: Span) -> Result<Val, VmError> {
        match name {
            "stringify" => {
                let Some(first) = args.first() else {
                    return Ok(Val::Undefined);
                };
                if matches!(first, Val::Undefined | Val::Func(_) | Val::Native(_)) {
                    return Ok(Val::Undefined);
                }
                let json = self.val_to_json(first, span)?;
                let pretty = args.get(2).and_then(|v| match v {
                    Val::Num(n) if *n >= 1.0 => Some((*n as usize).min(8)),
                    Val::Str(s) if !s.is_empty() => Some(2),
                    _ => None,
                });
                let text = if pretty.is_some() {
                    serde_json::to_string_pretty(&json).unwrap_or_default()
                } else {
                    serde_json::to_string(&json).unwrap_or_default()
                };
                self.make_str(text, span)
            }
            "parse" => {
                let text = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => String::new(),
                };
                let parsed: Value = serde_json::from_str(&text)
                    .map_err(|e| self.runtime_err(format!("JSON.parse failed: {e}"), span))?;
                self.import_json(&parsed, span)
            }
            _ => Ok(Val::Undefined),
        }
    }

    fn call_array_static(&mut self, name: &str, args: &[Val], span: Span) -> Result<Val, VmError> {
        match name {
            "isArray" => Ok(Val::Bool(matches!(args.first(), Some(Val::Array(_))))),
            "of" => self.alloc_array(args.to_vec(), span),
            "from" => {
                let Some(src) = args.first() else {
                    return Err(self
                        .runtime_err("Array.from requires an iterable or array-like value", span));
                };
                let mapper = args
                    .get(1)
                    .cloned()
                    .filter(|v| !matches!(v, Val::Undefined));
                let raw: Vec<Val> = match src {
                    Val::Array(id) => self.arrays[*id].clone(),
                    Val::Str(s) => s.chars().map(|c| Val::str(c.to_string())).collect(),
                    Val::Object(_) | Val::Handle(_) => {
                        let len_val = self.get_prop(src, "length", span)?;
                        let len = len_val.to_num();
                        if len.is_finite() && len >= 0.0 {
                            let n = len.trunc() as usize;
                            self.grow_heap(n, span)?;
                            let mut v = Vec::with_capacity(n);
                            for i in 0..n {
                                self.tick(span)?;
                                v.push(self.get_prop(src, &i.to_string(), span)?);
                            }
                            v
                        } else {
                            Vec::new()
                        }
                    }
                    _ => Vec::new(),
                };
                if let Some(fn_val) = mapper {
                    let mut mapped = Vec::with_capacity(raw.len());
                    for (i, item) in raw.into_iter().enumerate() {
                        self.tick(span)?;
                        let out = self.call_val(
                            fn_val.clone(),
                            Val::Undefined,
                            vec![item, Val::Num(i as f64)],
                            span,
                        )?;
                        mapped.push(out);
                    }
                    self.alloc_array(mapped, span)
                } else {
                    self.alloc_array(raw, span)
                }
            }
            _ => Ok(Val::Undefined),
        }
    }

    fn call_object_static(&mut self, name: &str, args: &[Val], span: Span) -> Result<Val, VmError> {
        let target = args.first().cloned().unwrap_or(Val::Undefined);
        match name {
            "keys" => {
                let keys = self.own_keys(&target);
                let mut out = Vec::with_capacity(keys.len());
                for k in keys {
                    out.push(self.make_str(k, span)?);
                }
                self.alloc_array(out, span)
            }
            "values" => {
                let keys = self.own_keys(&target);
                let mut out = Vec::with_capacity(keys.len());
                for k in keys {
                    out.push(self.get_prop(&target, &k, span)?);
                }
                self.alloc_array(out, span)
            }
            "entries" => {
                let keys = self.own_keys(&target);
                let mut out = Vec::with_capacity(keys.len());
                for k in keys {
                    let v = self.get_prop(&target, &k, span)?;
                    let k_val = self.make_str(k, span)?;
                    out.push(self.alloc_array(vec![k_val, v], span)?);
                }
                self.alloc_array(out, span)
            }
            "fromEntries" => {
                let Val::Array(id) = target else {
                    return Err(self.runtime_err(
                        "Object.fromEntries expects an array of [key, value] pairs",
                        span,
                    ));
                };
                let pairs = self.arrays[id].clone();
                let mut obj = JsObject::default();
                for pair in pairs {
                    let Val::Array(pid) = pair else {
                        return Err(self.runtime_err(
                            "Object.fromEntries entry must be a [key, value] array",
                            span,
                        ));
                    };
                    let k_val = self.arrays[pid].first().cloned().unwrap_or(Val::Undefined);
                    let v_val = self.arrays[pid].get(1).cloned().unwrap_or(Val::Undefined);
                    let key = self.val_to_string(&k_val, span)?;
                    obj.set(key, v_val);
                }
                self.alloc_object(obj, span)
            }
            "assign" => {
                let Val::Object(dst_id) = target else {
                    return Ok(target);
                };
                for src in args.iter().skip(1) {
                    if src.is_nullish() {
                        continue;
                    }
                    for k in self.own_keys(src) {
                        let v = self.get_prop(src, &k, span)?;
                        let added = self.objects[dst_id].set(k, v);
                        if added {
                            self.grow_heap(1, span)?;
                        }
                    }
                }
                Ok(Val::Object(dst_id))
            }
            "hasOwn" => {
                let key = match args.get(1) {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                Ok(Val::Bool(self.own_keys(&target).iter().any(|k| k == &key)))
            }
            _ => Ok(Val::Undefined),
        }
    }

    fn call_array_method(
        &mut self,
        id: usize,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "push" => {
                self.grow_heap(args.len(), span)?;
                self.arrays[id].extend_from_slice(args);
                Ok(Val::Num(self.arrays[id].len() as f64))
            }
            "pop" => Ok(self.arrays[id].pop().unwrap_or(Val::Undefined)),
            "shift" => {
                if self.arrays[id].is_empty() {
                    Ok(Val::Undefined)
                } else {
                    Ok(self.arrays[id].remove(0))
                }
            }
            "unshift" => {
                self.grow_heap(args.len(), span)?;
                let mut next = args.to_vec();
                next.append(&mut self.arrays[id]);
                self.arrays[id] = next;
                Ok(Val::Num(self.arrays[id].len() as f64))
            }
            "reverse" => {
                self.arrays[id].reverse();
                Ok(Val::Array(id))
            }
            "fill" => {
                let fill_val = args.first().cloned().unwrap_or(Val::Undefined);
                let len = self.arrays[id].len();
                let start = slice_bound(args.get(1), len, 0);
                let end = slice_bound(args.get(2), len, len);
                for slot in self.arrays[id].iter_mut().take(end).skip(start.min(end)) {
                    *slot = fill_val.clone();
                }
                Ok(Val::Array(id))
            }
            "at" => {
                let len = self.arrays[id].len() as isize;
                let mut idx = args.first().map_or(0, Val::to_i32) as isize;
                if idx < 0 {
                    idx += len;
                }
                Ok(if idx >= 0 && (idx as usize) < self.arrays[id].len() {
                    self.arrays[id][idx as usize].clone()
                } else {
                    Val::Undefined
                })
            }
            "slice" => {
                let len = self.arrays[id].len();
                let start = slice_bound(args.first(), len, 0);
                let end = slice_bound(args.get(1), len, len);
                let sub = if start < end {
                    self.arrays[id][start..end].to_vec()
                } else {
                    Vec::new()
                };
                self.alloc_array(sub, span)
            }
            "splice" => {
                let len = self.arrays[id].len();
                let start = slice_bound(args.first(), len, len);
                let del_count = args
                    .get(1)
                    .map(|v| v.to_num().max(0.0) as usize)
                    .unwrap_or(len.saturating_sub(start))
                    .min(len.saturating_sub(start));
                let insert: Vec<Val> = args.iter().skip(2).cloned().collect();
                if insert.len() > del_count {
                    self.grow_heap(insert.len() - del_count, span)?;
                }
                let removed: Vec<Val> = self.arrays[id]
                    .splice(start..start + del_count, insert)
                    .collect();
                self.alloc_array(removed, span)
            }
            "concat" => {
                let mut out = self.arrays[id].clone();
                for a in args {
                    if let Val::Array(oid) = a {
                        out.extend(self.arrays[*oid].iter().cloned());
                    } else {
                        out.push(a.clone());
                    }
                }
                self.alloc_array(out, span)
            }
            "includes" => {
                let needle = args.first().cloned().unwrap_or(Val::Undefined);
                let from = slice_bound(args.get(1), self.arrays[id].len(), 0);
                let found = self.arrays[id][from..].iter().any(|x| {
                    x.strict_eq(&needle)
                        || (matches!(x, Val::Num(a) if a.is_nan())
                            && matches!(&needle, Val::Num(b) if b.is_nan()))
                });
                Ok(Val::Bool(found))
            }
            "indexOf" => {
                let needle = args.first().cloned().unwrap_or(Val::Undefined);
                let from = slice_bound(args.get(1), self.arrays[id].len(), 0);
                let pos = self.arrays[id][from..]
                    .iter()
                    .position(|x| x.strict_eq(&needle))
                    .map(|i| (from + i) as f64)
                    .unwrap_or(-1.0);
                Ok(Val::Num(pos))
            }
            "join" => {
                let sep = match args.first() {
                    None | Some(Val::Undefined) => ",".to_string(),
                    Some(v) => self.val_to_string(v, span)?,
                };
                let items = self.arrays[id].clone();
                let mut parts = Vec::with_capacity(items.len());
                for item in items {
                    if item.is_nullish() {
                        parts.push(String::new());
                    } else {
                        parts.push(self.val_to_string(&item, span)?);
                    }
                }
                self.make_str(parts.join(&sep), span)
            }
            "keys" => {
                let n = self.arrays[id].len();
                let out: Vec<Val> = (0..n).map(|i| Val::Num(i as f64)).collect();
                self.alloc_array(out, span)
            }
            "values" => {
                let out = self.arrays[id].clone();
                self.alloc_array(out, span)
            }
            "entries" => {
                let items = self.arrays[id].clone();
                let mut out = Vec::with_capacity(items.len());
                for (i, item) in items.into_iter().enumerate() {
                    out.push(self.alloc_array(vec![Val::Num(i as f64), item], span)?);
                }
                self.alloc_array(out, span)
            }
            "flat" => {
                let depth = args
                    .first()
                    .map(|v| v.to_num().max(0.0) as usize)
                    .unwrap_or(1);
                let items = self.arrays[id].clone();
                let mut out = Vec::new();
                self.flatten_into(&items, depth, &mut out, span)?;
                self.alloc_array(out, span)
            }
            "map" | "filter" | "find" | "findIndex" | "some" | "every" | "forEach" | "flatMap" => {
                let cb = args.first().cloned().unwrap_or(Val::Undefined);
                let snap = self.arrays[id].clone();
                let mut out = Vec::new();
                for (i, item) in snap.into_iter().enumerate() {
                    self.tick(span)?;
                    let r = self.call_val(
                        cb.clone(),
                        Val::Undefined,
                        vec![item.clone(), Val::Num(i as f64), Val::Array(id)],
                        span,
                    )?;
                    match name {
                        "map" => out.push(r),
                        "flatMap" => {
                            if let Val::Array(sub) = r {
                                out.extend(self.arrays[sub].iter().cloned());
                            } else {
                                out.push(r);
                            }
                        }
                        "filter" if r.truthy() => out.push(item),
                        "find" if r.truthy() => return Ok(item),
                        "findIndex" if r.truthy() => return Ok(Val::Num(i as f64)),
                        "some" if r.truthy() => return Ok(Val::Bool(true)),
                        "every" if !r.truthy() => return Ok(Val::Bool(false)),
                        _ => {}
                    }
                }
                match name {
                    "map" | "filter" | "flatMap" => self.alloc_array(out, span),
                    "find" | "forEach" => Ok(Val::Undefined),
                    "findIndex" => Ok(Val::Num(-1.0)),
                    "some" => Ok(Val::Bool(false)),
                    "every" => Ok(Val::Bool(true)),
                    _ => Ok(Val::Undefined),
                }
            }
            "reduce" => {
                let cb = args.first().cloned().unwrap_or(Val::Undefined);
                let snap = self.arrays[id].clone();
                let mut iter = snap.into_iter().enumerate();
                let mut acc = if let Some(init) = args.get(1) {
                    init.clone()
                } else if let Some((_, first)) = iter.next() {
                    first
                } else {
                    return Err(
                        self.runtime_err("Array.reduce on empty array with no initial value", span)
                    );
                };
                for (i, item) in iter {
                    self.tick(span)?;
                    acc = self.call_val(
                        cb.clone(),
                        Val::Undefined,
                        vec![acc, item, Val::Num(i as f64), Val::Array(id)],
                        span,
                    )?;
                }
                Ok(acc)
            }
            "sort" => {
                let cmp = args
                    .first()
                    .cloned()
                    .filter(|v| !matches!(v, Val::Undefined));
                let mut items = self.arrays[id].clone();
                // Merge-sort / insertion-sort so comparator callbacks can call back into the VM cleanly.
                for i in 1..items.len() {
                    let mut j = i;
                    while j > 0 {
                        self.tick(span)?;
                        let order = if let Some(ref f) = cmp {
                            self.call_val(
                                f.clone(),
                                Val::Undefined,
                                vec![items[j - 1].clone(), items[j].clone()],
                                span,
                            )?
                            .to_num()
                        } else {
                            let a = self.val_to_string(&items[j - 1], span)?;
                            let b = self.val_to_string(&items[j], span)?;
                            if a > b {
                                1.0
                            } else if a < b {
                                -1.0
                            } else {
                                0.0
                            }
                        };
                        if order > 0.0 {
                            items.swap(j - 1, j);
                            j -= 1;
                        } else {
                            break;
                        }
                    }
                }
                self.arrays[id] = items;
                Ok(Val::Array(id))
            }
            _ => Ok(Val::Undefined),
        }
    }

    fn flatten_into(
        &mut self,
        items: &[Val],
        depth: usize,
        out: &mut Vec<Val>,
        span: Span,
    ) -> Result<(), VmError> {
        for item in items {
            self.tick(span)?;
            if depth > 0 {
                if let Val::Array(sub) = item {
                    let sub_items = self.arrays[*sub].clone();
                    self.flatten_into(&sub_items, depth - 1, out, span)?;
                    continue;
                }
            }
            self.grow_heap(1, span)?;
            out.push(item.clone());
        }
        Ok(())
    }

    fn call_string_method(
        &mut self,
        s: &str,
        name: &str,
        args: &[Val],
        span: Span,
    ) -> Result<Val, VmError> {
        match name {
            "trim" => self.make_str(s.trim().to_string(), span),
            "trimStart" => self.make_str(s.trim_start().to_string(), span),
            "trimEnd" => self.make_str(s.trim_end().to_string(), span),
            "toLowerCase" => self.make_str(s.to_lowercase(), span),
            "toUpperCase" => self.make_str(s.to_uppercase(), span),
            "includes" => {
                let pat = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                Ok(Val::Bool(s.contains(&pat)))
            }
            "startsWith" => {
                let pat = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                Ok(Val::Bool(s.starts_with(&pat)))
            }
            "endsWith" => {
                let pat = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                Ok(Val::Bool(s.ends_with(&pat)))
            }
            "indexOf" => {
                let pat = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                let idx = s
                    .find(&pat)
                    .map(|byte_i| s[..byte_i].chars().count() as f64)
                    .unwrap_or(-1.0);
                Ok(Val::Num(idx))
            }
            "split" => {
                let Some(sep_val) = args.first() else {
                    return self.alloc_array(vec![self.make_str(s.to_string(), span)?], span);
                };
                if matches!(sep_val, Val::Undefined) {
                    return self.alloc_array(vec![self.make_str(s.to_string(), span)?], span);
                }
                let sep = self.val_to_string(sep_val, span)?;
                let limit = args.get(1).map(|v| v.to_num().max(0.0) as usize);
                let parts: Vec<String> = if sep.is_empty() {
                    s.chars().map(|c| c.to_string()).collect()
                } else {
                    s.split(&sep).map(str::to_string).collect()
                };
                let mut out = Vec::new();
                for p in parts.into_iter().take(limit.unwrap_or(usize::MAX)) {
                    out.push(self.make_str(p, span)?);
                }
                self.alloc_array(out, span)
            }
            "slice" | "substring" => {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len();
                let (start, end) = if name == "slice" {
                    (
                        slice_bound(args.first(), len, 0),
                        slice_bound(args.get(1), len, len),
                    )
                } else {
                    let a = args
                        .first()
                        .map(|v| v.to_num().max(0.0) as usize)
                        .unwrap_or(0)
                        .min(len);
                    let b = args
                        .get(1)
                        .map(|v| v.to_num().max(0.0) as usize)
                        .unwrap_or(len)
                        .min(len);
                    (a.min(b), a.max(b))
                };
                let sub: String = if start < end {
                    chars[start..end].iter().collect()
                } else {
                    String::new()
                };
                self.make_str(sub, span)
            }
            "replace" | "replaceAll" => {
                let pat = match args.first() {
                    Some(v) => self.val_to_string(v, span)?,
                    None => return self.make_str(s.to_string(), span),
                };
                let rep = match args.get(1) {
                    Some(v) => self.val_to_string(v, span)?,
                    None => "undefined".into(),
                };
                let next = if name == "replaceAll" {
                    s.replace(&pat, &rep)
                } else {
                    s.replacen(&pat, &rep, 1)
                };
                self.make_str(next, span)
            }
            "repeat" => {
                let count = args.first().map_or(0.0, Val::to_num);
                if !count.is_finite() || count < 0.0 {
                    return Err(self
                        .runtime_err("String.repeat count must be non-negative and finite", span));
                }
                let n = count.trunc() as usize;
                let total = s.len().saturating_mul(n);
                self.check_string_len(total, span)?;
                self.make_str(s.repeat(n), span)
            }
            "padStart" | "padEnd" => {
                let target_len = args.first().map_or(0.0, Val::to_num).max(0.0) as usize;
                self.check_string_len(target_len, span)?;
                let cur_len = s.chars().count();
                if target_len <= cur_len {
                    return self.make_str(s.to_string(), span);
                }
                let fill = match args.get(1) {
                    None | Some(Val::Undefined) => " ".to_string(),
                    Some(v) => self.val_to_string(v, span)?,
                };
                if fill.is_empty() {
                    return self.make_str(s.to_string(), span);
                }
                let need = target_len - cur_len;
                let pad: String = fill.chars().cycle().take(need).collect();
                let out = if name == "padStart" {
                    format!("{pad}{s}")
                } else {
                    format!("{s}{pad}")
                };
                self.make_str(out, span)
            }
            "charAt" => {
                let idx = args.first().map_or(0, Val::to_i32);
                let out = if idx < 0 {
                    String::new()
                } else {
                    s.chars()
                        .nth(idx as usize)
                        .map(|c| c.to_string())
                        .unwrap_or_default()
                };
                self.make_str(out, span)
            }
            "charCodeAt" => {
                let idx = args.first().map_or(0, Val::to_i32);
                let code = if idx < 0 {
                    f64::NAN
                } else {
                    s.chars()
                        .nth(idx as usize)
                        .map(|c| (c as u32) as f64)
                        .unwrap_or(f64::NAN)
                };
                Ok(Val::Num(code))
            }
            _ => Ok(Val::Undefined),
        }
    }

    fn write_log(&mut self, level: &str, args: &[Val], span: Span) -> Result<(), VmError> {
        if self.logs.len() >= self.limits.max_logs {
            return Err(self.limit_err(
                format!("log limit exceeded ({} entries)", self.limits.max_logs),
                span,
            ));
        }
        let mut parts = Vec::with_capacity(args.len());
        for a in args {
            parts.push(self.format_log_val(a, span)?);
        }
        let line = if level == "log" || level == "info" {
            parts.join(" ")
        } else {
            format!("[{level}] {}", parts.join(" "))
        };
        self.check_string_len(self.log_bytes.saturating_add(line.len()), span)?;
        self.log_bytes += line.len();
        self.logs.push(line);
        Ok(())
    }

    fn format_log_val(&mut self, v: &Val, span: Span) -> Result<String, VmError> {
        Ok(match v {
            Val::Str(s) => s.to_string(),
            Val::Undefined => "undefined".into(),
            Val::Null => "null".into(),
            Val::Bool(b) => b.to_string(),
            Val::Num(n) => num_to_string(*n),
            Val::Array(_) | Val::Object(_) | Val::Handle(_) => {
                let j = self.val_to_json(v, span)?;
                serde_json::to_string(&j).unwrap_or_default()
            }
            Val::Func(_) | Val::Native(_) => "[Function]".into(),
        })
    }
}

fn slice_bound(arg: Option<&Val>, len: usize, default: usize) -> usize {
    let Some(v) = arg else { return default };
    if matches!(v, Val::Undefined) {
        return default;
    }
    let n = v.to_num();
    if n.is_nan() {
        0
    } else if n < 0.0 {
        let off = (-n.trunc()) as usize;
        len.saturating_sub(off)
    } else {
        (n.trunc() as usize).min(len)
    }
}
