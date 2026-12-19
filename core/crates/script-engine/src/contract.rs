//! 3D clip contract, Rust side: the static lint that rejects forbidden APIs before a script
//! runs, and the standard error format ("failed at frame N: <error> (<file>:<line>:<col>)").
//! The runtime side (entry points, controls schema, frame clock) lives in `js/contract.js`.
//! Spec for script authors: `CLIP-CONTRACT.md` in this crate.

use std::path::Path;

use deno_core::error::{CoreError, CoreErrorKind, JsError};
use deno_core::{OpState, op2, url::Url};

/// One lint finding. `line`/`col` are 1-based (col counts characters).
#[derive(Debug, Clone, PartialEq)]
pub struct Issue {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

struct Rule {
    name: &'static str,
    /// Also matches as a member (`clock.getDelta`). Otherwise only a bare identifier matches.
    member: bool,
    /// Only matches when called (`eval(`), so `instanceof Function` stays legal.
    call: bool,
    why: &'static str,
}

const NETWORK: &str = "network access is not available in clips; copy the file into the project assets folder and load it by its relative path (fetch, three.js loaders or ctx.assets.read)";
const STORAGE: &str = "clips have no storage; a frame may depend only on the frame number and the controls";
const RUNTIME: &str = "is not available in clips (no file system, process or runtime access)";

const RULES: &[Rule] = &[
    // assets lane: `fetch` is not linted: js/assets.js serves it from the project assets folder only.
    Rule { name: "XMLHttpRequest", member: false, call: false, why: NETWORK },
    Rule { name: "WebSocket", member: false, call: false, why: NETWORK },
    Rule { name: "EventSource", member: false, call: false, why: NETWORK },
    Rule { name: "importScripts", member: false, call: false, why: NETWORK },
    // integration: `document` / `window` are not linted: js/compat.js shims the parts pasted
    // browser code needs (canvas, sizes, no-op events) and throws a clear error for the rest.
    Rule { name: "localStorage", member: false, call: false, why: STORAGE },
    Rule { name: "sessionStorage", member: false, call: false, why: STORAGE },
    Rule { name: "indexedDB", member: false, call: false, why: STORAGE },
    Rule { name: "Deno", member: false, call: false, why: RUNTIME },
    Rule { name: "process", member: false, call: false, why: RUNTIME },
    Rule { name: "require", member: false, call: true, why: RUNTIME },
    Rule { name: "Worker", member: false, call: false, why: RUNTIME },
    Rule { name: "crypto", member: false, call: false, why: "crypto is not available; Math.random is seeded per frame and is the only source of randomness" },
    Rule { name: "eval", member: false, call: true, why: "generating code at runtime (eval / new Function) is not allowed" },
    Rule { name: "Function", member: false, call: true, why: "generating code at runtime (eval / new Function) is not allowed" },
    // browser-loop: `getDelta()` is allowed; it makes the script sequential (see `Sequential`).
];

const IMPORTS: &str = "imports must be 'three', 'three/...', 'appa/...' or a relative file next to the script ('./x.js'); URLs and absolute paths are blocked";

#[derive(Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Punct(char),
}

/// Static check of a clip script. Finds forbidden APIs (outside strings and comments) and
/// non-sandbox import specifiers. Runtime checks (entry point, controls) happen at load.
///
/// ponytail: a lexer, not a parser. Code inside `${...}` in templates is scanned; computed
/// access like `globalThis['fe' + 'tch']` is not. That is fine: the lint gives clear messages,
/// the runtime sandbox (those globals simply do not exist) is the actual enforcement.
pub fn lint(src: &str) -> Vec<Issue> {
    let toks = lex(src);
    let mut out = Vec::new();
    for (i, (tok, line, col)) in toks.iter().enumerate() {
        let prev = i.checked_sub(1).and_then(|p| toks.get(p)).map(|t| &t.0);
        let next = toks.get(i + 1).map(|t| &t.0);
        match tok {
            Tok::Ident(name) => {
                let after_dot = prev == Some(&Tok::Punct('.'));
                let called = next == Some(&Tok::Punct('('));
                if let Some(r) = RULES.iter().find(|r| r.name == name)
                    && (r.member || !after_dot)
                    && (called || !r.call)
                {
                    out.push(Issue { line: *line, col: *col, message: format!("{name}: {}", r.why) });
                }
            }
            Tok::Str(spec) => {
                let is_import = matches!(prev, Some(Tok::Ident(k)) if k == "from" || k == "import")
                    || (prev == Some(&Tok::Punct('('))
                        && matches!(i.checked_sub(2).and_then(|p| toks.get(p)).map(|t| &t.0), Some(Tok::Ident(k)) if k == "import"));
                if is_import && !import_ok(spec) {
                    out.push(Issue { line: *line, col: *col, message: format!("import {spec:?}: {IMPORTS}") });
                }
            }
            Tok::Punct(_) => {}
        }
    }
    out
}

fn import_ok(spec: &str) -> bool {
    spec.starts_with("./") || spec.starts_with("../") || spec == "three" || spec.starts_with("three/") || spec.starts_with("appa/")
}

/// Tokens with 1-based line/col. Comments and whitespace are dropped; regex literals and
/// template text become `Str`.
fn lex(src: &str) -> Vec<(Tok, usize, usize)> {
    let cs: Vec<char> = src.chars().collect();
    let at = |i: usize| cs.get(i).copied().unwrap_or('\0');
    let (mut i, mut line, mut col) = (0usize, 1usize, 1usize);
    let mut out: Vec<(Tok, usize, usize)> = Vec::new();
    // One entry per open `{`: true when it opened a template `${`.
    let mut braces: Vec<bool> = Vec::new();
    let mut in_template = false;

    // Advance one char, tracking line/col.
    let step = |i: &mut usize, line: &mut usize, col: &mut usize| {
        if cs.get(*i) == Some(&'\n') {
            *line += 1;
            *col = 1;
        } else {
            *col += 1;
        }
        *i += 1;
    };

    while i < cs.len() {
        let (l0, c0) = (line, col);
        if in_template {
            // Read template text up to the closing backtick or the next `${`.
            let mut text = String::new();
            while i < cs.len() {
                match at(i) {
                    '\\' => {
                        step(&mut i, &mut line, &mut col);
                    }
                    '`' => {
                        in_template = false;
                        step(&mut i, &mut line, &mut col);
                        break;
                    }
                    '$' if cs.get(i + 1) == Some(&'{') => {
                        braces.push(true);
                        in_template = false;
                        step(&mut i, &mut line, &mut col);
                        step(&mut i, &mut line, &mut col);
                        break;
                    }
                    c => text.push(c),
                }
                step(&mut i, &mut line, &mut col);
            }
            out.push((Tok::Str(text), l0, c0));
            continue;
        }
        let c = at(i);
        let n = cs.get(i + 1).copied();
        if c.is_whitespace() {
            step(&mut i, &mut line, &mut col);
        } else if c == '/' && n == Some('/') {
            while i < cs.len() && at(i) != '\n' {
                step(&mut i, &mut line, &mut col);
            }
        } else if c == '/' && n == Some('*') {
            step(&mut i, &mut line, &mut col);
            step(&mut i, &mut line, &mut col);
            while i < cs.len() && !(at(i) == '*' && cs.get(i + 1) == Some(&'/')) {
                step(&mut i, &mut line, &mut col);
            }
            step(&mut i, &mut line, &mut col);
            step(&mut i, &mut line, &mut col);
        } else if c == '\'' || c == '"' {
            step(&mut i, &mut line, &mut col);
            let mut text = String::new();
            while i < cs.len() && at(i) != c && at(i) != '\n' {
                if at(i) == '\\' {
                    step(&mut i, &mut line, &mut col);
                }
                if let Some(&ch) = cs.get(i) {
                    text.push(ch);
                }
                step(&mut i, &mut line, &mut col);
            }
            step(&mut i, &mut line, &mut col);
            out.push((Tok::Str(text), l0, c0));
        } else if c == '`' {
            in_template = true;
            step(&mut i, &mut line, &mut col);
        } else if c == '/' && regex_allowed(out.last().map(|t| &t.0)) {
            step(&mut i, &mut line, &mut col);
            let mut class = false;
            while i < cs.len() && at(i) != '\n' && (class || at(i) != '/') {
                match at(i) {
                    '\\' => step(&mut i, &mut line, &mut col),
                    '[' => class = true,
                    ']' => class = false,
                    _ => {}
                }
                step(&mut i, &mut line, &mut col);
            }
            step(&mut i, &mut line, &mut col);
            out.push((Tok::Str(String::new()), l0, c0));
        } else if c.is_alphanumeric() || c == '_' || c == '$' {
            let mut id = String::new();
            while i < cs.len() && (at(i).is_alphanumeric() || at(i) == '_' || at(i) == '$') {
                id.push(at(i));
                step(&mut i, &mut line, &mut col);
            }
            out.push((Tok::Ident(id), l0, c0));
        } else {
            match c {
                '{' => braces.push(false),
                '}' if braces.pop() == Some(true) => {
                    in_template = true;
                    step(&mut i, &mut line, &mut col);
                    continue;
                }
                _ => {}
            }
            out.push((Tok::Punct(c), l0, c0));
            step(&mut i, &mut line, &mut col);
        }
    }
    out
}

/// A `/` starts a regex literal unless it follows something that ends an expression.
fn regex_allowed(prev: Option<&Tok>) -> bool {
    match prev {
        None => true,
        Some(Tok::Punct(p)) => !matches!(p, ')' | ']' | '}'),
        Some(Tok::Str(_)) => false,
        Some(Tok::Ident(k)) => matches!(
            k.as_str(),
            "return" | "typeof" | "instanceof" | "in" | "of" | "new" | "delete" | "void" | "throw" | "case" | "do" | "else" | "yield" | "await"
        ),
    }
}

/// Format lint issues as a rejection: `script rejected: file:line:col: message` (one per line).
pub fn rejection(file: &str, issues: &[Issue]) -> String {
    let lines: Vec<String> = issues.iter().map(|i| format!("{file}:{}:{}: {}", i.line, i.col, i.message)).collect();
    format!("script rejected: {}", lines.join("\n  "))
}

/// Standard one-line error text for a failed engine call: `<Name>: <message> (<file>:<line>:<col>)`,
/// where the location is the innermost stack frame in the user's script (not three.js or the host).
/// Contract violations found at load come back as a full `script rejected: ...` line.
pub fn describe(err: &CoreError, vendor_dir: &Path) -> String {
    match &*err.0 {
        CoreErrorKind::Js(js) => describe_js(js, vendor_dir),
        _ => err.to_string(),
    }
}

/// [`describe`] for an exception V8 reported directly.
pub fn describe_js(js: &JsError, vendor_dir: &Path) -> String {
    let msg = match (&js.name, &js.message) {
        (Some(n), Some(m)) if n == "ScriptRejected" => return format!("script rejected: {m}"),
        (Some(n), Some(m)) => format!("{n}: {m}"),
        _ => js.exception_message.trim_start_matches("Uncaught (in promise) ").trim_start_matches("Uncaught ").to_string(),
    };
    let vendor = vendor_dir.canonicalize().unwrap_or_else(|_| vendor_dir.to_path_buf());
    let at = js.frames.iter().find_map(|f| {
        let path = Url::parse(f.file_name.as_deref()?).ok()?.to_file_path().ok()?;
        if path.starts_with(&vendor) {
            return None;
        }
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(format!("{name}:{}:{}", f.line_number?, f.column_number?))
    });
    match at {
        Some(at) => format!("{msg} ({at})"),
        None => msg,
    }
}

/// The normalized controls schema (JSON) of the loaded script, for the inspector.
pub(crate) struct ControlsSchema(pub String);

#[op2(fast)]
pub(crate) fn op_appa_contract_schema(state: &mut OpState, #[string] json: &str) {
    state.put(ControlsSchema(json.to_string()));
}

/// Set (by `js/contract.js`) when the script keeps state from frame to frame: a browser loop, or
/// a call to an accumulating three.js API (`Clock.getDelta`, `Timer.update`, `mixer.update(dt)`,
/// `OrbitControls` autoRotate). The engine then renders its frames in order.
pub(crate) struct Sequential;

#[op2(fast)]
pub(crate) fn op_appa_sequential(state: &mut OpState) {
    state.put(Sequential);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs(src: &str) -> Vec<String> {
        lint(src).into_iter().map(|i| format!("{}:{} {}", i.line, i.col, i.message)).collect()
    }

    #[test]
    fn flags_forbidden_apis_with_location() {
        let found = msgs("const a = 1;\n  XMLHttpRequest;\nlocalStorage.foo;\nclock.getDelta();\neval('1')");
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].starts_with("2:3 XMLHttpRequest: network access"));
        assert!(found[1].starts_with("3:1 localStorage: clips have no storage"));
        assert!(found[2].starts_with("5:1 eval:"));
    }

    #[test]
    fn ignores_strings_comments_regex_and_members() {
        let src = r#"
            // fetch( in a comment
            /* window.document */
            const s = "fetch('x')" + 'document';
            const r = /fetch\/window[/]/g;
            const t = `window ${ 1 + 2 } eval(`;
            obj.fetch(); obj.window; x instanceof Function; mixer.update(0);
            const half = a / 2 / b;
        "#;
        assert!(lint(src).is_empty(), "{:?}", lint(src));
    }

    #[test]
    fn scans_code_inside_template_expressions() {
        let found = msgs("const t = `a ${ eval('u') } b ${ {x: 1}.x } c`;\nprocess;");
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].starts_with("1:17 eval"));
        assert!(found[1].starts_with("2:1 process"));
    }

    #[test]
    fn checks_import_specifiers() {
        let src = "import * as THREE from 'three';\nimport { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';\n\
                   import { loadGLTF } from 'appa/gltf';\nimport './local.js';\nimport x from 'https://cdn.example/x.js';\n\
                   const m = await import('/etc/hosts');\nimport y from 'lodash';";
        let found = msgs(src);
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].starts_with("5:15 import \"https://cdn.example/x.js\": imports must be"));
        assert!(found[1].starts_with("6:24 import \"/etc/hosts\""));
        assert!(found[2].starts_with("7:15 import \"lodash\""));
    }

    #[test]
    fn rejection_lists_every_issue() {
        let issues = lint("WebSocket;\nlocalStorage;");
        let text = rejection("a.js", &issues);
        assert!(text.starts_with("script rejected: a.js:1:1: WebSocket:"), "{text}");
        assert!(text.contains("\n  a.js:2:1: localStorage:"), "{text}");
    }
}
