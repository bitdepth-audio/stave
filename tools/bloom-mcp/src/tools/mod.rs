//! The MCP tools: each a name, a description written for an assistant,
//! a JSON schema for its arguments, and what it does against Bloom.

mod amp;
pub mod args;
mod clips;
mod edit;
mod harmony;
mod params;
mod plugins;
mod project;
mod render;
mod routing;
pub mod schema;
mod script;
mod tracks;
mod transport;
pub mod view;

use serde_json::{json, Value};

use crate::bloom::Bloom;

/// What a tool does: the arguments in, a JSON result or an error message out.
pub type Run = fn(&mut Bloom, &Value) -> Result<Value, String>;

pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub schema: Value,
    /// Only reads (MCP's readOnlyHint).
    pub read_only: bool,
    /// May throw work away (MCP's destructiveHint).
    pub destructive: bool,
    pub run: Run,
}

impl Tool {
    pub fn new(
        name: &'static str,
        title: &'static str,
        description: &'static str,
        schema: Value,
        run: Run,
    ) -> Tool {
        Tool {
            name,
            title,
            description,
            schema,
            read_only: false,
            destructive: false,
            run,
        }
    }
    pub fn read_only(mut self) -> Tool {
        self.read_only = true;
        self
    }
    pub fn destructive(mut self) -> Tool {
        self.destructive = true;
        self
    }

    /// As `tools/list` gives it.
    pub fn listing(&self) -> Value {
        json!({
            "name": self.name,
            "title": self.title,
            "description": self.description,
            "inputSchema": self.schema,
            "annotations": { "title": self.title, "readOnlyHint": self.read_only, "destructiveHint": self.destructive, "idempotentHint": self.read_only, "openWorldHint": false },
        })
    }
}

/// Every tool, in the order an assistant meets them.
pub fn all() -> Vec<Tool> {
    let mut t = project::tools();
    t.extend(tracks::tools());
    t.extend(routing::tools());
    t.extend(plugins::tools());
    t.extend(params::tools());
    t.extend(amp::tools());
    t.extend(clips::tools());
    t.extend(edit::tools());
    t.extend(transport::tools());
    t.extend(harmony::tools());
    t.extend(render::tools());
    t.extend(script::tools());
    t
}

/// Run tool `name`.
pub fn call(bloom: &mut Bloom, name: &str, args: &Value) -> Option<Result<Value, String>> {
    let tool = all().into_iter().find(|t| t.name == name)?;
    let args = if args.is_null() {
        json!({})
    } else {
        args.clone()
    };
    if !args.is_object() {
        return Some(Err("arguments must be an object".into()));
    }
    Some((tool.run)(bloom, &args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_schemas_are_objects() {
        let all = all();
        let mut names: Vec<&str> = all.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len(), "duplicate tool names");
        for t in &all {
            assert!(
                t.name.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "{}",
                t.name
            );
            assert_eq!(t.schema["type"], "object", "{}", t.name);
            assert_eq!(t.schema["additionalProperties"], false, "{}", t.name);
            assert!(
                t.description.len() > 40,
                "{} needs a real description",
                t.name
            );
            for r in t.schema["required"].as_array().into_iter().flatten() {
                let r = r.as_str().unwrap();
                assert!(
                    t.schema["properties"].get(r).is_some(),
                    "{}: required {r} is not a property",
                    t.name
                );
            }
            for (k, p) in t.schema["properties"].as_object().unwrap() {
                assert!(
                    p.get("description").is_some(),
                    "{}.{k} needs a description",
                    t.name
                );
            }
        }
    }

    #[test]
    fn the_required_tools_exist() {
        let names: Vec<&str> = all().iter().map(|t| t.name).collect();
        for n in [
            "bloom_status",
            "list_plugins",
            "new_project",
            "open_project",
            "save_project",
            "add_track",
            "set_mixer",
            "add_plugin",
            "remove_plugin",
            "set_preset",
            "add_midi_clip",
            "set_notes",
            "import_audio",
            "move_clip",
            "split_clip",
            "duplicate_clip",
            "delete_clip",
            "set_tempo",
            "set_time_signature",
            "set_loop",
            "automate",
            "play",
            "stop",
            "locate",
            "render",
            "bounce_track",
            "freeze_track",
            "group_tracks",
            "ungroup_tracks",
            "import_dawproject",
            "export_dawproject",
            "undo",
            "redo",
            "get_state",
            "describe_arrangement",
            "import_ableton_set",
            "run_script",
            "script_api",
            "get_harmony",
            "set_chord",
            "set_key",
            "remove_harmony",
            "detect_harmony",
            "parse_chord",
        ] {
            assert!(names.contains(&n), "missing {n}");
        }
    }

    /// `tools/list` is the contract assistants see: a change to it shows
    /// up here. Run with `UPDATE_SNAPSHOTS=1` to accept one.
    #[test]
    fn tools_list_snapshot() {
        let listing =
            serde_json::to_string_pretty(&Value::Array(all().iter().map(Tool::listing).collect()))
                .unwrap()
                + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/snapshots/tools_list.json");
        if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
            std::fs::write(&path, &listing).unwrap();
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            want == listing,
            "tools/list changed; review it and run with UPDATE_SNAPSHOTS=1 ({})",
            path.display()
        );
    }
}
