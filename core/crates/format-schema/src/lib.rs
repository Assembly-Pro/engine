//! JSON Schema and field reference of `.assembly` project files, generated from the Rust types.
//!
//! The schema is built with `schemars` from the same types that `assembly-format` reads and
//! writes (`assembly_project::Project`, behind the `schema` feature of the model crates), plus
//! The motion engine project (`assembly_motion_project::Project`) that motion graphics embed as JSON
//! text. Nothing here is hand-written per field: doc comments become descriptions, serde
//! attributes decide names, tagging, required fields and defaults.
//!
//! The committed copies live in `docs/format/` (`assembly.schema.json`, `reference.md`). The test
//! `tests/spec.rs` fails when they differ from what the code generates, and validates every
//! fixture and a freshly saved project against the schema. Regenerate with
//! `UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema`.

use std::collections::{BTreeSet, VecDeque};

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value, json};

/// Prefix of the motion engine (motion graphics) definitions inside the combined schema.
pub const MOTION_PREFIX: &str = "motion.";

/// Definition name of an embedded motion graphics project file (`PodcastGraphic.project`).
pub const MOTION_FILE_DEF: &str = "motion.ProjectFile";

fn defs_for<T: JsonSchema>() -> (Value, Map<String, Value>) {
    let mut g = SchemaSettings::draft2020_12().for_deserialize().into_generator();
    let root = g.subschema_for::<T>().to_value();
    (root, g.take_definitions(true))
}

/// Rewrite `#/$defs/X` references to `#/$defs/<prefix>X`.
fn prefix_refs(v: &mut Value, prefix: &str) {
    match v {
        Value::Object(o) => {
            if let Some(Value::String(r)) = o.get_mut("$ref")
                && let Some(name) = r.strip_prefix("#/$defs/")
            {
                *r = format!("#/$defs/{prefix}{name}");
            }
            o.values_mut().for_each(|c| prefix_refs(c, prefix));
        }
        Value::Array(a) => a.iter_mut().for_each(|c| prefix_refs(c, prefix)),
        _ => {}
    }
}

/// The JSON Schema (draft 2020-12) of a `.assembly` file in the current schema version
/// ([`assembly_format::SCHEMA_VERSION`]), including the embedded motion graphics projects.
pub fn schema() -> Value {
    let (project_ref, mut defs) = defs_for::<assembly_project::Project>();
    let (motion_ref, motion_defs) = defs_for::<assembly_motion_project::Project>();
    for (name, mut def) in motion_defs {
        prefix_refs(&mut def, MOTION_PREFIX);
        defs.insert(format!("{MOTION_PREFIX}{name}"), def);
    }
    let mut motion_ref = motion_ref;
    prefix_refs(&mut motion_ref, MOTION_PREFIX);
    defs.insert(
        MOTION_FILE_DEF.into(),
        json!({
            "description": format!(
                "An Assembly Pro Engine project saved as JSON text (the motion graphics document, project schema {}). \
                 Written by `assembly_motion_project::Project::to_file_json`: the project's own fields plus `savedBy`, \
                 and `_assemblyScene` on graphics generated from a scene recipe.",
                assembly_motion_project::SCHEMA_VERSION
            ),
            "allOf": [motion_ref],
            "properties": {
                "savedBy": {
                    "type": "string",
                    "description": "The motion engine version that wrote the text (`major.minor.patch`). Optional; plain JSON hand-offs omit it."
                },
                "_assemblyScene": {
                    "type": "object",
                    "description": "Assembly Pro provenance of a graphic generated from a scene recipe (`podcast.graphic.importScene`): \
                        the recipe, the map from recipe layer keys to layer ids, the generated baseline values, a revision counter \
                        and which properties were edited by hand, so the graphic can be regenerated without losing manual edits. \
                        Free-form and owned by Assembly Pro; other readers ignore it."
                }
            }
        }),
    );
    // The motion graphics document is stored as a JSON string; say what is inside it.
    if let Some(p) = defs.get_mut("PodcastGraphic").and_then(|d| d.pointer_mut("/properties/project")).and_then(Value::as_object_mut) {
        p.insert("contentMediaType".into(), json!("application/json"));
        p.insert("contentSchema".into(), json!({ "$ref": format!("#/$defs/{MOTION_FILE_DEF}") }));
    }
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": ".assembly project file",
        "description": format!(
            "An Assembly Pro Engine / Assembly Pro project file, schema version {v}. UTF-8 JSON. Readers upgrade older \
             schema versions (1 to {prev}) before reading and refuse newer ones; this schema describes version {v} only.",
            v = assembly_format::SCHEMA_VERSION,
            prev = assembly_format::SCHEMA_VERSION - 1
        ),
        "type": "object",
        "required": ["schema_version", "project"],
        "properties": {
            "format": { "enum": [assembly_format::FORMAT_ID, assembly_format::OLD_FORMAT_ID], "description": "Identifies the file as a project file. Writers always write the first value; the second is the tag of files written before the rename, read the same way forever. Readers accept a file without it, but refuse any other value." },
            "schema_version": {
                "const": assembly_format::SCHEMA_VERSION,
                "description": "Version of the whole document. Bumped whenever older readers must refuse the file."
            },
            "generator": { "type": "string", "description": "The engine that wrote the file and its version, for example `Assembly Pro Engine 0.3.0` (files written before the rename name the upstream engine). Informational: readers accept any string and must not parse it." },
            "project": project_ref
        },
        "$defs": Value::Object(defs)
    })
}

// ------------------------------------------------------------------------------------------
// Field reference (Markdown)

fn def_name(r: &str) -> Option<&str> {
    r.strip_prefix("#/$defs/")
}

fn anchor(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect()
}

fn link(name: &str) -> String {
    format!("[`{name}`](#{})", anchor(name))
}

/// Rustdoc intra-doc links (`` [`Type`] ``) mean nothing outside rustdoc: keep the code span only.
fn strip_doc_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("[`") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after[1..].find("`]") {
            Some(j) if !after[1 + j + 2..].starts_with('(') => {
                out.push_str(&after[..j + 2]);
                rest = &after[j + 3..];
            }
            // `[`Type`](crate::path)`: a Rust path, not a URL.
            Some(j) if after[1 + j + 2..].find(')').is_some_and(|k| after[1 + j + 3..1 + j + 2 + k].contains("::")) => {
                out.push_str(&after[..j + 2]);
                let close = after[1 + j + 2..].find(')').unwrap_or(0);
                rest = &after[1 + j + 2 + close + 1..];
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn one_line(s: &str) -> String {
    let s = strip_doc_links(s);
    let mut out = String::new();
    for para in s.split("\n\n") {
        if !out.is_empty() {
            out.push_str("<br>");
        }
        out.push_str(&para.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    out.replace('|', "\\|")
}

fn format_suffix(s: &Map<String, Value>) -> String {
    let mut parts = Vec::new();
    if let Some(f) = s.get("format").and_then(Value::as_str) {
        parts.push(f.to_string());
    }
    if let Some(m) = s.get("minimum") {
        parts.push(format!("min {m}"));
    }
    if let Some(m) = s.get("maximum") {
        parts.push(format!("max {m}"));
    }
    if parts.is_empty() { String::new() } else { format!(" ({})", parts.join(", ")) }
}

/// A short type expression for a schema.
fn ty(s: &Value) -> String {
    let Some(o) = s.as_object() else {
        return if s == &Value::Bool(true) { "any".into() } else { "never".into() };
    };
    if let Some(r) = o.get("$ref").and_then(Value::as_str).and_then(def_name) {
        return link(r);
    }
    if let Some(c) = o.get("const") {
        return format!("`{c}`");
    }
    if let Some(e) = o.get("enum").and_then(Value::as_array) {
        return e.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(" \\| ");
    }
    for key in ["anyOf", "oneOf"] {
        if let Some(alts) = o.get(key).and_then(Value::as_array) {
            return alts.iter().map(ty).collect::<Vec<_>>().join(" or ");
        }
    }
    if let Some(all) = o.get("allOf").and_then(Value::as_array)
        && all.len() == 1
    {
        return ty(&all[0]);
    }
    let types: Vec<&str> = match o.get("type") {
        Some(Value::String(t)) => vec![t.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    if types.is_empty() {
        return "any".into();
    }
    types
        .iter()
        .map(|t| match *t {
            "array" => {
                if let Some(p) = o.get("prefixItems").and_then(Value::as_array) {
                    format!("[{}]", p.iter().map(ty).collect::<Vec<_>>().join(", "))
                } else if let Some(i) = o.get("items") {
                    format!("array of {}", ty(i))
                } else {
                    "array".into()
                }
            }
            "object" => {
                if let Some(ap) = o.get("additionalProperties")
                    && ap != &Value::Bool(false)
                    && o.get("properties").is_none()
                {
                    let key = if o.get("propertyNames").is_some() || o.get("patternProperties").is_some() { "integer-string" } else { "string" };
                    let val = o.get("patternProperties").and_then(Value::as_object).and_then(|pp| pp.values().next()).unwrap_or(ap);
                    format!("map {key} → {}", ty(val))
                } else if let Some(pp) = o.get("patternProperties").and_then(Value::as_object)
                    && o.get("properties").is_none()
                {
                    format!("map integer-string → {}", pp.values().next().map(ty).unwrap_or_default())
                } else if o.get("properties").is_some() {
                    "object (below)".into()
                } else {
                    "object".into()
                }
            }
            "integer" | "number" => format!("{t}{}", format_suffix(o)),
            t => t.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" or ")
}

fn compact(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 60 { "(long; see schema)".into() } else { format!("`{s}`") }
}

fn fields_table(out: &mut String, o: &Map<String, Value>) {
    let Some(props) = o.get("properties").and_then(Value::as_object) else { return };
    let required: BTreeSet<&str> = o.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    out.push_str("\n| Field | Type | Required | Default | Description |\n|---|---|---|---|---|\n");
    for (name, p) in props {
        let desc = p.get("description").and_then(Value::as_str).map(one_line).unwrap_or_default();
        let def = p.get("default").map(compact).unwrap_or_default();
        let req = if required.contains(name.as_str()) { "yes" } else { "no" };
        out.push_str(&format!("| `{name}` | {} | {req} | {def} | {desc} |\n", ty(p)));
    }
}

/// One variant of an enum (a `oneOf` / `anyOf` alternative).
fn variant(out: &mut String, v: &Value) {
    let Some(o) = v.as_object() else { return };
    let desc = o.get("description").and_then(Value::as_str).map(one_line);
    let desc_suffix = desc.as_deref().map(|d| format!(": {d}")).unwrap_or_default();
    if let Some(c) = o.get("const") {
        out.push_str(&format!("- `{c}`{desc_suffix}\n"));
        return;
    }
    if let Some(e) = o.get("enum").and_then(Value::as_array) {
        let names = e.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ");
        out.push_str(&format!("- {names}{desc_suffix}\n"));
        return;
    }
    let props = o.get("properties").and_then(Value::as_object);
    let required: Vec<&str> = o.get("required").and_then(Value::as_array).map(|r| r.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    // Externally tagged: `{ "Name": payload }`.
    if let Some(p) = props
        && p.len() == 1
        && required.len() == 1
        && o.get("additionalProperties") == Some(&Value::Bool(false))
    {
        let (name, payload) = p.iter().next().map(|(k, v)| (k.clone(), v.clone())).unwrap_or_default();
        out.push_str(&format!("- `{{\"{name}\": …}}` with {}{desc_suffix}\n", ty(&payload)));
        if let Some(po) = payload.as_object()
            && po.get("properties").is_some()
        {
            let mut t = String::new();
            fields_table(&mut t, po);
            out.push_str(&indent(&t));
        }
        return;
    }
    // Internally tagged or an inline object.
    if props.is_some() {
        let tag = props.and_then(|p| p.iter().find(|(_, v)| v.get("const").is_some())).map(|(k, v)| format!("`{k}` = `{}`", v["const"]));
        out.push_str(&format!("- object{}{desc_suffix}\n", tag.map(|t| format!(" with {t}")).unwrap_or_default()));
        let mut t = String::new();
        fields_table(&mut t, o);
        out.push_str(&indent(&t));
        return;
    }
    out.push_str(&format!("- {}{desc_suffix}\n", ty(v)));
}

fn indent(s: &str) -> String {
    s.lines().map(|l| if l.is_empty() { "\n".to_string() } else { format!("  {l}\n") }).collect()
}

fn collect_refs(v: &Value, into: &mut Vec<String>) {
    match v {
        Value::Object(o) => {
            if let Some(r) = o.get("$ref").and_then(Value::as_str).and_then(def_name) {
                into.push(r.to_string());
            }
            o.values().for_each(|c| collect_refs(c, into));
        }
        Value::Array(a) => a.iter().for_each(|c| collect_refs(c, into)),
        _ => {}
    }
}

/// Definitions in reading order: breadth first from `start`.
fn order(defs: &Map<String, Value>, start: &[&str]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<String> = start.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    while let Some(n) = queue.pop_front() {
        if !seen.insert(n.clone()) {
            continue;
        }
        let Some(d) = defs.get(&n) else { continue };
        out.push(n);
        let mut refs = Vec::new();
        collect_refs(d, &mut refs);
        queue.extend(refs);
    }
    out
}

fn def_section(out: &mut String, name: &str, d: &Value) {
    out.push_str(&format!("\n<a id=\"{}\"></a>\n\n### `{name}`\n", anchor(name)));
    let Some(o) = d.as_object() else { return };
    if let Some(desc) = o.get("description").and_then(Value::as_str) {
        out.push('\n');
        out.push_str(&strip_doc_links(desc).split("\n\n").map(|p| p.split_whitespace().collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n\n"));
        out.push('\n');
    }
    let alts = o.get("oneOf").or_else(|| o.get("anyOf")).and_then(Value::as_array);
    if let Some(alts) = alts {
        out.push_str("\nOne of:\n\n");
        for v in alts {
            variant(out, v);
        }
    } else if o.get("properties").is_some() {
        if let Some(all) = o.get("allOf").and_then(Value::as_array) {
            out.push_str(&format!("\nAll fields of {}, plus:\n", all.iter().map(ty).collect::<Vec<_>>().join(", ")));
        }
        fields_table(out, o);
    } else if let Some(e) = o.get("enum").and_then(Value::as_array) {
        out.push_str(&format!("\nOne of: {}\n", e.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")));
    } else {
        let mut bare = o.clone();
        bare.remove("description");
        bare.remove("default");
        out.push_str(&format!("\nType: {}\n", ty(&Value::Object(bare))));
    }
    if let Some(def) = o.get("default") {
        out.push_str(&format!("\nDefault: {}\n", compact(def)));
    }
}

/// The field-by-field reference (Markdown) of a schema made by [`schema`].
pub fn reference_markdown(schema: &Value) -> String {
    let empty = Map::new();
    let defs = schema.get("$defs").and_then(Value::as_object).unwrap_or(&empty);
    let mut out = String::new();
    out.push_str(&format!(
        "# .assembly field reference (schema v{})\n\n\
         Generated from the Rust types by `crates/format-schema` (do not edit by hand; regenerate with\n\
         `UPDATE_FORMAT_SPEC=1 cargo test -p assembly-format-schema`). Read [README.md](README.md) first:\n\
         it explains the envelope, units, ids, versioning and migration rules. The machine-readable form is\n\
         [assembly.schema.json](assembly.schema.json).\n\n\
         Columns: **Required** = a reader fails without the field (fields marked `no` take their default\n\
         or are absent); **Default** = the value used when the field is missing.\n",
        assembly_format::SCHEMA_VERSION
    ));
    out.push_str("\n## Envelope\n");
    if let Some(o) = schema.as_object() {
        fields_table(&mut out, o);
    }
    let project_order = order(defs, &["Project"]);
    out.push_str("\n## Project (editing data)\n\nDefinitions reachable from `project`, in reading order.\n");
    for n in project_order.iter().filter(|n| !n.starts_with(MOTION_PREFIX)) {
        def_section(&mut out, n, &defs[n.as_str()]);
    }
    out.push_str(&format!(
        "\n## Motion graphics (embedded motion graphics project, schema {})\n\n\
         `PodcastGraphic.project` holds this document as a JSON string. Definitions are prefixed `motion.`.\n",
        assembly_motion_project::SCHEMA_VERSION
    ));
    for n in order(defs, &[MOTION_FILE_DEF]) {
        def_section(&mut out, &n, &defs[n.as_str()]);
    }
    let listed: BTreeSet<String> = project_order.into_iter().chain(order(defs, &[MOTION_FILE_DEF])).collect();
    let rest: Vec<&String> = defs.keys().filter(|k| !listed.contains(*k)).collect();
    if !rest.is_empty() {
        out.push_str("\n## Other definitions\n");
        for n in rest {
            def_section(&mut out, n, &defs[n.as_str()]);
        }
    }
    out
}
