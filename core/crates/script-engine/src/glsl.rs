//! GLSL -> WGSL for `ShaderMaterial` / `RawShaderMaterial` (vendor/appa/glsl.js).
//!
//! WebGPURenderer only draws node materials, so glsl.js rewrites the user's GLSL into a GLSL 450
//! program whose inputs are private globals plus `appa_out_*` wrapper functions (one per output),
//! and this op turns it into a WGSL *library* (no entry point) that three.js calls via `wgslFn`:
//! - naga's GLSL frontend parses it (errors carry the line of the generated source; glsl.js maps
//!   it back to the user's line);
//! - textures and samplers cannot be private, so they are threaded through every function that
//!   uses them as extra arguments (the wrappers take all of them, in declaration order);
//! - globals, constants and functions get an `appa_` prefix so they cannot clash with three's
//!   generated WGSL.

use std::collections::HashMap;

use deno_core::op2;
use naga::{Block, Expression, Function, FunctionArgument, GlobalVariable, Handle, Module, ShaderStage, Span, Statement, TypeInner};

#[derive(serde::Serialize)]
pub(crate) struct Translated {
    wgsl: String,
    /// 1-based line in the generated GLSL the error points at (0: no line).
    line: u32,
    error: String,
}

/// `stage` is "vertex" or "fragment". Never throws: errors come back in `error` (+ `line`).
#[op2]
#[serde]
pub(crate) fn op_appa_glsl_to_wgsl(#[string] stage: &str, #[string] source: &str) -> Translated {
    // naga on untrusted source can panic; that is a shader error, not a helper crash.
    let out = std::panic::catch_unwind(|| translate(stage, source));
    match out.unwrap_or_else(|_| Err((0, "the GLSL translator failed on this shader (naga panicked)".into()))) {
        Ok(wgsl) => Translated { wgsl, line: 0, error: String::new() },
        Err((line, error)) => Translated { wgsl: String::new(), line, error },
    }
}

pub fn translate(stage: &str, source: &str) -> Result<String, (u32, String)> {
    let stage = match stage {
        "vertex" => ShaderStage::Vertex,
        "fragment" => ShaderStage::Fragment,
        s => return Err((0, format!("unknown shader stage {s:?}"))),
    };
    let mut module = naga::front::glsl::Frontend::default().parse(&naga::front::glsl::Options::from(stage), source).map_err(|e| {
        let first = e.errors.first();
        (first.and_then(|e| e.location(source)).map_or(0, |l| l.line_number), first.map_or_else(|| e.to_string(), |e| e.kind.to_string()))
    })?;
    // The GLSL `main` is an empty stub; the wrappers are what three.js calls.
    module.entry_points.clear();
    thread_handles(&mut module);
    for (_, g) in module.global_variables.iter_mut() {
        prefix(&mut g.name);
    }
    for (_, c) in module.constants.iter_mut() {
        prefix(&mut c.name);
    }
    for (_, f) in module.functions.iter_mut() {
        prefix(&mut f.name);
    }
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
        .validate(&module)
        .map_err(|e| validation_error(&e, source))?;
    let wgsl = naga::back::wgsl::write_string(&module, &info, naga::back::wgsl::WriterFlags::empty()).map_err(|e| (0, e.to_string()))?;
    // Drop the (now unused) texture/sampler globals: their bindings would clash with three's.
    // naga writes each as "@group(g) @binding(b) " on its own line, then "var name: type;".
    let mut out = String::with_capacity(wgsl.len());
    let mut lines = wgsl.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("@group(") {
            lines.next();
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// naga's validator reports "Function [0] 'appa_f' is invalid" at the function header; the reason
/// is further down the error chain and the innermost span is the offending statement.
fn validation_error(e: &naga::WithSpan<naga::valid::ValidationError>, source: &str) -> (u32, String) {
    let line = e.spans().filter(|(span, _)| span.is_defined()).last().map_or(0, |(span, _)| span.location(source).line_number);
    let mut reasons = Vec::new();
    let mut err: Option<&dyn std::error::Error> = std::error::Error::source(e.as_inner());
    while let Some(x) = err {
        reasons.push(x.to_string());
        err = x.source();
    }
    let msg = if reasons.is_empty() { e.as_inner().to_string() } else { reasons.join(": ") };
    (line, msg.replace("appa_appa_main", "main").replace("appa_", ""))
}

fn prefix(name: &mut Option<String>) {
    if let Some(n) = name {
        *n = format!("appa_{n}");
    }
}

/// Turn every texture/sampler global into an argument of each function that (transitively) uses
/// it. `appa_out_*` wrappers take all of them, so glsl.js knows their argument lists.
fn thread_handles(module: &mut Module) {
    let handles: Vec<Handle<GlobalVariable>> = module
        .global_variables
        .iter()
        .filter(|(_, g)| matches!(module.types[g.ty].inner, TypeInner::Image { .. } | TypeInner::Sampler { .. }))
        .map(|(h, _)| h)
        .collect();
    if handles.is_empty() {
        return;
    }
    let index: HashMap<Handle<GlobalVariable>, usize> = handles.iter().enumerate().map(|(i, h)| (*h, i)).collect();
    // need[f][i]: function f needs handle global i.
    let mut need: Vec<Vec<bool>> = Vec::new();
    let mut calls: Vec<Vec<usize>> = Vec::new();
    for (_, f) in module.functions.iter() {
        let wrapper = f.name.as_deref().is_some_and(|n| n.starts_with("appa_out_"));
        let mut n = vec![wrapper; handles.len()];
        for (_, e) in f.expressions.iter() {
            if let Expression::GlobalVariable(g) = e
                && let Some(&i) = index.get(g)
            {
                n[i] = true;
            }
        }
        let mut c = Vec::new();
        let mut body = f.body.clone();
        visit_calls(&mut body, &mut |function, _| c.push(function.index()));
        need.push(n);
        calls.push(c);
    }
    // Fixpoint (callers usually follow callees, but prototypes allow either order).
    let mut changed = true;
    while changed {
        changed = false;
        for (f, callees) in calls.iter().enumerate() {
            for &callee in callees {
                let theirs = need.get(callee).cloned().unwrap_or_default();
                let Some(mine) = need.get_mut(f) else { continue };
                for (m, t) in mine.iter_mut().zip(theirs) {
                    if t && !*m {
                        *m = true;
                        changed = true;
                    }
                }
            }
        }
    }
    for (fh, f) in module.functions.iter_mut() {
        let Some(mine) = need.get(fh.index()) else { continue };
        let mut arg_expr = vec![None; handles.len()];
        for (i, g) in handles.iter().enumerate().filter(|(i, _)| mine[*i]) {
            let gv = &module.global_variables[*g];
            let arg = u32::try_from(f.arguments.len()).unwrap_or(u32::MAX);
            f.arguments.push(FunctionArgument { name: gv.name.clone(), ty: gv.ty, binding: None });
            replace_global(f, *g, arg);
            arg_expr[i] = Some(f.expressions.append(Expression::FunctionArgument(arg), Span::UNDEFINED));
        }
        visit_calls(&mut f.body, &mut |callee, args| {
            for (i, e) in arg_expr.iter().enumerate() {
                if need.get(callee.index()).and_then(|n| n.get(i)) == Some(&true)
                    && let Some(e) = e
                {
                    args.push(*e);
                }
            }
        });
    }
}

fn replace_global(f: &mut Function, g: Handle<GlobalVariable>, arg: u32) {
    for (_, e) in f.expressions.iter_mut() {
        if *e == Expression::GlobalVariable(g) {
            *e = Expression::FunctionArgument(arg);
        }
    }
}

fn visit_calls(block: &mut Block, f: &mut impl FnMut(Handle<Function>, &mut Vec<Handle<Expression>>)) {
    for s in block.iter_mut() {
        match s {
            Statement::Call { function, arguments, .. } => f(*function, arguments),
            Statement::Block(b) => visit_calls(b, f),
            Statement::If { accept, reject, .. } => {
                visit_calls(accept, f);
                visit_calls(reject, f);
            }
            Statement::Switch { cases, .. } => cases.iter_mut().for_each(|c| visit_calls(&mut c.body, f)),
            Statement::Loop { body, continuing, .. } => {
                visit_calls(body, f);
                visit_calls(continuing, f);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::translate;

    #[test]
    fn textures_become_wrapper_arguments() {
        let src = "#version 450\nlayout(set=0,binding=0) uniform texture2D map;\nlayout(set=0,binding=1) uniform sampler map_s;\nvec2 vUv;\nvec4 col;\n\
                   vec4 look(vec2 p) { return texture(sampler2D(map, map_s), p); }\nvoid appa_main() { col = look(vUv); }\n\
                   vec4 appa_out_color(vec2 a0) { vUv = a0; appa_main(); return col; }\nvoid main() {}\n";
        let wgsl = translate("fragment", src).expect("translates");
        assert!(wgsl.contains("fn appa_look(p: vec2<f32>, map: texture_2d<f32>, map_s: sampler)"), "{wgsl}");
        assert!(wgsl.contains("fn appa_appa_out_color(a0_: vec2<f32>, map_2: texture_2d<f32>, map_s_2: sampler) -> vec4<f32>"), "{wgsl}");
        assert!(!wgsl.contains("@fragment") && !wgsl.contains("@group") && !wgsl.contains("var appa_map"), "{wgsl}");
    }

    #[test]
    fn errors_carry_the_line() {
        let (line, msg) = translate("fragment", "#version 450\nvoid main() {\n  float x = nope;\n}\n").unwrap_err();
        assert_eq!(line, 3, "{msg}");
        assert!(msg.contains("nope"), "{msg}");
    }

    #[test]
    fn validation_errors_point_at_the_statement_with_a_reason() {
        let (line, msg) =
            translate("fragment", "#version 450\nvec4 o;\nvoid appa_main() {\n  vec3 a = vec3(1.0);\n  float b = a;\n  o = vec4(b);\n}\nvoid main() {}\n")
                .unwrap_err();
        assert_eq!(line, 5, "{msg}");
        assert!(!msg.contains("appa_") && !msg.contains("Function [0]"), "{msg}");
    }
}
