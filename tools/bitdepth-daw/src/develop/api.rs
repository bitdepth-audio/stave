//! The API's plugin development routes:
//!
//! ```text
//! GET  /api/develop                      settings, checkouts, tools, inserts (crate, latency, build), jobs
//! GET  /api/develop/job?id=N[&from=L]    a job and its log from line L (→ next: the line to ask from)
//! POST /api/develop/build?uid=ID         Rebuild & reload insert ID's plugin (→ {job})
//! POST /api/develop/validate?uid=ID      stave validate on the bundle it plays (→ {job})
//! POST /api/develop/bench?uid=ID         stave bench on it (→ {job})
//! POST /api/develop/reload?uid=ID        reload it from its installed bundle
//! POST /api/develop/tools                build the stave command (→ {job})
//! POST /api/develop/cancel?id=N          stop a job
//! POST /api/develop/settings?plugins=PATH&framework=PATH&builds=auto|host|local
//! ```

use serde_json::json;

use super::build;
use super::checkout::Checkout;
use super::checks;
use super::job::Kind;
use super::settings::Builds;
use crate::studio::{self, Shared};

type Response = (&'static str, &'static str, String);

fn ok(v: serde_json::Value) -> Response {
    ("200 OK", "application/json", v.to_string())
}

fn conflict(e: String) -> Response {
    (
        "409 Conflict",
        "application/json",
        json!({ "error": e }).to_string(),
    )
}

/// The whole picture: what the Develop window shows.
pub fn overview(st: &Shared) -> serde_json::Value {
    let settings = studio::develop_settings(st);
    let checkout = Checkout::new(settings.plugins_dir());
    let framework = settings.framework_dir();
    json!({
        "settings": settings,
        "checkout": { "path": checkout.root, "exists": checkout.exists(), "linked": checkout.linked() },
        "framework": framework,
        "build_host": build::host_configured(&framework),
        "stave": checks::stave_cli(&framework),
        "inserts": studio::develop_inserts(st),
        "jobs": studio::develop_jobs(st).iter().map(|j| j.summary()).collect::<Vec<_>>(),
    })
}

/// Answer `method path` with query values from `q`.
pub fn route(
    st: &Shared,
    method: &str,
    path: &str,
    q: &dyn Fn(&str) -> Option<String>,
) -> Response {
    let uid = || {
        q("uid")
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| "needs uid=ID (an insert)".to_string())
    };
    let id = || {
        q("id")
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| "needs id=N (a job)".to_string())
    };
    let job = |r: Result<std::sync::Arc<super::job::Job>, String>| match r {
        Ok(j) => ok(json!({ "job": j.summary() })),
        Err(e) => conflict(e),
    };
    match (method, path) {
        ("GET", "/api/develop") => ok(overview(st)),
        ("GET", "/api/develop/job") => {
            match id().and_then(|n| studio::develop_job(st, n).ok_or_else(|| format!("no job {n}")))
            {
                Ok(j) => {
                    let from = match q("from").map(|v| v.parse().map_err(|_| v)) {
                        None => 0,
                        Some(Ok(line)) => line,
                        Some(Err(v)) => return (
                            "400 Bad Request",
                            "application/json",
                            json!({ "error": format!("from must be a line number, not `{v}`") })
                                .to_string(),
                        ),
                    };
                    let (lines, next) = j.lines(from);
                    let mut v = j.summary();
                    v["log"] = json!(lines);
                    v["next"] = json!(next);
                    ok(v)
                }
                Err(e) => (
                    "404 Not Found",
                    "application/json",
                    json!({ "error": e }).to_string(),
                ),
            }
        }
        ("POST", "/api/develop/build") => job(uid().and_then(|u| studio::develop_build(st, u))),
        ("POST", "/api/develop/validate") => {
            job(uid().and_then(|u| studio::develop_check(st, u, Kind::Validate)))
        }
        ("POST", "/api/develop/bench") => {
            job(uid().and_then(|u| studio::develop_check(st, u, Kind::Bench)))
        }
        ("POST", "/api/develop/tools") => job(studio::develop_build_tools(st)),
        ("POST", "/api/develop/reload") => {
            match uid().and_then(|u| studio::develop_reload(st, u)) {
                Ok(()) => ok(json!({ "reloading": true })),
                Err(e) => conflict(e),
            }
        }
        ("POST", "/api/develop/cancel") => match id()
            .and_then(|n| studio::develop_job(st, n).ok_or_else(|| format!("no job {n}")))
        {
            Ok(j) => {
                j.cancel();
                ok(json!({ "cancelled": j.id }))
            }
            Err(e) => conflict(e),
        },
        ("POST", "/api/develop/settings") => {
            let builds = match q("builds")
                .map(|b| {
                    Builds::parse(&b).ok_or(format!("builds is auto, host or local, not `{b}`"))
                })
                .transpose()
            {
                Ok(b) => b,
                Err(e) => return conflict(e),
            };
            let r = studio::set_develop_settings(st, |s| {
                if let Some(p) = q("plugins") {
                    s.plugins = (!p.is_empty()).then(|| p.into());
                }
                if let Some(p) = q("framework") {
                    s.framework = (!p.is_empty()).then(|| p.into());
                }
                if let Some(b) = builds {
                    s.builds = b;
                }
            });
            match r {
                Ok(()) => ok(overview(st)),
                Err(e) => conflict(e),
            }
        }
        _ => (
            "404 Not Found",
            "application/json",
            json!({ "error": format!("no route {method} {path}") }).to_string(),
        ),
    }
}
