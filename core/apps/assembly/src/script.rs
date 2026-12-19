//! `run` scripts: one `{"id","params","as"?}` per line. A line names its result with `"as"`; later
//! lines use it with `"$name.key[2]"`, and name an imported item by its name with `"@take3.mov"`, so a
//! whole job is one call with no id round trips. Every line is checked before anything runs.
//!
//! Reference rules (a whole string value only, never part of one):
//! - `"$name"` = the named line's whole result; `"$name.key"`, `"$name.list[0]"`, `"$name.list[-1]"`
//!   walk into it (`.0` works like `[0]`). The value keeps its JSON type (an id stays a number).
//! - `"@file name"` = the id of the project item with that name (exact, then ignoring case, then
//!   ignoring the extension). When no item has that name the string is left as it is (text such
//!   as `"@handle"` in a title is safe).
//! - `"$$..."` and `"@@..."` are the literal strings `"$..."` and `"@..."`.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

/// One command line of a script.
#[derive(Debug, Clone)]
pub struct Line {
    /// 1-based line number in the script.
    pub n: usize,
    pub id: String,
    pub params: Value,
    /// `"as"`: the name later lines use for this line's result.
    pub name: Option<String>,
}

/// Something wrong with a script line. `error` = it cannot run as written; else a warning.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub line: usize,
    pub id: Option<String>,
    pub error: bool,
    pub what: String,
    /// A corrected line, or the shape the command takes.
    pub fix: Option<String>,
}

impl Problem {
    fn err(line: usize, id: Option<&str>, what: impl Into<String>, fix: Option<String>) -> Self {
        Problem { line, id: id.map(str::to_string), error: true, what: what.into(), fix }
    }

    pub fn to_json(&self) -> Value {
        let mut m = json!({"line": self.line, "ok": false, "problem": self.what});
        if let Some(id) = &self.id {
            m["id"] = json!(id);
        }
        if !self.error {
            m["ok"] = json!(true);
            m["warning"] = m["problem"].take();
            if let Some(o) = m.as_object_mut() {
                o.remove("problem");
            }
        }
        if let Some(f) = &self.fix {
            m["fix"] = json!(f);
        }
        m
    }
}

const SHORT_SHAPE: &str = r#"file.newSequence name="Main cut" width=1080 height=1920 as=seq"#;

/// `["id", {params}?, "as"?]` as the object form.
fn array_line(a: &[Value]) -> Option<Value> {
    let id = a.first()?.as_str()?;
    let mut o = json!({"id": id, "params": {}});
    for x in &a[1..] {
        match x {
            Value::Object(_) => o["params"] = x.clone(),
            Value::String(name) => o["as"] = json!(name),
            _ => return None,
        }
    }
    (a.len() <= 3).then_some(o)
}

/// Words of a short line: whitespace splits, except inside quotes or [] / {}; quotes around a whole value
/// make it text (`name="Tight cut"`), and stay when they are part of JSON (`keep=["a line"]`).
fn words(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut depth, mut quote) = (0i32, None::<char>);
    for c in line.chars() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q && !cur.ends_with(&format!("\\{q}")) {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '[' | '{' => {
                    depth += 1;
                    cur.push(c);
                }
                ']' | '}' => {
                    depth -= 1;
                    cur.push(c);
                }
                c if c.is_whitespace() && depth <= 0 => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            },
        }
    }
    if quote.is_some() || depth != 0 {
        return Err("unclosed quote or bracket".into());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

/// `id key=value ... as=name` as the object form.
fn short_line(line: &str) -> Result<Value, String> {
    let w = words(line)?;
    // `exec sequence.move ...` (the CLI's word) in a script: the line is the command
    let w = if w.len() > 1 && w[0] == "exec" { &w[1..] } else { &w[..] };
    let Some(id) = w.first().filter(|id| (id.contains('.') || assembly_engine::verbs::is_verb(id)) && !id.contains('=')) else {
        return Err("a line starts with a verb (`cut`, `find`, ...) or a command id (`area.verb`), then key=value pairs".into());
    };
    let mut params = Map::new();
    let mut name = None;
    let mut bare = Vec::new();
    // the last key given unquoted text (`name=Around the Moon`: the words after it are the rest of that text)
    let mut text_key: Option<String> = None;
    for kv in &w[1..] {
        // (`key=` must be a name only on a verb line, where bare words are allowed: action lines read as before)
        let verb = assembly_engine::verbs::is_verb(id);
        let Some((k, v)) = kv.split_once('=').filter(|(k, _)| !verb || is_key(k)) else {
            // `on=@Short 1` unquoted: a number right after an unquoted @name is the rest of that name
            if verb
                && kv.parse::<f64>().is_ok()
                && let Some(Value::String(t)) = text_key.as_ref().and_then(|k| params.get_mut(k)).filter(|t| t.as_str().is_some_and(|t| t.starts_with('@')))
            {
                t.push(' ');
                t.push_str(kv);
                continue;
            }
            // a verb takes bare words: `find "few words"`, `add /abs/a.mp4`, `look storyboard`
            if verb {
                bare.push(value_of(kv));
                continue;
            }
            if let Some(Value::String(t)) = text_key.as_ref().and_then(|k| params.get_mut(k)) {
                t.push(' ');
                t.push_str(kv);
                continue;
            }
            return Err(format!("`{kv}` is not key=value"));
        };
        let val = value_of(v);
        let unquoted = !v.starts_with(['"', '\'']) && val.is_string();
        if k == "as" {
            name = Some(val);
            text_key = None;
        } else {
            params.insert(k.to_string(), val);
            text_key = unquoted.then(|| k.to_string());
        }
    }
    put_bare(id, &mut params, bare)?;
    let mut o = json!({"id": id, "params": params});
    if let Some(n) = name {
        o["as"] = n;
    }
    Ok(o)
}

/// A word's value: quoted text is text (`"..."` JSON-unescaped, `'...'` as is), else JSON when it parses, else text.
fn value_of(v: &str) -> Value {
    let quoted = v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')));
    if quoted && v.starts_with('\'') {
        Value::String(v[1..v.len() - 1].to_string())
    } else if quoted {
        serde_json::from_str(v).unwrap_or_else(|_| Value::String(v[1..v.len() - 1].to_string()))
    } else {
        crate::args::parse_value(v)
    }
}

/// `key=` starts a param only when the key is a name (`name=`, `color.r=`): `"cut = seq 12"` is text.
pub fn is_key(k: &str) -> bool {
    let mut c = k.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
}

/// A verb's bare words go to its main key: one word is the value, several are a list (`add a.mp4 b.mp4`).
pub fn put_bare(id: &str, params: &mut Map<String, Value>, bare: Vec<Value>) -> Result<(), String> {
    if bare.is_empty() {
        return Ok(());
    }
    let Some(v) = assembly_engine::verbs::verb(id).filter(|v| !v.main.is_empty()) else {
        return Err(format!("`{id}` takes key=value pairs only (e.g. {})", assembly_engine::verbs::verb(id).map_or("", |v| v.example)));
    };
    let val = if bare.len() == 1 { bare.into_iter().next().unwrap_or(Value::Null) } else { Value::Array(bare) };
    params.insert(v.main.to_string(), val);
    Ok(())
}

const LINE_SHAPE: &str = r#"{"id":"file.newSequence","params":{"name":"Main","width":1080,"height":1920},"as":"seq"}"#;

/// Split a script into commands. A command is one of:
/// - a JSON object `{"id","params","as"}` (it may span lines: continuation lines are indented or close it),
/// - a JSON array `["id", {params}?, "as"?]`,
/// - a short line `id key=value ... as=name` (values are JSON when they parse, else text; `"..."` / `'...'`
///   quote text with spaces; a trailing `\` continues the line).
///
/// Blank lines and `#` / `//` comment lines are skipped. Commands that cannot be read come back as problems
/// (all of them, not just the first).
pub fn parse(text: &str) -> (Vec<Line>, Vec<Problem>) {
    let mut lines = Vec::new();
    let mut problems = Vec::new();
    let raw: Vec<&str> = text.lines().collect();
    let mut i = 0;
    while i < raw.len() {
        let n = i + 1;
        let t = raw[i].trim();
        i += 1;
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let v: Value = if t.starts_with('{') || t.starts_with('[') {
            let mut buf = t.to_string();
            let mut parsed = serde_json::from_str::<Value>(&buf);
            // a pretty-printed object: take the indented / closing lines that follow
            while parsed.is_err() && i < raw.len() && (raw[i].starts_with([' ', '\t', '}', ']', '"']) || raw[i].trim().is_empty()) {
                buf.push('\n');
                buf.push_str(raw[i]);
                i += 1;
                parsed = serde_json::from_str::<Value>(&buf);
            }
            match parsed {
                Ok(Value::Array(a)) => match array_line(&a) {
                    Some(v) => v,
                    None => {
                        problems.push(Problem::err(n, None, "an array line is [\"id\", {params}, \"as\"]", Some(LINE_SHAPE.into())));
                        continue;
                    }
                },
                Ok(v) => v,
                Err(e) => {
                    problems.push(Problem::err(n, None, format!("not JSON: {e}"), Some(LINE_SHAPE.into())));
                    continue;
                }
            }
        } else {
            let mut buf = t.to_string();
            while buf.ends_with('\\') && i < raw.len() {
                buf.pop();
                buf.push(' ');
                buf.push_str(raw[i].trim());
                i += 1;
            }
            match short_line(&buf) {
                Ok(v) => v,
                Err(e) => {
                    problems.push(Problem::err(n, None, e, Some(SHORT_SHAPE.into())));
                    continue;
                }
            }
        };
        let Some(obj) = v.as_object() else {
            problems.push(Problem::err(n, None, "a line must be one JSON object", Some(LINE_SHAPE.into())));
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            problems.push(Problem::err(n, None, "missing \"id\" (the command id)", Some(LINE_SHAPE.into())));
            continue;
        };
        // keys beside id/params/as are params the author forgot to nest: they would be dropped
        let extra: Vec<&String> = obj.keys().filter(|k| !matches!(k.as_str(), "id" | "params" | "as")).collect();
        if !extra.is_empty() {
            let mut params = obj.get("params").cloned().unwrap_or(json!({}));
            if let Some(p) = params.as_object_mut() {
                for k in &extra {
                    p.insert((*k).clone(), obj[k.as_str()].clone());
                }
            }
            let mut fixed = json!({"id": id, "params": params});
            if let Some(a) = obj.get("as") {
                fixed["as"] = a.clone();
            }
            let keys = extra.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ");
            problems.push(Problem::err(
                n,
                Some(id),
                format!("{keys} beside \"id\": params go inside \"params\" (a line takes only id, params, as)"),
                Some(fixed.to_string()),
            ));
            continue;
        }
        let name = match obj.get("as") {
            None => None,
            Some(Value::String(s)) if is_name(s) => Some(s.clone()),
            Some(other) => {
                problems.push(Problem::err(
                    n,
                    Some(id),
                    format!("\"as\" must be a name of letters, digits and _ (starting with a letter or _), got {other}"),
                    None,
                ));
                continue;
            }
        };
        lines.push(Line { n, id: id.to_string(), params: obj.get("params").cloned().unwrap_or(json!({})), name });
    }
    (lines, problems)
}

fn is_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_') && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

#[derive(Debug, PartialEq)]
enum Seg {
    Key(String),
    Index(i64),
}

#[derive(Debug, PartialEq)]
enum Str<'a> {
    Literal(&'a str),
    Var(&'a str, Vec<Seg>),
    Item(&'a str),
}

/// What a string value means: `$name.path`, `@item name`, or literal text (also `$$`/`@@` escapes,
/// and `$` text that is not a reference, such as `$5`).
fn classify(s: &str) -> Str<'_> {
    if s.starts_with("$$") || s.starts_with("@@") {
        return Str::Literal(&s[1..]);
    }
    if let Some(rest) = s.strip_prefix('@')
        && !rest.trim().is_empty()
    {
        return Str::Item(rest);
    }
    let Some(rest) = s.strip_prefix('$') else { return Str::Literal(s) };
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    let name = &rest[..end];
    if !is_name(name) {
        return Str::Literal(s);
    }
    let mut path = Vec::new();
    let mut r = &rest[end..];
    while !r.is_empty() {
        if let Some(t) = r.strip_prefix('.') {
            let e = t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(t.len());
            if e == 0 {
                return Str::Literal(s);
            }
            let k = &t[..e];
            path.push(k.parse::<i64>().map(Seg::Index).unwrap_or_else(|_| Seg::Key(k.to_string())));
            r = &t[e..];
        } else if let Some(t) = r.strip_prefix('[') {
            let Some(e) = t.find(']') else { return Str::Literal(s) };
            let Ok(i) = t[..e].trim().parse::<i64>() else { return Str::Literal(s) };
            path.push(Seg::Index(i));
            r = &t[e + 1..];
        } else {
            return Str::Literal(s);
        }
    }
    Str::Var(name, path)
}

/// Every `$name` a value refers to.
fn var_names(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            if let Str::Var(n, _) = classify(s) {
                out.push(n.to_string());
            }
        }
        Value::Array(a) => a.iter().for_each(|x| var_names(x, out)),
        Value::Object(m) => m.values().for_each(|x| var_names(x, out)),
        _ => {}
    }
}

/// Every `@name` a value refers to.
fn item_names(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => {
            if let Str::Item(n) = classify(s) {
                out.push(n.to_string());
            }
        }
        Value::Array(a) => a.iter().for_each(|x| item_names(x, out)),
        Value::Object(m) => m.values().for_each(|x| item_names(x, out)),
        _ => {}
    }
}

/// The `$names` a line's params use.
pub fn uses(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    var_names(v, &mut out);
    out
}

pub fn has_item_refs(v: &Value) -> bool {
    let mut out = Vec::new();
    item_names(v, &mut out);
    !out.is_empty()
}

/// Resolve `$name` / `@item` references in a line's params. A verb's `@names` stay as they are: the verb resolves
/// them itself, as items, clips or tracks (`clip=@cam` is a clip, not the item `cam`).
pub fn resolve_line(id: &str, params: &Value, vars: &HashMap<String, Value>, known: &[(u64, String)]) -> Result<Value, String> {
    if names_own_items(id) { resolve(params, vars, &mut |_| Ok(None)) } else { resolve(params, vars, &mut |n| find_item(known, n)) }
}

/// Lines whose `@names` the engine resolves itself: verbs, and deletes (a name deletes a sequence, never media).
pub fn names_own_items(id: &str) -> bool {
    assembly_engine::verbs::is_verb(id) || assembly_engine::find_command(id).is_some_and(|c| c.id == "project.delete")
}

/// The file name of a path (`media/take3.mov` → `take3.mov`).
fn file_name(p: &str) -> &str {
    p.rsplit(['/', '\\']).next().unwrap_or(p)
}

fn stem(p: &str) -> &str {
    p.rsplit_once('.').map_or(p, |(a, _)| a)
}

/// The item named `want` among `(id, name)`: exact name, then ignoring case, then ignoring the
/// extension on either side. `Ok(None)` = no such item; `Err` = several match.
pub fn find_item(items: &[(u64, String)], want: &str) -> Result<Option<u64>, String> {
    let tiers: [&dyn Fn(&str) -> bool; 3] =
        [&|n| n == want, &|n| n.eq_ignore_ascii_case(want), &|n| stem(file_name(n)).eq_ignore_ascii_case(stem(file_name(want)))];
    for t in tiers {
        let hits: Vec<u64> = items.iter().filter(|(_, n)| t(n)).map(|(id, _)| *id).collect();
        match hits.as_slice() {
            [] => {}
            [one] => return Ok(Some(*one)),
            many => {
                return Err(format!("`@{want}` names several items ({}); use the id instead", many.iter().map(u64::to_string).collect::<Vec<_>>().join(", ")));
            }
        }
    }
    Ok(None)
}

/// Items `(id, name)` in a `project.inspect` result.
pub fn items_of_project(v: &Value) -> Vec<(u64, String)> {
    fn walk(b: &Value, out: &mut Vec<(u64, String)>) {
        for c in b["children"].as_array().into_iter().flatten() {
            if let (Some(id), Some(name)) = (c["item"].as_u64(), c["name"].as_str()) {
                out.push((id, name.to_string()));
            } else {
                walk(c, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&v["root"], &mut out);
    out
}

fn walk_path(mut v: &Value, name: &str, path: &[Seg]) -> Result<Value, String> {
    let mut at = format!("${name}");
    for seg in path {
        let next = match (seg, v) {
            (Seg::Key(k), Value::Object(m)) => m.get(k),
            (Seg::Index(i), Value::Array(a)) => {
                let i = if *i < 0 { a.len() as i64 + i } else { *i };
                usize::try_from(i).ok().and_then(|i| a.get(i))
            }
            (Seg::Index(i), Value::Object(m)) => m.get(&i.to_string()),
            _ => None,
        };
        let shown = match seg {
            Seg::Key(k) => format!(".{k}"),
            Seg::Index(i) => format!("[{i}]"),
        };
        v = next.ok_or_else(|| {
            let has = match v {
                Value::Object(m) => format!("it has keys: {}", m.keys().map(String::as_str).collect::<Vec<_>>().join(", ")),
                Value::Array(a) => format!("it is a list of {}", a.len()),
                other => format!("it is {other}"),
            };
            format!("`{at}{shown}` is not in the result of `{name}` ({has})")
        })?;
        at.push_str(&shown);
    }
    Ok(v.clone())
}

/// `params` with every `$name...` replaced by the value it names and every `@item` by the item id.
/// `lookup` finds an item id by name (`Ok(None)` = none: the text stays).
pub fn resolve(v: &Value, vars: &HashMap<String, Value>, lookup: &mut dyn FnMut(&str) -> Result<Option<u64>, String>) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) => match classify(s) {
            Str::Literal(l) => Value::String(l.to_string()),
            Str::Item(n) => match lookup(n)? {
                Some(id) => json!(id),
                None => v.clone(),
            },
            Str::Var(n, path) => {
                let base = vars.get(n).ok_or_else(|| format!("`${n}` is not defined (name a line's result with \"as\":\"{n}\")"))?;
                walk_path(base, n, &path)?
            }
        },
        Value::Array(a) => Value::Array(a.iter().map(|x| resolve(x, vars, lookup)).collect::<Result<_, _>>()?),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| Ok((k.clone(), resolve(x, vars, lookup)?))).collect::<Result<Map<_, _>, String>>()?),
        other => other.clone(),
    })
}

/// Check a parsed script without running it: command ids and params (against each command's
/// params doc), and that every `$name` is defined by an earlier line. `items` = item names the
/// project has (`@name` look-ups; names imported by earlier lines count too).
pub fn check(lines: &[Line], items: &[(u64, String)]) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut defined: HashMap<String, usize> = HashMap::new();
    let mut known: Vec<(u64, String)> = items.to_vec();
    let later: HashMap<&str, usize> = lines.iter().filter_map(|l| l.name.as_deref().map(|n| (n, l.n))).collect();
    for l in lines {
        let id = Some(l.id.as_str());
        let mut names = Vec::new();
        var_names(&l.params, &mut names);
        for n in &names {
            if defined.contains_key(n) {
                continue;
            }
            let what = match later.get(n.as_str()) {
                Some(at) if *at >= l.n => format!("`${n}` is used before line {at} defines it"),
                _ => match closest(n, defined.keys().map(String::as_str)) {
                    Some(c) => format!("`${n}` is not defined; did you mean `${c}`?"),
                    None => format!("`${n}` is not defined (name a line's result with \"as\":\"{n}\"; `$$` for a literal `$`)"),
                },
            };
            out.push(Problem::err(l.n, id, what, None));
        }
        let mut wanted = Vec::new();
        item_names(&l.params, &mut wanted);
        for w in wanted {
            match find_item(&known, &w) {
                Ok(Some(_)) => {}
                Ok(None) => out.push(Problem {
                    line: l.n,
                    id: id.map(str::to_string),
                    error: false,
                    what: format!("no item named `{w}` yet (an earlier line or the project must import it); the text `@{w}` is passed as it is"),
                    fix: None,
                }),
                Err(e) => {
                    // the project already holds what this file imports (the file ran on it before): say how to rebuild
                    let planned: Vec<(u64, String)> = known.iter().filter(|(i, _)| *i == 0).cloned().collect();
                    let again = matches!(find_item(items, &w), Ok(Some(_))) && matches!(find_item(&planned, &w), Ok(Some(_)));
                    let fix = again.then(|| "the project already has it from an earlier run of this file: to rebuild from scratch, run the file with --save-as <the project> instead of --project".to_string());
                    out.push(Problem::err(l.n, id, e, fix))
                }
            }
        }
        // Check params with the references taken out (their values are only known when running).
        let mut probe = l.params.clone();
        if let Some(m) = probe.as_object_mut() {
            m.retain(|_, v| {
                let mut r = Vec::new();
                var_names(v, &mut r);
                item_names(v, &mut r);
                r.is_empty()
            });
        }
        match assembly_engine::check_call(&l.id, &probe) {
            Err(e) => {
                let fix = match assembly_engine::find_command(&l.id) {
                    Some(spec) => Some(format!("params: {}", spec.params)),
                    None => suggested(&l.id).map(|c| {
                        let mut fixed = json!({"id": c.id, "params": l.params});
                        if let Some(a) = &l.name {
                            fixed["as"] = json!(a);
                        }
                        fixed.to_string()
                    }),
                };
                out.push(Problem::err(l.n, id, e, fix));
            }
            Ok(warnings) => {
                for w in warnings {
                    out.push(Problem { line: l.n, id: id.map(str::to_string), error: false, fix: renamed_key_fix(l, &w), what: w });
                }
            }
        }
        if let Some(n) = &l.name {
            if let Some(first) = defined.get(n) {
                out.push(Problem::err(l.n, id, format!("\"as\":\"{n}\" is already the name of line {first}"), None));
            }
            defined.entry(n.clone()).or_insert(l.n);
        }
        // names an import on this line brings in: file names of its paths
        if l.id == "file.import" || l.id == "add" {
            let key = if l.id == "add" { "files" } else { "paths" };
            let one = l.params[key].as_str().map(|p| vec![Value::String(p.into())]);
            for p in one.unwrap_or_else(|| l.params[key].as_array().cloned().unwrap_or_default()).iter().filter_map(Value::as_str) {
                known.push((0, file_name(p).to_string()));
            }
        }
    }
    out
}

/// For "unknown param `k` ignored; did you mean `n`?": the line with `k` renamed `n`.
fn renamed_key_fix(l: &Line, warning: &str) -> Option<String> {
    let rest = warning.strip_prefix("unknown param `")?;
    let (k, rest) = rest.split_once('`')?;
    let n = rest.split_once("did you mean `")?.1.split_once('`')?.0;
    let mut params = l.params.clone();
    let m = params.as_object_mut()?;
    let v = m.remove(k)?;
    m.insert(n.to_string(), v);
    let mut fixed = json!({"id": l.id, "params": params});
    if let Some(a) = &l.name {
        fixed["as"] = json!(a);
    }
    Some(fixed.to_string())
}

fn suggested(id: &str) -> Option<&'static assembly_engine::CommandSpec> {
    let c = assembly_engine::nearest_command(id)?;
    assembly_engine::command_specs().iter().find(|s| s.id == c)
}

/// The nearest of `names` to `word` by edit distance, when close enough to be a typo.
pub fn closest<'a>(word: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (word.chars().count() / 3).max(2);
    names.into_iter().map(|n| (distance(word, n), n)).filter(|(d, _)| *d <= limit).min_by_key(|(d, _)| *d).map(|(_, n)| n)
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// A result in one short line: its scalar fields, short lists and small objects; the names of
/// the larger fields it leaves out under `"more"` (`--full` prints everything). A `report` (list of lines) always shows.
pub fn summarize(v: &Value) -> Value {
    summarize_keeping(v, &[])
}

/// [`summarize`], always showing the `keep` fields (what the next step acts on; see `brief::keep`).
pub fn summarize_keeping(v: &Value, keep: &[&str]) -> Value {
    const SMALL: usize = 160;
    let small = |x: &Value| serde_json::to_string(x).map(|s| s.len() <= SMALL).unwrap_or(false);
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            let mut more = Vec::new();
            for (k, x) in m {
                // `report`: a job command's own one-line-per-deliverable summary; `relay`: lines for the user; always shown
                if k == "paramWarnings" || k == "report" || k == "relay" || keep.contains(&k.as_str()) || small(x) {
                    out.insert(k.clone(), x.clone());
                } else if let Value::Array(a) = x
                    && a.iter().all(|e| e.is_number())
                {
                    // id lists: the first ones and how many
                    out.insert(k.clone(), Value::Array(a.iter().take(12).cloned().collect()));
                    out.insert(format!("{k}Count"), json!(a.len()));
                } else if matches!(k.as_str(), "findings" | "issues" | "look" | "fixed" | "left" | "failed")
                    && let Value::Array(a) = x
                    && a.iter().all(Value::is_string)
                {
                    // what a check found (qc.review: `issues`, and `look`, the frames text can't settle) and what
                    // qc.fix changed (`fixed`, `left`, `failed`) is what the next step acts on: the first few, one line each
                    let cut = |f: &Value| {
                        let f = f.as_str().unwrap_or("");
                        json!(if f.chars().count() > 200 { format!("{}…", f.chars().take(200).collect::<String>()) } else { f.to_string() })
                    };
                    out.insert(k.clone(), Value::Array(a.iter().take(5).map(cut).collect()));
                    if a.len() > 5 {
                        out.insert(format!("{k}Count"), json!(a.len()));
                    }
                } else {
                    more.push(k.clone());
                }
            }
            if !more.is_empty() {
                out.insert("more".into(), json!(more));
            }
            Value::Object(out)
        }
        Value::Array(a) if !small(v) => json!({"count": a.len()}),
        other if small(other) => other.clone(),
        _ => json!({"more": "result"}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verb_lines_take_bare_words_and_action_lines_read_as_before() {
        let (lines, probs) = parse("find \"few words\" \"other words\"\nadd /abs/a.mp4\nlook storyboard at=[1,2]\nnotes \"Main = seq 12\"\n");
        assert!(probs.is_empty(), "{probs:?}");
        assert_eq!(lines[0].params, json!({"words": ["few words", "other words"]}));
        assert_eq!(lines[1].params, json!({"files": "/abs/a.mp4"}));
        assert_eq!(lines[2].params, json!({"what": "storyboard", "at": [1, 2]}));
        assert_eq!(lines[3].params, json!({"text": "Main = seq 12"}));
        // an action line with stray quotes in a text value still reads (a junk key is a warning later, as before)
        let (_, probs) = parse("project.notes.set text=\"use sequence \"A\"; audio=false.\" append=true\n");
        assert!(probs.is_empty(), "{probs:?}");
        // a bare word on an action line is still an error
        assert!(!parse("timeline.razor 3\n").1.is_empty());
        // unless it follows unquoted text: the rest of that text (NASA promo bench: `name=Around the Moon`)
        let (lines, probs) = parse("file.newSequence name=Around the Moon width=1080 as=seq\n");
        assert!(probs.is_empty(), "{probs:?}");
        assert_eq!(lines[0].params, json!({"name": "Around the Moon", "width": 1080}));
        assert!(!parse("timeline.razor at=3 4\n").1.is_empty(), "after a number it is still an error");
        // a verb's unquoted `on=@Short 1`: the number is the rest of the name, not a bare word for the verb's main key
        let (lines, probs) = parse("cut on=@Short 1 remove=\"quote:a few words\"\nlook on=@Short 2 storyboard\n");
        assert!(probs.is_empty(), "{probs:?}");
        assert_eq!(lines[0].params, json!({"on": "@Short 1", "remove": "quote:a few words"}));
        assert_eq!(lines[1].params, json!({"on": "@Short 2", "what": "storyboard"}));
        // a verb's @names are left for the verb (a clip, a track or an item)
        let r = resolve_line("cut", &json!({"clip": "@cam"}), &HashMap::new(), &[(7, "cam".into())]).unwrap();
        assert_eq!(r, json!({"clip": "@cam"}));
        let r = resolve_line("timeline.place", &json!({"item": "@cam"}), &HashMap::new(), &[(7, "cam".into())]).unwrap();
        assert_eq!(r, json!({"item": 7}));
    }

    fn vars() -> HashMap<String, Value> {
        HashMap::from([
            ("seq".to_string(), json!({"sequence": 12, "name": "Main"})),
            ("imports".to_string(), json!({"items": [3, 4, 5]})),
            ("clipA".to_string(), json!({"clips": [40, 41]})),
            ("pairs".to_string(), json!({"clips": [[12, 13], [15, 16]]})),
        ])
    }

    fn no_items(_: &str) -> Result<Option<u64>, String> {
        Ok(None)
    }

    #[test]
    fn references_resolve_with_their_json_type() {
        let p = json!({"sequence": "$seq.sequence", "item": "$imports.items[2]", "last": "$imports.items[-1]", "dot": "$clipA.clips.0",
            "list": ["$clipA.clips[1]", 7], "nested": {"n": "$seq.name"}, "whole": "$seq", "pair": "$pairs.clips[1][0]"});
        let r = resolve(&p, &vars(), &mut no_items).unwrap();
        assert_eq!(
            r,
            json!({"sequence": 12, "item": 5, "last": 5, "dot": 40, "list": [41, 7], "nested": {"n": "Main"}, "whole": {"sequence": 12, "name": "Main"}, "pair": 15})
        );
    }

    #[test]
    fn literals_and_escapes_stay_text() {
        let p = json!({"a": "$$seq", "b": "@@handle", "c": "$5.00", "d": "costs $seq", "e": "plain", "f": "@nobody"});
        let r = resolve(&p, &vars(), &mut no_items).unwrap();
        assert_eq!(r, json!({"a": "$seq", "b": "@handle", "c": "$5.00", "d": "costs $seq", "e": "plain", "f": "@nobody"}));
    }

    #[test]
    fn bad_references_explain_themselves() {
        let e = resolve(&json!({"x": "$nope"}), &vars(), &mut no_items).unwrap_err();
        assert!(e.contains("`$nope` is not defined"), "{e}");
        let e = resolve(&json!({"x": "$seq.clips"}), &vars(), &mut no_items).unwrap_err();
        assert!(e.contains("it has keys: name, sequence"), "{e}");
        let e = resolve(&json!({"x": "$imports.items[9]"}), &vars(), &mut no_items).unwrap_err();
        assert!(e.contains("a list of 3"), "{e}");
    }

    #[test]
    fn items_by_name() {
        let items = vec![(3, "take3.mov".to_string()), (4, "Interview.MP4".to_string()), (5, "b-roll.mov".to_string()), (6, "b-roll.mp4".to_string())];
        assert_eq!(find_item(&items, "take3.mov"), Ok(Some(3)));
        assert_eq!(find_item(&items, "interview.mp4"), Ok(Some(4)));
        assert_eq!(find_item(&items, "interview"), Ok(Some(4)));
        assert_eq!(find_item(&items, "missing.mov"), Ok(None));
        assert!(find_item(&items, "b-roll").is_err());
        let mut look = |n: &str| find_item(&items, n);
        assert_eq!(resolve(&json!({"item": "@take3.mov", "text": "@someone"}), &vars(), &mut look).unwrap(), json!({"item": 3, "text": "@someone"}));
    }

    #[test]
    fn short_array_and_multiline_lines_parse_like_json() {
        let text = "// a comment\nfile.import paths=[\"/abs/a b.mp4\"] as=imp\nproject.notes.set text=\"Tight cut, it's done\" append=true\n\
            [\"timeline.razor\", {\"seconds\": 3}]\n{\n  \"id\": \"sequence.fromTranscript\",\n  \"params\": {\"item\": \"$imp.items[0]\", \"keep\": [[1, 2]]},\n  \"as\": \"cut\"\n}\n\
            sequence.fromTranscript item=$imp.items[0] name='Story 1' \\\n   removePauses=0.6 keep=[{\"from\":\"first words\",\"to\":\"last\"}]\n";
        let (lines, probs) = parse(text);
        assert!(probs.is_empty(), "{probs:?}");
        assert_eq!(lines.len(), 5);
        assert_eq!((lines[0].id.as_str(), lines[0].name.as_deref()), ("file.import", Some("imp")));
        assert_eq!(lines[0].params, json!({"paths": ["/abs/a b.mp4"]}));
        assert_eq!(lines[1].params, json!({"text": "Tight cut, it's done", "append": true}));
        assert_eq!(lines[2].params, json!({"seconds": 3}));
        assert_eq!((lines[3].n, lines[3].name.as_deref()), (5, Some("cut")));
        assert_eq!(lines[4].params, json!({"item": "$imp.items[0]", "name": "Story 1", "removePauses": 0.6, "keep": [{"from": "first words", "to": "last"}]}));
        let (_, probs) = parse("timeline.razor seconds\nfile.import paths=[\"/a\"\n");
        assert_eq!(probs.len(), 2, "{probs:?}");
    }

    #[test]
    fn parse_reports_every_bad_line() {
        let (lines, probs) = parse(
            "# c\n{\"id\":\"file.newBin\",\"params\":{\"name\":\"A\"},\"as\":\"bin\"}\nnot json\n\n{\"params\":{}}\n{\"id\":\"timeline.razor\",\"seconds\":3}\n{\"id\":\"x\",\"as\":\"9bad\"}\n",
        );
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].n, 2);
        assert_eq!(lines[0].name.as_deref(), Some("bin"));
        assert_eq!(probs.iter().map(|p| p.line).collect::<Vec<_>>(), [3, 5, 6, 7]);
        assert_eq!(probs[2].fix.as_deref(), Some(r#"{"id":"timeline.razor","params":{"seconds":3}}"#));
    }

    #[test]
    fn check_finds_all_problems_without_running() {
        let script = [
            r#"{"id":"file.import","params":{"paths":["media/take3.mov"]},"as":"imp"}"#,
            r#"{"id":"file.newSequence","params":{"name":"S","widht":1080},"as":"seq"}"#,
            r#"{"id":"timeline.plce","params":{"item":"@take3.mov"}}"#,
            r#"{"id":"timeline.place","params":{"item":"$imp.items[0]","sequence":"$sq.sequence"}}"#,
            r#"{"id":"timeline.place","params":{"item":"$later.items[0]"}}"#,
            r#"{"id":"file.newBin","params":{"name":"B"},"as":"later"}"#,
            r#"{"id":"file.newBin","params":{"name":"C"},"as":"seq"}"#,
        ]
        .join("\n");
        let (lines, parse_probs) = parse(&script);
        assert!(parse_probs.is_empty());
        let p = check(&lines, &[]);
        let errs: Vec<(usize, &str)> = p.iter().filter(|p| p.error).map(|p| (p.line, p.what.as_str())).collect();
        assert!(errs.iter().any(|(l, w)| *l == 3 && w.contains("did you mean `timeline.place`")), "{errs:?}");
        assert!(errs.iter().any(|(l, w)| *l == 4 && w.contains("did you mean `$seq`")), "{errs:?}");
        assert!(errs.iter().any(|(l, w)| *l == 5 && w.contains("before line 6")), "{errs:?}");
        assert!(errs.iter().any(|(l, w)| *l == 7 && w.contains("already the name of line 2")), "{errs:?}");
        assert_eq!(errs.len(), 4, "{errs:?}");
        // the typo'd key is a warning with a corrected line; the imported file name resolves
        let w = p.iter().find(|p| p.line == 2).unwrap();
        assert!(!w.error && w.what.contains("widht"));
        assert!(w.fix.as_deref().unwrap().contains(r#""width":1080"#), "{w:?}");
        assert!(!p.iter().any(|p| p.line == 3 && p.what.contains("no item named")));
        // the unknown command's fix is the same line with the closest command
        let f = p.iter().find(|p| p.line == 3 && p.error).unwrap().fix.clone().unwrap();
        assert_eq!(f, r#"{"id":"timeline.place","params":{"item":"@take3.mov"}}"#);
    }

    /// A build file run again on the project it made (`--project` instead of `--save-as`): its import is there twice,
    /// and the problem says how to rebuild.
    #[test]
    fn a_rerun_on_its_own_project_says_how_to_rebuild() {
        let script = [r#"{"id":"add","params":{"files":"/abs/score.wav"}}"#, r#"{"id":"timeline.place","params":{"item":"@score.wav"}}"#].join("\n");
        let (lines, _) = parse(&script);
        let p = check(&lines, &[(26, "score.wav".into())]);
        let e = p.iter().find(|p| p.error && p.line == 2).expect("ambiguous name");
        assert!(e.fix.as_deref().is_some_and(|f| f.contains("--save-as")), "{e:?}");
        // two project items with one name: no rebuild hint
        let p = check(&lines[1..], &[(26, "score.wav".into()), (27, "score.wav".into())]);
        assert!(p.iter().any(|p| p.error && p.fix.is_none()), "{p:?}");
    }

    #[test]
    fn summaries_keep_ids_and_drop_bulk() {
        let big: Vec<Value> = (0..40).map(|i| json!({"clip": i, "name": format!("clip {i} with a long name")})).collect();
        let s = summarize(&json!({"sequence": 7, "clips": (0..100).collect::<Vec<_>>(), "detail": big, "ok": true}));
        assert_eq!(s["sequence"], 7);
        assert_eq!(s["clips"].as_array().unwrap().len(), 12);
        assert_eq!(s["clipsCount"], 100);
        assert_eq!(s["more"], json!(["detail"]));
        assert_eq!(summarize(&json!([1, 2])), json!([1, 2]));
        let found: Vec<String> = (0..9).map(|i| format!("finding {i} {}", "x".repeat(300))).collect();
        let s = summarize(&json!({"sequence": 7, "findings": found}));
        assert_eq!((s["findings"].as_array().unwrap().len(), s["findingsCount"].clone()), (5, json!(9)));
        assert!(s["findings"][0].as_str().unwrap().chars().count() <= 201);
        let fixed: Vec<String> = (0..7).map(|i| format!("face-{i}: moved clip {i} -400 px (face centred)")).collect();
        let s = summarize(&json!({"fixed": fixed, "verdict": "fixed 7, 0 left; no still needed"}));
        assert_eq!((s["fixed"].as_array().unwrap().len(), s["fixedCount"].clone()), (5, json!(7)), "qc.fix says what it changed: {s}");
        let report: Vec<String> = (0..5).map(|i| format!("Short {i}: a long line that says what was placed and what the checks found")).collect();
        assert_eq!(summarize(&json!({"report": report, "detail": big}))["report"].as_array().unwrap().len(), 5, "a report always shows");
    }
}
