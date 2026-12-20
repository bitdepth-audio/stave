//! Arena-backed runtime values and DAW handle tags for the script VM.
//!
//! Arrays, objects, closures and lexical scopes live inside `Vec` arenas on
//! the VM rather than reference-counted graphs, so circular structures
//! (`const a = []; a.push(a)`) never leak memory and re-entrant callbacks
//! (`arr.sort(...)`, `arr.map(...)`) never trigger `RefCell` borrow panics.

use std::rc::Rc;

use serde_json::{json, Value};

use super::ast::FnDef;

/// First-class handle to a live DAW primitive inside the active transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DawHandle {
    /// Root `daw` / `bloom` object.
    Root,
    /// `daw.transport`.
    Transport,
    /// `daw.main` (main bus fader, pan, limiter, channel strip).
    Main,
    /// `music` theory and unit helpers (`noteToMidi`, `chord`, `scale`, ...).
    Music,
    /// A track in the session, addressed by its stable id.
    Track(u32),
    /// A clip on a track, addressed by its stable id.
    Clip(u32),
    /// A plugin insert on a track, addressed by its stable uid.
    Plugin(u32),
}

/// Builtin namespace or bound method callable as a JS value.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeFn {
    Global(&'static str),
    Math(&'static str),
    Json(&'static str),
    Number(&'static str),
    StringStatic(&'static str),
    ArrayStatic(&'static str),
    ObjectStatic(&'static str),
    Console(&'static str),
    ErrorCtor(&'static str),
    ArrayMethod(usize, &'static str),
    StringMethod(Rc<str>, &'static str),
    HandleMethod(DawHandle, &'static str),
}

/// Sandboxed JavaScript value.
#[derive(Clone, Debug)]
pub enum Val {
    Undefined,
    Null,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Array(usize),
    Object(usize),
    Func(usize),
    Native(NativeFn),
    Handle(DawHandle),
}

/// Insertion-ordered object properties stored in the VM's object arena.
#[derive(Clone, Debug, Default)]
pub struct JsObject {
    pub entries: Vec<(String, Val)>,
    pub error_kind: Option<&'static str>,
}

impl JsObject {
    pub fn get(&self, key: &str) -> Option<&Val> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: String, val: Val) -> bool {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(k, _)| *k == key) {
            *existing = val;
            false
        } else {
            self.entries.push((key, val));
            true
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        if let Some(i) = self.entries.iter().position(|(k, _)| k == key) {
            self.entries.remove(i);
            true
        } else {
            false
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }
}

/// Closure stored in the VM's function arena.
#[derive(Clone, Debug)]
pub struct Closure {
    pub def: Rc<FnDef>,
    pub env: usize,
    pub is_arrow: bool,
}

impl Val {
    pub fn str(s: impl AsRef<str>) -> Self {
        Self::Str(Rc::from(s.as_ref()))
    }

    pub fn is_nullish(&self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }

    pub fn truthy(&self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => *b,
            Self::Num(n) => *n != 0.0 && !n.is_nan(),
            Self::Str(s) => !s.is_empty(),
            Self::Array(_)
            | Self::Object(_)
            | Self::Func(_)
            | Self::Native(_)
            | Self::Handle(_) => true,
        }
    }

    pub fn typeof_str(&self) -> &'static str {
        match self {
            Self::Undefined => "undefined",
            Self::Null => "object",
            Self::Bool(_) => "boolean",
            Self::Num(_) => "number",
            Self::Str(_) => "string",
            Self::Array(_) | Self::Object(_) | Self::Handle(_) => "object",
            Self::Func(_) | Self::Native(_) => "function",
        }
    }

    pub fn to_num(&self) -> f64 {
        match self {
            Self::Undefined => f64::NAN,
            Self::Null | Self::Bool(false) => 0.0,
            Self::Bool(true) => 1.0,
            Self::Num(n) => *n,
            Self::Str(s) => {
                let t = s.trim();
                if t.is_empty() {
                    0.0
                } else {
                    t.parse::<f64>().unwrap_or(f64::NAN)
                }
            }
            Self::Array(_)
            | Self::Object(_)
            | Self::Func(_)
            | Self::Native(_)
            | Self::Handle(_) => f64::NAN,
        }
    }

    pub fn to_i32(&self) -> i32 {
        let n = self.to_num();
        if !n.is_finite() || n == 0.0 {
            0
        } else {
            (n.trunc().rem_euclid(4_294_967_296.0) as u32) as i32
        }
    }

    pub fn to_u32(&self) -> u32 {
        self.to_i32() as u32
    }

    pub fn strict_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Undefined, Self::Undefined) | (Self::Null, Self::Null) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Num(a), Self::Num(b)) => a == b,
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Array(a), Self::Array(b)) => a == b,
            (Self::Object(a), Self::Object(b)) => a == b,
            (Self::Func(a), Self::Func(b)) => a == b,
            (Self::Native(a), Self::Native(b)) => a == b,
            (Self::Handle(a), Self::Handle(b)) => a == b,
            _ => false,
        }
    }

    pub fn loose_eq(&self, other: &Self) -> bool {
        if self.strict_eq(other) {
            return true;
        }
        match (self, other) {
            (Self::Null, Self::Undefined) | (Self::Undefined, Self::Null) => true,
            (Self::Num(a), Self::Str(_)) => *a == other.to_num(),
            (Self::Str(_), Self::Num(b)) => self.to_num() == *b,
            (Self::Bool(_), _) => Self::Num(self.to_num()).loose_eq(other),
            (_, Self::Bool(_)) => self.loose_eq(&Self::Num(other.to_num())),
            _ => false,
        }
    }
}

pub fn num_to_string(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n == f64::INFINITY {
        "Infinity".into()
    } else if n == f64::NEG_INFINITY {
        "-Infinity".into()
    } else if n == 0.0 {
        "0".into()
    } else {
        format!("{n}")
    }
}

/// Convert JSON input (e.g. `req.args`) into arena-allocated VM values.
pub fn json_to_val(
    v: &Value,
    alloc_array: &mut impl FnMut(Vec<Val>) -> Result<Val, String>,
    alloc_obj: &mut impl FnMut(JsObject) -> Result<Val, String>,
) -> Result<Val, String> {
    Ok(match v {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Val::str(s),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(json_to_val(item, alloc_array, alloc_obj)?);
            }
            alloc_array(out)?
        }
        Value::Object(map) => {
            let mut obj = JsObject::default();
            for (k, val) in map {
                obj.set(k.clone(), json_to_val(val, alloc_array, alloc_obj)?);
            }
            alloc_obj(obj)?
        }
    })
}

/// Serialize a non-cyclic JSON fallback for handles/primitives.
pub fn primitive_to_json(v: &Val) -> Option<Value> {
    match v {
        Val::Undefined | Val::Null | Val::Func(_) | Val::Native(_) => Some(Value::Null),
        Val::Bool(b) => Some(Value::Bool(*b)),
        Val::Num(n) => Some(if !n.is_finite() {
            Value::Null
        } else if n.fract() == 0.0
            && *n >= -9_007_199_254_740_991.0
            && *n <= 9_007_199_254_740_991.0
        {
            json!(*n as i64)
        } else {
            json!(*n)
        }),
        Val::Str(s) => Some(Value::String(s.to_string())),
        Val::Array(_) | Val::Object(_) | Val::Handle(_) => None,
    }
}
