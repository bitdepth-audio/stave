//! Sandboxed JavaScript scripting engine for Bloom: exposes DAW primitives
//! (`daw`, `Track`, `Clip`, `PluginInsert`, `transport`, `main`, `music`) as
//! live objects and functions, and executes scripts safely against an atomic
//! staging transaction (single undo step, full rollback on error, dry-run mode).

mod ast;
mod builtins;
mod daw_api;
mod daw_objects;
mod daw_root;
mod lexer;
pub mod music;
mod parser;
mod schema;
#[cfg(test)]
mod tests;
pub mod tx;
mod value;
mod vm;
mod vm_expr;

use std::time::Duration;

use crate::Instant;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::studio::Shared;
use ast::Span;
use tx::{Mutation, SessionTx};
use vm::Vm;

pub use schema::schema_json;

/// Hard upper bounds that caller-supplied limits can never exceed.
pub const HARD_MAX_STEPS: usize = 1_000_000;
pub const HARD_MAX_CALL_DEPTH: usize = 128;
pub const HARD_MAX_HEAP_ITEMS: usize = 100_000;
pub const HARD_MAX_STRING_BYTES: usize = 262_144;
pub const HARD_MAX_MUTATIONS: usize = 4_096;
pub const HARD_MAX_LOGS: usize = 256;
pub const HARD_MAX_TIMEOUT_MS: u64 = 10_000;
pub const MAX_SOURCE_BYTES: usize = 262_144;

/// Deterministic resource limits enforced during script execution.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_steps: usize,
    pub max_call_depth: usize,
    pub max_heap_items: usize,
    pub max_string_bytes: usize,
    pub max_mutations: usize,
    pub max_logs: usize,
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: 100_000,
            max_call_depth: 64,
            max_heap_items: 25_000,
            max_string_bytes: 131_072,
            max_mutations: 2_048,
            max_logs: 128,
            timeout: Duration::from_millis(2_000),
        }
    }
}

impl Limits {
    pub fn clamped(self) -> Self {
        Self {
            max_steps: self.max_steps.clamp(1, HARD_MAX_STEPS),
            max_call_depth: self.max_call_depth.clamp(1, HARD_MAX_CALL_DEPTH),
            max_heap_items: self.max_heap_items.clamp(64, HARD_MAX_HEAP_ITEMS),
            max_string_bytes: self.max_string_bytes.clamp(256, HARD_MAX_STRING_BYTES),
            max_mutations: self.max_mutations.clamp(1, HARD_MAX_MUTATIONS),
            max_logs: self.max_logs.clamp(1, HARD_MAX_LOGS),
            timeout: Duration::from_millis(
                (self.timeout.as_millis() as u64).clamp(1, HARD_MAX_TIMEOUT_MS),
            ),
        }
    }
}

/// Request payload for executing a script against a Bloom session.
#[derive(Clone, Debug)]
pub struct ScriptRequest {
    pub code: String,
    pub dry_run: bool,
    pub args: Value,
    pub limits: Limits,
}

impl ScriptRequest {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            dry_run: false,
            args: json!({}),
            limits: Limits::default(),
        }
    }

    /// Parse either a JSON request body (`{ code, dry_run?, args?, max_steps?, timeout_ms? }`)
    /// or a raw JavaScript source body, combined with optional query overrides.
    pub fn from_http(
        body: &[u8],
        query_fn: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self, ScriptError> {
        if body.len() > MAX_SOURCE_BYTES {
            return Err(ScriptError::new(
                ErrorKind::Limit,
                format!("script payload exceeds maximum size ({MAX_SOURCE_BYTES} bytes)"),
                None,
            ));
        }
        let text = std::str::from_utf8(body).map_err(|_| {
            ScriptError::new(ErrorKind::Syntax, "script body must be valid UTF-8", None)
        })?;
        let trimmed = text.trim_start();

        #[derive(Deserialize)]
        struct JsonPayload {
            code: Option<String>,
            script: Option<String>,
            dry_run: Option<bool>,
            #[serde(rename = "dryRun")]
            dry_run_camel: Option<bool>,
            args: Option<Value>,
            max_steps: Option<usize>,
            #[serde(rename = "maxSteps")]
            max_steps_camel: Option<usize>,
            timeout_ms: Option<u64>,
            #[serde(rename = "timeoutMs")]
            timeout_ms_camel: Option<u64>,
        }

        let mut req = if trimmed.starts_with('{') {
            if let Ok(p) = serde_json::from_str::<JsonPayload>(trimmed) {
                if let Some(code) = p.code.or(p.script) {
                    let mut limits = Limits::default();
                    if let Some(ms) = p.max_steps.or(p.max_steps_camel) {
                        limits.max_steps = ms;
                    }
                    if let Some(tms) = p.timeout_ms.or(p.timeout_ms_camel) {
                        limits.timeout = Duration::from_millis(tms);
                    }
                    ScriptRequest {
                        code,
                        dry_run: p.dry_run.or(p.dry_run_camel).unwrap_or(false),
                        args: p.args.unwrap_or_else(|| json!({})),
                        limits,
                    }
                } else {
                    // An object literal expression in raw JS, e.g. `({ a: 1 })` or `{ const x = 1; }`.
                    ScriptRequest::new(text)
                }
            } else {
                ScriptRequest::new(text)
            }
        } else {
            ScriptRequest::new(text)
        };

        if req.code.trim().is_empty() {
            if let Some(q_code) = query_fn("code") {
                req.code = q_code;
            }
        }
        if let Some(dr) = query_fn("dry_run").or_else(|| query_fn("dryRun")) {
            req.dry_run = matches!(dr.as_str(), "1" | "on" | "true" | "yes");
        }
        if let Some(ms) = query_fn("max_steps").and_then(|v| v.parse::<usize>().ok()) {
            req.limits.max_steps = ms;
        }
        if let Some(tms) = query_fn("timeout_ms").and_then(|v| v.parse::<u64>().ok()) {
            req.limits.timeout = Duration::from_millis(tms);
        }
        if req.code.trim().is_empty() {
            return Err(ScriptError::new(
                ErrorKind::Syntax,
                "script code cannot be empty",
                None,
            ));
        }
        Ok(req)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    Syntax,
    Runtime,
    Daw,
    Limit,
    Timeout,
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScriptError {
    pub error: String,
    pub kind: ErrorKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub col: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stack: Vec<String>,
}

impl ScriptError {
    pub fn new(kind: ErrorKind, msg: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            error: msg.into(),
            kind,
            line: span.map(|s| s.line),
            col: span.map(|s| s.col),
            stack: Vec::new(),
        }
    }

    pub fn syntax(msg: impl Into<String>, span: Span) -> Self {
        Self::new(ErrorKind::Syntax, msg, Some(span))
    }

    /// JSON payload returned by HTTP `/api/script` on failure (`error` carries line/col for all clients).
    pub fn to_api_json(&self) -> Value {
        json!({
            "ok": false,
            "error": self.to_string(),
            "message": self.error,
            "kind": self.kind,
            "line": self.line,
            "col": self.col,
            "stack": self.stack,
        })
    }
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.line, self.col) {
            (Some(l), Some(c)) => write!(f, "{} (line {l}, col {c})", self.error),
            _ => write!(f, "{}", self.error),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScriptStats {
    pub steps: usize,
    pub mutations: usize,
    pub duration_ms: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ScriptOutput {
    pub ok: bool,
    pub dry_run: bool,
    pub committed: bool,
    pub result: Value,
    pub logs: Vec<String>,
    pub mutations: Vec<Mutation>,
    pub stats: ScriptStats,
}

/// Parse, execute in the sandbox, and (unless `dry_run` or error) atomically
/// commit the script's mutations into `st` as a single undo step.
pub fn run(st: &Shared, req: ScriptRequest) -> Result<ScriptOutput, ScriptError> {
    if req.code.len() > MAX_SOURCE_BYTES {
        return Err(ScriptError::new(
            ErrorKind::Limit,
            format!("script source exceeds {MAX_SOURCE_BYTES} bytes"),
            None,
        ));
    }
    let started = Instant::now();
    let limits = req.limits.clamped();
    let tokens = lexer::tokenize(&req.code)?;
    let program = parser::parse(tokens)?;

    let mut tx = SessionTx::begin(st, limits.max_mutations);
    let (result, logs, steps) = {
        let mut vm = Vm::new(&mut tx, limits);
        let res = vm.eval_program(&program, &req.args)?;
        (res, vm.take_logs(), vm.steps())
    };

    let mutations = tx.mutations.clone();
    let committed = if req.dry_run {
        false
    } else {
        tx.commit()
            .map_err(|e| ScriptError::new(ErrorKind::Conflict, e, None))?
    };

    let duration_ms = (started.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0;
    Ok(ScriptOutput {
        ok: true,
        dry_run: req.dry_run,
        committed,
        result,
        logs,
        stats: ScriptStats {
            steps,
            mutations: mutations.len(),
            duration_ms,
        },
        mutations,
    })
}
