//! Names renamed before the public launch (2026-11-28): command ids, panel names and stored effect names that
//! carried other companies' product names. THE one alias table: every old name below keeps working (old projects,
//! saved layouts, old scripts and old agent habits) but nothing lists or writes it any more.
//! - a command called by its old id runs the new command (same params, same answer);
//! - a project saved with an old effect id or name loads with the new one;
//! - a saved layout or a `ui.panel.show` naming an old panel opens the new one.
//!
//! This file is the only place the old names may appear (the public scan checks it).

/// Command ids: `(old, new)`.
pub const COMMANDS: &[(&str, &str)] = &[
    ("lumetri.presets", "color.presets"),
    ("lumetri.applyPreset", "color.applyPreset"),
    ("lumetri.presetThumbnails", "color.presetThumbnails"),
    ("lumetri.setInputLut", "color.setInputLut"),
    ("lumetri.setLook", "color.setLook"),
    ("lumetri.applyMatch", "color.applyMatch"),
    ("lumetri.whiteBalance", "color.whiteBalance"),
    ("lumetri.hslKey", "color.hslKey"),
    ("lumetri.exportCube", "color.exportCube"),
    ("lumetri.curveSample", "color.curveSample"),
    ("lumetri.auto", "color.auto"),
    ("lumetri.hslPreset", "color.hslPreset"),
    ("lumetri.resetSection", "color.resetSection"),
    ("lumetri.setSection", "color.setSection"),
    ("essentialSound.inspect", "soundCleanup.inspect"),
    ("essentialSound.setType", "soundCleanup.setType"),
    ("essentialSound.clearType", "soundCleanup.clearType"),
    ("essentialSound.set", "soundCleanup.set"),
    ("essentialSound.applyPreset", "soundCleanup.applyPreset"),
    ("essentialSound.savePreset", "soundCleanup.savePreset"),
    ("essentialSound.deletePreset", "soundCleanup.deletePreset"),
    ("essentialSound.autoMatch", "soundCleanup.autoMatch"),
    ("essentialSound.generateDucking", "soundCleanup.generateDucking"),
    ("file.exportFcp7Xml", "file.exportXmeml"),
    ("file.exportAle", "file.exportEditLog"),
    ("sequence.autoReframe", "sequence.reframe"),
    ("window.panel.LumetriColor", "window.panel.Color"),
    ("window.panel.LumetriScopes", "window.panel.Scopes"),
    ("window.panel.EssentialSound", "window.panel.SoundCleanup"),
];

/// Interface element / menu id prefixes (`ui.click`, `ui.menu.invoke` ids): `(old prefix, new prefix)`.
pub const UI_PREFIXES: &[(&str, &str)] = &[
    ("lumetri.", "color."),
    ("essentialSound.", "soundCleanup."),
    ("effects.lumetriPreset.", "effects.colorPreset."),
    ("panel.LumetriColor", "panel.Color"),
    ("panel.LumetriScopes", "panel.Scopes"),
    ("panel.EssentialSound", "panel.SoundCleanup"),
    ("panel.tab.LumetriColor", "panel.tab.Color"),
    ("panel.tab.LumetriScopes", "panel.tab.Scopes"),
    ("panel.tab.EssentialSound", "panel.tab.SoundCleanup"),
    ("effectControls.lumetri.", "effectControls.color_grade."),
    ("effectControls.ultra_key.", "effectControls.chroma_key."),
    ("effectControls.warp_stabilizer.", "effectControls.stabilizer."),
    ("effectControls.morph_cut.", "effectControls.morph_transition."),
    ("effectControls.auto_reframe.", "effectControls.reframe."),
];

/// Stored effect / transition ids (`EffectInstance.effect`): `(old, new)`.
pub const EFFECTS: &[(&str, &str)] = &[
    ("lumetri", "color_grade"),
    ("ultra_key", "chroma_key"),
    ("warp_stabilizer", "stabilizer"),
    ("morph_cut", "morph_transition"),
    ("auto_reframe", "reframe"),
];

/// Effect display names (looked up by name, e.g. `effects.apply {"effect": "<name>"}`): `(old, new)`.
pub const EFFECT_NAMES: &[(&str, &str)] = &[
    ("Lumetri Color", "Color Grade"),
    ("Ultra Key", "Chroma Key"),
    ("Warp Stabilizer", "Stabilizer"),
    ("Morph Cut", "Morph Transition"),
    ("Auto Reframe", "Reframe"),
];

/// Panel ids (saved layouts, `ui.panel.show`): `(old, new)`. serde needs literal names, so the editor's `PanelKind`
/// also carries them as `#[serde(alias)]` (ui-egui dock.rs); a test there checks both lists agree.
pub const PANELS: &[(&str, &str)] = &[("LumetriColor", "Color"), ("LumetriScopes", "Scopes"), ("EssentialSound", "SoundCleanup")];

fn find(table: &'static [(&'static str, &'static str)], old: &str) -> Option<&'static str> {
    table.iter().find(|(o, _)| *o == old).map(|(_, n)| *n)
}

/// The new id of a renamed command, or None.
pub fn command(id: &str) -> Option<&'static str> {
    find(COMMANDS, id)
}

/// An interface element / menu id with a renamed prefix rewritten, or None.
pub fn ui_id(id: &str) -> Option<String> {
    if let Some(n) = command(id) {
        return Some(n.to_string());
    }
    UI_PREFIXES.iter().find(|(o, _)| id.starts_with(o)).map(|(o, n)| format!("{n}{}", &id[o.len()..]))
}

/// The new id of a renamed effect, or None.
pub fn effect(id: &str) -> Option<&'static str> {
    find(EFFECTS, id)
}

/// The new display name of a renamed effect (case-insensitive), or None.
pub fn effect_name(name: &str) -> Option<&'static str> {
    EFFECT_NAMES.iter().find(|(o, _)| o.eq_ignore_ascii_case(name)).map(|(_, n)| *n)
}

/// The new id of a renamed panel (case-insensitive; spaces, `_` and `-` ignored), or None.
pub fn panel(name: &str) -> Option<&'static str> {
    let n = name.replace([' ', '_', '-'], "");
    PANELS.iter().find(|(o, _)| o.eq_ignore_ascii_case(&n)).map(|(_, p)| *p)
}

/// serde `deserialize_with` for stored effect ids: an old id is read as its new id.
pub fn de_effect<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = <String as serde::Deserialize>::deserialize(d)?;
    Ok(effect(&s).map(str::to_string).unwrap_or(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_one_to_one_and_new_names_are_not_old() {
        for t in [COMMANDS, EFFECTS, EFFECT_NAMES] {
            let olds: std::collections::BTreeSet<_> = t.iter().map(|(o, _)| *o).collect();
            assert_eq!(olds.len(), t.len(), "an old name is listed twice");
            for (_, n) in t.iter() {
                assert!(!olds.contains(n), "{n} is both a new and an old name");
            }
        }
        assert_eq!(ui_id(COMMANDS[0].0).as_deref(), Some(COMMANDS[0].1));
        assert_eq!(effect(EFFECTS[0].0), Some(EFFECTS[0].1));
        assert_eq!(effect(EFFECTS[0].1), None);
    }
}
