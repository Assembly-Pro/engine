//! Commands on their way out. A command is never removed without a deprecation period: these still run for the
//! editor's screens, Chat and old scripts, but agents no longer see them. `command.list` (the CLI `commands` and
//! `describe`, the MCP catalog) leaves them out, and the agent guides and docs do not name them.
//! An alias runs the command that replaced it (same params, same answer).

/// `(id, what to use instead)`.
pub const DEPRECATED: &[(&str, &str)] = &[
    // Native motion-graphics authoring: graphics are code-first now (`podcast.graphic.replay`). The commands stay
    // because the editor's converter writes layers through them and hand edits and Chat changes use them.
    ("podcast.graphic.new", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.add", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.update", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.command", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.commands", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.motionProperties", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.addFootage", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.fromSpec", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.toSpec", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.importScene", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.importLottie", "code-first graphics: podcast.graphic.replay"),
    ("podcast.graphic.importAE", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newText", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newVerticalText", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newShape", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newRectangle", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newEllipse", "code-first graphics: podcast.graphic.replay"),
    ("graphics.newPolygon", "code-first graphics: podcast.graphic.replay"),
    // The editor Chat's one-step graphics (2026-11-08): fixed starter looks. Agents design every title, card,
    // lower third, hook and end card fresh for the video, as code placed with `replay` (product decision, 2026-11-30).
    ("graphics.make.title", "design the title as code and place it with podcast.graphic.replay (docs/replay.md)"),
    ("graphics.make.lowerThird", "design the lower third as code and place it with podcast.graphic.replay (docs/replay.md)"),
    ("graphics.make.endCard", "design the end card as code and place it with podcast.graphic.replay (docs/replay.md)"),
    ("graphics.style", "design graphics as code for this video: podcast.graphic.replay (docs/replay.md)"),
    ("guide.motion", "code-first graphics: podcast.graphic.replay (docs/replay.md)"),
    ("qc.motion", "qc.review"),
    ("scene3d.guide", "3D scenes are not on the agent path yet"),
    // Panel-era episode steps that the remaining panel steps and their checks still use; they go with the panel
    // steps when the Workflows tab is redesigned.
    ("podcast.episode.panelInspect", "episode.make, project.summary"),
    ("podcast.episode.savePanelState", "episode.make"),
    ("podcast.episode.applyPanelPicture", "multicam.setLayout"),
    ("podcast.episode.applyStructure", "sequence.applyEditList"),
    ("podcast.episode.buildClip", "shorts.make"),
    ("podcast.episode.reframePanelSpans", "podcast.frame.clip"),
    ("podcast.episode.seek", "playhead.set"),
    ("podcast.frame.canvas", "sequence.settings"),
    ("podcast.intake.create", "episode.make"),
    // Duplicates: one name each for agents.
    ("transcript.set", "transcript.import"),
    ("captions.make", "transcript.createCaptions"),
    ("sequence.reorderRanges", "sequence.move"),
    // Rename guesses (gym logs 12-10: a next-day session spent 6 calls on these): they run clip.rename.
    ("sequence.rename", "clip.rename item=ID name=..."),
    ("project.rename", "clip.rename item=ID name=..."),
    ("project.renameItem", "clip.rename item=ID name=..."),
    ("item.rename", "clip.rename item=ID name=..."),
    // Delete guesses (shorts bench 12-10): they run project.delete (sequences only).
    ("sequence.delete", "project.delete items=[\"@name\"]"),
    // The Revisions panel's commands (Review mode replaces it).
    ("revision.add", "review mode"),
    ("revision.set", "review mode"),
    ("revision.remove", "review mode"),
    ("revision.close", "review mode"),
    ("revision.reply", "review mode"),
    ("revision.list", "review mode"),
    ("revision.objects", "review mode"),
    ("revision.reaches", "review mode"),
    ("revision.preview", "review mode"),
    ("revision.propose", "review mode"),
    ("revision.confirm", "review mode"),
    ("revision.skip", "review mode"),
    ("revision.apply", "review mode"),
];

/// Deprecated ids that run another command: `(old, new)`. The new one takes every old param.
pub const ALIASES: &[(&str, &str)] = &[
    ("transcript.set", "transcript.import"),
    ("sequence.rename", "clip.rename"),
    ("project.rename", "clip.rename"),
    ("project.renameItem", "clip.rename"),
    ("item.rename", "clip.rename"),
    ("sequence.delete", "project.delete"),
];

/// The new id of a command renamed before launch (`assembly_project::renamed::COMMANDS`), or None.
pub fn renamed(id: &str) -> Option<&'static str> {
    assembly_project::renamed::command(id)
}

/// What to use instead of a deprecated command, or None.
pub fn instead(id: &str) -> Option<&'static str> {
    DEPRECATED.iter().find(|(d, _)| *d == id).map(|(_, i)| *i)
}

/// The command an alias runs, or None.
/// Ids renamed before launch (`assembly_project::renamed::COMMANDS`) run their new command the same way.
pub fn alias(id: &str) -> Option<&'static str> {
    assembly_project::renamed::command(id).or_else(|| ALIASES.iter().find(|(a, _)| *a == id).map(|(_, to)| *to))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_deprecated_id_still_runs_and_aliases_point_at_visible_commands() {
        for (id, _) in super::DEPRECATED {
            assert!(crate::commands::find(id).is_some(), "{id} is deprecated but no longer runs");
        }
        for (old, new) in super::ALIASES {
            assert!(super::instead(old).is_some(), "alias {old} is not deprecated");
            assert!(super::instead(new).is_none(), "alias {old} runs {new}, which is deprecated too");
            assert_eq!(crate::commands::find(old).map(|c| c.id), Some(*new), "{old} runs {new}");
        }
        let mut s = crate::Session::default();
        let listed = s.execute("command.list", serde_json::json!({"compact": true})).unwrap();
        for (id, _) in super::DEPRECATED {
            assert!(listed.as_array().unwrap().iter().all(|c| c["id"] != *id), "{id} is still listed for agents");
        }
    }
}
