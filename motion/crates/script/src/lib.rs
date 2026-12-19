//! # assembly-motion-script (L4)
//!
//! Scripting with an industry-standard object model, on the boa JavaScript engine (the one the
//! expressions use). Scripts written for the reference motion graphics app' documented scripting API mostly run
//! unchanged:
//!
//! ```text
//! app.beginUndoGroup("Build");
//! var comp = app.project.items.addComp("Main", 1920, 1080, 1, 10, 30);
//! var solid = comp.layers.addSolid([1, 0, 0], "Red", 1920, 1080, 1);
//! solid.property("ADBE Transform Group").property("ADBE Position").setValueAtTime(0, [0, 540]);
//! solid.Effects.addProperty("ADBE Gaussian Blur 2").property("Blurriness").setValue(20);
//! app.endUndoGroup();
//! ```
//!
//! * **Object model** (`prelude.js`): `app` (project, open/newProject, undo groups,
//!   `executeCommand`/`findMenuCommandId`, `scheduleTask`), `Project`, `ItemCollection`,
//!   `CompItem`/`FootageItem`/`FolderItem`, `LayerCollection`, `AVLayer`/`TextLayer`/
//!   `ShapeLayer`/`CameraLayer`/`LightLayer`, `PropertyGroup`/`Property` (values, keyframes,
//!   eases, expressions), `MaskPropertyGroup`, `TextDocument`, `Shape`, `KeyframeEase`,
//!   `MarkerValue`, `RenderQueue`/`RenderQueueItem`/`OutputModule`, `ImportOptions`, `File`/
//!   `Folder`, `$`, `alert`/`writeLn`, and the enums (`BlendingMode`, `KeyframeInterpolationType`,
//!   `TrackMatteType`, `LightType`, `ParagraphJustification`, `PropertyValueType`…).
//! * **Edits are engine commands**: every mutating call runs a command through
//!   [`Session::execute`](assembly_motion_engine::Session::execute), so it is undoable, journaled
//!   and identical to the UI's action; `app.beginUndoGroup`/`endUndoGroup` fold everything in
//!   between into one undo step.
//! * **Match names** ([`matchnames`]): The reference motion graphics app' documented match names for our properties
//!   and effects (`ADBE Transform Group`, `ADBE Position`, `ADBE Gaussian Blur 2`…).
//! * **Security**: scripts can import/open/save projects and render, but `File` reads are limited
//!   to the project's folder and writes (and the network) are off unless Preferences ▸ Scripting
//!   & Expressions ▸ Allow Scripts to Write Files and Access Network is on.
//! * **ScriptUI** (`scriptui.js`, `ui.rs`): `Window` (dialog / palette / window), `Panel`,
//!   `Group`, `Button`, `StaticText`, `EditText`, `Checkbox`, `RadioButton`, `Slider`,
//!   `Progressbar`, `DropDownList`, `ListBox`, `TabbedPanel`/`Tab`, with `add()`, `orientation`,
//!   `alignChildren`, `alignment`, `margins`, `spacing`, `preferredSize`, `onClick` /
//!   `onChange` / `onChanging` / `onClose`, `show()` / `close()` and `layout.layout()`. Windows
//!   are published to [`Session::script_ui`](assembly_motion_engine::Session::script_ui) for
//!   frontends and agents (`scriptui.*` commands); modal dialogs block `show()` until they close.
//!   Scripts in the ScriptUI Panels folder run with `this` = a dockable `Panel`. Resource
//!   strings (`new Window("dialog { ok: Button { text: 'OK' } }")`, `add("group { … }")`) build
//!   whole trees; `onDraw` handlers paint with `ScriptUIGraphics` (`newPen`/`newBrush`/`rectPath`/
//!   `ellipsePath`/`moveTo`/`lineTo`/`fillPath`/`strokePath`/`drawString`/`measureString`) into a
//!   serde draw list frontends paint; edit texts and sliders fire `onChanging` live.
//! * **Sockets** (`socket.rs`): `Socket` (`open`/`listen`/`poll`/`read`/`readln`/`write`/`close`)
//!   over TCP, behind the same network preference; on the web `open` returns false.
//!
//! Entry points: [`install`] sets [`Session::script`](assembly_motion_engine::Session::script), which
//! the `script.run` command, File ▸ Scripts ▸ Run Script File… (`.jsx`/`.js`), the Script Console
//! panel, `assembly-motion-cli script` and the MCP `run_script` tool use.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![recursion_limit = "256"]

pub mod matchnames;
mod model;
mod runtime;
mod socket;
mod ui;

use assembly_motion_engine::{ScriptRequest, Session};

pub use runtime::{Outcome, ScriptError, run};
pub use ui::dispatch_ui;

/// The [`assembly_motion_engine::ScriptRunner`] this crate provides.
pub fn runner(s: &mut Session, req: &ScriptRequest) -> serde_json::Value {
    run(s, req).to_json()
}

/// Enable scripting (and ScriptUI) on a session.
pub fn install(s: &mut Session) {
    s.script = Some(runner);
    s.script_ui.dispatch = Some(dispatch_ui);
}

/// Run `code` as a one-off script named `name`.
pub fn run_code(s: &mut Session, code: &str, name: &str) -> Outcome {
    run(s, &ScriptRequest { code, name, console: false })
}

/// Script that rebuilds an motion graphics composition dump (`assembly-ae-dump-v1`, written by
/// Assembly Pro's "Send to Assembly Pro" the reference motion graphics app script) through the object model.
pub const AE_IMPORT_JS: &str = include_str!("ae_import.js");

/// Largest dump [`import_ae_dump`] accepts (bytes).
pub const AE_DUMP_LIMIT: usize = 16_000_000;

/// Rebuilds an motion graphics composition dump in the session's project as editable layers.
/// Returns the import report (`comp` = the new root composition's item id, `layers`, `built`,
/// `placeholders`, `props`, `set`, `skipped: [{where, what}]` for everything not rebuilt).
pub fn import_ae_dump(s: &mut Session, dump: &str) -> Result<serde_json::Value, String> {
    if dump.len() > AE_DUMP_LIMIT {
        return Err("motion graphics dump exceeds 16 MB".into());
    }
    serde_json::from_str::<serde_json::Value>(dump).map_err(|e| format!("not JSON: {e}"))?;
    // The dump goes in as a string literal: deep property trees would otherwise exceed the
    // script bracket-nesting limit.
    let literal = serde_json::to_string(dump).map_err(|e| e.to_string())?;
    let code = format!("{AE_IMPORT_JS}\n(function () {{ var r = __assemblyReplay(JSON.parse({literal})); r.report.comp = r.comp.id; return r.report; }})()");
    let o = run(s, &ScriptRequest { code: &code, name: "send-to-assembly-import.js", console: false });
    if let Some(e) = o.error {
        return Err(e.message);
    }
    let mut report = o.result;
    // Fonts the dump names that are not installed here render with a fallback: say so.
    let families = assembly_motion_engine::text_families();
    let mut missing = std::collections::BTreeSet::new();
    let mut comps = vec![report.get("comp").and_then(serde_json::Value::as_u64).map(assembly_motion_engine::project::ItemId)];
    while let Some(Some(id)) = comps.pop() {
        if comps.len() > 4096 {
            break;
        }
        let Some(c) = s.project.comp(id) else { continue };
        let comp_name = s.project.item(id).map(|i| i.name.clone()).unwrap_or_default();
        for l in &c.layers {
            if let assembly_motion_engine::project::LayerSource::Comp { item } = l.source {
                comps.push(Some(item));
            }
            let mut fonts = vec![];
            if let Some(p) = l.props.prop("text/sourceText") {
                fonts.extend(p.value.as_text().map(|d| d.font.clone()));
                fonts.extend(p.keys.iter().filter_map(|k| k.value.as_text().map(|d| d.font.clone())));
            }
            for f in fonts {
                if !families.iter().any(|x| x.eq_ignore_ascii_case(&f)) {
                    missing.insert((comp_name.clone(), l.name.clone(), f));
                }
            }
        }
    }
    if let Some(skipped) = report.get_mut("skipped").and_then(serde_json::Value::as_array_mut) {
        for (comp, layer, font) in missing {
            skipped.push(serde_json::json!({"where": format!("{comp}/{layer}"), "what": format!("font {font} not installed (fallback font used)")}));
        }
    }
    Ok(report)
}

#[cfg(test)]
#[path = "../../../tests/ae_oracle.rs"]
mod ae_oracle;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_ae_import;
#[cfg(test)]
mod tests_ui;
#[cfg(test)]
mod tests_ui_more;
